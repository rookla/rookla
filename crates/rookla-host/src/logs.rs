//! Log lines of the host and its child processes, kept in memory for the
//! app's log view and appended to `logs/host.log`.

use std::collections::VecDeque;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::Serialize;

/// Lines kept in memory.
const KEEP: usize = 2000;
/// A log file larger than this is started anew; one old file is kept.
const MAX_FILE_BYTES: u64 = 10 * 1024 * 1024;

#[derive(Debug, Clone, Serialize)]
pub struct LogLine {
    /// Increasing number, for incremental fetching.
    pub seq: u64,
    /// Unix time in milliseconds.
    pub at_ms: i64,
    /// `host`, `postgres`, `server` or `livekit`.
    pub source: &'static str,
    pub text: String,
}

#[derive(Default)]
struct Inner {
    lines: VecDeque<LogLine>,
    next: u64,
    file: Option<LogFile>,
}

struct LogFile {
    path: PathBuf,
    /// `None` if it couldn't be opened again.
    file: Option<std::fs::File>,
    size: u64,
}

impl LogFile {
    fn open(path: PathBuf) -> Self {
        rotate_if_large(&path);
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .ok();
        let size = std::fs::metadata(&path).map_or(0, |m| m.len());
        Self { path, file, size }
    }

    fn write(&mut self, line: &str) {
        if self.size > MAX_FILE_BYTES {
            // Closed first: Windows may refuse to move an open file.
            self.file = None;
            *self = Self::open(std::mem::take(&mut self.path));
            // If it couldn't be moved, try again after as much again.
            self.size = self.size.min(MAX_FILE_BYTES / 2);
        }
        if let Some(file) = self.file.as_mut() {
            let _ = writeln!(file, "{line}");
        }
        self.size += line.len() as u64 + 1;
    }
}

/// Moves `x.log` to `x.old.log` (replacing that) if it is large.
pub(crate) fn rotate_if_large(path: &Path) {
    if std::fs::metadata(path).is_ok_and(|m| m.len() > MAX_FILE_BYTES) {
        let _ = std::fs::rename(path, path.with_extension("old.log"));
    }
}

/// Shared log buffer.
#[derive(Clone, Default)]
pub struct Logs {
    inner: Arc<Mutex<Inner>>,
}

impl Logs {
    /// A buffer that also appends to `<dir>/host.log`.
    pub fn with_file(dir: &Path) -> Self {
        let logs = Self::default();
        let _ = std::fs::create_dir_all(dir);
        logs.inner.lock().expect("logs lock").file = Some(LogFile::open(dir.join("host.log")));
        logs
    }

    pub fn push(&self, source: &'static str, text: impl Into<String>) {
        let text = text.into();
        let text = text.trim_end().to_owned();
        if text.is_empty() {
            return;
        }
        let at_ms = (time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64;
        let mut inner = self.inner.lock().expect("logs lock");
        if let Some(file) = inner.file.as_mut() {
            let stamp = time::OffsetDateTime::now_utc()
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap_or_default();
            file.write(&format!("{stamp} [{source}] {text}"));
        }
        let seq = inner.next;
        inner.next += 1;
        inner.lines.push_back(LogLine {
            seq,
            at_ms,
            source,
            text,
        });
        while inner.lines.len() > KEEP {
            inner.lines.pop_front();
        }
    }

    /// Lines with `seq >= from`.
    pub fn since(&self, from: u64) -> Vec<LogLine> {
        let inner = self.inner.lock().expect("logs lock");
        inner
            .lines
            .iter()
            .filter(|l| l.seq >= from)
            .cloned()
            .collect()
    }

    /// The last `n` lines of one source (for error messages).
    pub fn tail(&self, source: &str, n: usize) -> Vec<String> {
        let inner = self.inner.lock().expect("logs lock");
        let mut lines: Vec<String> = inner
            .lines
            .iter()
            .rev()
            .filter(|l| l.source == source)
            .take(n)
            .map(|l| l.text.clone())
            .collect();
        lines.reverse();
        lines
    }
}

/// Strips ANSI color codes (the server logs with colors when it thinks it
/// writes to a terminal).
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for c in chars.by_ref() {
                    if c.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_and_filters() {
        let logs = Logs::default();
        logs.push("host", "one");
        logs.push("server", "two\n");
        logs.push("host", "  ");
        assert_eq!(logs.since(0).len(), 2);
        assert_eq!(logs.since(1)[0].text, "two");
        assert_eq!(logs.tail("host", 5), vec!["one".to_owned()]);
        for i in 0..KEEP + 10 {
            logs.push("host", format!("{i}"));
        }
        assert_eq!(logs.since(0).len(), KEEP);
    }

    #[test]
    fn starts_a_new_file_while_running() {
        let dir = std::env::temp_dir().join(format!("rookla-host-logs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let logs = Logs::with_file(&dir);
        let line = "x".repeat(1024 * 1024);
        for _ in 0..12 {
            logs.push("host", line.clone());
        }
        let size = |name: &str| std::fs::metadata(dir.join(name)).unwrap().len();
        assert!(size("host.old.log") > MAX_FILE_BYTES);
        assert!(size("host.log") < 3 * 1024 * 1024);
        drop(logs);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn strips_colors() {
        assert_eq!(
            strip_ansi("\u{1b}[2mtime\u{1b}[0m \u{1b}[32m INFO\u{1b}[0m x"),
            "time  INFO x"
        );
    }
}
