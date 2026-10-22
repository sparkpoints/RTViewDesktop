//! 有界 CPU 调度与异步结果身份校验。池仅排 lane 信号，每 lane 最多一个
//! pending job，且同 lane 不并行执行。运行中的计算需使用 RequestTicket.cancel
//! 协作退出；close/drop 不会强行终止线程，也不会在 UI 线程 join。
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use crate::trace::{Outcome, RequestTrace, Stage, TraceRecorder};

struct Job {
    action: Option<Box<dyn FnOnce() + Send + 'static>>,
    trace: RequestTrace,
    pending: bool,
    durable: bool,
}

impl Drop for Job {
    fn drop(&mut self) {
        if self.pending {
            self.trace.mark(Stage::PendingDropped);
            self.trace.finish(Outcome::PendingDropped);
        }
    }
}

struct PoolState {
    closed: bool,
    pending: Vec<Option<Job>>,
    queued: Vec<bool>,
    running: Vec<bool>,
    sender: Option<SyncSender<usize>>,
}

struct Lifecycle {
    handles: Option<Vec<JoinHandle<()>>>,
    done: bool,
    waiters: Vec<async_channel::Sender<()>>,
}

pub struct CpuPool {
    state: Arc<Mutex<PoolState>>,
    lifecycle: Arc<Mutex<Lifecycle>>,
}

impl CpuPool {
    /// lanes 为可独立合并的请求类别数；workers 为后台线程数。
    /// 任一为 0 时创建禁用池，submit 返回 false。信号队列容量为 lanes。
    pub fn new(lanes: usize, workers: usize) -> Self {
        let (sender, receiver) = mpsc::sync_channel(lanes.max(1));
        let disabled = lanes == 0 || workers == 0;
        let state = Arc::new(Mutex::new(PoolState {
            closed: disabled,
            pending: (0..lanes).map(|_| None).collect(),
            queued: vec![false; lanes],
            running: vec![false; lanes],
            sender: if disabled { None } else { Some(sender) },
        }));
        let receiver = Arc::new(Mutex::new(receiver));
        let handles = if disabled {
            Vec::new()
        } else {
            (0..workers)
                .map(|_| {
                    let state = state.clone();
                    let receiver = receiver.clone();
                    thread::spawn(move || worker_loop(state, receiver))
                })
                .collect()
        };
        Self {
            state,
            lifecycle: Arc::new(Mutex::new(Lifecycle {
                handles: Some(handles),
                done: false,
                waiters: Vec::new(),
            })),
        }
    }

    /// 替换同 lane 尚未执行的任务，及时释放旧捕获数据。返回 false 表示
    /// 非法 lane、关闭或已有 durable pending；true 表示接收，但随后仍可被更新请求替代。
    /// 不阻塞等待队列空间，也不持池锁执行或释放用户闭包。
    pub fn submit(&self, lane: usize, job: impl FnOnce() + Send + 'static) -> bool {
        self.submit_traced(lane, RequestTrace::default(), job)
    }

    /// 与 submit 共用调度；接收后才记录 enqueue，且一定先于 worker start。
    /// worker_done 仅表示闭包退出，不能替代调用方的 compute_done 或 UI commit。
    pub fn submit_traced(
        &self,
        lane: usize,
        trace: RequestTrace,
        action: impl FnOnce() + Send + 'static,
    ) -> bool {
        self.submit_job(lane, trace, action, false)
    }

    /// 仅在 lane 无 pending/running 时接受，接受后不会被替换，close 仍会执行。
    /// 适用于必须完成的保存副作用；忙碌、非法 lane 或关闭均返回 false。
    pub fn submit_durable_traced(
        &self,
        lane: usize,
        trace: RequestTrace,
        action: impl FnOnce() + Send + 'static,
    ) -> bool {
        self.submit_job(lane, trace, action, true)
    }

    fn submit_job(
        &self,
        lane: usize,
        trace: RequestTrace,
        action: impl FnOnce() + Send + 'static,
        durable: bool,
    ) -> bool {
        let job = Job {
            action: Some(Box::new(action)),
            trace,
            pending: false,
            durable,
        };
        let (accepted, displaced, rejected) = {
            let mut state = self.state.lock().unwrap();
            if state.closed
                || lane >= state.pending.len()
                || (durable && (state.running[lane] || state.pending[lane].is_some()))
                || state.pending[lane].as_ref().is_some_and(|job| job.durable)
            {
                job.trace.finish(Outcome::Rejected);
                return false;
            }
            let displaced = state.pending[lane].replace(job);
            let accepted = state.running[lane] || state.queued[lane] || enqueue(&mut state, lane);
            let rejected = if accepted {
                let job = state.pending[lane].as_mut().unwrap();
                job.pending = true;
                job.trace.mark(Stage::Enqueue);
                trace_counts(&state, &state.pending[lane].as_ref().unwrap().trace);
                None
            } else {
                let job = state.pending[lane].take().unwrap();
                job.trace.finish(Outcome::Rejected);
                Some(job)
            };
            (accepted, displaced, rejected)
        };
        drop(displaced);
        drop(rejected);
        accepted
    }

    /// 停止接收，仅清除普通 pending；durable pending 仍执行。
    /// 运行中任务由其取消令牌协作退出；唤醒等待 worker，不 join。
    pub fn close(&self) {
        let pending: Vec<Job> = {
            let mut state = self.state.lock().unwrap();
            state.closed = true;
            // durable 仅在空闲 lane 接收，已有 queued 信号；断开后仍可 drain，
            // 无需在 closed 状态重新 enqueue，也不会让 worker 等待未断开的 channel。
            state.sender.take();
            let pending: Vec<Job> = state
                .pending
                .iter_mut()
                .filter_map(|pending| {
                    if pending.as_ref().is_some_and(|job| !job.durable) {
                        pending.take()
                    } else {
                        None
                    }
                })
                .collect();
            for job in &pending {
                trace_counts(&state, &job.trace);
            }
            pending
        };
        // 用户捕获值的析构不在池锁内执行。
        drop(pending);
    }

    /// 关闭并在独立协调线程 join worker。返回的 receiver 发出一次 ()，
    /// 表示全部线程已退出；可 recv().await。重复调用的每个 receiver 都获通知。
    /// 此方法和 Drop 均不在调用线程等待正在运行的任务。
    pub fn shutdown(&self) -> async_channel::Receiver<()> {
        self.close();
        let (sender, receiver) = async_channel::bounded(1);
        let handles = {
            let mut lifecycle = self.lifecycle.lock().unwrap();
            if lifecycle.done {
                let _ = sender.try_send(());
                return receiver;
            }
            lifecycle.waiters.push(sender);
            lifecycle.handles.take()
        };
        if let Some(handles) = handles {
            let lifecycle = self.lifecycle.clone();
            thread::spawn(move || {
                for handle in handles {
                    let _ = handle.join();
                }
                let waiters = {
                    let mut lifecycle = lifecycle.lock().unwrap();
                    lifecycle.done = true;
                    std::mem::take(&mut lifecycle.waiters)
                };
                for sender in waiters {
                    let _ = sender.try_send(());
                }
            });
        }
        receiver
    }
}

impl Drop for CpuPool {
    fn drop(&mut self) {
        // 即使接收端被丢弃，独立协调线程仍会完成 join。
        let _ = self.shutdown();
    }
}

/// 调用时 lane 既未排队也未运行，因此最多已有 lanes-1 个信号，try_send
/// 不可能因容量不足失败。闭包本体不进入 channel。
fn enqueue(state: &mut PoolState, lane: usize) -> bool {
    let sent = state
        .sender
        .as_ref()
        .is_some_and(|sender| sender.try_send(lane).is_ok());
    if sent {
        state.queued[lane] = true;
    }
    sent
}

fn trace_counts(state: &PoolState, trace: &RequestTrace) {
    if trace.is_enabled() {
        trace.value(
            Stage::Pending,
            Some(state.pending.iter().filter(|job| job.is_some()).count()),
        );
        trace.value(
            Stage::Running,
            Some(state.running.iter().filter(|running| **running).count()),
        );
    }
}

fn worker_loop(state: Arc<Mutex<PoolState>>, receiver: Arc<Mutex<Receiver<usize>>>) {
    loop {
        // 只序列化取信号，不在执行计算时持 receiver 锁。
        let lane = match receiver.lock().unwrap().recv() {
            Ok(lane) => lane,
            Err(_) => return,
        };
        let job = {
            let mut state = state.lock().unwrap();
            state.queued[lane] = false;
            if state.closed && !state.pending[lane].as_ref().is_some_and(|job| job.durable) {
                continue;
            }
            let job = state.pending[lane].take();
            state.running[lane] = job.is_some();
            if let Some(job) = &job {
                trace_counts(&state, &job.trace);
            }
            job
        };
        let Some(mut job) = job else {
            continue;
        };
        job.pending = false;
        job.trace.mark(Stage::Start);
        // 单个任务 panic 不摧毁 lane 的调度状态或全部 worker。
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(job.action.take().unwrap()));
        job.trace.mark(Stage::WorkerDone);
        if result.is_err() {
            job.trace.mark(Stage::WorkerPanic);
            job.trace.finish(Outcome::Panicked);
        }
        let rejected = {
            let mut state = state.lock().unwrap();
            state.running[lane] = false;
            trace_counts(&state, &job.trace);
            if !state.closed && state.pending[lane].is_some() && !enqueue(&mut state, lane) {
                state.pending[lane].take()
            } else {
                None
            }
        };
        drop(rejected);
    }
}

#[derive(Clone, Debug)]
pub struct RequestTicket {
    pub generation: u64,
    pub revision: u64,
    pub cancel: Arc<AtomicBool>,
    pub trace: RequestTrace,
}

#[derive(Default)]
struct RequestLane {
    pending: bool,
    revision: u64,
    cancel: Option<Arc<AtomicBool>>,
    trace: RequestTrace,
}

/// UI 所有；应在启动新计算时产生 ticket，并在结果回到 UI 时调用 is_current。
/// generation 防止不同 study/load 的旧结果覆盖，revision 防止同 lane 乱序覆盖。
pub struct RequestTracker {
    generation: u64,
    lanes: Vec<RequestLane>,
    trace: TraceRecorder,
}

impl RequestTracker {
    pub fn new(lanes: usize) -> Self {
        Self::with_trace(lanes, TraceRecorder::default())
    }

    pub fn with_trace(lanes: usize, trace: TraceRecorder) -> Self {
        Self {
            generation: 0,
            lanes: (0..lanes).map(|_| RequestLane::default()).collect(),
            trace,
        }
    }

    /// 调用方保证 lane 在 new(lanes) 范围内；非法 lane 会 panic。
    /// 每次 start 取消该 lane 旧令牌，然后产生新 revision。
    pub fn start(&mut self, lane_index: usize) -> RequestTicket {
        let lane = &mut self.lanes[lane_index];
        std::mem::take(&mut lane.trace).finish(Outcome::Superseded);
        if let Some(cancel) = lane.cancel.take() {
            cancel.store(true, Ordering::Release);
        }
        lane.revision = lane
            .revision
            .checked_add(1)
            .expect("request revision exhausted");
        let cancel = Arc::new(AtomicBool::new(false));
        lane.cancel = Some(cancel.clone());
        lane.pending = true;
        let trace = self
            .trace
            .request(lane_index, self.generation, lane.revision, cancel.clone());
        lane.trace = trace.clone();
        RequestTicket {
            generation: self.generation,
            revision: lane.revision,
            cancel,
            trace,
        }
    }

    /// 取消所有旧请求，切换 study/load 世代；返回新 generation。
    pub fn advance_generation(&mut self) -> u64 {
        self.cancel_all();
        self.generation = self
            .generation
            .checked_add(1)
            .expect("request generation exhausted");
        self.generation
    }

    pub fn is_current(&self, lane: usize, ticket: &RequestTicket) -> bool {
        if ticket.generation != self.generation || ticket.cancel.load(Ordering::Acquire) {
            return false;
        }
        self.lanes.get(lane).is_some_and(|current| {
            current.revision == ticket.revision
                && current
                    .cancel
                    .as_ref()
                    .is_some_and(|cancel| Arc::ptr_eq(cancel, &ticket.cancel))
        })
    }

    /// 移交诊断引用并结束 pending，保留 ticket/token 校验。UI 接纳最终结果前调用，
    /// 避免接纳 Loaded 后正常切换 generation 把该结果误记为 cancelled。
    pub fn detach_trace(&mut self, lane: usize, ticket: &RequestTicket) {
        if self.is_current(lane, ticket) {
            self.lanes[lane].trace = RequestTrace::default();
            self.lanes[lane].pending = false;
        }
    }

    /// 只统计尚未接纳最终结果的普通请求，不包括独立导出事务。
    pub fn has_pending(&self) -> bool {
        self.lanes.iter().any(|lane| lane.pending)
    }

    pub fn is_pending(&self, lane: usize) -> bool {
        self.lanes.get(lane).is_some_and(|lane| {
            lane.pending && lane.cancel.as_ref().is_some_and(|cancel| !cancel.load(Ordering::Acquire))
        })
    }

    pub fn trace_recorder(&self) -> TraceRecorder {
        self.trace.clone()
    }

    /// 不受 latest-request 取消约束的副作用请求（当前导出），仅分配诊断 ID。
    pub fn untracked_trace(&self, lane: usize) -> RequestTrace {
        self.trace
            .request(lane, self.generation, 0, Arc::new(AtomicBool::new(false)))
    }

    /// 非法 lane 无操作。取消后原 ticket 不再 current，即使计算忽略取消令牌。
    pub fn cancel(&mut self, lane: usize) {
        if let Some(lane) = self.lanes.get_mut(lane) {
            lane.pending = false;
            std::mem::take(&mut lane.trace).finish(Outcome::Cancelled);
            if let Some(cancel) = lane.cancel.take() {
                cancel.store(true, Ordering::Release);
            }
        }
    }

    pub fn cancel_all(&mut self) {
        for lane in &mut self.lanes {
            lane.pending = false;
            std::mem::take(&mut lane.trace).finish(Outcome::Cancelled);
            if let Some(cancel) = lane.cancel.take() {
                cancel.store(true, Ordering::Release);
            }
        }
    }
}

impl Drop for RequestTracker {
    fn drop(&mut self) {
        self.cancel_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn pending_tracks_acceptance_and_cancellation_without_tracing() {
        let mut tracker = RequestTracker::new(6);
        assert!(!tracker.has_pending());
        assert!(!tracker.is_pending(4));
        assert!(!tracker.is_pending(99));
        let old = tracker.start(4);
        assert!(tracker.is_pending(4));
        let current = tracker.start(4);
        tracker.detach_trace(4, &old);
        assert!(tracker.has_pending());
        tracker.detach_trace(4, &current);
        assert!(!tracker.is_pending(4));
        assert!(!tracker.has_pending());
        assert!(tracker.is_current(4, &current));
        tracker.start(1);
        tracker.start(5);
        tracker.cancel(1);
        assert!(tracker.has_pending());
        tracker.advance_generation();
        assert!(!tracker.has_pending());
        let _export = tracker.untracked_trace(6);
        assert!(!tracker.has_pending());
    }

    fn trace_output() -> std::path::PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        std::env::temp_dir().join(format!(
            "rtview-tasks-{}-{}-{}.jsonl",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ))
    }

    fn read_trace(path: &std::path::Path) -> String {
        let text = std::fs::read_to_string(path).unwrap();
        std::fs::remove_file(path).unwrap();
        assert!(text.contains("\"footer\":true"));
        assert!(text.contains("\"overflow\":0"));
        text
    }

    fn request_lines(text: &str, id: usize) -> Vec<&str> {
        let prefix = format!("{{\"request\":{id},");
        text.lines()
            .filter(|line| line.starts_with(&prefix))
            .collect()
    }

    struct DropCount(Arc<AtomicUsize>);
    impl Drop for DropCount {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn running_lane_coalesces_pending_and_never_runs_same_lane_concurrently() {
        let pool = CpuPool::new(1, 2);
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        assert!(pool.submit(0, move || {
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
        }));
        started_rx.recv().unwrap();
        let drops = Arc::new(AtomicUsize::new(0));
        let guard = DropCount(drops.clone());
        let old_done = done_tx.clone();
        assert!(pool.submit(0, move || {
            let _guard = guard;
            old_done.send(2).unwrap();
        }));
        assert!(pool.submit(0, move || {
            done_tx.send(3).unwrap();
        }));
        assert_eq!(drops.load(Ordering::SeqCst), 1);
        assert!(done_rx.try_recv().is_err());
        release_tx.send(()).unwrap();
        assert_eq!(done_rx.recv().unwrap(), 3);
        pool.shutdown().recv_blocking().unwrap();
        assert!(done_rx.try_recv().is_err());
    }

    #[test]
    fn distinct_lanes_execute_in_parallel() {
        let pool = CpuPool::new(2, 2);
        let barrier = Arc::new(Barrier::new(3));
        for lane in 0..2 {
            let barrier = barrier.clone();
            assert!(pool.submit(lane, move || {
                barrier.wait();
            }));
        }
        barrier.wait();
        pool.shutdown().recv_blocking().unwrap();
    }

    #[test]
    fn close_discards_pending_and_shutdown_notifies_every_waiter() {
        let pool = CpuPool::new(1, 1);
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        assert!(pool.submit(0, move || {
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
        }));
        started_rx.recv().unwrap();
        let drops = Arc::new(AtomicUsize::new(0));
        let guard = DropCount(drops.clone());
        let executed = Arc::new(AtomicBool::new(false));
        let execute_flag = executed.clone();
        assert!(pool.submit(0, move || {
            let _guard = guard;
            execute_flag.store(true, Ordering::SeqCst);
        }));
        pool.close();
        assert_eq!(drops.load(Ordering::SeqCst), 1);
        assert!(!pool.submit(0, || {}));
        let shutdown1 = pool.shutdown();
        let shutdown2 = pool.shutdown();
        assert!(shutdown1.try_recv().is_err());
        release_tx.send(()).unwrap();
        shutdown1.recv_blocking().unwrap();
        shutdown2.recv_blocking().unwrap();
        pool.shutdown().recv_blocking().unwrap();
        assert!(!executed.load(Ordering::SeqCst));
    }

    #[test]
    fn durable_job_queues_while_workers_are_busy_and_rejects_replacement() {
        let pool = CpuPool::new(3, 2);
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Arc::new(Mutex::new(release_rx));
        for lane in 0..2 {
            let started_tx = started_tx.clone();
            let release_rx = release_rx.clone();
            assert!(pool.submit(lane, move || {
                started_tx.send(()).unwrap();
                release_rx.lock().unwrap().recv().unwrap();
            }));
        }
        started_rx.recv().unwrap();
        started_rx.recv().unwrap();

        assert!(!pool.submit_durable_traced(0, RequestTrace::default(), || {}));
        let (durable_started_tx, durable_started_rx) = mpsc::channel();
        let (durable_release_tx, durable_release_rx) = mpsc::channel();
        assert!(
            pool.submit_durable_traced(2, RequestTrace::default(), move || {
                durable_started_tx.send(()).unwrap();
                durable_release_rx.recv().unwrap();
            })
        );
        assert!(!pool.submit_durable_traced(2, RequestTrace::default(), || {}));
        assert!(!pool.submit(2, || {}));
        assert!(durable_started_rx.try_recv().is_err());

        release_tx.send(()).unwrap();
        release_tx.send(()).unwrap();
        durable_started_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        assert!(!pool.submit_durable_traced(2, RequestTrace::default(), || {}));
        let (next_tx, next_rx) = mpsc::channel();
        assert!(pool.submit(2, move || next_tx.send(()).unwrap()));
        assert!(next_rx.try_recv().is_err());
        durable_release_tx.send(()).unwrap();
        next_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        pool.shutdown().recv_blocking().unwrap();
    }

    #[test]
    fn close_drains_durable_write_before_shutdown_finishes() {
        let pool = CpuPool::new(3, 2);
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Arc::new(Mutex::new(release_rx));
        for lane in 0..2 {
            let started_tx = started_tx.clone();
            let release_rx = release_rx.clone();
            assert!(pool.submit(lane, move || {
                started_tx.send(()).unwrap();
                release_rx.lock().unwrap().recv().unwrap();
            }));
        }
        started_rx.recv().unwrap();
        started_rx.recv().unwrap();

        let path = trace_output().with_extension("save");
        let write_path = path.clone();
        let (writing_tx, writing_rx) = mpsc::channel();
        let (finish_tx, finish_rx) = mpsc::channel();
        assert!(
            pool.submit_durable_traced(2, RequestTrace::default(), move || {
                writing_tx.send(()).unwrap();
                finish_rx.recv().unwrap();
                std::fs::write(write_path, b"saved").unwrap();
            })
        );
        pool.close();
        let shutdown = pool.shutdown();
        assert!(shutdown.try_recv().is_err());
        assert!(!path.exists());

        release_tx.send(()).unwrap();
        release_tx.send(()).unwrap();
        writing_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        assert!(shutdown.try_recv().is_err());
        finish_tx.send(()).unwrap();
        shutdown.recv_blocking().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"saved");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn durable_trace_survives_close_and_rejected_submit_has_no_enqueue() {
        let path = trace_output();
        let recorder = TraceRecorder::open(&path, 100).unwrap();
        let pool = CpuPool::new(2, 1);
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        assert!(pool.submit(0, move || {
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
        }));
        started_rx.recv().unwrap();
        let durable = recorder.request(1, 0, 1, Arc::new(AtomicBool::new(false)));
        assert!(pool.submit_durable_traced(1, durable.clone(), || {}));
        for revision in 2..=3 {
            let rejected = recorder.request(1, 0, revision, Arc::new(AtomicBool::new(false)));
            let accepted = if revision == 2 {
                pool.submit_durable_traced(1, rejected, || panic!("must not replace"))
            } else {
                pool.submit_traced(1, rejected, || panic!("must not replace"))
            };
            assert!(!accepted);
        }
        pool.close();
        release_tx.send(()).unwrap();
        pool.shutdown().recv_blocking().unwrap();
        durable.finish(Outcome::Committed);
        drop((durable, pool, recorder));
        let text = read_trace(&path);
        let lines = request_lines(&text, 1);
        let enqueue = lines
            .iter()
            .position(|line| line.contains("\"stage\":\"enqueue\""))
            .unwrap();
        let start = lines
            .iter()
            .position(|line| line.contains("\"stage\":\"start\""))
            .unwrap();
        let done = lines
            .iter()
            .position(|line| line.contains("\"stage\":\"worker_done\""))
            .unwrap();
        assert!(enqueue < start && start < done);
        assert!(!lines.iter().any(|line| line.contains("pending_dropped")));
        assert!(
            lines
                .iter()
                .any(|line| line.contains("\"outcome\":\"committed\""))
        );
        for id in 2..=3 {
            let lines = request_lines(&text, id).join("\n");
            assert!(lines.contains("\"outcome\":\"rejected\""));
            assert!(!lines.contains("\"stage\":\"enqueue\""));
            assert!(!lines.contains("pending_dropped"));
        }
    }

    #[test]
    fn drop_returns_without_waiting_for_running_job() {
        let pool = CpuPool::new(1, 1);
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (finished_tx, finished_rx) = mpsc::channel();
        assert!(pool.submit(0, move || {
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            finished_tx.send(()).unwrap();
        }));
        started_rx.recv().unwrap();
        drop(pool);
        // 若 Drop 在调用线程 join，这一行将永远无法到达。
        release_tx.send(()).unwrap();
        finished_rx.recv().unwrap();
    }

    #[test]
    fn disabled_pool_and_invalid_lane_are_rejected() {
        for (lanes, workers) in [(0, 2), (2, 0)] {
            let pool = CpuPool::new(lanes, workers);
            assert!(!pool.submit(0, || {}));
            pool.shutdown().recv_blocking().unwrap();
        }
        let pool = CpuPool::new(1, 1);
        assert!(!pool.submit(1, || {}));
        pool.shutdown().recv_blocking().unwrap();
    }

    #[test]
    fn job_panic_does_not_strand_next_request() {
        let pool = CpuPool::new(1, 1);
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        assert!(pool.submit(0, move || {
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            panic!("intentional task panic");
        }));
        started_rx.recv().unwrap();
        assert!(pool.submit(0, move || {
            done_tx.send(()).unwrap();
        }));
        release_tx.send(()).unwrap();
        done_rx.recv().unwrap();
        pool.shutdown().recv_blocking().unwrap();
    }

    #[test]
    fn revision_and_generation_reject_out_of_order_results() {
        let mut tracker = RequestTracker::new(2);
        let old = tracker.start(0);
        let other_lane = tracker.start(1);
        assert!(tracker.is_current(0, &old));
        assert!(!tracker.is_current(1, &old));
        let fresh = tracker.start(0);
        assert!(old.cancel.load(Ordering::Acquire));
        assert!(!tracker.is_current(0, &old));
        assert!(tracker.is_current(0, &fresh));
        assert!(tracker.is_current(1, &other_lane));
        assert_eq!(tracker.advance_generation(), 1);
        assert!(fresh.cancel.load(Ordering::Acquire));
        assert!(other_lane.cancel.load(Ordering::Acquire));
        let new_study = tracker.start(0);
        assert_eq!(new_study.generation, 1);
        assert!(!tracker.is_current(0, &fresh));
        assert!(tracker.is_current(0, &new_study));
    }

    #[test]
    fn traced_tracker_preserves_identity_and_single_terminal() {
        let path = trace_output();
        let recorder = TraceRecorder::open(&path, 100).unwrap();
        let mut tracker = RequestTracker::with_trace(1, recorder.clone());
        let old = tracker.start(0);
        let fresh = tracker.start(0);
        assert!(old.cancel.load(Ordering::Acquire));
        assert!(tracker.is_current(0, &fresh));
        tracker.advance_generation();
        let committed = tracker.start(0);
        assert_eq!((committed.generation, committed.revision), (1, 3));
        committed.trace.mark(Stage::Commit);
        committed.trace.finish(Outcome::Committed);
        drop((old, fresh, committed, tracker, recorder));
        let text = read_trace(&path);
        for (id, outcome) in [(1, "superseded"), (2, "cancelled"), (3, "committed")] {
            let lines = request_lines(&text, id);
            let terminals: Vec<_> = lines
                .iter()
                .filter(|line| line.contains("\"stage\":\"terminal\""))
                .collect();
            assert_eq!(terminals.len(), 1);
            assert!(terminals[0].contains(&format!("\"outcome\":\"{outcome}\"")));
        }
        assert!(request_lines(&text, 3)[0].contains("\"lane\":0,\"generation\":1,\"revision\":3"));
        assert!(!text.contains("\"stage\":\"enqueue\""));
    }

    #[test]
    fn traced_rejection_and_panic_are_not_success() {
        let path = trace_output();
        let recorder = TraceRecorder::open(&path, 100).unwrap();
        let pool = CpuPool::new(1, 1);
        let rejected = recorder.request(1, 0, 1, Arc::new(AtomicBool::new(false)));
        assert!(!pool.submit_traced(1, rejected, || panic!("must not run")));
        let panic_trace = recorder.request(0, 0, 2, Arc::new(AtomicBool::new(false)));
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        assert!(pool.submit_traced(0, panic_trace, move || {
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            panic!("intentional observed panic");
        }));
        started_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        let success = recorder.request(0, 0, 3, Arc::new(AtomicBool::new(false)));
        let compute = success.clone();
        let (done_tx, done_rx) = mpsc::channel();
        assert!(pool.submit_traced(0, success.clone(), move || {
            compute.mark(Stage::ComputeDone);
            done_tx.send(()).unwrap();
        }));
        release_tx.send(()).unwrap();
        done_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        pool.shutdown().recv_blocking().unwrap();
        success.mark(Stage::Commit);
        success.finish(Outcome::Committed);
        drop((success, pool, recorder));
        let text = read_trace(&path);
        let rejected = request_lines(&text, 1).join("\n");
        assert!(rejected.contains("\"outcome\":\"rejected\""));
        assert!(!rejected.contains("\"stage\":\"enqueue\""));
        assert!(!rejected.contains("\"stage\":\"pending_dropped\""));
        let panicked = request_lines(&text, 2).join("\n");
        assert!(panicked.contains("\"outcome\":\"panicked\""));
        assert!(panicked.contains("\"stage\":\"worker_panic\""));
        assert!(!panicked.contains("compute_done"));
        let success = request_lines(&text, 3).join("\n");
        for stage in ["enqueue", "start", "compute_done", "worker_done", "commit"] {
            assert!(success.contains(&format!("\"stage\":\"{stage}\"")));
        }
        assert!(success.contains("\"outcome\":\"committed\""));
    }

    #[test]
    fn traced_pending_replacement_and_close_never_fake_start() {
        let path = trace_output();
        let recorder = TraceRecorder::open(&path, 100).unwrap();
        let pool = CpuPool::new(1, 1);
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        assert!(pool.submit(0, move || {
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
        }));
        started_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        for revision in 1..=2 {
            let trace = recorder.request(0, 0, revision, Arc::new(AtomicBool::new(false)));
            assert!(pool.submit_traced(0, trace, || panic!("pending must not run")));
        }
        pool.close();
        let rejected = recorder.request(0, 0, 3, Arc::new(AtomicBool::new(false)));
        assert!(!pool.submit_traced(0, rejected, || panic!("closed must not run")));
        release_tx.send(()).unwrap();
        pool.shutdown().recv_blocking().unwrap();
        drop((pool, recorder));
        let text = read_trace(&path);
        for id in 1..=2 {
            let lines = request_lines(&text, id).join("\n");
            assert!(lines.contains("\"stage\":\"pending_dropped\""));
            assert!(lines.contains("\"outcome\":\"pending_dropped\""));
            assert!(!lines.contains("\"stage\":\"start\""));
            assert!(!lines.contains("\"stage\":\"worker_done\""));
        }
        assert!(
            request_lines(&text, 3)
                .join("\n")
                .contains("\"outcome\":\"rejected\"")
        );
    }

    #[test]
    fn traced_enqueue_always_precedes_start() {
        let path = trace_output();
        let recorder = TraceRecorder::open(&path, 1000).unwrap();
        let pool = CpuPool::new(4, 4);
        for revision in 1..=64 {
            let lane = revision as usize % 4;
            let trace = recorder.request(lane, 0, revision, Arc::new(AtomicBool::new(false)));
            let (tx, rx) = mpsc::channel();
            assert!(pool.submit_traced(lane, trace, move || tx.send(()).unwrap()));
            rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        }
        pool.shutdown().recv_blocking().unwrap();
        drop((pool, recorder));
        let text = read_trace(&path);
        for id in 1..=64 {
            let lines = request_lines(&text, id);
            let enqueue = lines
                .iter()
                .position(|line| line.contains("\"stage\":\"enqueue\""))
                .unwrap();
            let start = lines
                .iter()
                .position(|line| line.contains("\"stage\":\"start\""))
                .unwrap();
            assert!(enqueue < start);
            assert!(
                !lines
                    .iter()
                    .any(|line| line.contains("\"outcome\":\"committed\""))
            );
        }
    }

    #[test]
    fn traced_counts_are_global_logical_snapshots_after_replacement_and_close() {
        let path = trace_output();
        let recorder = TraceRecorder::open(&path, 200).unwrap();
        let pool = CpuPool::new(2, 1);
        let running = recorder.request(0, 0, 1, Arc::new(AtomicBool::new(false)));
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        assert!(pool.submit_traced(0, running.clone(), move || {
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
        }));
        started_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        for (lane, revision) in [(0, 2), (1, 3), (0, 4)] {
            let trace = recorder.request(lane, 0, revision, Arc::new(AtomicBool::new(false)));
            assert!(pool.submit_traced(lane, trace, || panic!("pending must not run")));
        }
        pool.close();
        release_tx.send(()).unwrap();
        pool.shutdown().recv_blocking().unwrap();
        running.finish(Outcome::Cancelled);
        drop((running, pool, recorder));
        let text = read_trace(&path);
        let third = request_lines(&text, 3).join("\n");
        let fourth = request_lines(&text, 4).join("\n");
        for lines in [&third, &fourth] {
            assert!(lines.contains("\"stage\":\"pending\",\"outcome\":null,\"value\":2"));
            assert!(lines.contains("\"stage\":\"pending\",\"outcome\":null,\"value\":0"));
            assert!(lines.contains("\"stage\":\"running\",\"outcome\":null,\"value\":1"));
        }
        let running = request_lines(&text, 1).join("\n");
        assert!(running.contains("\"stage\":\"running\",\"outcome\":null,\"value\":0"));
        assert!(!text.contains("\"stage\":\"pending\",\"outcome\":null,\"value\":3"));
    }

    #[test]
    fn cancellation_and_drop_set_all_tokens() {
        let mut tracker = RequestTracker::new(2);
        let first = tracker.start(0);
        let second = tracker.start(1);
        tracker.cancel(0);
        assert!(first.cancel.load(Ordering::Acquire));
        assert!(!tracker.is_current(0, &first));
        assert!(tracker.is_current(1, &second));
        tracker.cancel(999);
        drop(tracker);
        assert!(second.cancel.load(Ordering::Acquire));
        assert!(first.cancel.load(Ordering::Acquire));
    }
}
