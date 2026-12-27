//! Application logs: JSON lines on stdout and in size-rotated files, which the
//! `get_logs` MCP tool reads. Secrets are removed before anything is written.
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex},
};

use chrono::{DateTime, FixedOffset};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracing::Subscriber;
use tracing_subscriber::{fmt::MakeWriter, layer::SubscriberExt, EnvFilter};

/// Disk use is bounded by these two: 10 files of 5 MB.
pub const MAX_FILE_BYTES: u64 = 5_000_000;
pub const MAX_FILES: usize = 10;

const DEFAULT_ENTRIES: usize = 50;
const MAX_ENTRIES: usize = 200;
const MAX_RESPONSE_BYTES: usize = 200_000;
/// Longest text from outside the app (paths, arguments, provider errors) in one
/// log field.
const MAX_FIELD_CHARS: usize = 1000;

tokio::task_local! {
    /// The ID of the HTTP request being handled, as logged and sent to clients.
    pub(crate) static REQUEST_ID: String;
}

/// `recipes.log` in `dir`, with older files as `recipes.log.1` and up.
pub struct LogFile {
    dir: PathBuf,
    max_bytes: u64,
    max_files: usize,
    current: Mutex<Current>,
}

struct Current {
    file: File,
    size: u64,
    /// The last write failed, possibly halfway through a line.
    torn: bool,
}

impl LogFile {
    pub fn open(dir: &Path, max_bytes: u64, max_files: usize) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let file = Self::append_to(&dir.join("recipes.log"))?;
        let size = file.metadata()?.len();
        Ok(Self {
            dir: dir.to_owned(),
            max_bytes,
            max_files: max_files.max(1),
            current: Mutex::new(Current {
                file,
                size,
                torn: false,
            }),
        })
    }

    fn append_to(path: &Path) -> io::Result<File> {
        let mut options = OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options.open(path)
    }

    /// The file `age` rotations ago; 0 is the current one.
    fn path(&self, age: usize) -> PathBuf {
        match age {
            0 => self.dir.join("recipes.log"),
            age => self.dir.join(format!("recipes.log.{age}")),
        }
    }

    fn write_line(&self, line: &[u8]) -> io::Result<()> {
        let mut current = self.current.lock().unwrap_or_else(|e| e.into_inner());
        if current.size > 0 && current.size + line.len() as u64 > self.max_bytes {
            self.rotate(&mut current)?;
        }
        if current.torn {
            // End the unfinished line, so only that entry is lost.
            current.file.write_all(b"\n")?;
            current.torn = false;
        }
        current.size += line.len() as u64;
        let written = current.file.write_all(line);
        current.torn = written.is_err();
        written
    }

    /// Start a new file. The log keeps working within its size limit even if
    /// the files cannot be renamed or created.
    fn rotate(&self, current: &mut Current) -> io::Result<()> {
        if let Err(error) = self.shift_files() {
            eprintln!("could not rotate the log files, starting over: {error}");
            current.file.set_len(0)?;
            current.size = 0;
            return Ok(());
        }
        // If no new file can be opened, continue in the one just renamed.
        current.size = 0;
        match Self::append_to(&self.path(0)) {
            Ok(file) => current.file = file,
            Err(error) => eprintln!("could not create a log file: {error}"),
        }
        Ok(())
    }

    /// Make room for a new current file and drop the oldest.
    fn shift_files(&self) -> io::Result<()> {
        if self.max_files == 1 {
            return fs::remove_file(self.path(0));
        }
        for age in (0..self.max_files - 1).rev() {
            match fs::rename(self.path(age), self.path(age + 1)) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
        }
        Ok(())
    }

    /// Entries that match `query`, newest first.
    pub(crate) fn read(&self, query: &LogQuery) -> io::Result<LogPage> {
        // Open every file before a rotation can rename them.
        let files = {
            let _current = self.current.lock().unwrap_or_else(|e| e.into_inner());
            (0..self.max_files)
                .filter_map(|age| match File::open(self.path(age)) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                    file => Some(file),
                })
                .collect::<io::Result<Vec<_>>>()?
        };
        let limit = query.limit.unwrap_or(DEFAULT_ENTRIES).clamp(1, MAX_ENTRIES);
        let mut page = LogPage::default();
        let mut bytes = 0;
        for mut file in files {
            let mut text = Vec::new();
            file.read_to_end(&mut text)?;
            for line in text.rsplit(|byte| *byte == b'\n') {
                // A line that is still being written does not parse yet.
                let Ok(entry) = serde_json::from_slice::<Value>(line) else {
                    continue;
                };
                if !query.matches(&entry, line) {
                    continue;
                }
                bytes += line.len();
                if page.entries.len() == limit
                    || (bytes > MAX_RESPONSE_BYTES && !page.entries.is_empty())
                {
                    page.has_more = true;
                    return Ok(page);
                }
                page.entries.push(entry);
            }
        }
        Ok(page)
    }
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
enum Level {
    Error,
    Warn,
    Info,
    Debug,
    Trace,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub(crate) struct LogQuery {
    /// Least severe level to include.
    level: Option<Level>,
    request_id: Option<String>,
    /// Text anywhere in the entry, ignoring case.
    q: Option<String>,
    since: Option<DateTime<FixedOffset>>,
    /// Exclusive, so the oldest entry's timestamp continues a page.
    until: Option<DateTime<FixedOffset>>,
    limit: Option<usize>,
}

impl LogQuery {
    fn matches(&self, entry: &Value, line: &[u8]) -> bool {
        let level = || {
            let level = entry["level"].as_str()?.to_lowercase();
            serde_json::from_value::<Level>(level.into()).ok()
        };
        let time = || DateTime::parse_from_rfc3339(entry["timestamp"].as_str()?).ok();
        self.level
            .is_none_or(|least| level().is_some_and(|level| level <= least))
            && self
                .request_id
                .as_deref()
                .is_none_or(|id| entry["span"]["request_id"] == id)
            && self
                .since
                .is_none_or(|since| time().is_some_and(|time| time >= since))
            && self
                .until
                .is_none_or(|until| time().is_some_and(|time| time < until))
            && self.q.as_deref().is_none_or(|q| {
                String::from_utf8_lossy(line)
                    .to_lowercase()
                    .contains(&q.to_lowercase())
            })
    }
}

#[derive(Serialize, Default)]
pub(crate) struct LogPage {
    entries: Vec<Value>,
    has_more: bool,
}

/// Remove credentials from a log line. Recipe IDs also start with `rcp_`, but
/// have 32 hexadecimal digits where tokens have 64.
fn redact(line: &str, secrets: &[String]) -> String {
    static CREDENTIALS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)\bbearer\s+[^\s"\\]+|\brcp_[0-9a-f]{33,}|\bsk-[a-z0-9_-]{8,}"#)
            .expect("valid credential pattern")
    });
    let mut line = CREDENTIALS.replace_all(line, "[redacted]").into_owned();
    for secret in secrets {
        line = line.replace(secret.as_str(), "[redacted]");
    }
    line
}

#[derive(Clone)]
struct LogWriter {
    file: Option<Arc<LogFile>>,
    secrets: Arc<Vec<String>>,
}

impl Write for LogWriter {
    /// Receives one whole event at a time.
    fn write(&mut self, line: &[u8]) -> io::Result<usize> {
        let safe = redact(&String::from_utf8_lossy(line), &self.secrets);
        // Neither output may take the other, or the app, down with it.
        let _ = io::stdout().write_all(safe.as_bytes());
        if let Some(file) = &self.file {
            if let Err(error) = file.write_line(safe.as_bytes()) {
                eprintln!("could not write the log file: {error}");
            }
        }
        Ok(line.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        io::stdout().flush()
    }
}

impl<'a> MakeWriter<'a> for LogWriter {
    type Writer = Self;

    fn make_writer(&'a self) -> Self {
        self.clone()
    }
}

/// Logs to stdout and, if given, to `file`. `secrets` are values that must never
/// be logged. The level comes from `RUST_LOG`, `info` by default.
pub fn subscriber(
    file: Option<Arc<LogFile>>,
    mut secrets: Vec<String>,
) -> impl Subscriber + Send + Sync {
    let mut filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    // These can log request headers at lower levels.
    for directive in ["h2=info", "hyper=info", "hyper_util=info", "reqwest=info"] {
        filter = filter.add_directive(directive.parse().expect("valid log directive"));
    }
    secrets.retain(|secret| !secret.trim().is_empty());
    let writer = LogWriter {
        file,
        secrets: Arc::new(secrets),
    };
    tracing_subscriber::registry().with(filter).with(
        tracing_subscriber::fmt::layer()
            .json()
            .flatten_event(true)
            .with_span_list(false)
            .with_writer(writer),
    )
}

/// `text` cut to a reasonable length for one log field.
pub(crate) fn short(text: &str) -> &str {
    match text.char_indices().nth(MAX_FIELD_CHARS) {
        Some((end, _)) => &text[..end],
        None => text,
    }
}

/// An error with its causes, such as "error sending request: operation timed out".
pub(crate) fn error_chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut cause = error.source();
    while let Some(error) = cause {
        text.push_str(&format!(": {error}"));
        cause = error.source();
    }
    text
}

/// Like Tokio's, but log lines from `work` keep the current request ID.
pub(crate) fn spawn_blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> tokio::task::JoinHandle<T> {
    let span = tracing::Span::current();
    tokio::task::spawn_blocking(move || span.in_scope(work))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn line(minute: usize, level: &str, message: &str) -> Vec<u8> {
        let entry = json!({
            "timestamp": format!("2026-01-01T00:{minute:02}:00.000000Z"),
            "level": level,
            "message": message,
            "span": {"request_id": format!("req_{minute}"), "name": "request"},
        });
        format!("{entry}\n").into_bytes()
    }

    fn messages(file: &LogFile, query: Value) -> (Vec<String>, bool) {
        let page = file.read(&serde_json::from_value(query).unwrap()).unwrap();
        let messages = page
            .entries
            .iter()
            .map(|entry| entry["message"].as_str().unwrap().to_owned())
            .collect();
        (messages, page.has_more)
    }

    #[test]
    fn rotation_bounds_disk_use_and_survives_reopening() {
        let dir = tempfile::tempdir().unwrap();
        let size = line(0, "INFO", "event 00").len() as u64;
        let open = || LogFile::open(dir.path(), size * 2, 3).unwrap();
        for minute in 0..9 {
            // Reopening continues the current file, as after a restart.
            open()
                .write_line(&line(minute, "INFO", &format!("event {minute:02}")))
                .unwrap();
        }
        let files: Vec<_> = fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(files.len(), 3);
        for file in files {
            assert!(file.unwrap().metadata().unwrap().len() <= size * 2);
        }
        // The newest five are left: one in the current file, two in each older one.
        let (found, more) = messages(&open(), json!({}));
        assert_eq!(
            found,
            ["event 08", "event 07", "event 06", "event 05", "event 04"]
        );
        assert!(!more);
    }

    #[test]
    fn logging_continues_within_bounds_when_files_cannot_be_rotated() {
        let dir = tempfile::tempdir().unwrap();
        // A file cannot be renamed over a directory.
        fs::create_dir_all(dir.path().join("recipes.log.1/blocked")).unwrap();
        let size = line(0, "INFO", "event 0").len() as u64;
        let file = LogFile::open(dir.path(), size * 2, 2).unwrap();
        for minute in 0..5 {
            file.write_line(&line(minute, "INFO", &format!("event {minute}")))
                .unwrap();
            let current = fs::metadata(dir.path().join("recipes.log")).unwrap();
            assert!(current.len() <= size * 2);
        }
        let text = fs::read_to_string(dir.path().join("recipes.log")).unwrap();
        assert!(text.contains("event 4") && !text.contains("event 3"));
    }

    #[test]
    fn an_interrupted_line_costs_only_itself() {
        let dir = tempfile::tempdir().unwrap();
        let file = LogFile::open(dir.path(), 10_000, 2).unwrap();
        file.write_line(&line(0, "INFO", "before")).unwrap();
        {
            let mut current = file.current.lock().unwrap();
            current.file.write_all(b"{\"message\":\"hal").unwrap();
            current.torn = true;
        }
        file.write_line(&line(1, "INFO", "after")).unwrap();
        assert_eq!(messages(&file, json!({})).0, ["after", "before"]);
    }

    #[test]
    fn queries_filter_and_page() {
        let dir = tempfile::tempdir().unwrap();
        let file = LogFile::open(dir.path(), 10_000, 2).unwrap();
        for (minute, level) in ["INFO", "ERROR", "WARN", "DEBUG", "ERROR"]
            .into_iter()
            .enumerate()
        {
            file.write_line(&line(minute, level, &format!("{level} {minute}")))
                .unwrap();
        }
        file.write_line(b"{\"level\":\"ERROR\",\"mess").unwrap();
        let find = |query| messages(&file, query).0;
        assert_eq!(find(json!({"level":"error"})), ["ERROR 4", "ERROR 1"]);
        assert_eq!(
            find(json!({"level":"warn"})),
            ["ERROR 4", "WARN 2", "ERROR 1"]
        );
        assert_eq!(find(json!({"request_id":"req_3"})), ["DEBUG 3"]);
        assert_eq!(find(json!({"q":"warn 2"})), ["WARN 2"]);
        assert_eq!(
            find(json!({"since":"2026-01-01T01:01:00+01:00","until":"2026-01-01T00:03:00Z"})),
            ["WARN 2", "ERROR 1"]
        );
        let (first, more) = messages(&file, json!({"limit":2}));
        assert_eq!(
            (first, more),
            (vec!["ERROR 4".into(), "DEBUG 3".into()], true)
        );
        assert_eq!(
            find(json!({"limit":2,"until":"2026-01-01T00:03:00Z"})),
            ["WARN 2", "ERROR 1"]
        );
    }

    #[test]
    fn responses_are_capped_by_size() {
        let dir = tempfile::tempdir().unwrap();
        let file = LogFile::open(dir.path(), 10_000_000, 2).unwrap();
        for minute in 0..30 {
            file.write_line(&line(minute, "INFO", &"x".repeat(20_000)))
                .unwrap();
        }
        let (found, more) = messages(&file, json!({"limit":200}));
        assert!(found.len() < 10 && more);
    }

    #[test]
    fn credentials_are_redacted_but_recipe_ids_are_not() {
        let token = format!("rcp_{}", "0a".repeat(32));
        let recipe = format!("rcp_{}", "0a".repeat(16));
        let text = format!(
            r#"{{"a":"Authorization: Bearer abc.def","b":"{token}","c":"{recipe}","d":"sk-or-v1-0123456789","e":"custom key"}}"#
        );
        let safe = redact(&text, &["custom key".into()]);
        assert_eq!(
            safe,
            format!(
                r#"{{"a":"Authorization: [redacted]","b":"[redacted]","c":"{recipe}","d":"[redacted]","e":"[redacted]"}}"#
            )
        );
    }

    #[test]
    fn long_fields_are_cut_at_a_character() {
        assert_eq!(short("é"), "é");
        assert_eq!(short(&"é".repeat(5000)).chars().count(), MAX_FIELD_CHARS);
    }
}
