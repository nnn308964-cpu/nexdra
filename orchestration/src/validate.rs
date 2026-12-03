//! Result contract and validation. A delegated agent must end with a JSON report; "done" is only
//! accepted with evidence, and the claim is checked against what the run actually did.

use nexdra_agent_loop::{AgentRun, Outcome};
use nexdra_kernel::json::{self, Value};

pub const MAX_SUMMARY: usize = 4000;
pub const MAX_EVIDENCE_ITEMS: usize = 20;
pub const MAX_EVIDENCE_LEN: usize = 500;

#[derive(Debug, Clone, PartialEq)]
pub struct Contract {
    /// "done" is rejected when no tool call of the run succeeded.
    pub require_tool_use: bool,
    /// Paths (relative to the workspace) that must exist for "done" to be accepted.
    pub expect_files: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub status: String,
    pub summary: String,
    pub evidence: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    Accepted(Report),
    /// The agent could not finish (budget, error, or it said so itself).
    Failed(String),
    /// The agent claimed to be done but the claim does not hold.
    Rejected(Vec<String>),
}

pub fn contract_text() -> &'static str {
    "When you finish, reply with ONE JSON object and nothing else: \
{\"status\":\"done\" or \"failed\",\"summary\":\"what you did\",\"evidence\":[\"facts from tool results that prove it\"]}. \
Only say \"done\" if tool results show the work was done. If you could not finish, say \"failed\" and why. \
If you cannot continue without an answer that only the person or your parent can give, reply with ONE JSON object \
{\"status\":\"needs_input\",\"question\":\"one specific question\"} instead; you will be resumed with the reply. Do not ask what you can find out yourself."
}

/// A child may end its turn with `{"status":"needs_input","question":"..."}` instead of a report. Returns the question.
pub fn parse_question(text: &str) -> Option<String> {
    let mut t = text.trim();
    if let Some(rest) = t.strip_prefix("```") {
        let rest = rest.strip_prefix("json").unwrap_or(rest);
        t = rest.trim().strip_suffix("```").unwrap_or(rest).trim();
    }
    let v = json::parse(t).ok()?;
    if v.get("status").and_then(|s| s.as_str()) != Some("needs_input") {
        return None;
    }
    let q = v.get("question").and_then(|q| q.as_str())?.trim();
    (!q.is_empty() && q.len() <= 1000).then(|| q.to_string())
}

pub fn parse_report(text: &str) -> Result<Report, String> {
    let mut t = text.trim();
    if let Some(rest) = t.strip_prefix("```") {
        let rest = rest.strip_prefix("json").unwrap_or(rest);
        t = rest.trim().strip_suffix("```").unwrap_or(rest).trim();
    }
    let v = json::parse(t).map_err(|e| format!("not valid JSON ({})", e))?;
    if !matches!(v, Value::Obj(_)) {
        return Err("report must be a JSON object".into());
    }
    let status = v.get("status").and_then(|s| s.as_str()).ok_or("missing status")?;
    if status != "done" && status != "failed" {
        return Err(format!("status must be done or failed, got '{}'", status));
    }
    let summary = v.get("summary").and_then(|s| s.as_str()).ok_or("missing summary")?;
    if summary.trim().is_empty() || summary.len() > MAX_SUMMARY {
        return Err("summary must be non-empty and under 4000 bytes".into());
    }
    let ev = v.get("evidence").and_then(|e| e.as_array()).ok_or("missing evidence list")?;
    if ev.len() > MAX_EVIDENCE_ITEMS {
        return Err("too many evidence items".into());
    }
    let mut evidence = Vec::new();
    for e in ev {
        let s = e.as_str().ok_or("evidence items must be text")?;
        if s.len() > MAX_EVIDENCE_LEN {
            return Err("evidence item too long".into());
        }
        evidence.push(s.to_string());
    }
    Ok(Report { status: status.into(), summary: summary.into(), evidence })
}

pub fn validate(run: &AgentRun, contract: &Contract, file_exists: &dyn Fn(&str) -> bool) -> Verdict {
    if run.outcome != Outcome::Completed {
        return Verdict::Failed(format!("agent stopped before finishing: {}", run.outcome.label()));
    }
    let report = match parse_report(&run.final_text) {
        Ok(r) => r,
        Err(e) => return Verdict::Rejected(vec![format!("final answer is not the required JSON report: {}", e)]),
    };
    if report.status == "failed" {
        return Verdict::Failed(report.summary);
    }
    let mut reasons = Vec::new();
    if report.evidence.is_empty() {
        reasons.push("claimed done without any evidence".to_string());
    }
    // Looking up a capability is not work: a run whose only successful call was `discover_capabilities` did nothing.
    let ok_calls = run.steps.iter().flat_map(|s| s.tool_calls.iter()).filter(|c| c.2 == "ok" && c.1 != nexdra_tool_runtime::catalog::META_TOOL_ID).count();
    if contract.require_tool_use && ok_calls == 0 {
        reasons.push("claimed done but no tool call succeeded during the run".to_string());
    }
    for f in &contract.expect_files {
        if !file_exists(f) {
            reasons.push(format!("expected file '{}' does not exist", f));
        }
    }
    if reasons.is_empty() {
        Verdict::Accepted(report)
    } else {
        Verdict::Rejected(reasons)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexdra_agent_loop::StepRecord;

    fn run(final_text: &str, ok_calls: usize, outcome: Outcome) -> AgentRun {
        let calls = (0..ok_calls).map(|i| (format!("c{}", i), "read".to_string(), "ok".to_string())).collect();
        AgentRun {
            run_id: "r".into(),
            outcome,
            final_text: final_text.into(),
            steps: vec![StepRecord { step: 1, model: "m".into(), model_changed: false, input_tokens: 0, output_tokens: 0, tool_calls: calls }],
            transcript: vec![],
            total_input_tokens: 0,
            total_output_tokens: 0,
            final_truncated: false,
            plan: None,
            plan_revisions: 0,
            plan_state: None,
            unverified_steps: vec![],
            final_synthesized: false,
            tool_memory: String::new(),
            tool_memory_state: vec![],
            usage_by_model: vec![],
        }
    }

    const DONE: &str = r#"{"status":"done","summary":"did it","evidence":["read ok"]}"#;
    fn c(tools: bool, files: &[&str]) -> Contract {
        Contract { require_tool_use: tools, expect_files: files.iter().map(|s| s.to_string()).collect() }
    }

    #[test]
    fn accepts_a_done_report_backed_by_tool_use() {
        assert!(matches!(validate(&run(DONE, 1, Outcome::Completed), &c(true, &[]), &|_| true), Verdict::Accepted(_)));
        let fenced = format!("```json\n{}\n```", DONE);
        assert!(matches!(validate(&run(&fenced, 1, Outcome::Completed), &c(true, &[]), &|_| true), Verdict::Accepted(_)));
    }

    #[test]
    fn rejects_claims_without_evidence_or_tool_use_or_files() {
        let no_ev = r#"{"status":"done","summary":"did it","evidence":[]}"#;
        assert!(matches!(validate(&run(no_ev, 1, Outcome::Completed), &c(true, &[]), &|_| true), Verdict::Rejected(_)));
        match validate(&run(DONE, 0, Outcome::Completed), &c(true, &[]), &|_| true) {
            Verdict::Rejected(r) => assert!(r[0].contains("no tool call succeeded")),
            v => panic!("{:?}", v),
        }
        assert!(matches!(validate(&run(DONE, 0, Outcome::Completed), &c(false, &[]), &|_| true), Verdict::Accepted(_)), "tool use only required when asked");
        match validate(&run(DONE, 1, Outcome::Completed), &c(true, &["out.txt"]), &|_| false) {
            Verdict::Rejected(r) => assert!(r[0].contains("out.txt")),
            v => panic!("{:?}", v),
        }
    }

    #[test]
    fn discovery_calls_do_not_count_as_work() {
        let mut r = run(DONE, 0, Outcome::Completed);
        r.steps[0].tool_calls = vec![("c".into(), "discover_capabilities".into(), "ok".into())];
        match validate(&r, &c(true, &[]), &|_| true) {
            Verdict::Rejected(why) => assert!(why[0].contains("no tool call succeeded")),
            v => panic!("{:?}", v),
        }
    }

    #[test]
    fn malformed_reports_are_rejected_and_failures_are_failures() {
        for bad in [
            "all done!",
            "[1]",
            r#"{"status":"done"}"#,
            r#"{"status":"maybe","summary":"x","evidence":[]}"#,
            r#"{"status":"done","summary":"x","evidence":[1]}"#,
            r#"{"status":"done","summary":" ","evidence":["e"]}"#,
        ] {
            assert!(matches!(validate(&run(bad, 1, Outcome::Completed), &c(true, &[]), &|_| true), Verdict::Rejected(_)), "{}", bad);
        }
        let failed = r#"{"status":"failed","summary":"could not","evidence":[]}"#;
        assert_eq!(validate(&run(failed, 1, Outcome::Completed), &c(true, &[]), &|_| true), Verdict::Failed("could not".into()));
        assert!(matches!(validate(&run(DONE, 1, Outcome::MaxStepsReached), &c(true, &[]), &|_| true), Verdict::Failed(_)), "a run that hit its limit never counts as done");
    }

    #[test]
    fn oversized_fields_are_rejected() {
        let long = format!(r#"{{"status":"done","summary":"{}","evidence":["e"]}}"#, "x".repeat(5000));
        assert!(parse_report(&long).is_err());
        let many = format!(r#"{{"status":"done","summary":"s","evidence":[{}]}}"#, vec!["\"e\""; 21].join(","));
        assert!(parse_report(&many).is_err());
    }
}
