//! 可选的有界诊断记录。仅枚举与数字；不持有患者对象、不记录路径或任意文本。
//! 正常退出显式封存（或最后引用释放）写出 JSONL；缺 footer/终态不能算完整测量。
use std::{
    fs::{File, OpenOptions},
    io::{self, Write},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Instant,
};

const MAX_EVENTS: usize = 100_000;

#[derive(Clone, Copy, Debug)]
pub enum Stage {
    Request,
    Enqueue,
    Start,
    ComputeDone,
    WorkerDone,
    WorkerPanic,
    StaleResult,
    ResultDropped,
    Commit,
    FirstCurve,
    Paint,
    FrameCallback,
    PendingDropped,
    ImageHit,
    ImageMiss,
    GeometryHit,
    GeometryMiss,
    ImageBytes,
    GeometryBytes,
    Pending,
    Running,
}

impl Stage {
    fn name(self) -> &'static str {
        match self {
            Self::Request => "request",
            Self::Enqueue => "enqueue",
            Self::Start => "start",
            Self::ComputeDone => "compute_done",
            Self::WorkerDone => "worker_done",
            Self::WorkerPanic => "worker_panic",
            Self::StaleResult => "stale_result",
            Self::ResultDropped => "result_dropped",
            Self::Commit => "commit",
            Self::FirstCurve => "first_curve",
            Self::Paint => "paint",
            Self::FrameCallback => "frame_callback",
            Self::PendingDropped => "pending_dropped",
            Self::ImageHit => "image_hit",
            Self::ImageMiss => "image_miss",
            Self::GeometryHit => "geometry_hit",
            Self::GeometryMiss => "geometry_miss",
            Self::ImageBytes => "image_bytes",
            Self::GeometryBytes => "geometry_bytes",
            Self::Pending => "pending",
            Self::Running => "running",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Outcome {
    Committed,
    Failed,
    Cancelled,
    Superseded,
    Rejected,
    Panicked,
    Stale,
    PendingDropped,
    Abandoned,
}

impl Outcome {
    fn name(self) -> &'static str {
        match self {
            Self::Committed => "committed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Superseded => "superseded",
            Self::Rejected => "rejected",
            Self::Panicked => "panicked",
            Self::Stale => "stale",
            Self::PendingDropped => "pending_dropped",
            Self::Abandoned => "abandoned",
        }
    }
}

struct Event {
    request: u64,
    lane: usize,
    generation: u64,
    revision: u64,
    elapsed_us: u128,
    stage: &'static str,
    outcome: Option<&'static str>,
    value: Option<usize>,
}

struct Buffer {
    file: File,
    events: Vec<Event>,
    limit: usize,
    overflow: u64,
    sealed: bool,
}

struct Recorder {
    start: Instant,
    next_id: AtomicU64,
    buffer: Mutex<Buffer>,
}

impl Recorder {
    fn record(&self, event: Event) {
        let mut buffer = self.buffer.lock().unwrap_or_else(|e| e.into_inner());
        if buffer.sealed {
            return;
        }
        if buffer.events.len() < buffer.limit {
            buffer.events.push(event);
        } else {
            buffer.overflow = buffer.overflow.saturating_add(1);
        }
    }
}

impl Buffer {
    fn seal(&mut self) {
        if self.sealed {
            return;
        }
        self.sealed = true;
        let buffer = self;
        let result = (|| -> io::Result<()> {
            writeln!(
                buffer.file,
                "{{\"schema\":1,\"clock\":\"monotonic_us\",\"present\":null}}"
            )?;
            for event in &buffer.events {
                let outcome = event.outcome.map_or("null".into(), |s| format!("\"{s}\""));
                let value = event.value.map_or("null".into(), |n| n.to_string());
                writeln!(
                    buffer.file,
                    "{{\"request\":{},\"lane\":{},\"generation\":{},\"revision\":{},\"elapsed_us\":{},\"stage\":\"{}\",\"outcome\":{},\"value\":{}}}",
                    event.request,
                    event.lane,
                    event.generation,
                    event.revision,
                    event.elapsed_us,
                    event.stage,
                    outcome,
                    value
                )?;
            }
            writeln!(
                buffer.file,
                "{{\"footer\":true,\"events\":{},\"overflow\":{}}}",
                buffer.events.len(),
                buffer.overflow
            )?;
            buffer.file.flush()
        })();
        if result.is_err() {
            eprintln!("RTVIEW_TRACE_WRITE_FAILED");
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.buffer
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .seal();
    }
}

#[derive(Clone, Default)]
pub struct TraceRecorder(Option<Arc<Recorder>>);

impl TraceRecorder {
    pub fn from_env() -> Self {
        let Some(path) = std::env::var_os("RTVIEW_TRACE_FILE") else {
            return Self::default();
        };
        match Self::open(Path::new(&path), MAX_EVENTS) {
            Ok(recorder) => recorder,
            Err(_) => {
                eprintln!("RTVIEW_TRACE_UNAVAILABLE");
                Self::default()
            }
        }
    }

    pub fn open(path: &Path, limit: usize) -> io::Result<Self> {
        let file = OpenOptions::new().write(true).create_new(true).open(path)?;
        Ok(Self(Some(Arc::new(Recorder {
            start: Instant::now(),
            next_id: AtomicU64::new(1),
            buffer: Mutex::new(Buffer {
                file,
                events: Vec::new(),
                limit,
                overflow: 0,
                sealed: false,
            }),
        }))))
    }

    /// 正常退出：先停止请求/等待 worker，再封存；后续事件不进入此测量。
    /// 不依赖 Desktop/GPUI 所有引用析构，重复调用或随后 Drop 不追加 footer。
    pub fn seal(&self) {
        if let Some(recorder) = &self.0 {
            recorder
                .buffer
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .seal();
        }
    }

    pub fn request(
        &self,
        lane: usize,
        generation: u64,
        revision: u64,
        cancel: Arc<AtomicBool>,
    ) -> RequestTrace {
        let Some(recorder) = &self.0 else {
            return RequestTrace::default();
        };
        let trace = RequestTrace(Some(Arc::new(Span {
            recorder: recorder.clone(),
            id: recorder.next_id.fetch_add(1, Ordering::Relaxed),
            lane,
            generation,
            revision,
            cancel,
            terminal: AtomicBool::new(false),
            marked: AtomicU64::new(0),
        })));
        trace.mark(Stage::Request);
        trace
    }
}

struct Span {
    recorder: Arc<Recorder>,
    id: u64,
    lane: usize,
    generation: u64,
    revision: u64,
    cancel: Arc<AtomicBool>,
    terminal: AtomicBool,
    marked: AtomicU64,
}

impl Span {
    fn event(
        &self,
        stage: &'static str,
        outcome: Option<&'static str>,
        value: Option<usize>,
    ) -> Event {
        Event {
            request: self.id,
            lane: self.lane,
            generation: self.generation,
            revision: self.revision,
            elapsed_us: self.recorder.start.elapsed().as_micros(),
            stage,
            outcome,
            value,
        }
    }

    fn finish(&self, outcome: Outcome) {
        if !self.terminal.swap(true, Ordering::AcqRel) {
            self.recorder
                .record(self.event("terminal", Some(outcome.name()), None));
        }
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        self.finish(if self.cancel.load(Ordering::Acquire) {
            Outcome::Cancelled
        } else {
            Outcome::Abandoned
        });
    }
}

#[derive(Clone, Default)]
pub struct RequestTrace(Option<Arc<Span>>);

impl std::fmt::Debug for RequestTrace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("RequestTrace")
            .field(&self.0.is_some())
            .finish()
    }
}

impl RequestTrace {
    pub fn is_enabled(&self) -> bool {
        self.0.is_some()
    }

    pub fn mark(&self, stage: Stage) {
        self.value(stage, None);
    }

    pub fn mark_once(&self, stage: Stage) {
        self.try_mark_once(stage);
    }

    pub fn try_mark_once(&self, stage: Stage) -> bool {
        if let Some(span) = &self.0 {
            let bit = 1 << stage as u32;
            if span.marked.fetch_or(bit, Ordering::Relaxed) & bit == 0 {
                self.mark(stage);
                return true;
            }
        }
        false
    }

    pub fn value(&self, stage: Stage, value: Option<usize>) {
        if let Some(span) = &self.0 {
            span.recorder.record(span.event(stage.name(), None, value));
        }
    }

    pub fn finish(&self, outcome: Outcome) {
        if let Some(span) = &self.0 {
            span.finish(outcome);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn output() -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "rtview-trace-{}-{}.jsonl",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    #[test]
    fn explicit_seal_writes_once_while_references_remain() {
        let path = output();
        let recorder = TraceRecorder::open(&path, 20).unwrap();
        let trace = recorder.request(0, 0, 1, Arc::new(AtomicBool::new(false)));
        trace.finish(Outcome::Committed);
        recorder.seal();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"footer\":true,\"events\":2,\"overflow\":0"));
        recorder.seal();
        trace.mark(Stage::Paint);
        drop((trace, recorder));
        assert_eq!(text, std::fs::read_to_string(&path).unwrap());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn disabled_does_not_allocate_a_span() {
        let trace = TraceRecorder::default().request(1, 2, 3, Arc::new(AtomicBool::new(false)));
        assert!(trace.0.is_none());
        assert!(!trace.try_mark_once(Stage::Paint));
        trace.mark(Stage::Start);
        trace.finish(Outcome::Committed);
    }

    #[test]
    fn concurrent_first_paint_only_opens_one_callback_gate() {
        let path = output();
        let recorder = TraceRecorder::open(&path, 20).unwrap();
        let trace = recorder.request(0, 0, 1, Arc::new(AtomicBool::new(false)));
        let handles: Vec<_> = (0..16)
            .map(|_| {
                let trace = trace.clone();
                std::thread::spawn(move || trace.try_mark_once(Stage::Paint))
            })
            .collect();
        assert_eq!(
            handles
                .into_iter()
                .map(|h| h.join().unwrap() as usize)
                .sum::<usize>(),
            1
        );
        trace.finish(Outcome::Committed);
        drop((trace, recorder));
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.matches("\"stage\":\"paint\"").count(), 1);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn stages_are_monotonic_terminal_and_paint_are_once() {
        let path = output();
        let recorder = TraceRecorder::open(&path, 20).unwrap();
        let trace = recorder.request(1, 2, 3, Arc::new(AtomicBool::new(false)));
        trace.mark(Stage::Start);
        trace.mark(Stage::ComputeDone);
        trace.mark(Stage::Commit);
        trace.finish(Outcome::Committed);
        trace.finish(Outcome::Cancelled);
        trace.mark_once(Stage::Paint);
        trace.mark_once(Stage::Paint);
        let buffer = recorder.0.as_ref().unwrap().buffer.lock().unwrap();
        assert!(
            buffer
                .events
                .windows(2)
                .all(|w| w[0].elapsed_us <= w[1].elapsed_us)
        );
        assert_eq!(
            buffer
                .events
                .iter()
                .filter(|e| e.stage == "terminal")
                .count(),
            1
        );
        assert_eq!(
            buffer.events.iter().filter(|e| e.stage == "paint").count(),
            1
        );
        drop(buffer);
        drop(trace);
        drop(recorder);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"outcome\":\"committed\""));
        assert!(text.contains("\"footer\":true"));
        assert!(!text.contains("patient"));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn overflow_is_explicit_and_output_never_overwrites() {
        let path = output();
        let recorder = TraceRecorder::open(&path, 1).unwrap();
        assert!(TraceRecorder::open(&path, 1).is_err());
        let trace = recorder.request(0, 0, 0, Arc::new(AtomicBool::new(false)));
        trace.mark(Stage::Start);
        drop(trace);
        drop(recorder);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"events\":1,\"overflow\":2"));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn uncommitted_request_has_cancelled_or_abandoned_terminal() {
        for cancelled in [true, false] {
            let path = output();
            let recorder = TraceRecorder::open(&path, 20).unwrap();
            drop(recorder.request(0, 0, 0, Arc::new(AtomicBool::new(cancelled))));
            drop(recorder);
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(text.contains(if cancelled {
                "\"outcome\":\"cancelled\""
            } else {
                "\"outcome\":\"abandoned\""
            }));
            std::fs::remove_file(path).unwrap();
        }
    }
}
