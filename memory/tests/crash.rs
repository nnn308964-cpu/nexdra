//! A real process is killed with SIGKILL in the middle of a write loop. Everything it acknowledged must be present
//! after reopening, the directory must verify, and the engine must accept new writes.
use nexdra_kernel::json::Value;
use nexdra_memory::engine::{Engine, EngineConfig, NewRecord};
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

#[test]
fn sigkill_during_writes_loses_nothing_that_was_acknowledged() {
    let dir = nexdra_memory::util::tmp_dir("crash");
    for round in 0..3 {
        let mut child = Command::new(env!("CARGO_BIN_EXE_nexdra-mem")).arg(&dir).arg("write-loop").arg("100000").stdout(Stdio::piped()).spawn().unwrap();
        let mut rd = BufReader::new(child.stdout.take().unwrap());
        let mut acked = vec![];
        let mut line = String::new();
        while acked.len() < 150 + round * 40 {
            line.clear();
            if rd.read_line(&mut line).unwrap() == 0 {
                break;
            }
            acked.push(line.trim().to_string());
        }
        child.kill().unwrap(); // SIGKILL on Unix
        let _ = child.wait();
        assert!(acked.len() >= 100, "child produced only {} acknowledged writes", acked.len());
        let e = Engine::open(&dir, EngineConfig::default()).unwrap();
        for id in &acked {
            assert!(e.get(id).unwrap().is_some(), "round {}: acknowledged record {} is missing", round, id);
        }
        assert!(e.verify().unwrap().ok(), "round {}: verify failed", round);
        e.put(NewRecord::new("global", "memory", "after", Value::obj().with("text", Value::str("written after the crash"))).id(&format!("after{}", round))).unwrap();
        drop(e);
        // the next round's child restarts ids at w00000000: put on an existing id is a new version, which is fine
    }
}
