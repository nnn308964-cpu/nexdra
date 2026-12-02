use nexdra_kernel::json::{self, Value};
use nexdra_state::ctxintel::*;
use nexdra_state::ctxrender::{render, render_history, Opts};

fn req(system: &str, msgs: Vec<Value>, tools: usize) -> Value {
    let defs = (0..tools).map(|i| Value::obj().with("name", Value::str(&format!("t{}", i))).with("description", Value::str(&"x".repeat(400)))).collect();
    Value::obj().with("system", Value::str(system)).with("messages", Value::Arr(msgs)).with("tools", Value::Arr(defs))
}
fn m(role: &str, c: &str) -> Value {
    Value::obj().with("role", Value::str(role)).with("content", Value::str(c))
}
fn snap(items: Vec<Item>, pin: Option<u64>, pout: Option<u64>, cached: Option<u64>) -> Snapshot {
    Snapshot {
        ts: 1,
        conversation: "c".into(),
        run_id: "r".into(),
        step: 1,
        model: "p/m".into(),
        items,
        messages: 2,
        offered_tools: vec![],
        registered_tools: 5,
        provider_input: pin,
        provider_output: pout,
        provider_cached: cached,
        reserved_output: 1000,
        budget_tokens: 24000,
    }
}
fn lim(w: Option<u64>) -> Limits {
    Limits { provider: Some("p".into()), model: Some("p/m".into()), context_window: w, ..Limits::default() }
}

#[test]
fn categories_come_from_the_request_and_sum_to_the_total() {
    let sys = "intro text\n# Memory\nremember things\n# Skills\nuse skills\n# Project instructions\nbe nice\n";
    let assistant = Value::obj()
        .with("role", Value::str("assistant"))
        .with("content", Value::str(""))
        .with("tool_calls", Value::Arr(vec![Value::obj().with("id", Value::str("c1")).with("name", Value::str("read")).with("arguments", Value::obj().with("path", Value::str("a.rs")))]));
    let tool = Value::obj().with("role", Value::str("tool")).with("content", Value::str("fn main() {}")).with("tool_call_id", Value::str("c1"));
    let a = account(&req(sys, vec![m("user", "hello"), assistant, tool], 2));
    let g = a.by_group();
    for k in ["system", "memory", "skills", "tools", "conversation", "files", "framing"] {
        assert!(g.get(k).copied().unwrap_or(0) > 0, "missing {} in {:?}", k, g);
    }
    assert_eq!(g.values().sum::<u64>(), a.estimated_total(), "no double counting: groups sum to the total");
    assert_eq!(a.offered_tools.len(), 2);
    assert!(a.items.iter().any(|i| i.label == "read a.rs"));
}

#[test]
fn cached_tokens_are_part_of_input_and_unclassified_is_the_signed_difference() {
    let items = vec![Item { group: "system".into(), label: "s".into(), tokens: 900, bytes: 0, fingerprint: 0 }];
    let h = vec![snap(items, Some(1000), Some(50), Some(600))];
    let r = build_report(lim(Some(10_000)), &h).unwrap();
    assert_eq!(r.unclassified, Some(100));
    assert_eq!(r.session_input, 1000, "cached is not added to input");
    assert_eq!(r.session_cached, 600);
    assert_eq!(r.next_estimate, 1050);
    assert_eq!(r.effective_input_capacity, Some(9000), "window minus reserved output");
    assert!((r.utilization_pct.unwrap() - 10.5).abs() < 0.01);
}

#[test]
fn unknown_stays_unknown() {
    let h = vec![snap(vec![Item { group: "system".into(), label: "s".into(), tokens: 100, bytes: 0, fingerprint: 0 }], None, None, None)];
    let r = build_report(lim(None), &h).unwrap();
    assert_eq!(r.unclassified, None);
    assert_eq!(r.utilization_pct, None);
    assert_eq!(r.effective_input_capacity, None);
    assert_eq!(r.next_confidence, Confidence::Estimated);
    let t = render(&r, "", &Opts::plain(50));
    assert!(t.contains("unknown"));
    let c = render(&r, "cloud", &Opts::plain(50));
    assert!(c.contains("unknown - no catalog price") && !c.contains("$0"));
}

#[test]
fn overflow_and_growth_and_repeats_are_reported_without_changing_anything() {
    let big = |l: &str, t: u64, f: u64| Item { group: "files".into(), label: l.into(), tokens: t, bytes: 0, fingerprint: f };
    let old = snap(vec![big("a", 1000, 1)], Some(1000), Some(10), None);
    let new = snap(vec![big("read x", 3000, 7), big("read x", 3000, 7)], Some(9000), Some(10), None);
    let r = build_report(lim(Some(9500)), &[old, new]).unwrap();
    let tags: Vec<_> = r.findings.iter().map(|f| f.message.clone()).collect();
    assert!(tags.iter().any(|m| m.contains("overflow")), "{:?}", tags);
    assert!(tags.iter().any(|m| m.contains("repeated tool output")), "{:?}", tags);
    assert!(tags.iter().any(|m| m.contains("jumped")), "{:?}", tags);
    assert!(r.potential_saving() > 0 && r.potential_saving() <= r.estimated_total);
    assert!(render(&r, "optimize", &Opts::plain(50)).contains("nothing is changed"));
}

#[test]
fn rendering_adapts_to_width_and_falls_back_to_plain() {
    let h = vec![snap(vec![Item { group: "system".into(), label: "s".into(), tokens: 100, bytes: 0, fingerprint: 0 }], Some(120), Some(5), None)];
    let r = build_report(lim(Some(1000)), &h).unwrap();
    for w in [24usize, 40, 80] {
        let t = render(&r, "", &Opts { width: w, color: false, unicode: false });
        assert!(!t.contains('\x1b'), "no escape codes without colour");
        assert!(t.lines().all(|l| l.chars().count() <= w.max(60) + 40), "width {}", w);
        assert!(t.is_ascii(), "ascii fallback");
    }
    let c = render(&r, "", &Opts { width: 60, color: true, unicode: true });
    assert!(c.contains('\x1b') && c.contains('█'));
    assert!(render_history(&h, &Opts::plain(40)).contains("HISTORY"));
}

#[test]
fn history_round_trips_and_skips_damaged_lines() {
    let dir = std::env::temp_dir().join(format!("nx-ctxh-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let h = History::new(&dir);
    let s = snap(vec![Item { group: "system".into(), label: "s".into(), tokens: 7, bytes: 3, fingerprint: 255 }], Some(9), None, Some(2));
    h.append(&s).unwrap();
    let p = dir.join("context").join("c.jsonl");
    let mut t = std::fs::read_to_string(&p).unwrap();
    t.push_str("{broken\n");
    std::fs::write(&p, t).unwrap();
    h.append(&s).unwrap();
    let back = h.load("c");
    assert_eq!(back.len(), 2);
    assert_eq!(back[0].items[0].fingerprint, 255);
    assert_eq!(back[0].provider_cached, Some(2));
    assert_eq!(back[0].provider_output, None);
    assert_eq!(json::to_string(&back[0].to_value()), json::to_string(&s.to_value()));
    let _ = std::fs::remove_dir_all(&dir);
}
