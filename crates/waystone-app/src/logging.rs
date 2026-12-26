use anyhow::{Context, Result};
use chrono::{Local, NaiveDate};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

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

/// Returns `<data_dir>/logs/error.log`.
pub fn error_log_path() -> PathBuf {
    logs_dir().join("error.log")
}

const MAX_DAILY_LOG_BYTES: u64 = 10 * 1024 * 1024;
const MAX_CRASH_LOG_BYTES: u64 = 2 * 1024 * 1024;
const MAX_ERROR_LOG_BYTES: u64 = 5 * 1024 * 1024;
const ROTATION_RETRY_BACKOFF: Duration = Duration::from_secs(30);

static ERROR_LOG_ENABLED: AtomicBool = AtomicBool::new(false);
static ERROR_LOG_LOCK: Mutex<()> = Mutex::new(());

/// Returns whether the opt-in dedicated error log (`logs/error.log`) is currently enabled.
pub fn is_error_log_enabled() -> bool {
    ERROR_LOG_ENABLED.load(Ordering::Relaxed)
}

/// Enables or disables the dedicated error log (`logs/error.log`) at runtime.
pub fn set_error_log_enabled(enabled: bool) {
    ERROR_LOG_ENABLED.store(enabled, Ordering::Relaxed);
}

/// Appends a single redacted error entry to `<data_dir>/logs/error.log` **only** when
/// `error_log_enabled` is toggled on in Settings.
pub fn append_error_log(source: &str, message: &str) {
    if !is_error_log_enabled() {
        return;
    }
    append_error_log_at(&error_log_path(), true, source, message);
}

fn append_error_log_at(path: &Path, enabled: bool, source: &str, message: &str) {
    if !enabled {
        return;
    }
    let trimmed = message.trim();
    if trimmed.is_empty() {
        return;
    }
    let _guard = ERROR_LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(meta) = fs::metadata(path) {
        if meta.len() >= MAX_ERROR_LOG_BYTES {
            let rotated = path.with_extension("log.prev");
            let _ = fs::remove_file(&rotated);
            let _ = fs::rename(path, &rotated);
        }
    }
    let ts = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let sanitized = redact_inline_secrets(trimmed).replace('\r', "");
    let src = if source.trim().is_empty() {
        "waystone"
    } else {
        source.trim()
    };
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "[{ts}] [{src}] {sanitized}");
        let _ = file.flush();
    }
}

pub fn read_recent_error_logs(max_lines: usize) -> String {
    read_tail_lines(&error_log_path(), max_lines)
}

pub fn clear_error_log() -> Result<()> {
    clear_error_log_at(&error_log_path())
}

fn clear_error_log_at(path: &Path) -> Result<()> {
    let _guard = ERROR_LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if path.exists() {
        fs::remove_file(path)?;
    }
    let prev = path.with_extension("log.prev");
    if prev.exists() {
        fs::remove_file(&prev)?;
    }
    Ok(())
}

#[derive(Default)]
struct ErrorFieldVisitor {
    message: Option<String>,
    fields: Vec<String>,
}

impl tracing::field::Visit for ErrorFieldVisitor {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.message = Some(format!("{value:?}"));
        } else {
            self.fields.push(format!("{}={value:?}", field.name()));
        }
    }

    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        if field.name() == "message" {
            self.message = Some(value.to_string());
        } else if !value.is_empty() {
            self.fields.push(format!("{}={value}", field.name()));
        }
    }

    fn record_i64(&mut self, field: &tracing::field::Field, value: i64) {
        self.fields.push(format!("{}={value}", field.name()));
    }

    fn record_u64(&mut self, field: &tracing::field::Field, value: u64) {
        self.fields.push(format!("{}={value}", field.name()));
    }

    fn record_bool(&mut self, field: &tracing::field::Field, value: bool) {
        self.fields.push(format!("{}={value}", field.name()));
    }
}

/// Tracing layer that mirrors all `ERROR`-level events across the workspace to
/// `logs/error.log` when the user has enabled the Error Log toggle in Settings.
struct ErrorLogLayer {
    path_override: Option<PathBuf>,
}

impl ErrorLogLayer {
    fn new() -> Self {
        Self {
            path_override: None,
        }
    }
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for ErrorLogLayer {
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        if *event.metadata().level() != tracing::Level::ERROR || !is_error_log_enabled() {
            return;
        }
        let mut visitor = ErrorFieldVisitor::default();
        event.record(&mut visitor);
        let mut line = visitor.message.unwrap_or_default();
        if !visitor.fields.is_empty() {
            if !line.is_empty() {
                line.push_str(" | ");
            }
            line.push_str(&visitor.fields.join(" "));
        }
        let target = event.metadata().target();
        if let Some(ref p) = self.path_override {
            append_error_log_at(p, true, target, &line);
        } else {
            append_error_log(target, &line);
        }
    }
}

fn is_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'+' | b'/' | b'=')
}

fn is_token_boundary_before(bytes: &[u8], idx: usize) -> bool {
    if idx == 0 {
        return true;
    }
    let prev = bytes[idx - 1];
    !(prev.is_ascii_alphanumeric() || prev == b'_')
}

fn is_url_scheme_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')
}

fn is_authority_terminator(b: u8) -> bool {
    b.is_ascii_whitespace()
        || matches!(
            b,
            b'/' | b'?' | b'#' | b'"' | b'\'' | b'`' | b'<' | b'>' | b')' | b']' | b'}' | b',' | b';'
        )
}

fn redact_url_credentials(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if i + 3 <= bytes.len() && &bytes[i..i + 3] == b"://" {
            // Confirm a valid scheme precedes "://"
            let has_scheme = i > 0 && is_url_scheme_char(bytes[i - 1]);
            if has_scheme {
                let auth_start = i + 3;
                let mut auth_end = auth_start;
                let mut at_pos = None;
                while auth_end < bytes.len() && !is_authority_terminator(bytes[auth_end]) {
                    if bytes[auth_end] == b'@' {
                        at_pos = Some(auth_end);
                    }
                    auth_end += 1;
                }
                if let Some(at) = at_pos {
                    if at > auth_start {
                        out.push_str("://[REDACTED]@");
                        i = at + 1;
                        continue;
                    }
                }
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Redacts obvious inline secrets (Bearer headers, URL credentials, common API/OAuth/JWT tokens).
pub fn redact_inline_secrets(input: &str) -> String {
    let stage1 = redact_url_credentials(input);
    let bytes = stage1.as_bytes();
    let mut out = String::with_capacity(stage1.len());
    let mut i = 0usize;

    while i < bytes.len() {
        // 1. Case-insensitive "Bearer <token>"
        if i + 7 <= bytes.len()
            && is_token_boundary_before(bytes, i)
            && bytes[i..i + 7].eq_ignore_ascii_case(b"bearer ")
        {
            let tok_start = i + 7;
            let mut tok_end = tok_start;
            while tok_end < bytes.len()
                && !bytes[tok_end].is_ascii_whitespace()
                && !matches!(
                    bytes[tok_end],
                    b'"' | b'\'' | b',' | b';' | b')' | b']' | b'}' | b'<' | b'>'
                )
            {
                tok_end += 1;
            }
            if tok_end > tok_start {
                out.push_str(&stage1[i..tok_start]);
                out.push_str("[REDACTED]");
                i = tok_end;
                continue;
            }
        }

        // 2. Known raw token prefixes
        if is_token_boundary_before(bytes, i) {
            let rest = &stage1[i..];
            let matched_prefix: Option<(&str, usize)> = if rest.starts_with("github_pat_") {
                Some(("github_pat_", 6))
            } else if rest.starts_with("ghp_")
                || rest.starts_with("gho_")
                || rest.starts_with("ghu_")
                || rest.starts_with("ghs_")
                || rest.starts_with("ghr_")
            {
                Some((&rest[..4], 6))
            } else if rest.starts_with("xoxb-")
                || rest.starts_with("xoxp-")
                || rest.starts_with("xoxa-")
                || rest.starts_with("xoxs-")
            {
                Some((&rest[..5], 6))
            } else if rest.starts_with("ya29.") {
                Some(("ya29.", 6))
            } else if rest.starts_with("sk-") {
                Some(("sk-", 6))
            } else {
                None
            };

            if let Some((prefix, min_suffix)) = matched_prefix {
                let mut end = i + prefix.len();
                while end < bytes.len() && is_token_char(bytes[end]) {
                    end += 1;
                }
                if end - (i + prefix.len()) >= min_suffix {
                    out.push_str("[REDACTED]");
                    i = end;
                    continue;
                }
            }

            // 3. JWT tokens: eyJ<b64>.<b64>.<b64>
            if rest.starts_with("eyJ") {
                let mut end = i + 3;
                let mut dots = 0usize;
                while end < bytes.len()
                    && (bytes[end].is_ascii_alphanumeric()
                        || matches!(bytes[end], b'_' | b'-' | b'.'))
                {
                    if bytes[end] == b'.' {
                        dots += 1;
                    }
                    end += 1;
                }
                if dots >= 2 && (end - i) >= 16 {
                    out.push_str("[REDACTED]");
                    i = end;
                    continue;
                }
            }
        }

        let ch = stage1[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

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
    let sanitized = redact_inline_secrets(entry);
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(file, "{sanitized}");
        let _ = file.flush();
    }
}

fn read_tail_lines(path: &Path, max_lines: usize) -> String {
    if max_lines == 0 {
        return String::new();
    }
    let Ok(mut file) = File::open(path) else {
        return String::new();
    };
    let Ok(file_len) = file.seek(SeekFrom::End(0)) else {
        return String::new();
    };
    if file_len == 0 {
        return String::new();
    }
    let tail_window = ((max_lines as u64).saturating_mul(512)).clamp(64 * 1024, 512 * 1024);
    let truncated_head = file_len > tail_window;
    let start_pos = if truncated_head {
        file_len - tail_window
    } else {
        0
    };
    if file.seek(SeekFrom::Start(start_pos)).is_err() {
        return String::new();
    }
    let mut buf = Vec::with_capacity((file_len - start_pos) as usize);
    if file.read_to_end(&mut buf).is_err() {
        return String::new();
    }
    let slice = if truncated_head {
        match buf.iter().position(|&b| b == b'\n') {
            Some(pos) => &buf[pos + 1..],
            None => &buf[..],
        }
    } else {
        &buf[..]
    };
    let raw = String::from_utf8_lossy(slice);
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
    clear_crash_log_at(&crash_log_path())
}

fn clear_crash_log_at(path: &Path) -> Result<()> {
    if path.exists() {
        fs::remove_file(path)?;
    }
    let prev = path.with_extension("log.prev");
    if prev.exists() {
        fs::remove_file(&prev)?;
    }
    Ok(())
}

struct DailyLogState {
    dir: PathBuf,
    current_date: NaiveDate,
    file: Option<File>,
    bytes_written: u64,
    rotation_backoff_until: Option<Instant>,
}

impl DailyLogState {
    fn open_for_date(dir: &Path, date: NaiveDate) -> Result<(File, u64)> {
        let path = dir.join(log_file_name(date));
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .with_context(|| format!("Failed to open daily log {}", path.display()))?;
        let len = file.metadata().map(|m| m.len()).unwrap_or(0);
        Ok((file, len))
    }

    fn rotate_to(&mut self, date: NaiveDate) {
        if self.current_date == date && self.file.is_some() {
            if self.bytes_written >= MAX_DAILY_LOG_BYTES {
                if self
                    .rotation_backoff_until
                    .is_some_and(|until| Instant::now() < until)
                {
                    return;
                }
                let path = self.dir.join(log_file_name(date));
                self.file = None;
                let overflow = self.dir.join(format!("{}.prev", log_file_name(date)));
                let _ = fs::remove_file(&overflow);
                match fs::rename(&path, &overflow) {
                    Ok(()) => {
                        self.rotation_backoff_until = None;
                        if let Ok((f, len)) = Self::open_for_date(&self.dir, date) {
                            self.file = Some(f);
                            self.bytes_written = len;
                        }
                    }
                    Err(_) => {
                        // Windows sharing lock or AV scan may transiently block rename;
                        // back off before retrying so we don't thrash reopen every write.
                        self.rotation_backoff_until = Some(Instant::now() + ROTATION_RETRY_BACKOFF);
                        if let Ok((f, len)) = Self::open_for_date(&self.dir, date) {
                            self.file = Some(f);
                            self.bytes_written = len;
                        }
                    }
                }
            }
            return;
        }
        // Drop the previous handle first so Windows permits removing yesterday's file.
        self.file = None;
        self.rotation_backoff_until = None;
        cleanup_stale_logs(&self.dir, date);
        self.current_date = date;
        match Self::open_for_date(&self.dir, date) {
            Ok((f, len)) => {
                self.file = Some(f);
                self.bytes_written = len;
            }
            Err(_) => {
                self.file = None;
                self.bytes_written = 0;
            }
        }
    }

    fn write_bytes(&mut self, date: NaiveDate, bytes: &[u8]) -> io::Result<()> {
        self.rotate_to(date);
        if let Some(ref mut file) = self.file {
            file.write_all(bytes)?;
            file.flush()?;
            self.bytes_written = self.bytes_written.saturating_add(bytes.len() as u64);
        }
        Ok(())
    }
}

fn parse_log_or_prev_date(file_name: &str) -> Option<NaiveDate> {
    parse_log_file_date(file_name)
        .or_else(|| file_name.strip_suffix(".prev").and_then(parse_log_file_date))
}

/// Deletes every `YYYY_MM_DD.log` and `YYYY_MM_DD.log.prev` file in `dir` whose date differs from `keep_date`.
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
        if let Some(file_date) = parse_log_or_prev_date(name) {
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
        let (file, bytes_written) = DailyLogState::open_for_date(&dir, date)?;
        Ok(Self {
            state: Arc::new(Mutex::new(DailyLogState {
                dir,
                current_date: date,
                file: Some(file),
                bytes_written,
                rotation_backoff_until: None,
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
        let text = String::from_utf8_lossy(bytes);
        let redacted = redact_inline_secrets(&text);
        guard.write_bytes(date, redacted.as_bytes())
    }
}

pub struct DailyLogHandle {
    state: Arc<Mutex<DailyLogState>>,
}

impl Write for DailyLogHandle {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let today = Local::now().date_naive();
        let text = String::from_utf8_lossy(buf);
        let redacted = redact_inline_secrets(&text);
        let out_bytes = redacted.as_bytes();
        if let Ok(mut guard) = self.state.lock() {
            let _ = guard.write_bytes(today, out_bytes);
        }
        let _ = io::stderr().write_all(out_bytes);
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
            let fmt_layer = tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_target(true)
                .with_writer(writer.clone());
            let _ = tracing_subscriber::registry()
                .with(filter)
                .with(fmt_layer)
                .with(ErrorLogLayer::new())
                .try_init();
            Some(writer)
        }
        Err(_) => {
            let fmt_layer = tracing_subscriber::fmt::layer().with_writer(io::stderr);
            let _ = tracing_subscriber::registry()
                .with(filter)
                .with(fmt_layer)
                .with(ErrorLogLayer::new())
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

    #[test]
    fn cleanup_stale_logs_also_prunes_prev_files() {
        let dir = tempfile::tempdir().unwrap();
        let old_prev = dir.path().join("2026_12_09.log.prev");
        let today_prev = dir.path().join("2026_12_10.log.prev");
        let crash_prev = dir.path().join("crash.log.prev");
        fs::write(&old_prev, "old overflow").unwrap();
        fs::write(&today_prev, "today overflow").unwrap();
        fs::write(&crash_prev, "crash overflow").unwrap();

        let today = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        cleanup_stale_logs(dir.path(), today);

        assert!(!old_prev.exists());
        assert!(today_prev.exists());
        assert!(crash_prev.exists());
    }

    #[test]
    fn read_tail_lines_survives_invalid_utf8_and_reads_tail() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mixed.log");
        let mut content = Vec::new();
        content.extend_from_slice(b"line1\n");
        content.extend_from_slice(b"bad \xff\xfe bytes\n");
        content.extend_from_slice(b"line3\nline4\n");
        fs::write(&path, content).unwrap();

        let tail = read_tail_lines(&path, 3);
        assert!(tail.contains("bad "));
        assert!(tail.contains("line3"));
        assert!(tail.contains("line4"));
        assert!(!tail.contains("line1"));
    }

    #[test]
    fn redact_inline_secrets_masks_tokens_and_url_credentials() {
        let raw = "Authorization: Bearer secret_jwt_val ghp_1234567890abcdef github_pat_1234567890abcdef sk-proj12345678 xoxb-123456-abcdef ya29.a0AfH6SMB123 eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjMifQ.signature123 https://alice:s3cr3t@example.com/repo";
        let redacted = redact_inline_secrets(raw);
        assert!(!redacted.contains("secret_jwt_val"));
        assert!(!redacted.contains("ghp_1234567890abcdef"));
        assert!(!redacted.contains("github_pat_1234567890abcdef"));
        assert!(!redacted.contains("sk-proj12345678"));
        assert!(!redacted.contains("xoxb-123456-abcdef"));
        assert!(!redacted.contains("ya29.a0AfH6SMB123"));
        assert!(!redacted.contains("eyJhbGciOiJIUzI1NiJ9"));
        assert!(!redacted.contains("alice:s3cr3t"));
        assert!(redacted.contains("https://[REDACTED]@example.com/repo"));
        assert!(redacted.contains("Bearer [REDACTED]"));
    }

    #[test]
    fn daily_log_writer_redacts_secrets_and_tracks_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let day = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        let writer = DailyLogWriter::new_for_date(dir.path().to_path_buf(), day).unwrap();
        writer
            .write_line_for_date(day, b"token=ghp_supersecret12345\n")
            .unwrap();
        let written = fs::read_to_string(dir.path().join("2026_12_10.log")).unwrap();
        assert!(!written.contains("ghp_supersecret12345"));
        assert!(written.contains("[REDACTED]"));
        let guard = writer.state.lock().unwrap();
        assert_eq!(guard.bytes_written, written.len() as u64);
    }

    #[test]
    fn clear_crash_log_removes_both_active_and_prev_files() {
        let dir = tempfile::tempdir().unwrap();
        let crash = dir.path().join("crash.log");
        let prev = dir.path().join("crash.log.prev");
        fs::write(&crash, "panic 1\n").unwrap();
        fs::write(&prev, "panic 0\n").unwrap();
        clear_crash_log_at(&crash).unwrap();
        assert!(!crash.exists());
        assert!(!prev.exists());
    }

    #[test]
    fn error_log_only_writes_when_enabled_redacts_secrets_and_clears() {
        let dir = tempfile::tempdir().unwrap();
        let err_path = dir.path().join("error.log");

        // Disabled -> must not create or write the file
        append_error_log_at(&err_path, false, "gui", "boom ghp_secret123456");
        assert!(!err_path.exists());

        // Enabled -> writes timestamped, redacted line
        append_error_log_at(&err_path, true, "gui", "boom Bearer topsecret_tok");
        let content = fs::read_to_string(&err_path).unwrap();
        assert!(content.contains("[gui] boom Bearer [REDACTED]"));
        assert!(!content.contains("topsecret_tok"));

        // Clear removes both active and rotated .prev file
        let prev = err_path.with_extension("log.prev");
        fs::write(&prev, "older error\n").unwrap();
        clear_error_log_at(&err_path).unwrap();
        assert!(!err_path.exists());
        assert!(!prev.exists());
    }

    #[test]
    fn error_log_layer_respects_toggle_and_captures_only_error_level() {
        let dir = tempfile::tempdir().unwrap();
        let err_path = dir.path().join("error.log");
        let subscriber = tracing_subscriber::registry().with(ErrorLogLayer {
            path_override: Some(err_path.clone()),
        });

        tracing::subscriber::with_default(subscriber, || {
            set_error_log_enabled(false);
            tracing::error!(plugin = "demo", "should not be written while disabled");
            assert!(!err_path.exists());

            set_error_log_enabled(true);
            tracing::info!("info ignored");
            tracing::warn!("warn ignored");
            tracing::error!(plugin = "demo", "failed with ghp_secret987654");
            set_error_log_enabled(false);
        });

        let content = fs::read_to_string(&err_path).unwrap();
        assert!(!content.contains("info ignored"));
        assert!(!content.contains("warn ignored"));
        assert!(!content.contains("should not be written"));
        assert!(!content.contains("ghp_secret987654"));
        assert!(content.contains("failed with [REDACTED]"));
        assert!(content.contains("plugin=demo"));
    }
}
