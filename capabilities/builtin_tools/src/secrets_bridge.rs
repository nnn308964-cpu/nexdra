//! Using a stored secret in a shell command WITHOUT the model ever seeing it.
//!
//! The agent writes `{{secret:NAME}}` where a credential belongs (`curl -H "Authorization: Bearer {{secret:GITHUB}}" ...`). The
//! permission engine and the person see the command with the placeholder, never a value. Only when the approved command runs does
//! this module look the value up in the vault the host gave it, and it hands it to the command as an ENVIRONMENT VARIABLE
//! (`NEXDRA_SECRET_<NAME>`), rewriting the placeholder to `${NEXDRA_SECRET_<NAME>}`. Nothing is pasted into the command text, so a value
//! can neither break the quoting nor appear in a process listing or in saved command history. Because the shell expands it, the
//! placeholder must be where a variable expands: inside double quotes or unquoted, NOT inside single quotes.
//!
//! The value is then removed from what the command prints: every occurrence of every stored value in stdout and stderr, however the
//! output is split into chunks, is replaced with `[redacted]` before the model, the screen or an artifact file sees it.
//!
//! Limits (read before relying on it): a command that TRANSFORMS the value before printing it (base64, reversing, splitting, hex) is
//! not caught by the output filter; a command that sends the value to a network host does so (the command itself needs approval and,
//! under the sandbox, network access); values shorter than 4 bytes are not filtered (too many false matches); only the `sh` Shell tool
//! expands placeholders; and without a vault (`set_source` never called, or no OpenSSL) a placeholder is refused, never left in place.

use std::sync::{Arc, Mutex};

/// Where the host's vault is reached from. The host implements it over its vault; this crate never opens one.
pub trait SecretSource: Send + Sync {
    /// The value of `alias`, if there is one.
    fn get(&self, alias: &str) -> Option<String>;
    /// Every stored value (for the output filter).
    fn values(&self) -> Vec<String>;
}

static SOURCE: Mutex<Option<Arc<dyn SecretSource>>> = Mutex::new(None);

pub fn set_source(s: Option<Arc<dyn SecretSource>>) {
    *SOURCE.lock().unwrap_or_else(|e| e.into_inner()) = s;
}

fn source() -> Option<Arc<dyn SecretSource>> {
    SOURCE.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

const OPEN: &str = "{{secret:";
const CLOSE: &str = "}}";

fn valid_alias(a: &str) -> bool {
    !a.is_empty() && a.len() <= 48 && a.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// The environment variable that carries an alias.
pub fn env_name(alias: &str) -> String {
    format!("NEXDRA_SECRET_{}", alias.to_ascii_uppercase().replace('-', "_"))
}

/// The aliases a command names, in order, without repeats. An invalid name (`{{secret:}}`, spaces, too long) is an error.
pub fn placeholders(command: &str) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = command;
    while let Some(i) = rest.find(OPEN) {
        let after = &rest[i + OPEN.len()..];
        let end = after.find(CLOSE).ok_or("a {{secret:...}} placeholder is not closed")?;
        let name = &after[..end];
        if !valid_alias(name) {
            return Err(format!("'{}' is not a secret name (1-48 letters, digits, `_` or `-`)", name.chars().take(60).collect::<String>()));
        }
        if !out.iter().any(|n| n == name) {
            out.push(name.to_string());
        }
        rest = &after[end + CLOSE.len()..];
    }
    Ok(out)
}

/// The command with every placeholder rewritten to its environment variable, and the (variable, value) pairs to set. `Err` when a
/// name has no stored value or there is no vault: the command must not run.
pub fn expand(command: &str) -> Result<(String, Vec<(String, String)>), String> {
    let names = placeholders(command)?;
    if names.is_empty() {
        return Ok((command.to_string(), Vec::new()));
    }
    let Some(src) = source() else { return Err("the command uses {{secret:...}} but no secret vault is available in this session (OpenSSL missing or the vault is damaged); it was NOT run".into()) };
    let mut env = Vec::new();
    let mut text = command.to_string();
    for n in &names {
        let Some(v) = src.get(n) else { return Err(format!("there is no stored secret named '{}'; the command was NOT run. The person stores one with: nexdra secrets set {}", n, n)) };
        text = text.replace(&format!("{}{}{}", OPEN, n, CLOSE), &format!("${{{}}}", env_name(n)));
        env.push((env_name(n), v));
    }
    Ok((text, env))
}

/// Replaces stored values in a stream of output chunks. Feed every chunk to `filter`, then call `finish`: a value split across two
/// chunks is still found, because the last `longest - 1` bytes are held back until the next chunk shows what follows them.
pub struct Redactor {
    values: Vec<Vec<u8>>,
    keep: usize,
    carry: Vec<u8>,
}

pub const MARK: &[u8] = b"[redacted]";

impl Redactor {
    /// `None` when there is nothing to hide (no vault, or no value of 4 bytes or more).
    pub fn current() -> Option<Redactor> {
        let vals: Vec<Vec<u8>> = source()?.values().into_iter().filter(|v| v.len() >= 4).map(String::into_bytes).collect();
        Self::from_values(vals)
    }

    pub fn from_values(mut values: Vec<Vec<u8>>) -> Option<Redactor> {
        values.sort_by_key(|v| std::cmp::Reverse(v.len())); // the longest value first, so a value that contains another is hidden whole
        values.dedup();
        let longest = values.first()?.len();
        Some(Redactor { values, keep: longest - 1, carry: Vec::new() })
    }

    fn replace_all(&self, buf: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(buf.len());
        let mut i = 0;
        'outer: while i < buf.len() {
            for v in &self.values {
                if buf[i..].starts_with(v) {
                    out.extend_from_slice(MARK);
                    i += v.len();
                    continue 'outer;
                }
            }
            out.push(buf[i]);
            i += 1;
        }
        out
    }

    /// The part of `chunk` that is safe to pass on now.
    pub fn filter(&mut self, chunk: &[u8]) -> Vec<u8> {
        let mut buf = std::mem::take(&mut self.carry);
        buf.extend_from_slice(chunk);
        if buf.len() <= self.keep {
            self.carry = buf;
            return Vec::new();
        }
        // Everything except the last `keep` bytes is final; a value that starts in the final part ends inside `buf`.
        let cut = buf.len() - self.keep;
        let mut done = Vec::new();
        let mut i = 0;
        'outer: while i < cut {
            for v in &self.values {
                if buf[i..].starts_with(v) {
                    done.extend_from_slice(MARK);
                    i += v.len();
                    continue 'outer;
                }
            }
            done.push(buf[i]);
            i += 1;
        }
        self.carry = buf[i.min(buf.len())..].to_vec();
        done
    }

    /// What was held back, filtered. Call once, at the end of the stream.
    pub fn finish(&mut self) -> Vec<u8> {
        let rest = std::mem::take(&mut self.carry);
        self.replace_all(&rest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    struct Fake(BTreeMap<String, String>);
    impl SecretSource for Fake {
        fn get(&self, a: &str) -> Option<String> {
            self.0.get(a).cloned()
        }
        fn values(&self) -> Vec<String> {
            self.0.values().cloned().collect()
        }
    }

    fn feed(r: &mut Redactor, chunks: &[&[u8]]) -> Vec<u8> {
        let mut out = Vec::new();
        for c in chunks {
            out.extend(r.filter(c));
        }
        out.extend(r.finish());
        out
    }

    #[test]
    fn placeholders_are_found_validated_and_deduplicated() {
        assert_eq!(placeholders("curl -H \"A: {{secret:GITHUB}}\" -d {{secret:api-key}} {{secret:GITHUB}}").unwrap(), vec!["GITHUB", "api-key"]);
        assert!(placeholders("echo hi").unwrap().is_empty());
        for bad in ["{{secret:}}", "{{secret:a b}}", "{{secret:x", "{{secret:../etc}}"] {
            assert!(placeholders(bad).is_err(), "{}", bad);
        }
        assert_eq!(env_name("api-key"), "NEXDRA_SECRET_API_KEY");
    }

    #[test]
    fn expansion_rewrites_to_an_environment_variable_and_never_puts_the_value_in_the_command() {
        // One test function: the source is process-wide.
        set_source(None);
        assert!(expand("echo {{secret:X}}").unwrap_err().contains("NOT run"), "no vault: refused, never left in place");
        assert_eq!(expand("echo plain").unwrap().0, "echo plain");
        set_source(Some(Arc::new(Fake([("GITHUB".to_string(), "tok-with-\"quotes\"-and-$dollar".to_string())].into()))));
        let (text, env) = expand("curl -H \"Authorization: Bearer {{secret:GITHUB}}\" https://x").unwrap();
        assert_eq!(text, "curl -H \"Authorization: Bearer ${NEXDRA_SECRET_GITHUB}\" https://x");
        assert!(!text.contains("tok-with"), "the value is not in the command text");
        assert_eq!(env, vec![("NEXDRA_SECRET_GITHUB".to_string(), "tok-with-\"quotes\"-and-$dollar".to_string())]);
        assert!(expand("echo {{secret:MISSING}}").unwrap_err().contains("no stored secret named 'MISSING'"));
        let r = Redactor::current().unwrap();
        assert_eq!(r.keep, "tok-with-\"quotes\"-and-$dollar".len() - 1);
        set_source(None);
        assert!(Redactor::current().is_none());
    }

    #[test]
    fn a_value_is_hidden_wherever_it_appears_even_when_the_output_is_cut_inside_it() {
        let mk = || Redactor::from_values(vec![b"s3cr3t-value".to_vec()]).unwrap();
        let whole = b"before s3cr3t-value after\n";
        assert_eq!(feed(&mut mk(), &[whole]), b"before [redacted] after\n");
        // every possible cut of the same output gives the same result
        for cut in 0..=whole.len() {
            let (a, b) = whole.split_at(cut);
            assert_eq!(feed(&mut mk(), &[a, b]), b"before [redacted] after\n", "cut at {}", cut);
        }
        // one byte at a time
        let bytes: Vec<&[u8]> = whole.chunks(1).collect();
        assert_eq!(feed(&mut mk(), &bytes), b"before [redacted] after\n");
        // twice in a row, and at the very start and end
        assert_eq!(feed(&mut mk(), &[b"s3cr3t-values3cr3t-value"]), b"[redacted][redacted]");
        assert_eq!(feed(&mut mk(), &[b"nothing to hide here"]), b"nothing to hide here");
        assert_eq!(feed(&mut mk(), &[b""]), b"");
    }

    #[test]
    fn a_longer_value_that_contains_a_shorter_one_is_hidden_whole() {
        let mut r = Redactor::from_values(vec![b"abcd".to_vec(), b"abcdefgh".to_vec()]).unwrap();
        assert_eq!(feed(&mut r, &[b"x abcdefgh y"]), b"x [redacted] y");
    }

    #[test]
    fn nothing_is_hidden_when_there_is_nothing_stored() {
        assert!(Redactor::from_values(vec![]).is_none());
    }
}
