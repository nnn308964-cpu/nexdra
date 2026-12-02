//! Property and fuzz tests with a tiny deterministic generator (no dependencies). They do not replace a coverage-guided
//! fuzzer: they throw tens of thousands of structured and mutated inputs at the parsers and the command analysis and
//! check properties. The seed is printed on failure; set NEXDRA_FUZZ_SEED to reproduce and NEXDRA_FUZZ_ITERS to scale.

use nexdra_kernel::json::{self, Value};
use nexdra_kernel::permissions::analyze_command;
use nexdra_kernel::protocol;
use std::collections::BTreeMap;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545F4914F6CDD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
    fn pick<'a, T>(&mut self, xs: &'a [T]) -> &'a T {
        &xs[self.below(xs.len())]
    }
}

fn seed() -> u64 {
    std::env::var("NEXDRA_FUZZ_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(0x5EED_0001)
}
fn iters(default: usize) -> usize {
    std::env::var("NEXDRA_FUZZ_ITERS").ok().and_then(|s| s.parse().ok()).unwrap_or(default)
}

fn rand_string(r: &mut Rng) -> String {
    const POOL: [&str; 22] = ["a", "Z", "0", " ", "\"", "\\", "/", "\n", "\t", "é", "مهمة", "😀", "\u{0}", "\u{7f}", "{", "}", "[", "]", ":", ",", "\u{2028}", "x"];
    (0..r.below(12)).map(|_| *r.pick(&POOL)).collect()
}

fn rand_value(r: &mut Rng, depth: usize) -> Value {
    match r.below(if depth > 4 { 4 } else { 6 }) {
        0 => Value::Null,
        1 => Value::Bool(r.below(2) == 0),
        2 => Value::Num(*r.pick(&[0.0, 1.0, -1.0, 0.5, 1e10, -2.5e-7, 123456789.0, 42.0])),
        3 => Value::Str(rand_string(r)),
        4 => Value::Arr((0..r.below(4)).map(|_| rand_value(r, depth + 1)).collect()),
        _ => {
            let mut m = BTreeMap::new();
            for _ in 0..r.below(4) {
                m.insert(rand_string(r), rand_value(r, depth + 1));
            }
            Value::Obj(m)
        }
    }
}

#[test]
fn json_values_survive_a_round_trip() {
    let s = seed();
    let mut r = Rng(s);
    for i in 0..iters(20_000) {
        let v = rand_value(&mut r, 0);
        let text = json::to_string(&v);
        match json::parse(&text) {
            Ok(back) => assert_eq!(back, v, "seed {} iteration {}: {}", s, i, text),
            Err(e) => panic!("seed {} iteration {}: could not parse our own output {:?}: {}", s, i, text, e),
        }
        assert!(!text.contains('\n'), "seed {}: one value must stay one line (JSON Lines): {:?}", s, text);
    }
}

#[test]
fn mutated_and_random_json_never_panics_and_ok_results_reserialize() {
    let s = seed();
    let mut r = Rng(s ^ 0xABCD);
    for i in 0..iters(30_000) {
        let base = json::to_string(&rand_value(&mut r, 0));
        let mut bytes: Vec<u8> = base.into_bytes();
        for _ in 0..r.below(4) {
            if bytes.is_empty() {
                break;
            }
            let at = r.below(bytes.len());
            match r.below(4) {
                0 => bytes[at] = r.next() as u8,
                1 => {
                    bytes.remove(at);
                }
                2 => bytes.insert(at, *r.pick(&[b'{', b'}', b'"', b'\\', b'[', b',', 0u8, 0xff])),
                _ => bytes.truncate(at),
            }
        }
        let text = String::from_utf8_lossy(&bytes).to_string();
        if let Ok(v) = json::parse(&text) {
            let again = json::parse(&json::to_string(&v)).unwrap_or_else(|e| panic!("seed {} iteration {}: accepted {:?} but cannot re-read its output: {}", s, i, text, e));
            assert_eq!(again, v, "seed {} iteration {}", s, i);
        }
        let _ = protocol::decode(&text); // must return, never panic
    }
}

#[test]
fn deeply_nested_input_is_refused_not_a_stack_overflow() {
    for depth in [100usize, 1_000, 10_000, 100_000] {
        let text = format!("{}{}", "[".repeat(depth), "]".repeat(depth));
        let handle = std::thread::Builder::new().stack_size(256 * 1024).spawn(move || json::parse(&text).is_ok()).unwrap();
        // Either answer is acceptable; crashing the thread is not.
        handle.join().unwrap_or_else(|_| panic!("parser overflowed the stack at depth {}", depth));
    }
}

#[test]
fn command_analysis_never_panics_and_never_calls_hidden_behaviour_auto_approvable() {
    let s = seed();
    let mut r = Rng(s ^ 0x1234);
    let progs = ["cargo", "python3", "node", "make", "ls", "cat", "rm", "curl", "bash", "sh", "git", "pip", "npm", "mytool", "echo", "sudo", "dd", "tar"];
    let args = [
        "test",
        "build",
        "--release",
        "-c",
        "-e",
        "x.py",
        "../x",
        "/etc/passwd",
        "~/x",
        "$HOME",
        "`id`",
        "$(id)",
        "*.rs",
        "a b",
        "'q'",
        "\"d\"",
        "--manifest-path=/x",
        "-f",
        ">",
        ">>",
        "<",
        "|",
        "&&",
        "||",
        ";",
        "&",
        "\n",
        "-rf",
        "=",
        "FOO=1",
        "\\",
        "\u{0}",
        "é",
        "مهمة",
    ];
    for i in 0..iters(40_000) {
        let mut cmd = String::new();
        for _ in 0..(1 + r.below(3)) {
            if !cmd.is_empty() {
                cmd.push_str(r.pick(&[" ; ", " && ", " | ", " || ", " & ", "\n"]));
            }
            cmd.push_str(r.pick(&progs));
            for _ in 0..r.below(5) {
                cmd.push(' ');
                cmd.push_str(r.pick(&args));
            }
        }
        let a = analyze_command(&cmd);
        let cmd = cmd.replace("\\\n", " "); // an escaped newline is a line continuation, not a separator
                                            // Property 1: dev_only commands contain nothing that hides behaviour.
        if a.dev_only {
            for bad in ["$(", "`", "$", "~", "*", "?", ">", "<", "\u{0}"] {
                assert!(!cmd.contains(bad), "seed {} iteration {}: {:?} is dev_only but contains {:?}", s, i, cmd, bad);
            }
            // Property 2: every segment program is a known build/test tool.
            let known = ["cargo", "python3", "node", "make", "ls", "cat", "echo"];
            for seg in cmd.split([';', '&', '|', '\n']) {
                let toks: Vec<&str> = seg.split_whitespace().collect();
                if toks.first().is_some_and(|p| ["cargo", "python3", "node", "make"].contains(p)) {
                    for t in &toks[1..] {
                        assert!(!["-c", "-e", "-p", "-"].contains(t), "seed {} iteration {}: {:?} is dev_only with inline code flag {:?}", s, i, cmd, t);
                    }
                }
            }
            for seg in cmd.split([';', '&', '|']) {
                if let Some(p) = seg.split_whitespace().next() {
                    assert!(known.contains(&p), "seed {} iteration {}: {:?} is dev_only with program {:?}", s, i, cmd, p);
                }
            }
        }
        // Property 3: dev_only and all_safe are mutually exclusive, and dev_only implies opaque.
        assert!(!(a.dev_only && a.all_safe), "seed {} iteration {}: {:?}", s, i, cmd);
        assert!(!a.dev_only || a.implied.is_empty(), "seed {} iteration {}: {:?} is dev_only but implies {:?}", s, i, cmd, a.implied);
        assert!(!a.dev_only || a.opaque, "seed {} iteration {}: {:?}", s, i, cmd);
        // Property 4: a command running rm/curl/sudo/pip/npm/dd/tar must not be dev_only or all_safe.
        for risky in ["rm", "curl", "sudo", "pip", "npm", "dd", "tar", "bash", "sh"] {
            let has = cmd.split([';', '&', '|', '\n']).any(|seg| seg.split_whitespace().next() == Some(risky));
            if has {
                assert!(!a.dev_only && !a.all_safe, "seed {} iteration {}: {:?} contains {} but was judged benign", s, i, cmd, risky);
            }
        }
    }
}
