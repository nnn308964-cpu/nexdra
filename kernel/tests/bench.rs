//! Micro-benchmarks, ignored by default (run: cargo test --release -p nexdra-kernel --test bench -- --ignored --nocapture).
//! Wall-clock numbers depend on the machine; they are for spotting regressions, not for comparing machines.
use nexdra_kernel::json;
use nexdra_kernel::permissions::analyze_command;
use std::time::Instant;

fn report(name: &str, n: usize, start: Instant) {
    let e = start.elapsed();
    println!("BENCH {:<28} {:>9} ops  {:>8.1} ms  {:>10.0} ops/s", name, n, e.as_secs_f64() * 1000.0, n as f64 / e.as_secs_f64());
}

#[test]
#[ignore]
fn bench_json_and_analysis() {
    let doc = r#"{"type":"event","name":"tool.execution.completed","payload":{"tool_id":"shell","ok":true,"items":[1,2,3,{"a":"b","c":[null,true,1.5]}],"text":"مهمة and some ordinary text"}}"#;
    let n = 100_000;
    let t = Instant::now();
    let mut sink = 0usize;
    for _ in 0..n {
        sink += json::parse(doc).unwrap().as_object().map(|o| o.len()).unwrap_or(0);
    }
    report("json parse (230 B)", n, t);
    let v = json::parse(doc).unwrap();
    let t = Instant::now();
    for _ in 0..n {
        sink += json::to_string(&v).len();
    }
    report("json serialize (230 B)", n, t);
    let t = Instant::now();
    for _ in 0..n {
        sink += analyze_command("cargo test --release && python3 tools/check.py --verbose").implied.len();
    }
    report("command analysis", n, t);
    assert!(sink > 0);
}
