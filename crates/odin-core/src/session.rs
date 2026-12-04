//! The session log: one append-only JSONL file per thread.
//!
//! Line 1 is a header; every later line is a message or a finished turn.
//! Nothing is ever rewritten, so a crash loses at most the line being written.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use odin_protocol::{Message, StopReason, Usage};
use serde::{Deserialize, Serialize};

/// The log format version written in each header.
pub const FORMAT_VERSION: u32 = 1;

/// One line of a session log (JSON, tagged by `type`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Entry {
    /// The first line of every log.
    Header {
        /// [`FORMAT_VERSION`] when written.
        version: u32,
        /// The session id.
        thread: String,
        /// The working directory.
        cwd: PathBuf,
        /// The model id at the start.
        model: String,
        /// Unix seconds.
        created: u64,
        /// The session this one was forked or handed off from.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent: Option<String>,
    },
    /// A message added to the conversation.
    Message {
        /// The message.
        message: Message,
    },
    /// A turn ended.
    Turn {
        /// The turn number in this session, from 1.
        turn: u64,
        /// Why it ended.
        stop: StopReason,
        /// Tokens of its model calls.
        usage: Usage,
    },
    /// The conversation was cut back to its first `messages` messages.
    Rewind {
        /// How many messages remain.
        messages: usize,
    },
    /// The audit record of one tool call's permission decision, with the
    /// input that was checked (a hook may have rewritten it).
    Decision {
        /// The tool call.
        call_id: String,
        /// The tool name.
        tool: String,
        /// The input that was checked.
        input: String,
        /// `allow`, `deny: …`, `ask (…): <answer>`, or `unknown tool`.
        decision: String,
    },
}

#[derive(Debug)]
/// An open log file, locked while open, appended to line by line.
pub struct SessionLog {
    file: File,
    path: PathBuf,
}

impl SessionLog {
    /// Creates a new log and writes its header.
    pub fn create(path: PathBuf, header: &Entry) -> std::io::Result<Self> {
        if let Some(parent) = path.parent() {
            private_dir(parent)?;
        }
        let mut options = OpenOptions::new();
        options.create_new(true).append(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let file = options.open(&path)?;
        lock(&file, &path)?;
        let mut log = Self { file, path };
        log.append(header)?;
        Ok(log)
    }

    /// Opens an existing log for appending and returns its entries. Fails
    /// while another process has the log open, so two writers never mix.
    pub fn open(path: PathBuf) -> std::io::Result<(Self, Vec<Entry>)> {
        let file = OpenOptions::new().append(true).open(&path)?;
        lock(&file, &path)?;
        let text = std::fs::read_to_string(&path)?;
        let (entries, valid_len) = parse(&path, &text)?;
        if valid_len < text.len() {
            file.set_len(valid_len as u64)?;
        }
        Ok((Self { file, path }, entries))
    }

    /// Reads a log without changing it; a torn last line is left out.
    pub fn read(path: &Path) -> std::io::Result<Vec<Entry>> {
        Ok(parse(path, &std::fs::read_to_string(path)?)?.0)
    }

    /// Whether a running Odin process has this log open.
    pub fn in_use(path: &Path) -> bool {
        File::open(path).is_ok_and(|file| {
            matches!(
                file.try_lock_shared(),
                Err(std::fs::TryLockError::WouldBlock)
            )
        })
    }

    /// Writes one entry as a JSON line.
    pub fn append(&mut self, entry: &Entry) -> std::io::Result<()> {
        let mut line = serde_json::to_vec(entry)?;
        line.push(b'\n');
        self.file.write_all(&line)
    }

    /// The log file.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Creates `dir` and missing parents; new ones get mode 0700 on Unix, since
/// logs hold conversations and tool output (Odin's choice). Existing
/// folders keep their mode; `odin doctor` warns about an open data folder.
pub fn private_dir(dir: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

/// `$XDG_DATA_HOME/odin`, else `~/.local/share/odin`.
pub fn data_dir() -> PathBuf {
    xdg_dir("XDG_DATA_HOME", ".local/share")
}

/// `$XDG_CONFIG_HOME/odin`, else `~/.config/odin`.
pub fn config_dir() -> PathBuf {
    xdg_dir("XDG_CONFIG_HOME", ".config")
}

fn xdg_dir(variable: &str, fallback: &str) -> PathBuf {
    std::env::var_os(variable)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(fallback)))
        .unwrap_or_else(|| PathBuf::from(".odin"))
        .join("odin")
}

/// Seconds since the Unix epoch (0 if the clock is before it).
pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// A sortable, readable thread id: `20261122-153045-a1b2`.
pub fn new_thread_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u128(now.as_nanos());
    hasher.write_u32(std::process::id());
    let (date, time) = date_time(now.as_secs());
    format!("{date}-{time}-{:04x}", hasher.finish() & 0xffff)
}

/// UTC `("YYYYMMDD", "HHMMSS")` for Unix seconds.
fn date_time(seconds: u64) -> (String, String) {
    let (year, month, day) = civil_from_days((seconds / 86_400) as i64);
    let rest = seconds % 86_400;
    (
        format!("{year:04}{month:02}{day:02}"),
        format!("{:02}{:02}{:02}", rest / 3600, rest / 60 % 60, rest % 60),
    )
}

/// UTC date `YYYY-MM-DD` for Unix seconds.
pub fn iso_date(seconds: u64) -> String {
    let (year, month, day) = civil_from_days((seconds / 86_400) as i64);
    format!("{year:04}-{month:02}-{day:02}")
}

/// Days since 1970-01-01 to a proleptic Gregorian date (Howard Hinnant's
/// `civil_from_days` algorithm, <https://howardhinnant.github.io/date_algorithms.html>).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// Copies a log into a new one under `data_dir` with a fresh thread id, so
/// the copy can go its own way; returns the new log's path.
pub fn fork(path: &Path, data_dir: &Path) -> std::io::Result<PathBuf> {
    let mut entries = SessionLog::read(path)?.into_iter();
    let Some(Entry::Header {
        version,
        thread: parent,
        cwd,
        model,
        ..
    }) = entries.next()
    else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("{}: no header", path.display()),
        ));
    };
    let thread = new_thread_id();
    let copy = data_dir.join("sessions").join(format!("{thread}.jsonl"));
    let header = Entry::Header {
        version,
        thread,
        cwd,
        model,
        created: unix_now(),
        parent: Some(parent),
    };
    let mut log = SessionLog::create(copy.clone(), &header)?;
    for entry in entries {
        log.append(&entry)?;
    }
    Ok(copy)
}

/// Takes the log's exclusive lock; the OS drops it when the process ends,
/// even after a crash.
fn lock(file: &File, path: &Path) -> std::io::Result<()> {
    // A child process forked by another thread holds a copy of the lock
    // until it execs, so a just-released log can look busy for a moment.
    for _ in 0..20 {
        match file.try_lock() {
            Ok(()) => return Ok(()),
            Err(std::fs::TryLockError::WouldBlock) => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(std::fs::TryLockError::Error(error)) => return Err(error),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::ResourceBusy,
        format!("{} is in use by another Odin process", path.display()),
    ))
}

/// Parses a log's text; returns the entries and the length of the valid part.
fn parse(path: &Path, text: &str) -> std::io::Result<(Vec<Entry>, usize)> {
    let segments: Vec<&str> = text.split_inclusive('\n').collect();
    let mut entries = Vec::new();
    let mut valid_len = 0;
    for (number, segment) in segments.iter().enumerate() {
        if segment.trim().is_empty() {
            valid_len += segment.len();
            continue;
        }
        let entry = serde_json::from_str::<Entry>(segment.trim_end())
            .ok()
            .filter(|_| segment.ends_with('\n'));
        match entry {
            Some(entry) => {
                entries.push(entry);
                valid_len += segment.len();
            }
            // A torn last line (a crash while writing: no newline yet) is
            // cut off below. Anything else that cannot be read is an error,
            // never silently skipped or removed.
            None if number + 1 == segments.len() && !segment.ends_with('\n') => break,
            None => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("{}:{}: not a valid entry", path.display(), number + 1),
                ));
            }
        }
    }
    Ok((entries, valid_len))
}

/// SHA-256 of `bytes` as lowercase hex (trust files store fingerprints,
/// never the values).
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(iso_date(0), "1970-01-01");
        assert_eq!(iso_date(951_782_400), "2000-02-29");
        assert_eq!(iso_date(1_795_305_600), "2026-11-22");
        assert_eq!(
            date_time(1_795_361_445),
            ("20261122".into(), "153045".into())
        );
        let id = new_thread_id();
        assert_eq!(id.len(), "20261122-153045-a1b2".len(), "{id}");
    }

    #[cfg(unix)]
    #[test]
    fn new_logs_and_their_folders_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("odin/sessions/t.jsonl");
        let header = Entry::Header {
            version: FORMAT_VERSION,
            thread: "t".into(),
            cwd: "/w".into(),
            model: "m".into(),
            created: 1,
            parent: None,
        };
        SessionLog::create(path.clone(), &header).unwrap();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(&dir.path().join("odin/sessions")), 0o700);
        assert_eq!(mode(&dir.path().join("odin")), 0o700);
    }

    #[test]
    fn log_round_trip_is_append_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let header = Entry::Header {
            version: FORMAT_VERSION,
            thread: "t".into(),
            cwd: "/w".into(),
            model: "m".into(),
            created: 1,
            parent: None,
        };
        let mut log = SessionLog::create(path.clone(), &header).unwrap();
        let message = Entry::Message {
            message: Message::user_text("hi"),
        };
        log.append(&message).unwrap();
        drop(log);
        let (mut log, entries) = SessionLog::open(path.clone()).unwrap();
        assert_eq!(entries, vec![header.clone(), message.clone()]);
        log.append(&message).unwrap();
        assert_eq!(SessionLog::read(&path).unwrap().len(), 3);
        assert!(SessionLog::in_use(&path));
        assert!(
            SessionLog::open(path.clone()).is_err(),
            "one writer at a time"
        );
        drop(log);
        // A forked child can hold the lock for a moment (see `lock`).
        for _ in 0..40 {
            if !SessionLog::in_use(&path) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(!SessionLog::in_use(&path));
        assert!(
            SessionLog::create(path.clone(), &header).is_err(),
            "never overwrites"
        );

        // A torn last line from a crash is cut off; later appends stay valid.
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"{\"type\":\"mess")
            .unwrap();
        let (mut log, entries) = SessionLog::open(path.clone()).unwrap();
        assert_eq!(entries.len(), 3);
        log.append(&message).unwrap();
        assert_eq!(SessionLog::read(&path).unwrap().len(), 4);
        drop(log);

        // Damage in the middle is an error.
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(
            &path,
            text.replacen("\"type\":\"message\"", "\"type\":\"bad\"", 1),
        )
        .unwrap();
        assert!(SessionLog::open(path).is_err());
    }

    /// A whole line this version cannot read (a newer Odin's entry kind, or
    /// damage) is never cut off: only a line without its newline is torn.
    #[test]
    fn a_complete_unknown_last_line_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let header = Entry::Header {
            version: FORMAT_VERSION,
            thread: "t".into(),
            cwd: "/w".into(),
            model: "m".into(),
            created: 1,
            parent: None,
        };
        drop(SessionLog::create(path.clone(), &header).unwrap());
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"{\"type\":\"from_the_future\"}\n")
            .unwrap();
        let before = std::fs::read_to_string(&path).unwrap();
        assert!(SessionLog::open(path.clone()).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    }

    #[test]
    fn fork_copies_the_history_under_a_new_id() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let header = Entry::Header {
            version: FORMAT_VERSION,
            thread: "t".into(),
            cwd: "/w".into(),
            model: "m".into(),
            created: 1,
            parent: None,
        };
        let message = Entry::Message {
            message: Message::user_text("hi"),
        };
        let mut log = SessionLog::create(path.clone(), &header).unwrap();
        log.append(&message).unwrap();
        // The original may still be open in another process.
        let copy = fork(&path, dir.path()).unwrap();
        let entries = SessionLog::read(&copy).unwrap();
        assert!(
            matches!(&entries[0], Entry::Header { thread, model, parent, .. } if thread != "t" && model == "m" && parent.as_deref() == Some("t"))
        );
        assert_eq!(entries[1..], [message]);
        assert!(copy.file_stem().unwrap().to_str().unwrap().len() > 1);
        assert_eq!(SessionLog::read(&path).unwrap().len(), 2);
    }

    /// A log of every entry kind in format version 1. Old logs must stay
    /// readable for `--resume`: each line parses and writes back byte for
    /// byte. A new entry kind fails to compile in `covered` until it gets a
    /// line (`ODIN_BLESS=1` rewrites the file from `sample` after a
    /// deliberate change).
    #[test]
    fn version_1_logs_stay_readable() {
        fn covered(entry: &Entry) {
            match entry {
                Entry::Header { .. }
                | Entry::Message { .. }
                | Entry::Turn { .. }
                | Entry::Rewind { .. }
                | Entry::Decision { .. } => {}
            }
        }
        let sample = [
            Entry::Header {
                version: 1,
                thread: "20261125-080000-abcd".into(),
                cwd: "/work".into(),
                model: "claude-opus-5-5".into(),
                created: 1_795_000_000,
                parent: Some("20261124-080000-0123".into()),
            },
            Entry::Message {
                message: Message::user_text("hi"),
            },
            Entry::Turn {
                turn: 1,
                stop: StopReason::ToolDeferred,
                usage: Usage {
                    input_tokens: 1,
                    output_tokens: 2,
                    cache_read_tokens: 3,
                    cache_write_tokens: 4,
                },
            },
            Entry::Rewind { messages: 0 },
            Entry::Decision {
                call_id: "c1".into(),
                tool: "bash".into(),
                input: r#"{"command":"ls"}"#.into(),
                decision: "ask (runs a shell command): allow_once".into(),
            },
        ];
        sample.iter().for_each(covered);
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/src/session_v1.jsonl");
        if std::env::var_os("ODIN_BLESS").is_some() {
            let text: String = sample
                .iter()
                .map(|entry| serde_json::to_string(entry).unwrap() + "\n")
                .collect();
            std::fs::write(path, text).unwrap();
        }
        let golden = include_str!("session_v1.jsonl");
        let parsed: Vec<Entry> = golden
            .lines()
            .map(|line| serde_json::from_str(line).expect(line))
            .collect();
        assert_eq!(parsed, sample);
        for (line, entry) in golden.lines().zip(&parsed) {
            assert_eq!(serde_json::to_string(entry).unwrap(), line);
        }
        // Headers from before forks had no `parent`.
        let old =
            r#"{"type":"header","version":1,"thread":"t","cwd":"/w","model":"m","created":1}"#;
        assert!(matches!(
            serde_json::from_str(old),
            Ok(Entry::Header { parent: None, .. })
        ));
    }

    /// pi once failed on 120k entries after a compaction (stack overflow;
    /// its changelog, 2026-11). Odin parses line by line; this pins it.
    #[test]
    fn a_log_of_200k_entries_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.jsonl");
        let mut text = String::from(
            r#"{"type":"header","version":1,"thread":"t","cwd":"/w","model":"m","created":1}"#,
        );
        text.push('\n');
        for _ in 0..200_000 {
            text.push_str(r#"{"type":"message","message":{"role":"user","content":[{"type":"text","text":"x"}]}}"#);
            text.push('\n');
        }
        std::fs::write(&path, text).unwrap();
        assert_eq!(SessionLog::read(&path).unwrap().len(), 200_001);
    }
}
