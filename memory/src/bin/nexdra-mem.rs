//! Operator CLI for a memory directory: stats, verify, rebuild, compact, bench, write-loop.
use nexdra_kernel::json::{self, Value};
use nexdra_memory::engine::{Engine, EngineConfig, NewRecord};
use nexdra_memory::hybrid::{search, SearchRequest};
use std::io::Write;
use std::path::Path;
use std::time::Instant;

fn usage() -> ! {
    eprintln!("usage: nexdra-mem <dir> stats | verify | rebuild | compact | bench <records> | bulk <records> | write-loop <records> | purge <id>...");
    std::process::exit(2)
}

fn rss_kb() -> u64 {
    std::fs::read_to_string("/proc/self/status").ok().and_then(|s| s.lines().find(|l| l.starts_with("VmRSS:")).and_then(|l| l.split_whitespace().nth(1).and_then(|n| n.parse().ok()))).unwrap_or(0)
}

fn hwm_kb() -> u64 {
    std::fs::read_to_string("/proc/self/status").ok().and_then(|s| s.lines().find(|l| l.starts_with("VmHWM:")).and_then(|l| l.split_whitespace().nth(1).and_then(|n| n.parse().ok()))).unwrap_or(0)
}

fn dir_bytes(p: &Path) -> u64 {
    let mut total = 0;
    if let Ok(rd) = std::fs::read_dir(p) {
        for e in rd.filter_map(|e| e.ok()) {
            let m = e.metadata();
            match m {
                Ok(m) if m.is_dir() => total += dir_bytes(&e.path()),
                Ok(m) => total += m.len(),
                _ => {}
            }
        }
    }
    total
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 3 {
        usage()
    }
    let dir = Path::new(&a[1]);
    let r = if a[2] == "purge" { purge(dir, &a[3..]) } else { run(dir, &a[2], a.get(3).and_then(|n| n.parse().ok())) };
    if let Err(e) = r {
        eprintln!("error: {}", e);
        std::process::exit(1)
    }
}

fn purge(dir: &Path, ids: &[String]) -> Result<(), String> {
    if ids.is_empty() {
        usage()
    }
    let e = Engine::open(dir, EngineConfig::default()).map_err(|e| e.to_string())?;
    let out = e.purge(ids).map_err(|e| e.to_string())?;
    println!("{:?}", out);
    let v = e.verify().map_err(|e| e.to_string())?;
    println!("verify ok={}", v.ok());
    if v.ok() {
        Ok(())
    } else {
        Err("verification found damage after the purge".into())
    }
}

fn run(dir: &Path, cmd: &str, n: Option<usize>) -> Result<(), String> {
    if cmd == "rebuild" {
        Engine::drop_derived_indexes(dir)?;
    }
    let t = Instant::now();
    let e = Engine::open(dir, EngineConfig::default()).map_err(|e| e.to_string())?;
    let opened_ms = t.elapsed().as_millis();
    match cmd {
        "stats" => println!("{}", json::to_string(&e.stats())),
        "verify" | "rebuild" => {
            let v = e.verify().map_err(|e| e.to_string())?;
            println!("{:?}\nopen_ms={}\nok={}", v, opened_ms, v.ok());
            if !v.ok() {
                return Err("verification found damage".into());
            }
        }
        "compact" => {
            e.compact().map_err(|e| e.to_string())?;
            println!("compacted; {}", json::to_string(&e.stats()));
        }
        "write-loop" => {
            // Prints an id only AFTER the engine acknowledged the (synced) write: the crash test relies on this.
            let out = std::io::stdout();
            for i in 0..n.unwrap_or(1_000_000) {
                let id = format!("w{:08}", i);
                e.put(NewRecord::new("global", "memory", "bench", Value::obj().with("text", Value::str(&format!("record number {} about topic {}", i, i % 97)))).id(&id)).map_err(|e| e.to_string())?;
                let mut o = out.lock();
                writeln!(o, "{}", id).map_err(|e| e.to_string())?;
                o.flush().map_err(|e| e.to_string())?;
            }
        }
        "bench" | "bulk" => {
            let n = n.unwrap_or(10_000);
            let batch = cmd == "bulk";
            let t = Instant::now();
            let mk = |i: usize| {
                NewRecord::new(
                    "global",
                    "memory",
                    &format!("s{}", i % 50),
                    Value::obj().with("text", Value::str(&format!("record {} discusses topic{} and subject{} with detail{}", i, i % 211, i % 37, i))),
                )
                .id(&format!("b{:09}", i))
            };
            if batch {
                let mut i = 0;
                while i < n {
                    let end = (i + 1000).min(n);
                    e.put_batch((i..end).map(mk).collect()).map_err(|e| e.to_string())?;
                    i = end;
                }
            } else {
                for i in 0..n {
                    e.put(mk(i)).map_err(|e| e.to_string())?;
                }
            }
            let w = t.elapsed();
            e.flush().map_err(|e| e.to_string())?;
            let ea = std::sync::Arc::new(e);
            let mut lat2: Vec<u128> = vec![];
            for q in 0..300 {
                let sr = SearchRequest::new(&format!("topic{} subject{}", q % 211, q % 37), &["global"]);
                let t = Instant::now();
                let _ = search(&ea, &sr);
                lat2.push(t.elapsed().as_micros());
            }
            lat2.sort();
            let p = |q: f64| lat2[((lat2.len() as f64 * q) as usize).min(lat2.len() - 1)];
            let mut gets: Vec<u128> = vec![];
            for q in 0..2000usize {
                let id = format!("b{:09}", (q * 7919) % n.max(1));
                let t = Instant::now();
                let found = ea.get(&id).map_err(|e| e.to_string())?.is_some();
                gets.push(t.elapsed().as_micros());
                if !found {
                    return Err(format!("record {} was written but not found", id));
                }
            }
            gets.sort();
            println!(
                "records={} write_total_s={} write_per_record_us={} search_p50_us={} search_p95_us={} search_p99_us={} get_p50_us={} get_p99_us={} rss_now_kb={} rss_peak_kb={} disk_bytes={}",
                n,
                w.as_secs(),
                w.as_micros() / n.max(1) as u128,
                p(0.5),
                p(0.95),
                p(0.99),
                gets[gets.len() / 2],
                gets[gets.len() * 99 / 100],
                rss_kb(),
                hwm_kb(),
                dir_bytes(dir)
            );
        }
        _ => usage(),
    }
    Ok(())
}
