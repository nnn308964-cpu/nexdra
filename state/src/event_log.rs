//! Append-only event log. One line per event: `<crc32 hex> <seq> <json>`. A torn final line (crash
//! during a write) is detected and truncated at open; corruption anywhere else is an error, never
//! silently skipped. Events carry no tool input/output (kernel guarantee), so the log holds none.

use nexdra_kernel::checksum::crc32;
use nexdra_kernel::event::Event;
use nexdra_kernel::event_bus::{EventBus, SubscriptionId};
use nexdra_kernel::json;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

#[derive(Debug, Clone, PartialEq)]
pub enum LogError {
    Io(String),
    Corrupt { segment: String, line: usize, reason: String },
}

impl std::fmt::Display for LogError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LogError::Io(m) => write!(f, "event log I/O error: {}", m),
            LogError::Corrupt { segment, line, reason } => write!(f, "event log corrupt in {} line {}: {}", segment, line, reason),
        }
    }
}

fn io(e: std::io::Error) -> LogError {
    LogError::Io(e.to_string())
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct OpenReport {
    pub segments: usize,
    pub events: u64,
    /// Bytes removed from the end of the last segment because the final write was torn.
    pub truncated_bytes: u64,
}

struct Inner {
    file: File,
    segment: u32,
    bytes: u64,
    next_seq: u64,
}

pub struct EventLog {
    dir: PathBuf,
    segment_limit: u64,
    inner: Mutex<Inner>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn seg_name(n: u32) -> String {
    format!("events-{:06}.log", n)
}

fn segments(dir: &Path) -> Result<Vec<(u32, PathBuf)>, LogError> {
    let mut v = Vec::new();
    for e in fs::read_dir(dir).map_err(io)?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if let Some(n) = name.strip_prefix("events-").and_then(|r| r.strip_suffix(".log")).and_then(|r| r.parse::<u32>().ok()) {
            v.push((n, e.path()));
        }
    }
    v.sort();
    Ok(v)
}

fn parse_line(line: &str) -> Result<(u64, Event), String> {
    let (crc, rest) = line.split_once(' ').ok_or("missing checksum")?;
    let want = u32::from_str_radix(crc, 16).map_err(|_| "bad checksum field")?;
    if crc32(rest.as_bytes()) != want {
        return Err("checksum mismatch".into());
    }
    let (seq, body) = rest.split_once(' ').ok_or("missing sequence")?;
    let seq: u64 = seq.parse().map_err(|_| "bad sequence")?;
    let v = json::parse(body).map_err(|e| e.to_string())?;
    Ok((seq, Event::from_json(&v)?))
}

impl EventLog {
    pub fn open(dir: &Path, segment_limit: u64) -> Result<(EventLog, OpenReport), LogError> {
        fs::create_dir_all(dir).map_err(io)?;
        let segs = segments(dir)?;
        let mut report = OpenReport { segments: segs.len(), ..OpenReport::default() };
        let mut next_seq = 1u64;
        for (i, (_, path)) in segs.iter().enumerate() {
            let last = i + 1 == segs.len();
            let data = fs::read(path).map_err(io)?;
            let mut good_len = 0usize;
            for (idx, chunk) in data.split_inclusive(|b| *b == b'\n').enumerate() {
                let lineno = idx + 1;
                let complete = chunk.ends_with(b"\n");
                let text = String::from_utf8_lossy(&chunk[..chunk.len() - usize::from(complete)]).into_owned();
                match parse_line(&text) {
                    Ok((seq, _)) if complete => {
                        if seq != next_seq {
                            return Err(LogError::Corrupt { segment: path.display().to_string(), line: lineno, reason: format!("sequence {} where {} expected", seq, next_seq) });
                        }
                        next_seq += 1;
                        report.events += 1;
                        good_len += chunk.len();
                    }
                    other => {
                        let at_tail = last && good_len + chunk.len() == data.len();
                        if at_tail {
                            break; // torn final write: truncated below
                        }
                        let reason = match other {
                            Err(e) => e,
                            Ok(_) => "line without terminator".into(),
                        };
                        return Err(LogError::Corrupt { segment: path.display().to_string(), line: lineno, reason });
                    }
                }
            }
            if good_len < data.len() {
                report.truncated_bytes = (data.len() - good_len) as u64;
                OpenOptions::new().write(true).open(path).map_err(io)?.set_len(good_len as u64).map_err(io)?;
            }
        }
        let segment = segs.last().map(|(n, _)| *n).unwrap_or(1);
        let path = dir.join(seg_name(segment));
        let file = OpenOptions::new().create(true).append(true).open(&path).map_err(io)?;
        let bytes = file.metadata().map_err(io)?.len();
        Ok((EventLog { dir: dir.to_path_buf(), segment_limit: segment_limit.max(1024), inner: Mutex::new(Inner { file, segment, bytes, next_seq }) }, report))
    }

    pub fn append(&self, e: &Event) -> Result<u64, LogError> {
        let mut g = lock(&self.inner);
        let body = format!("{} {}", g.next_seq, json::to_string(&e.to_json()));
        let line = format!("{:08x} {}\n", crc32(body.as_bytes()), body);
        if g.bytes > 0 && g.bytes + line.len() as u64 > self.segment_limit {
            g.file.sync_data().map_err(io)?;
            g.segment += 1;
            g.file = OpenOptions::new().create(true).append(true).open(self.dir.join(seg_name(g.segment))).map_err(io)?;
            g.bytes = 0;
        }
        g.file.write_all(line.as_bytes()).map_err(io)?;
        g.file.flush().map_err(io)?;
        g.bytes += line.len() as u64;
        let seq = g.next_seq;
        g.next_seq += 1;
        Ok(seq)
    }

    /// Forces everything written so far to stable storage.
    pub fn sync(&self) -> Result<(), LogError> {
        lock(&self.inner).file.sync_data().map_err(io)
    }

    pub fn last_seq(&self) -> u64 {
        lock(&self.inner).next_seq - 1
    }

    /// Events with sequence number >= `from_seq`, in order. Corruption is an error.
    pub fn replay(&self, from_seq: u64) -> Result<Vec<(u64, Event)>, LogError> {
        let _g = lock(&self.inner); // no writes while reading
        let mut out = Vec::new();
        for (_, path) in segments(&self.dir)? {
            let f = BufReader::new(File::open(&path).map_err(io)?);
            for (i, line) in f.lines().enumerate() {
                let line = line.map_err(io)?;
                let (seq, ev) = parse_line(&line).map_err(|reason| LogError::Corrupt { segment: path.display().to_string(), line: i + 1, reason })?;
                if seq >= from_seq {
                    out.push((seq, ev));
                }
            }
        }
        Ok(out)
    }

    /// Persists every event published on the bus. A failure is reported by the bus as a subscriber failure.
    pub fn attach(self: &Arc<Self>, bus: &EventBus) -> SubscriptionId {
        let log = self.clone();
        bus.subscribe("*", Box::new(move |e| log.append(e).map(|_| ()).map_err(|e| e.to_string())))
    }
}
