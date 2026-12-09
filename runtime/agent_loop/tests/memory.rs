//! Long-session memory measurement (its own test binary so the process RSS is not shared with other tests).
//! A model that retains nothing drives 250 (default; 2,000 with NEXDRA_MEMORY_STEPS) consecutive tool exchanges of ~8 KB each through the real agent loop,
//! executor, permission engine and event bus. We record resident memory before and after, and the largest request.
//! What this does NOT cover: a real model client's buffers, the Python intelligence module, or multi-hour wall-clock runs.
use nexdra_agent_loop::{Agent, AgentConfig, ModelClient, ModelError, ModelReply, Outcome, ToolCallRequest};
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::{self, Value};
use nexdra_kernel::permissions::{Category, PermissionEngine, Principal};
use nexdra_tool_runtime::Executor;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

struct Lean {
    n: AtomicUsize,
    total: usize,
    biggest: AtomicUsize,
}
impl ModelClient for Lean {
    fn generate(&self, _r: &Value, request: &Value, _c: &Arc<AtomicBool>) -> Result<ModelReply, ModelError> {
        let i = self.n.fetch_add(1, Ordering::SeqCst);
        self.biggest.fetch_max(json::to_string(request).len(), Ordering::SeqCst);
        let mut a = Value::obj();
        a = a.with("path", Value::str("big.txt"));
        let (text, calls) =
            if i < self.total { (String::new(), vec![ToolCallRequest { id: format!("c{}", i), name: "read".into(), arguments: a, provider_meta: None }]) } else { ("done".to_string(), vec![]) };
        let finish = if calls.is_empty() { "stop" } else { "tool_calls" };
        Ok(ModelReply {
            text,
            tool_calls: calls,
            finish_reason: finish.into(),
            input_tokens: Some(10),
            output_tokens: Some(5),
            model: "lean".into(),
            model_changed: false,
            cached_tokens: None,
            reasoning_summary: None,
        })
    }
}

fn status_kb(key: &str) -> u64 {
    std::fs::read_to_string("/proc/self/status").ok().and_then(|t| t.lines().find(|l| l.starts_with(key)).and_then(|l| l.split_whitespace().nth(1).and_then(|n| n.parse().ok()))).unwrap_or(0)
}

#[test]
fn long_runs_of_large_tool_exchanges_keep_memory_and_requests_bounded() {
    let base = std::env::temp_dir().join(format!("nexdra-mem-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let root = std::fs::canonicalize(&base).unwrap();
    std::fs::write(root.join("big.txt"), "m".repeat(8000)).unwrap();
    let bus = Arc::new(EventBus::new());
    let engine = Arc::new(PermissionEngine::new(bus.clone()));
    engine.set_approver(Some(Arc::new(|_| true)));
    let exec = Arc::new(Executor::new(bus.clone(), engine));
    nexdra_builtin_tools::register_all(&exec).unwrap();
    let principal = Arc::new(Principal::root("agent", &[Category::Read], std::slice::from_ref(&root), std::slice::from_ref(&root)).unwrap());
    // 250 steps keeps the release check short; set NEXDRA_MEMORY_STEPS=2000 for the longer measurement quoted in TEST_REPORT.md.
    let total: usize = std::env::var("NEXDRA_MEMORY_STEPS").ok().and_then(|v| v.parse().ok()).unwrap_or(250);
    let model = Arc::new(Lean { n: AtomicUsize::new(0), total, biggest: AtomicUsize::new(0) });
    let config = AgentConfig { max_steps: total + 10, context_budget_tokens: 8000, retry_backoff: Duration::from_millis(5), system_prompt: "test".into(), ..AgentConfig::default() };
    let agent = Agent { exec, principal, model: model.clone(), bus: bus.clone(), config };
    let before = status_kb("VmRSS:");
    let run = agent.run("read it again and again", Arc::new(AtomicBool::new(false)));
    let (after, peak) = (status_kb("VmRSS:"), status_kb("VmHWM:"));
    assert_eq!(run.outcome, Outcome::Completed, "{:?}", run.outcome);
    let biggest = model.biggest.load(Ordering::SeqCst);
    let transcript_bytes: usize = run.transcript.iter().map(|m| json::to_string(m).len()).sum();
    let report = format!(
        "steps={} rss_before_kb={} rss_after_kb={} peak_rss_kb={} growth_kb={} largest_request_bytes={} transcript_bytes={} events_retained={}",
        total,
        before,
        after,
        peak,
        after.saturating_sub(before),
        biggest,
        transcript_bytes,
        bus.history().len()
    );
    eprintln!("MEMORY {}", report);
    let _ = std::fs::write(std::env::temp_dir().join("nexdra-memory-measurement.txt"), &report);
    assert!(biggest < 120_000, "requests stay bounded by the budget: {}", biggest);
    assert!(after.saturating_sub(before) < 200 * 1024, "growth under 200 MB: {}", report);
}
