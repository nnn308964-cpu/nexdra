//! NACL core (P0): keeps a tool's full output retrievable and shortens log-like output WITHOUT losing what matters.
//!
//! Before this, a tool result over the size limit was cut off and the rest was gone. Now the full text is kept (in memory, for the running
//! session, bounded) under a short id, and the model gets either a shorter version or the cut version plus a note saying how to fetch the
//! rest (`retrieve_output`). Shortening applies only to log-like text from commands; it is checked after it is made:
//!
//! * lossless steps first: runs of identical lines become one line with a count, runs of lines that differ only in numbers collapse to the
//!   first, the last and a count;
//! * lines that look like errors, failures, panics, warnings or stack traces are NEVER dropped or changed; if they alone do not fit, the
//!   shortening is refused and the old cut-off is used;
//! * the result is verified (every such line of the original must be present verbatim) and refused if it saves too little;
//! * code, file contents, JSON and anything else are never rewritten: they get the old cut-off plus the retrieval note.
//!
//! Sizes are in bytes, not tokens: no tokenizer is used. Nothing here touches tool calls, arguments or provider metadata.

use std::sync::Mutex;

pub const MAX_ENTRIES: usize = 64;
pub const MAX_TOTAL_BYTES: usize = 8 * 1024 * 1024;
const MIN_SAVING_PERCENT: usize = 15;

struct Entry {
    id: String,
    text: String,
}

struct Store {
    entries: Vec<Entry>,
    next: u64,
    total: usize,
}

static STORE: Mutex<Store> = Mutex::new(Store { entries: Vec::new(), next: 1, total: 0 });

#[derive(Default, Clone, Debug, PartialEq)]
pub struct Stats {
    /// Results over the limit that were handled (stored, and shortened or referenced).
    pub handled: u64,
    /// Of those, how many were actually shortened (the rest got the cut-off and the retrieval note).
    pub shortened: u64,
    /// Shortenings that failed verification or saved too little and were refused.
    pub refused: u64,
    pub original_bytes: u64,
    pub shaped_bytes: u64,
}

static STATS: Mutex<Stats> = Mutex::new(Stats { handled: 0, shortened: 0, refused: 0, original_bytes: 0, shaped_bytes: 0 });

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn stats() -> Stats {
    lock(&STATS).clone()
}

pub fn reset_stats() {
    *lock(&STATS) = Stats::default();
}

/// Keeps `text` and returns its id (`out-N`). The oldest entries are dropped when the store is full.
pub fn put(text: &str) -> String {
    let mut s = lock(&STORE);
    let id = format!("out-{}", s.next);
    s.next += 1;
    s.total += text.len();
    s.entries.push(Entry { id: id.clone(), text: text.to_string() });
    while s.entries.len() > MAX_ENTRIES || (s.total > MAX_TOTAL_BYTES && s.entries.len() > 1) {
        let e = s.entries.remove(0);
        s.total -= e.text.len();
    }
    id
}

pub fn get(id: &str) -> Option<String> {
    lock(&STORE).entries.iter().find(|e| e.id == id).map(|e| e.text.clone())
}

pub fn ids() -> Vec<String> {
    lock(&STORE).entries.iter().map(|e| e.id.clone()).collect()
}

pub fn clear() {
    let mut s = lock(&STORE);
    s.entries.clear();
    s.total = 0;
}

/// A line that must survive any shortening: errors, failures, panics, warnings, tracebacks, denials.
pub fn is_critical(line: &str) -> bool {
    let l = line.to_lowercase();
    ["error", "fail", "panic", "fatal", "exception", "traceback", "warning", "denied", "refused", "assert", "cannot ", "can't ", "not found", "timed out", "timeout", "stack backtrace", "caused by"]
        .iter()
        .any(|k| l.contains(k))
}

fn digits_normalized(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut in_num = false;
    for c in line.chars() {
        if c.is_ascii_digit() {
            if !in_num {
                out.push('#');
            }
            in_num = true;
        } else {
            in_num = false;
            out.push(c);
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
pub struct Shortened {
    pub text: String,
    pub original_bytes: usize,
}

/// Makes log-like `text` fit in `max_bytes` without dropping any critical line; None when that cannot be done safely.
/// `id` is the retrieval id the markers point to.
pub fn shorten_log(text: &str, max_bytes: usize, id: &str) -> Option<Shortened> {
    let lines: Vec<&str> = text.split('\n').collect();
    let n = lines.len();
    if n < 8 {
        return None;
    }
    // Each kept item remembers the original line numbers it stands for (1-based, inclusive).
    struct Item {
        from: usize,
        to: usize,
        text: String,
        critical: bool,
    }
    let mut items: Vec<Item> = Vec::new();
    let mut i = 0;
    while i < n {
        let crit = is_critical(lines[i]);
        // identical consecutive lines
        let mut j = i + 1;
        while j < n && lines[j] == lines[i] {
            j += 1;
        }
        if j - i >= 2 {
            items.push(Item { from: i + 1, to: j, text: format!("{} (x{}, lines {}-{})", lines[i], j - i, i + 1, j), critical: crit });
            i = j;
            continue;
        }
        // runs of non-critical lines that differ only in numbers (progress counters, timestamps)
        if !crit {
            let key = digits_normalized(lines[i]);
            let mut k = i + 1;
            while k < n && !is_critical(lines[k]) && digits_normalized(lines[k]) == key {
                k += 1;
            }
            if k - i >= 4 {
                items.push(Item { from: i + 1, to: i + 1, text: lines[i].to_string(), critical: false });
                items.push(Item {
                    from: i + 2,
                    to: k - 1,
                    text: format!(
                        "[... {} similar lines (numbers differ), lines {}-{}; retrieve_output {{\"id\":\"{}\",\"from_line\":{},\"to_line\":{}}} ...]",
                        k - i - 2,
                        i + 2,
                        k - 1,
                        id,
                        i + 2,
                        k - 1
                    ),
                    critical: false,
                });
                items.push(Item { from: k, to: k, text: lines[k - 1].to_string(), critical: false });
                i = k;
                continue;
            }
        }
        items.push(Item { from: i + 1, to: i + 1, text: lines[i].to_string(), critical: crit });
        i += 1;
    }
    let size = |its: &[&Item]| its.iter().map(|x| x.text.len() + 1).sum::<usize>();
    let all: Vec<&Item> = items.iter().collect();
    let mut keep: Vec<bool> = vec![true; items.len()];
    if size(&all) > max_bytes {
        // Over budget: keep the head, the tail and every critical item; elide the rest with a marker saying which lines and how to fetch them.
        let crit_bytes: usize = items.iter().filter(|x| x.critical).map(|x| x.text.len() + 1).sum();
        if crit_bytes * 100 > max_bytes * 60 {
            return None; // the lines that must survive do not leave room for anything else
        }
        let budget = max_bytes.saturating_sub(crit_bytes + 200);
        let (mut head_b, mut tail_b) = (0usize, 0usize);
        keep = items.iter().map(|x| x.critical).collect();
        let mut a = 0;
        while a < items.len() && head_b + items[a].text.len() + 1 <= budget / 3 {
            keep[a] = true;
            head_b += items[a].text.len() + 1;
            a += 1;
        }
        let mut b = items.len();
        while b > a && tail_b + items[b - 1].text.len() + 1 <= budget * 2 / 3 - head_b.min(budget / 3) {
            keep[b - 1] = true;
            tail_b += items[b - 1].text.len() + 1;
            b -= 1;
        }
    }
    let mut out: Vec<String> = Vec::new();
    let mut gap: Option<(usize, usize)> = None;
    let flush = |gap: &mut Option<(usize, usize)>, out: &mut Vec<String>| {
        if let Some((f, t)) = gap.take() {
            out.push(format!("[... lines {}-{} omitted; retrieve_output {{\"id\":\"{}\",\"from_line\":{},\"to_line\":{}}} ...]", f, t, id, f, t));
        }
    };
    for (idx, it) in items.iter().enumerate() {
        if keep[idx] {
            flush(&mut gap, &mut out);
            out.push(it.text.clone());
        } else {
            gap = Some(match gap {
                Some((f, _)) => (f, it.to),
                None => (it.from, it.to),
            });
        }
    }
    flush(&mut gap, &mut out);
    let shortened = out.join("\n");
    // Verify: every critical line of the original is present verbatim; refuse a result that is over budget or saves too little.
    for l in lines.iter().filter(|l| is_critical(l)) {
        if !shortened.contains(*l) {
            return None;
        }
    }
    if shortened.len() > max_bytes || shortened.len() * 100 > text.len() * (100 - MIN_SAVING_PERCENT) {
        return None;
    }
    Some(Shortened { text: shortened, original_bytes: text.len() })
}

/// Lines `from..=to` (1-based) of `text`, numbered, at most `limit` lines; `contains` keeps only lines with that text.
pub fn slice_lines(text: &str, from: usize, to: usize, contains: Option<&str>, limit: usize) -> (String, usize, bool) {
    let total = text.split('\n').count();
    let mut out = Vec::new();
    let mut more = false;
    for (i, l) in text.split('\n').enumerate() {
        let no = i + 1;
        if no < from.max(1) || no > to {
            continue;
        }
        if let Some(c) = contains {
            if !l.contains(c) {
                continue;
            }
        }
        if out.len() >= limit {
            more = true;
            break;
        }
        out.push(format!("{:>6}  {}", no, l));
    }
    (out.join("\n"), total, more)
}

/// What the model receives for a tool result `v`. For command output (`log_like`) the long text fields (`stdout`, `stderr`) are shortened
/// one by one, each kept whole under its own id; if the result still does not fit, or it is anything else, `shape` decides on the
/// serialized text. A result that fits is returned untouched.
pub fn shape_json_result(v: &crate::json::Value, max_bytes: usize, log_like: bool, enabled: bool, cut: impl Fn(&str, usize) -> String + Copy) -> String {
    let full = crate::json::to_string(v);
    if !enabled || full.len() <= max_bytes {
        return shape(&full, max_bytes, false, enabled, cut);
    }
    if log_like && v.as_object().is_some() {
        let mut changed = v.clone();
        let mut any = false;
        let per_field = max_bytes / 2;
        for key in ["stdout", "stderr"] {
            let Some(text) = v.get(key).and_then(|x| x.as_str()) else { continue };
            if text.len() <= 1024 {
                continue;
            }
            let id = put(text);
            match shorten_log(text, per_field.saturating_sub(160), &id) {
                Some(s) => {
                    changed = changed.with(
                        key,
                        crate::json::Value::str(&format!(
                            "{}
[full {} kept as {}: retrieve_output {{\"id\":\"{}\",\"from_line\":N,\"to_line\":M}}]",
                            s.text, key, id, id
                        )),
                    );
                    any = true;
                }
                None => lock(&STATS).refused += 1,
            }
        }
        if any {
            let out = crate::json::to_string(&changed);
            if out.len() <= max_bytes {
                let mut st = lock(&STATS);
                st.handled += 1;
                st.shortened += 1;
                st.original_bytes += full.len() as u64;
                st.shaped_bytes += out.len() as u64;
                return out;
            }
        }
    }
    shape(&full, max_bytes, false, enabled, cut)
}

/// What the model receives for a result of `tool` whose serialized text `full` is over `max_bytes`.
///
/// `log_like` says whether shortening is allowed (command output); everything else is only cut and referenced. The original is always kept.
/// With `enabled` false nothing is stored or changed beyond the old cut-off, which is exactly the behaviour from before NACL.
pub fn shape(full: &str, max_bytes: usize, log_like: bool, enabled: bool, cut: impl Fn(&str, usize) -> String) -> String {
    if !enabled || full.len() <= max_bytes {
        return if full.len() <= max_bytes { full.to_string() } else { cut(full, max_bytes) };
    }
    let id = put(full);
    let mut st = lock(&STATS);
    st.handled += 1;
    st.original_bytes += full.len() as u64;
    drop(st);
    let note = format!("\n[full output kept as {}: retrieve_output {{\"id\":\"{}\",\"from_line\":N,\"to_line\":M}} or {{\"id\":\"{}\",\"contains\":\"text\"}}]", id, id, id);
    if log_like {
        match shorten_log(full, max_bytes.saturating_sub(note.len()), &id) {
            Some(s) => {
                let out = format!("{}{}", s.text, note);
                let mut st = lock(&STATS);
                st.shortened += 1;
                st.shaped_bytes += out.len() as u64;
                return out;
            }
            None => lock(&STATS).refused += 1,
        }
    }
    let out = format!("{}{}", cut(full, max_bytes.saturating_sub(note.len())), note);
    lock(&STATS).shaped_bytes += out.len() as u64;
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The store and the counters are process-wide: tests that use them take turns.
    static TURN: Mutex<()> = Mutex::new(());

    fn cut(s: &str, max: usize) -> String {
        let mut e = max.min(s.len());
        while !s.is_char_boundary(e) {
            e -= 1;
        }
        format!("{}...[cut]", &s[..e])
    }

    fn build_log() -> String {
        let mut v = vec!["Build started...".to_string()];
        for i in 0..400 {
            v.push(format!("Compiling package-{} v0.{}.0", i, i));
        }
        v.push("warning: unused variable `x` in src/lib.rs:12".into());
        for _ in 0..50 {
            v.push("Checking dependencies...".into());
        }
        v.push("error[E0308]: mismatched types at src/main.rs:41:9".into());
        for i in 0..200 {
            v.push(format!("progress {}%", i % 100));
        }
        v.push("Build finished with 1 error".into());
        v.join("\n")
    }

    #[test]
    fn a_long_log_shrinks_but_every_error_and_warning_survives_verbatim() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let log = build_log();
        let s = shorten_log(&log, 3000, "out-9").expect("shortened");
        assert!(s.text.len() <= 3000 && s.text.len() < log.len() / 3, "{} -> {}", log.len(), s.text.len());
        for l in log.lines().filter(|l| is_critical(l)) {
            assert!(s.text.contains(l), "lost: {}", l);
        }
        assert!(s.text.contains("Build started...") && s.text.contains("Build finished with 1 error"), "head and tail are kept");
        assert!(s.text.contains("retrieve_output"), "the markers say how to get the rest");
        assert!(s.text.contains("(x50, lines"), "identical lines are counted: {}", s.text);
    }

    #[test]
    fn it_refuses_instead_of_dropping_a_critical_line_or_saving_little() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        // so many errors that they alone do not fit
        let errs: Vec<String> = (0..300).map(|i| format!("error: something broke in file{}.rs at line {}", i, i)).collect();
        assert!(shorten_log(&errs.join("\n"), 2000, "o").is_none());
        // short text, or text that is already tight, is left alone
        assert!(shorten_log("a\nb\nc", 100, "o").is_none());
        let words = ["alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel", "india", "juliet", "kilo", "lima", "mike", "november", "oscar", "papa"];
        let tight: Vec<String> =
            (0..40).map(|i| format!("{} {} {} line", words[i % 16], words[(i * 7 + 3) % 16], words[(i * 5 + 1) % 16])).enumerate().map(|(i, s)| format!("{}{}", s, "x".repeat(i % 3))).collect();
        assert!(shorten_log(&tight.join("\n"), 100_000, "o").is_none(), "nothing to save: refused");
    }

    #[test]
    fn the_original_is_always_retrievable_exactly() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        clear();
        let log = build_log();
        let out = shape(&log, 3000, true, true, cut);
        let id = out.split("kept as ").nth(1).unwrap().split(':').next().unwrap().to_string();
        assert_eq!(get(&id).unwrap(), log, "byte for byte");
        let (part, total, more) = slice_lines(&get(&id).unwrap(), 402, 404, None, 10);
        assert!(part.contains("warning: unused variable") && total > 600 && !more);
        let (hits, _, _) = slice_lines(&log, 1, usize::MAX, Some("error[E0308]"), 10);
        assert_eq!(hits.lines().count(), 1);
    }

    #[test]
    fn code_and_json_are_never_rewritten_only_cut_and_referenced_and_disabled_means_the_old_behaviour() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        clear();
        reset_stats();
        let code = (0..500).map(|i| format!("fn f{}() {{ println!(\"{}\"); }}", i, i)).collect::<Vec<_>>().join("\n");
        let out = shape(&code, 2000, false, true, cut);
        assert!(out.starts_with(&code[..1500]), "the start of the code is untouched");
        assert!(out.contains("...[cut]") && out.contains("retrieve_output"));
        let st = stats();
        assert_eq!((st.handled, st.shortened), (1, 0));
        // disabled: exactly the old cut-off, nothing stored
        let before = ids().len();
        let off = shape(&code, 2000, true, false, cut);
        assert_eq!(off, cut(&code, 2000));
        assert_eq!(ids().len(), before);
        // small results are untouched
        assert_eq!(shape("small", 2000, true, true, cut), "small");
    }

    #[test]
    fn the_store_is_bounded() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        clear();
        for i in 0..(MAX_ENTRIES + 10) {
            put(&format!("entry {}", i));
        }
        assert_eq!(ids().len(), MAX_ENTRIES);
        assert!(get("out-1").is_none() || ids()[0] != "out-1");
    }
}
