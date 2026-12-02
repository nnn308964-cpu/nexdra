//! Physical erase: after `purge` the erased text and ids exist in NO file of the engine directory (journal segments,
//! catalog, lexical index, vectors, quarantine), the other records are intact, and an interrupted purge is repaired.
use nexdra_kernel::json::Value;
use nexdra_memory::engine::{Engine, EngineConfig, NewRecord};
use nexdra_memory::hybrid::{search, SearchRequest};
use nexdra_memory::util::tmp_dir;
use std::path::Path;
use std::sync::Arc;

fn rec(id: &str, text: &str) -> NewRecord {
    NewRecord::new("global", "memory", "s", Value::obj().with("text", Value::str(text))).id(id)
}

fn files_containing(dir: &Path, needle: &str) -> Vec<String> {
    let mut hits = vec![];
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().filter_map(|e| e.ok()) {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if let Ok(b) = std::fs::read(&p) {
                if b.windows(needle.len()).any(|w| w == needle.as_bytes()) {
                    hits.push(p.display().to_string());
                }
            }
        }
    }
    hits
}

fn small() -> EngineConfig {
    let mut c = EngineConfig::default();
    c.profile.segment_bytes = 8 * 1024;
    c
}

#[test]
fn purge_leaves_no_trace_in_any_file_and_keeps_everything_else() {
    let dir = tmp_dir("pg1");
    let e = Arc::new(Engine::open(&dir, small()).unwrap());
    for i in 0..120 {
        e.put(rec(&format!("keep{:03}", i), &format!("ordinary kept fact number {} about harbour logistics", i))).unwrap();
        if i == 30 {
            e.put(rec("victim", "qzxwvmarker the private diagnosis of the patient")).unwrap();
            let v1 = e.get("victim").unwrap().unwrap();
            e.put(rec("victim", "qzxwvmarker second version with more private detail").expect(v1.ver)).unwrap();
        }
        if i == 90 {
            e.relate("victim", "keep001", "mentions", 0.9, "s", "global").unwrap();
        }
    }
    e.put(rec("last", "qzxwvmarker lives in the still-active segment")).unwrap();
    assert!(!files_containing(&dir, "qzxwvmarker").is_empty(), "precondition: the text is on disk");
    assert!(e.store.segment_ids().len() >= 3);

    let out = e.purge(&["victim".to_string(), "last".to_string()]).unwrap();
    assert!(out.report.segments_rewritten >= 2 && out.report.entries_removed >= 4 && out.report.bytes_zeroed > 0, "{:?}", out);
    assert!(files_containing(&dir, "qzxwvmarker").is_empty(), "text still on disk: {:?}", files_containing(&dir, "qzxwvmarker"));
    assert!(files_containing(&dir, "victim").is_empty(), "id still on disk: {:?}", files_containing(&dir, "victim"));
    assert!(std::fs::read_dir(dir.join("store").join("journal")).unwrap().all(|f| {
        let n = f.unwrap().file_name().to_string_lossy().into_owned();
        !n.contains("purge")
    }));

    // the engine still works and nothing else was lost
    assert!(e.get("victim").unwrap().is_none() && e.get("last").unwrap().is_none());
    assert!(e.verify().unwrap().ok());
    for i in 0..120 {
        assert!(e.get(&format!("keep{:03}", i)).unwrap().is_some(), "keep{:03} lost", i);
    }
    let r = search(&e, &SearchRequest::new("harbour logistics", &["global"])).unwrap();
    assert!(!r.hits.is_empty());
    assert!(search(&e, &SearchRequest::new("qzxwvmarker", &["global"])).unwrap().hits.is_empty());
    e.put(rec("after", "written after the purge")).unwrap();
    drop(r);
    drop(e);
    let e2 = Engine::open(&dir, small()).unwrap();
    assert!(e2.verify().unwrap().ok());
    assert!(e2.get("after").unwrap().is_some() && e2.get("keep119").unwrap().is_some() && e2.get("victim").unwrap().is_none());
}

#[test]
fn derived_summaries_and_chunks_of_the_erased_record_are_erased_too() {
    let dir = tmp_dir("pg2");
    let m = nexdra_memory::context::ContextManager::new(Arc::new(Engine::open(&dir, small()).unwrap()));
    for i in 1..=4 {
        m.archive_message("c", "user", &format!("Statement {} says qzxwvsecret is the launch codename for the quarterly release plan.", i), &[]).unwrap();
    }
    m.summarize_conversation("c", &nexdra_memory::context::ExtractiveSummarizer, 4).unwrap();
    assert!(!files_containing(&dir, "qzxwvsecret").is_empty());
    let ids: Vec<String> = (1..=4).map(|i| format!("c:msg:{:010}", i)).collect();
    m.engine.purge(&ids).unwrap();
    assert!(files_containing(&dir, "qzxwvsecret").is_empty(), "{:?}", files_containing(&dir, "qzxwvsecret"));
    assert!(m.engine.get("sum:c:L1:0000000001-0000000004").unwrap().is_none(), "the summary derived from them is gone");
}

#[test]
fn an_interrupted_purge_is_repaired_at_open() {
    let dir = tmp_dir("pg3");
    {
        let e = Engine::open(&dir, small()).unwrap();
        for i in 0..400 {
            e.put(rec(&format!("k{}", i), &format!("kept record {} about ships and cranes in the northern harbour", i))).unwrap();
        }
    }
    // what a crash leaves behind. (A) an old copy next to a segment that is already in place, plus a stray partial copy:
    let j = dir.join("store").join("journal");
    let seg2 = std::fs::read(j.join("seg-00000002.log")).unwrap();
    std::fs::write(j.join("seg-00000002.log.purge-old"), [b"qzxwvleftover ".to_vec(), seg2.clone()].concat()).unwrap();
    std::fs::write(j.join("seg-00000001.log.purge-tmp"), b"qzxwvleftover partial copy").unwrap();
    // (B) crash between the two renames with the finished copy present: segment 3 is missing, old + tmp exist
    let seg3 = std::fs::read(j.join("seg-00000003.log")).unwrap();
    std::fs::rename(j.join("seg-00000003.log"), j.join("seg-00000003.log.purge-old")).unwrap();
    std::fs::write(j.join("seg-00000003.log.purge-tmp"), &seg3).unwrap();
    // (C) crash between the renames before any copy was finished: only the old file exists and must be restored
    let seg4 = std::fs::read(j.join("seg-00000004.log")).unwrap();
    std::fs::rename(j.join("seg-00000004.log"), j.join("seg-00000004.log.purge-old")).unwrap();
    std::fs::write(dir.join("PURGE_PENDING"), b"x").unwrap();
    let e = Engine::open(&dir, small()).unwrap();
    assert!(files_containing(&dir, "qzxwvleftover").is_empty());
    assert!(!dir.join("PURGE_PENDING").exists());
    assert!(e.recovery_report().notes.iter().any(|n| n.contains("purge")), "{:?}", e.recovery_report().notes);
    assert!(e.verify().unwrap().ok());
    assert_eq!(std::fs::read(j.join("seg-00000003.log")).unwrap(), seg3, "B: finished copy moved into place");
    assert_eq!(std::fs::read(j.join("seg-00000004.log")).unwrap(), seg4, "C: original restored, nothing lost");
    for i in 0..400 {
        assert!(e.get(&format!("k{}", i)).unwrap().is_some(), "k{} lost", i);
    }
}
