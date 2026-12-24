//! Log files in `%LOCALAPPDATA%\Zshot\logs` and the T0..T7 timing marks written to `perf.log`.

use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::config;
use crate::error::Result;

/// `%LOCALAPPDATA%\Zshot\logs`.
pub fn log_dir() -> Result<PathBuf> {
    Ok(config::data_dir()?.join("logs"))
}

/// Appends `t=<epoch seconds> <msg>` to `logs\<file>`. Logging never fails the caller.
fn append(file: &str, msg: &str) {
    let write = || -> Result<()> {
        let dir = log_dir()?;
        fs::create_dir_all(&dir)?;
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join(file))?;
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        file.write_all(format!("t={secs} {msg}\n").as_bytes())?;
        Ok(())
    };
    let _ = write();
}

/// Appends one line to `app.log`.
pub fn log(msg: impl AsRef<str>) {
    append("app.log", msg.as_ref());
}

/// Named timestamps relative to the start of one operation.
#[derive(Debug)]
pub struct PerfSession {
    start: Instant,
    marks: Vec<(&'static str, u128)>,
}

impl PerfSession {
    /// Starts the clock and records `name` at 0 ms.
    pub fn start(name: &'static str) -> Self {
        Self {
            start: Instant::now(),
            marks: vec![(name, 0)],
        }
    }

    pub fn mark(&mut self, name: &'static str) {
        self.marks.push((name, self.start.elapsed().as_millis()));
    }

    /// Appends the marks to `perf.log`, for example `t=1788888888 T2=0ms T3=1ms T7=9ms`.
    pub fn write_log(&self) {
        append("perf.log", &self.line());
    }

    fn line(&self) -> String {
        let mut line = String::new();
        for (name, ms) in &self.marks {
            let _ = write!(line, "{name}={ms}ms ");
        }
        line.truncate(line.trim_end().len());
        line
    }
}

/// Nearest-rank percentiles of a set of samples.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Percentiles {
    pub n: usize,
    pub p50: u64,
    pub p95: u64,
    pub p99: u64,
}

impl Percentiles {
    pub fn of(samples: &[u64]) -> Self {
        if samples.is_empty() {
            return Self::default();
        }
        let mut sorted = samples.to_vec();
        sorted.sort_unstable();
        let n = sorted.len();
        let rank = |percent: usize| sorted[(percent * n).div_ceil(100).max(1) - 1];
        Self {
            n,
            p50: rank(50),
            p95: rank(95),
            p99: rank(99),
        }
    }
}

/// Writes `logs\perf-summary.json` and returns its path.
pub fn write_summary(mode: &str, samples: &[u64]) -> Result<PathBuf> {
    let path = log_dir()?.join("perf-summary.json");
    config::write_atomic(&path, summary_json(mode, samples).as_bytes())?;
    Ok(path)
}

fn summary_json(mode: &str, samples: &[u64]) -> String {
    let p = Percentiles::of(samples);
    format!(
        "{:#}\n",
        serde_json::json!({
            "mode": mode,
            "n": p.n,
            "t2_t7_ms": { "p50": p.p50, "p95": p.p95, "p99": p.p99 },
        })
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_line_lists_marks_in_order() {
        let session = PerfSession {
            start: Instant::now(),
            marks: vec![("T2", 0), ("T3", 3), ("T7", 7)],
        };
        assert_eq!(session.line(), "T2=0ms T3=3ms T7=7ms");
    }

    #[test]
    fn percentiles_use_the_nearest_rank() {
        assert_eq!(Percentiles::of(&[]), Percentiles::default());
        let samples: Vec<u64> = (1..=20).rev().collect();
        let expected = Percentiles {
            n: 20,
            p50: 10,
            p95: 19,
            p99: 20,
        };
        assert_eq!(Percentiles::of(&samples), expected);
        let one = Percentiles {
            n: 1,
            p50: 7,
            p95: 7,
            p99: 7,
        };
        assert_eq!(Percentiles::of(&[7]), one);
    }

    #[test]
    fn summary_is_valid_json() {
        let json = summary_json("warm", &[30, 10, 50, 20, 40]);
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["mode"], "warm");
        assert_eq!(value["n"], 5);
        assert_eq!(value["t2_t7_ms"]["p50"], 30);
    }
}
