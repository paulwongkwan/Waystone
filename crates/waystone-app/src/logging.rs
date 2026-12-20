use anyhow::{Context, Result};
use chrono::{Local, NaiveDate};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tracing_subscriber::fmt::MakeWriter;

/// Returns the daily log filename for `date`, e.g. `2026_12_10.log`.
pub fn log_file_name(date: NaiveDate) -> String {
    format!("{}.log", date.format("%Y_%m_%d"))
}

/// Strictly parses a `YYYY_MM_DD.log` filename, returning `None` for any other file.
pub fn parse_log_file_date(file_name: &str) -> Option<NaiveDate> {
    if file_name.len() != 14 || !file_name.ends_with(".log") {
        return None;
    }
    let stem = &file_name[..10];
    let date = NaiveDate::parse_from_str(stem, "%Y_%m_%d").ok()?;
    if date.format("%Y_%m_%d").to_string() == stem {
        Some(date)
    } else {
        None
    }
}

/// Returns `<data_dir>/logs`.
pub fn logs_dir() -> PathBuf {
    waystone_core::waystone_data_dir().join("logs")
}

/// Returns `<data_dir>/logs/crash.log`.
pub fn crash_log_path() -> PathBuf {
    logs_dir().join("crash.log")
}

const MAX_DAILY_LOG_BYTES: u64 = 10 * 1024 * 1024;
const MAX_CRASH_LOG_BYTES: u64 = 2 * 1024 * 1024;

pub fn append_crash_log(entry: &str) {
    let path = crash_log_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(meta) = fs::metadata(&path) {
        if meta.len() >= MAX_CRASH_LOG_BYTES {
            let rotated = path.with_extension("log.prev");
            let _ = fs::remove_file(&rotated);
            let _ = fs::rename(&path, &rotated);
        }
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(file, "{entry}");
        let _ = file.flush();
    }
}

fn read_tail_lines(path: &Path, max_lines: usize) -> String {
    let Ok(raw) = fs::read_to_string(path) else {
        return String::new();
    };
    let lines: Vec<&str> = raw.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join("\n")
}

pub fn read_recent_app_logs(max_lines: usize) -> String {
    let today_path = logs_dir().join(log_file_name(Local::now().date_naive()));
    read_tail_lines(&today_path, max_lines)
}

pub fn read_recent_crash_logs(max_lines: usize) -> String {
    read_tail_lines(&crash_log_path(), max_lines)
}

pub fn clear_crash_log() -> Result<()> {
    let path = crash_log_path();
    if path.exists() {
        fs::remove_file(&path)?;
    }
    Ok(())
}

struct DailyLogState {
    dir: PathBuf,
    current_date: NaiveDate,
    file: Option<File>,
}

impl DailyLogState {
    fn open_for_date(dir: &Path, date: NaiveDate) -> Result<File> {
        let path = dir.join(log_file_name(date));
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .with_context(|| format!("Failed to open daily log {}", path.display()))
    }

    fn rotate_to(&mut self, date: NaiveDate) {
        if self.current_date == date && self.file.is_some() {
            let path = self.dir.join(log_file_name(date));
            if let Ok(meta) = fs::metadata(&path) {
                if meta.len() >= MAX_DAILY_LOG_BYTES {
                    self.file = None;
                    let overflow = self.dir.join(format!("{}.prev", log_file_name(date)));
                    let _ = fs::remove_file(&overflow);
                    let _ = fs::rename(&path, &overflow);
                    self.file = Self::open_for_date(&self.dir, date).ok();
                }
            }
            return;
        }
        // Drop the previous handle first so Windows permits removing yesterday's file.
        self.file = None;
        cleanup_stale_logs(&self.dir, date);
        self.current_date = date;
        self.file = Self::open_for_date(&self.dir, date).ok();
    }
}

/// Deletes every `YYYY_MM_DD.log` file in `dir` whose date differs from `keep_date`.
pub fn cleanup_stale_logs(dir: &Path, keep_date: NaiveDate) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if let Some(file_date) = parse_log_file_date(name) {
            if file_date != keep_date {
                let _ = fs::remove_file(&path);
            }
        }
    }
}

#[derive(Clone)]
pub struct DailyLogWriter {
    state: Arc<Mutex<DailyLogState>>,
}

impl DailyLogWriter {
    pub fn new(dir: PathBuf) -> Result<Self> {
        Self::new_for_date(dir, Local::now().date_naive())
    }

    pub fn new_for_date(dir: PathBuf, date: NaiveDate) -> Result<Self> {
        fs::create_dir_all(&dir)
            .with_context(|| format!("Failed to create logs directory {}", dir.display()))?;
        cleanup_stale_logs(&dir, date);
        let file = DailyLogState::open_for_date(&dir, date)?;
        Ok(Self {
            state: Arc::new(Mutex::new(DailyLogState {
                dir,
                current_date: date,
                file: Some(file),
            })),
        })
    }

    pub fn rotate_if_needed(&self) {
        self.rotate_to(Local::now().date_naive());
    }

    pub fn rotate_to(&self, date: NaiveDate) {
        if let Ok(mut guard) = self.state.lock() {
            guard.rotate_to(date);
        }
    }

    pub fn current_log_path(&self) -> PathBuf {
        match self.state.lock() {
            Ok(guard) => guard.dir.join(log_file_name(guard.current_date)),
            Err(_) => logs_dir().join(log_file_name(Local::now().date_naive())),
        }
    }

    #[cfg(test)]
    pub fn write_line_for_date(&self, date: NaiveDate, bytes: &[u8]) -> io::Result<()> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.rotate_to(date);
        if let Some(ref mut file) = guard.file {
            file.write_all(bytes)?;
            file.flush()?;
        }
        Ok(())
    }
}

pub struct DailyLogHandle {
    state: Arc<Mutex<DailyLogState>>,
}

impl Write for DailyLogHandle {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let today = Local::now().date_naive();
        if let Ok(mut guard) = self.state.lock() {
            guard.rotate_to(today);
            if let Some(ref mut file) = guard.file {
                let _ = file.write_all(buf);
                let _ = file.flush();
            }
        }
        let _ = io::stderr().write_all(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if let Ok(mut guard) = self.state.lock() {
            if let Some(ref mut file) = guard.file {
                let _ = file.flush();
            }
        }
        let _ = io::stderr().flush();
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for DailyLogWriter {
    type Writer = DailyLogHandle;

    fn make_writer(&'a self) -> Self::Writer {
        DailyLogHandle {
            state: Arc::clone(&self.state),
        }
    }
}

pub fn init_logging(logs_dir: PathBuf) -> Option<DailyLogWriter> {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        tracing_subscriber::EnvFilter::new(
            "info,waystone_app=debug,waystone_core=debug,waystone_mcp=debug,waystone_server=debug,waystone_skills=debug,waystone_agents=debug,waystone_desktop=debug",
        )
    });

    match DailyLogWriter::new(logs_dir) {
        Ok(writer) => {
            let _ = tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_ansi(false)
                .with_target(true)
                .with_writer(writer.clone())
                .try_init();
            Some(writer)
        }
        Err(_) => {
            let _ = tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_writer(io::stderr)
                .try_init();
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_and_parses_daily_log_names_strictly() {
        let d = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        assert_eq!(log_file_name(d), "2026_12_10.log");
        assert_eq!(parse_log_file_date("2026_12_10.log"), Some(d));
        assert_eq!(parse_log_file_date("crash.log"), None);
        assert_eq!(parse_log_file_date("2026-12-10.log"), None);
        assert_eq!(parse_log_file_date("2026_1_1.log"), None);
        assert_eq!(parse_log_file_date("notes.txt"), None);
        assert_eq!(parse_log_file_date("2026_12_10.txt"), None);
    }

    #[test]
    fn startup_deletes_older_day_logs_and_keeps_unrelated_files() {
        let dir = tempfile::tempdir().unwrap();
        let old1 = dir.path().join("2026_12_09.log");
        let old2 = dir.path().join("2026_12_08.log");
        let keep = dir.path().join("keep.txt");
        fs::write(&old1, "yesterday").unwrap();
        fs::write(&old2, "two days ago").unwrap();
        fs::write(&keep, "do not touch").unwrap();

        let today = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        let writer = DailyLogWriter::new_for_date(dir.path().to_path_buf(), today).unwrap();

        assert!(!old1.exists());
        assert!(!old2.exists());
        assert!(keep.exists());
        assert!(dir.path().join("2026_12_10.log").exists());
        assert_eq!(writer.current_log_path(), dir.path().join("2026_12_10.log"));
    }

    #[test]
    fn rollover_to_next_day_closes_and_deletes_previous_day_log() {
        let dir = tempfile::tempdir().unwrap();
        let day1 = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        let day2 = NaiveDate::from_ymd_opt(2026, 12, 11).unwrap();

        let writer = DailyLogWriter::new_for_date(dir.path().to_path_buf(), day1).unwrap();
        writer.write_line_for_date(day1, b"day1 line\n").unwrap();
        assert!(dir.path().join("2026_12_10.log").exists());

        writer.write_line_for_date(day2, b"day2 line\n").unwrap();
        assert!(!dir.path().join("2026_12_10.log").exists());
        let day2_path = dir.path().join("2026_12_11.log");
        assert!(day2_path.exists());
        assert_eq!(fs::read_to_string(&day2_path).unwrap(), "day2 line\n");
    }
}
