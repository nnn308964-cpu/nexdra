use nexdra_kernel::json::Value;
use nexdra_kernel::tracelog::{append, file_for, newest, prune, read};

fn tmp(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("nexdra-tracelog-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn append_is_bounded_and_keeps_the_newest_lines() {
    let d = tmp("bound");
    let f = file_for(&d, "conv/1:x");
    assert!(f.file_name().unwrap().to_string_lossy().ends_with(".jsonl") && !f.to_string_lossy().contains("conv/1"));
    for i in 0..200 {
        append(&f, &Value::obj().with("i", Value::Num(i as f64)).with("pad", Value::str(&"x".repeat(100))), 50, 5_000).unwrap();
    }
    let lines = read(&f);
    assert!(lines.len() <= 80 && lines.len() >= 20, "bounded, got {}", lines.len());
    assert_eq!(lines.last().and_then(|v| v.get("i")).and_then(|n| n.as_i64()), Some(199), "newest line kept");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn oversized_lines_are_dropped_not_truncated_and_damage_is_skipped() {
    let d = tmp("big");
    let f = d.join("a.jsonl");
    append(&f, &Value::obj().with("big", Value::str(&"y".repeat(20_000))), 10, 1_000_000).unwrap();
    assert!(read(&f).is_empty());
    std::fs::write(&f, "not json\n{\"ok\":1}\n").unwrap();
    assert_eq!(read(&f).len(), 1);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn prune_removes_extra_files_and_newest_skips_named_ones() {
    let d = tmp("prune");
    for n in ["a", "b", "c", "memory-retrievals"] {
        std::fs::write(d.join(format!("{}.jsonl", n)), "{}\n").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    assert_eq!(newest(&d, &["memory-retrievals"]).as_deref(), Some("c"));
    assert_eq!(prune(&d, 3600, 2), 2, "keeps only the 2 newest files");
    assert_eq!(std::fs::read_dir(&d).unwrap().count(), 2);
    let _ = std::fs::remove_dir_all(&d);
}
