//! Terminal Output Manager (spec V1.1). Consumes a process stream chunk by chunk, so memory stays
//! bounded however much the command prints. Small output stays inline; large output is spilled to an
//! artifact and the caller receives a bounded summary plus the reference.

use nexdra_kernel::artifacts::{ArtifactInfo, ArtifactManager, ArtifactWriter};
use nexdra_kernel::json::Value;
use std::sync::Arc;

pub const INLINE_MAX: usize = 16 * 1024;
pub const LEGACY_CAP: usize = 64 * 1024;
const HEAD_BYTES: usize = 1024;
const TAIL_BYTES: usize = 2048;
const MAX_HIGHLIGHTS: usize = 10;
const HIGHLIGHT_LINE_BYTES: usize = 200;
const KEYWORDS: [&str; 5] = ["error", "panic", "failed", "fatal", "warning"];

#[derive(Clone)]
pub struct ArtifactTarget {
    pub manager: Arc<ArtifactManager>,
    pub session: String,
}

pub struct Sink {
    target: Option<ArtifactTarget>,
    inline: Vec<u8>,
    inline_truncated: bool,
    writer: Option<ArtifactWriter>,
    spill_error: Option<String>,
    finished: Option<ArtifactInfo>,
    size: u64,
    newlines: u64,
    last_byte: Option<u8>,
    head: Vec<u8>,
    tail: Vec<u8>,
    line: Vec<u8>,
    line_overflow: bool,
    highlights: Vec<String>,
}

pub struct Summary {
    pub text: String,
    pub size: u64,
    pub lines: u64,
    pub truncated: bool,
    pub artifact: Option<ArtifactInfo>,
    pub spill_error: Option<String>,
    pub highlights: Vec<String>,
}

impl Sink {
    pub fn new(target: Option<ArtifactTarget>) -> Sink {
        Sink {
            target,
            inline: Vec::new(),
            inline_truncated: false,
            writer: None,
            spill_error: None,
            finished: None,
            size: 0,
            newlines: 0,
            last_byte: None,
            head: Vec::new(),
            tail: Vec::new(),
            line: Vec::new(),
            line_overflow: false,
            highlights: Vec::new(),
        }
    }

    fn end_line(&mut self) {
        if self.highlights.len() < MAX_HIGHLIGHTS && !self.line.is_empty() {
            let text = String::from_utf8_lossy(&self.line).to_lowercase();
            if KEYWORDS.iter().any(|k| text.contains(k)) {
                self.highlights.push(String::from_utf8_lossy(&self.line).into_owned());
            }
        }
        self.line.clear();
        self.line_overflow = false;
    }

    pub fn push(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        self.size += data.len() as u64;
        self.last_byte = data.last().copied();
        for &b in data {
            if b == b'\n' {
                self.newlines += 1;
                self.end_line();
            } else if self.line.len() < HIGHLIGHT_LINE_BYTES {
                self.line.push(b);
            } else {
                self.line_overflow = true;
            }
        }
        if self.head.len() < HEAD_BYTES {
            let room = HEAD_BYTES - self.head.len();
            self.head.extend_from_slice(&data[..data.len().min(room)]);
        }
        self.tail.extend_from_slice(data);
        if self.tail.len() > TAIL_BYTES * 2 {
            let cut = self.tail.len() - TAIL_BYTES;
            self.tail.drain(..cut);
        }

        if self.target.is_none() {
            let room = LEGACY_CAP.saturating_sub(self.inline.len());
            if data.len() > room {
                self.inline_truncated = true;
            }
            self.inline.extend_from_slice(&data[..data.len().min(room)]);
            return;
        }
        if self.writer.is_none() && self.spill_error.is_none() {
            self.inline.extend_from_slice(data);
            if self.inline.len() > INLINE_MAX {
                self.spill();
            }
            return;
        }
        if let Some(w) = self.writer.as_mut() {
            if let Err(e) = w.write(data) {
                self.spill_error = Some(e.to_string());
                // Keep what was stored so far; stop storing more but keep draining the pipe.
                self.stop_writing();
            }
        }
    }

    fn spill(&mut self) {
        let Some(t) = self.target.clone() else { return };
        match t.manager.writer(&t.session, "text/plain") {
            Ok(mut w) => {
                let buffered = std::mem::take(&mut self.inline);
                match w.write(&buffered) {
                    Ok(()) => self.writer = Some(w),
                    Err(e) => {
                        self.spill_error = Some(e.to_string());
                        self.inline = buffered;
                    }
                }
            }
            Err(e) => self.spill_error = Some(e.to_string()),
        }
    }

    fn stop_writing(&mut self) {
        // Finish the partial artifact so it stays readable; later chunks are drained but not stored.
        if let Some(w) = self.writer.take() {
            self.finished = w.finish().ok();
        }
    }

    pub fn finish(mut self) -> Summary {
        if !self.line.is_empty() {
            self.end_line();
        }
        let lines = self.newlines + if self.size > 0 && self.last_byte != Some(b'\n') { 1 } else { 0 };
        if let Some(w) = self.writer.take() {
            match w.finish() {
                Ok(i) => self.finished = Some(i),
                Err(e) => self.spill_error = Some(e.to_string()),
            }
        }
        let tail_start = self.tail.len().saturating_sub(TAIL_BYTES);
        let (truncated, text) = if self.finished.is_some() {
            (self.spill_error.is_some(), String::from_utf8_lossy(&self.tail[tail_start..]).into_owned())
        } else {
            (self.inline_truncated || self.spill_error.is_some(), String::from_utf8_lossy(&self.inline).into_owned())
        };
        Summary { text, size: self.size, lines, truncated, artifact: self.finished, spill_error: self.spill_error, highlights: self.highlights }
    }
}

impl Summary {
    /// Adds `<name>`, `<name>_truncated`, and (when relevant) summary fields to a result object.
    pub fn add_to(&self, mut o: Value, name: &str) -> Value {
        o = o
            .with(name, Value::str(&self.text))
            .with(&format!("{}_truncated", name), Value::Bool(self.truncated))
            .with(&format!("{}_bytes", name), Value::Num(self.size as f64))
            .with(&format!("{}_lines", name), Value::Num(self.lines as f64));
        if let Some(a) = &self.artifact {
            o = o.with(&format!("{}_ref", name), Value::str(&a.reference)).with(&format!("{}_preview", name), Value::Bool(true));
        }
        if !self.highlights.is_empty() {
            o = o.with(&format!("{}_highlights", name), Value::Arr(self.highlights.iter().map(|h| Value::str(h)).collect()));
        }
        if let Some(e) = &self.spill_error {
            o = o.with(&format!("{}_store_error", name), Value::str(e));
        }
        o
    }
}
