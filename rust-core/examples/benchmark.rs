//! 确定性合成研究微基准，无患者文件/异步运行时。
//! cargo run --release -p rtview-core --example benchmark -- 20000
//! 可选：20000 --samples <仓库外新文件.jsonl>；逐样本不含预热和文件写出。
use rtview_core::{Orientation, SliceRequest, StudySession, compute_dvh, compute_slice};
use std::{
    ffi::OsString,
    fs::{File, OpenOptions},
    hint::black_box,
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::Instant,
};

const WARMUP: usize = 100;
const MAX_SAMPLES: usize = 100_000;

struct Config {
    iterations: usize,
    samples: Option<PathBuf>,
}

impl Config {
    fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Self, ()> {
        let mut args = args.into_iter();
        let mut iterations = None;
        let mut samples = None;
        while let Some(arg) = args.next() {
            if arg == "--samples" {
                if samples.is_some() {
                    return Err(());
                }
                samples = Some(PathBuf::from(args.next().ok_or(())?));
            } else {
                if iterations.is_some() {
                    return Err(());
                }
                iterations = Some(arg.to_str().ok_or(())?.parse::<usize>().map_err(|_| ())?);
            }
        }
        let iterations = iterations.unwrap_or(20_000);
        if iterations == 0 || (samples.is_some() && iterations > MAX_SAMPLES) {
            return Err(());
        }
        Ok(Self {
            iterations,
            samples,
        })
    }
}

struct Samples {
    file: BufWriter<File>,
    count: usize,
    expected: usize,
}

impl Samples {
    fn open(path: &Path, iterations: usize) -> io::Result<Self> {
        let mut file = BufWriter::new(OpenOptions::new().write(true).create_new(true).open(path)?);
        writeln!(
            file,
            "{{\"schema\":1,\"kind\":\"cpu_benchmark\",\"fixture\":\"synthetic-coordinate-gradient\",\"warmup\":{WARMUP},\"iterations\":{iterations},\"clock\":\"monotonic_ns\",\"sample_scope\":\"compute_call_including_checksum\",\"scenarios\":[\"slice\",\"slice_isodose\",\"dvh\"]}}"
        )?;
        Ok(Self {
            file,
            count: 0,
            expected: iterations * 3,
        })
    }

    fn record(&mut self, scenario: &str, elapsed: &[u128]) -> io::Result<()> {
        for (sample, elapsed_ns) in elapsed.iter().enumerate() {
            writeln!(
                self.file,
                "{{\"scenario\":\"{scenario}\",\"sample\":{sample},\"elapsed_ns\":{elapsed_ns}}}"
            )?;
            self.count += 1;
        }
        Ok(())
    }

    fn finish(&mut self) -> io::Result<()> {
        if self.count != self.expected {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        writeln!(self.file, "{{\"footer\":true,\"samples\":{}}}", self.count)?;
        self.file.flush()
    }
}

fn measure(
    label: &str,
    iterations: usize,
    output: &mut Option<Samples>,
    mut work: impl FnMut() -> u64,
) -> io::Result<()> {
    let mut samples = output.as_ref().map(|_| Vec::with_capacity(iterations));
    for _ in 0..WARMUP {
        black_box(work());
    }
    let start = Instant::now();
    let mut checksum = 0u64;
    if let Some(samples) = &mut samples {
        for _ in 0..iterations {
            let sample_start = Instant::now();
            let value = black_box(work());
            let elapsed = sample_start.elapsed().as_nanos();
            checksum = checksum.wrapping_add(value);
            samples.push(elapsed);
        }
    } else {
        for _ in 0..iterations {
            checksum = checksum.wrapping_add(black_box(work()));
        }
    }
    let elapsed = start.elapsed();
    println!(
        "{label}: iterations={iterations} total_ms={:.3} us_per_op={:.3} checksum={checksum}",
        elapsed.as_secs_f64() * 1000.0,
        elapsed.as_secs_f64() * 1_000_000.0 / iterations as f64
    );
    if let (Some(output), Some(samples)) = (output, samples) {
        output.record(label, &samples)?;
    }
    Ok(())
}

fn run(config: Config) -> io::Result<()> {
    // 先独占创建；碰撞时不预热、不计算，也不覆盖。
    let mut output = config
        .samples
        .as_ref()
        .map(|path| Samples::open(path, config.iterations))
        .transpose()?;
    let iterations = config.iterations;
    let data = StudySession::demo().snapshot();
    let cancel = AtomicBool::new(false);
    let ids = data
        .rois
        .iter()
        .map(|roi| data.roi_id(roi))
        .collect::<Vec<_>>();
    println!(
        "fixture=synthetic-coordinate-gradient CT={}x{}x{} warmup={WARMUP}",
        data.width, data.height, data.slice_count
    );
    let plain = SliceRequest {
        orientation: Orientation::Axial,
        slice_index: 2,
        window_center: 350.0,
        window_width: 700.0,
        visible_rois: vec![],
        dose_percentages: vec![],
    };
    measure("slice", iterations, &mut output, || {
        let result = black_box(compute_slice(black_box(&data), &plain, &cancel).unwrap());
        result.gray.iter().map(|&v| v as u64).sum()
    })?;
    let overlay = SliceRequest {
        visible_rois: ids.clone(),
        dose_percentages: vec![50.0, 70.0, 80.0, 90.0, 95.0, 100.0],
        ..plain
    };
    measure("slice_isodose", iterations, &mut output, || {
        let result = black_box(compute_slice(black_box(&data), &overlay, &cancel).unwrap());
        result.gray.iter().map(|&v| v as u64).sum::<u64>()
            + result
                .dose_contours
                .iter()
                .flat_map(|c| &c.points)
                .flatten()
                .map(|v| v.to_bits() as u64)
                .sum::<u64>()
    })?;
    measure("dvh", iterations, &mut output, || {
        let mut checksum = 0u64;
        compute_dvh(black_box(&data), &ids, 0.1, &cancel, |curve| {
            for p in black_box(curve.points) {
                checksum =
                    checksum.wrapping_add(p.dose.to_bits() as u64 + p.volume.to_bits() as u64);
            }
        })
        .unwrap();
        checksum
    })?;
    if let Some(output) = &mut output {
        output.finish()?;
    }
    Ok(())
}

fn main() {
    let config = match Config::parse(std::env::args_os().skip(1)) {
        Ok(config) => config,
        Err(()) => {
            eprintln!("BENCHMARK_ARGUMENT_INVALID");
            std::process::exit(2);
        }
    };
    if run(config).is_err() {
        eprintln!("BENCHMARK_OUTPUT_UNAVAILABLE");
        std::process::exit(2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::atomic::{AtomicU64, Ordering},
        time::{SystemTime, UNIX_EPOCH},
    };

    static NEXT_FILE: AtomicU64 = AtomicU64::new(0);

    fn config(args: &[&str]) -> Result<Config, ()> {
        Config::parse(args.iter().map(OsString::from))
    }

    fn path() -> PathBuf {
        std::env::temp_dir().join(format!(
            "rtview-benchmark-{}-{}-{}.jsonl",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT_FILE.fetch_add(1, Ordering::Relaxed)
        ))
    }

    #[test]
    fn preserves_default_and_accepts_optional_samples() {
        assert_eq!(config(&[]).unwrap().iterations, 20_000);
        assert!(config(&["7"]).unwrap().samples.is_none());
        let parsed = config(&["--samples", "output.jsonl", "7"]).unwrap();
        assert_eq!(parsed.iterations, 7);
        assert_eq!(parsed.samples.unwrap(), PathBuf::from("output.jsonl"));
    }

    #[test]
    fn invalid_arguments_fail_before_creating_output() {
        for args in [
            vec!["0"],
            vec!["private-text"],
            vec!["7", "8"],
            vec!["--samples"],
            vec!["1", "--samples", "x", "--samples", "y"],
            vec!["100001", "--samples", "x"],
        ] {
            assert!(config(&args).is_err());
        }
    }

    #[test]
    fn output_is_exclusive_and_warmup_not_in_samples() {
        let path = path();
        let mut output = Some(Samples::open(&path, 2).unwrap());
        assert!(Samples::open(&path, 2).is_err());
        let mut calls = 0;
        for scenario in ["slice", "slice_isodose", "dvh"] {
            measure(scenario, 2, &mut output, || {
                calls += 1;
                7
            })
            .unwrap();
        }
        assert_eq!(calls, (WARMUP + 2) * 3);
        output.as_mut().unwrap().finish().unwrap();
        drop(output);
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().count(), 8);
        assert!(text.contains("\"footer\":true,\"samples\":6"));
        assert_eq!(text.matches("\"elapsed_ns\"").count(), 6);
        assert_eq!(text.matches("\"sample\":0").count(), 3);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn incomplete_run_cannot_write_success_footer() {
        let path = path();
        let mut output = Samples::open(&path, 2).unwrap();
        output.record("slice", &[1, 2]).unwrap();
        assert!(output.finish().is_err());
        drop(output);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("footer"));
        std::fs::remove_file(path).unwrap();
    }
}
