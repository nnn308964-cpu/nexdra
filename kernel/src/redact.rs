//! Secret redaction for text that is about to be stored (conversation snapshots, checkpoints) or that is already stored.
//!
//! This is a best-effort PATTERN filter, not a guarantee: it removes well-known credential shapes (provider API keys, GitHub
//! and cloud tokens, JWTs, `Bearer` tokens, PEM private keys, credentials inside URLs, and `password=...`-style assignments).
//! A secret with no recognisable shape (a short free-form password typed in prose) is NOT found. Secrets that the project
//! manages itself are referenced by alias and never reach a transcript in the first place (see `runtime/resources/src/secrets.rs`).
//!
//! No third-party code: plain byte scanning over the Rust standard library.

use crate::json::Value;
use std::collections::BTreeMap;

/// What replaces a removed secret.
pub const MARK: &str = "[REDACTED]";

/// Result of redacting one text.
#[derive(Debug, Clone, PartialEq)]
pub struct Redacted {
    pub text: String,
    /// How many secrets were replaced.
    pub count: usize,
}

fn is_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'=' | b'/' | b'+' | b'~')
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')
}

fn run_len(bytes: &[u8], from: usize, pred: fn(u8) -> bool) -> usize {
    bytes[from..].iter().take_while(|b| pred(**b)).count()
}

/// Token prefixes with the minimum number of token characters that must follow for a match.
const PREFIXES: &[(&str, usize)] = &[
    ("sk-ant-", 20),
    ("sk-proj-", 20),
    ("sk-", 24),
    ("ghp_", 30),
    ("gho_", 30),
    ("ghu_", 30),
    ("ghs_", 30),
    ("ghr_", 30),
    ("github_pat_", 30),
    ("glpat-", 18),
    ("xoxb-", 20),
    ("xoxp-", 20),
    ("xoxa-", 20),
    ("xoxr-", 20),
    ("xoxs-", 20),
    ("hf_", 30),
    ("AIza", 30),
    ("AKIA", 16),
    ("ASIA", 16),
    ("npm_", 30),
    ("pypi-", 30),
];

fn matches_at(bytes: &[u8], i: usize, pat: &str) -> bool {
    bytes.len() >= i + pat.len() && &bytes[i..i + pat.len()] == pat.as_bytes()
}

/// Length of a secret that starts exactly at `i`, if one does.
fn token_at(bytes: &[u8], i: usize) -> Option<usize> {
    // The match must start a word: `risk-assessment-for-the-team` contains `sk-` but is not a key. // audit-allow: deliberate fake value (test fixture)
    if i > 0 && is_ident_byte(bytes[i - 1]) {
        return None;
    }
    for (prefix, min_rest) in PREFIXES {
        if matches_at(bytes, i, prefix) {
            let rest = run_len(bytes, i + prefix.len(), is_token_byte);
            if rest >= *min_rest {
                return Some(prefix.len() + rest);
            }
        }
    }
    // JSON web token: three base64url parts, the first two starting with `eyJ`.
    if matches_at(bytes, i, "eyJ") {
        let a = run_len(bytes, i, |b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        if a >= 10 && bytes.get(i + a) == Some(&b'.') {
            let b2 = run_len(bytes, i + a + 1, |b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
            if b2 >= 10 && bytes.get(i + a + 1 + b2) == Some(&b'.') {
                let c = run_len(bytes, i + a + b2 + 2, |b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
                return Some(a + b2 + 2 + c);
            }
        }
    }
    None
}

/// `-----BEGIN ... PRIVATE KEY-----` up to the matching END line (or the end of the text when it is cut off).
fn pem_at(text: &str, i: usize) -> Option<usize> {
    let rest = &text[i..];
    if !rest.starts_with("-----BEGIN ") {
        return None;
    }
    let header_end = rest.find("-----\n").or_else(|| rest[11..].find("-----").map(|p| p + 11))?;
    let header = &rest[..header_end];
    if !header.contains("PRIVATE KEY") {
        return None;
    }
    match rest.find("-----END ") {
        Some(e) => {
            let after = &rest[e + 9..];
            let close = after.find("-----").map(|p| e + 9 + p + 5).unwrap_or(rest.len());
            Some(close)
        }
        None => Some(rest.len()),
    }
}

const SENSITIVE_WORDS: &[&str] = &["password", "passwd", "passphrase", "secret", "api_key", "apikey", "api-key", "token", "authorization", "credential", "private_key"];

/// `name = value`, `name: value`, `"name": "value"` where `name` contains a sensitive word: the span of the value.
fn assignment_value_at(text: &str, i: usize) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    if i > 0 && is_ident_byte(bytes[i - 1]) {
        return None; // only at the start of an identifier
    }
    let ident = run_len(bytes, i, is_ident_byte);
    if ident == 0 {
        return None;
    }
    let name = text[i..i + ident].to_ascii_lowercase();
    // `max_tokens`, `tokens_used`, `token_count` are counters, not credentials.
    if !SENSITIVE_WORDS.iter().any(|w| name.contains(w)) || name.contains("tokens") || name.contains("token_count") || name.contains("token_limit") {
        return None;
    }
    let mut p = i + ident;
    if bytes.get(p) == Some(&b'"') || bytes.get(p) == Some(&b'\'') {
        p += 1; // closing quote of a JSON key
    }
    while bytes.get(p) == Some(&b' ') {
        p += 1;
    }
    if !matches!(bytes.get(p), Some(b'=') | Some(b':')) {
        return None;
    }
    p += 1;
    while matches!(bytes.get(p), Some(b' ') | Some(b'\t')) {
        p += 1;
    }
    let quote = match bytes.get(p) {
        Some(q @ (b'"' | b'\'')) => {
            p += 1;
            Some(*q)
        }
        _ => None,
    };
    let start = p;
    let end = match quote {
        Some(q) => start + bytes[start..].iter().take_while(|b| **b != q && **b != b'\n').count(),
        None => start + bytes[start..].iter().take_while(|b| !b.is_ascii_whitespace() && !matches!(**b, b'"' | b'\'' | b',' | b';' | b'&' | b')' | b'}' | b']')).count(),
    };
    let value = &text[start..end];
    // A value that looks like a credential: long enough, with a letter and a digit or symbol. This keeps prose such as
    // `token: budget exceeded` and counters such as `token_limit: 4096` alone; a short or all-letters password is missed.
    let letters = value.bytes().any(|b| b.is_ascii_alphabetic());
    let other = value.bytes().any(|b| !b.is_ascii_alphabetic());
    if end > start && value.len() >= 8 && letters && other && !value.starts_with("[REDACTED") && !value.starts_with("<") && !value.starts_with("{{") && !value.starts_with("$") {
        Some((start, end))
    } else {
        None
    }
}

/// `scheme://user:password@host` -> span of `password`.
fn url_password_at(text: &str, i: usize) -> Option<(usize, usize)> {
    let rest = &text[i..];
    let scheme_end = rest.find("://")?;
    if scheme_end == 0 || scheme_end > 12 || !rest[..scheme_end].bytes().all(|b| b.is_ascii_alphabetic() || b == b'+') {
        return None;
    }
    if i > 0 && text.as_bytes()[i - 1].is_ascii_alphabetic() {
        return None;
    }
    let after = &rest[scheme_end + 3..];
    let stop = after.find(|c: char| c == '/' || c.is_whitespace() || c == '"' || c == '\'').unwrap_or(after.len());
    let authority = &after[..stop];
    let at = authority.rfind('@')?;
    let (user, host_rest) = (&authority[..at], &authority[at..]);
    let colon = user.find(':')?;
    let pw = &user[colon + 1..];
    if pw.is_empty() || host_rest.len() < 2 {
        return None;
    }
    let start = i + scheme_end + 3 + colon + 1;
    Some((start, start + pw.len()))
}

/// Replaces every recognised secret in `text` with [`MARK`].
pub fn redact_text(text: &str) -> Redacted {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut count = 0;
    let mut i = 0;
    while i < text.len() {
        if !text.is_char_boundary(i) {
            i += 1;
            continue;
        }
        let b = bytes[i];
        let hit: Option<(usize, usize)> = if b == b'-' {
            pem_at(text, i).map(|n| (i, i + n))
        } else if b.is_ascii_alphabetic() {
            if let Some(n) = token_at(bytes, i) {
                Some((i, i + n))
            } else if bytes.len() > i + 7 && bytes[i..i + 7].eq_ignore_ascii_case(b"bearer ") && (i == 0 || !is_ident_byte(bytes[i - 1])) {
                let n = run_len(bytes, i + 7, is_token_byte);
                (n >= 16).then_some((i + 7, i + 7 + n))
            } else if let Some(span) = url_password_at(text, i) {
                Some(span)
            } else {
                assignment_value_at(text, i)
            }
        } else {
            None
        };
        match hit {
            Some((s, e)) if e > s => {
                // Copy what was skipped between `i` and the secret (the `Bearer ` or `password=` part), then the mark.
                out.push_str(&text[i..s]);
                out.push_str(MARK);
                count += 1;
                i = e;
            }
            _ => {
                let ch = text[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
                out.push_str(&text[i..i + ch]);
                i += ch;
            }
        }
    }
    Redacted { text: out, count }
}

fn sensitive_key(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    if k.contains("tokens") || k.ends_with("_count") || k.ends_with("_limit") {
        return false;
    }
    ["password", "passwd", "passphrase", "secret", "api_key", "apikey", "authorization", "credential", "private_key"].iter().any(|w| k.contains(w))
        || k == "token"
        || k.ends_with("_token")
        || k.ends_with("-token")
}

/// Redacts every string in a JSON document. A string stored under a key that names a credential (`password`, `api_key`,
/// `access_token`, ...) is replaced as a whole. Returns the cleaned document and the number of replacements.
pub fn redact_value(v: &Value) -> (Value, usize) {
    match v {
        Value::Str(s) => {
            let r = redact_text(s);
            (Value::Str(r.text), r.count)
        }
        Value::Arr(a) => {
            let mut n = 0;
            let items = a
                .iter()
                .map(|x| {
                    let (y, c) = redact_value(x);
                    n += c;
                    y
                })
                .collect();
            (Value::Arr(items), n)
        }
        Value::Obj(m) => {
            let mut n = 0;
            let mut out = BTreeMap::new();
            for (k, x) in m {
                match x {
                    Value::Str(s) if sensitive_key(k) && !s.is_empty() && !s.starts_with(MARK) => {
                        out.insert(k.clone(), Value::Str(MARK.to_string()));
                        n += 1;
                    }
                    _ => {
                        let (y, c) = redact_value(x);
                        n += c;
                        out.insert(k.clone(), y);
                    }
                }
            }
            (Value::Obj(out), n)
        }
        other => (other.clone(), 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(s: &str) -> String {
        redact_text(s).text
    }

    #[test]
    fn provider_and_cloud_tokens_are_removed() {
        let key = format!("sk-ant-{}", "a1B2c3D4".repeat(5));
        assert_eq!(r(&format!("use {} now", key)), "use [REDACTED] now");
        let gh = format!("ghp_{}", "x9Y8".repeat(10));
        assert_eq!(r(&format!("token={}", gh)), "token=[REDACTED]");
        assert_eq!(r("aws AKIAIOSFODNN7EXAMPLE end"), "aws [REDACTED] end"); // audit-allow: deliberate fake value (test fixture)
        let hf = format!("hf_{}", "Ab1".repeat(12));
        assert_eq!(r(&hf), "[REDACTED]");
    }

    #[test]
    fn a_word_that_merely_contains_a_prefix_is_not_a_key() {
        let s = "the risk-assessment-for-the-whole-team-is-ready and task-list-with-many-parts"; // audit-allow: deliberate fake value (test fixture)
        assert_eq!(r(s), s);
    }

    #[test]
    fn bearer_jwt_and_pem_are_removed() {
        assert_eq!(r("Authorization: Bearer abcdefghijklmnop1234"), "Authorization: Bearer [REDACTED]");
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U";
        assert_eq!(r(&format!("jwt {} ok", jwt)), "jwt [REDACTED] ok");
        let pem = "before\n-----BEGIN RSA PRIVATE KEY-----\nMIIEow\nabc\n-----END RSA PRIVATE KEY-----\nafter"; // audit-allow: deliberate fake value (test fixture)
        assert_eq!(r(pem), "before\n[REDACTED]\nafter");
        assert_eq!(r("-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----"), "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----");
    }

    #[test]
    fn assignments_and_url_credentials_are_removed_but_prose_and_counters_are_kept() {
        assert_eq!(r("password=hunter2hunter"), "password=[REDACTED]");
        assert_eq!(r(r#"{"api_key": "abc123def456"}"#), r#"{"api_key": "[REDACTED]"}"#);
        assert_eq!(r("DB_PASSWORD: 'p@ssw0rd!'"), "DB_PASSWORD: '[REDACTED]'");
        assert_eq!(r("clone https://user:s3cretPass@example.com/x.git"), "clone https://user:[REDACTED]@example.com/x.git");
        assert_eq!(r("token: budget exceeded"), "token: budget exceeded");
        assert_eq!(r("max_tokens: 4096 and token_limit=100000"), "max_tokens: 4096 and token_limit=100000");
        assert_eq!(r("password=<your-password>"), "password=<your-password>");
        assert_eq!(r("https://example.com/path and http://localhost:8080/"), "https://example.com/path and http://localhost:8080/");
    }

    #[test]
    fn redaction_is_idempotent_and_counts() {
        let once = redact_text("password=hunter2hunter and Bearer abcdefghijklmnop1234");
        assert_eq!(once.count, 2);
        let twice = redact_text(&once.text);
        assert_eq!(twice.count, 0);
        assert_eq!(twice.text, once.text);
    }

    #[test]
    fn non_ascii_text_is_untouched() {
        let s = "مرحبا بالعالم — password=Zx9!kLm2pQ — ñ";
        assert_eq!(r(s), "مرحبا بالعالم — password=[REDACTED] — ñ");
    }

    #[test]
    fn json_values_are_cleaned_by_content_and_by_key() {
        let v = Value::obj()
            .with("prompt", Value::str("my key is sk-ant-aaaaaaaaaaaaaaaaaaaaaaaaaaaa")) // audit-allow: deliberate fake value (test fixture)
            .with("access_token", Value::str("short"))
            .with("max_tokens", Value::Num(10.0))
            .with("transcript", Value::Arr(vec![Value::obj().with("text", Value::str("Bearer abcdefghijklmnop1234"))]));
        let (c, n) = redact_value(&v);
        assert_eq!(n, 3);
        assert_eq!(c.get("access_token").and_then(|x| x.as_str()), Some(MARK));
        assert_eq!(c.get("prompt").and_then(|x| x.as_str()), Some("my key is [REDACTED]"));
        assert_eq!(c.get("max_tokens").and_then(|x| x.as_i64()), Some(10));
        let (_, again) = redact_value(&c);
        assert_eq!(again, 0);
    }
}
