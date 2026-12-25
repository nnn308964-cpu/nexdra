//! Continuity and attention (spec BN-11, BN-12, BN-13): context packages, resume, handover, health signals, the attention center and the
//! portfolio. Everything is computed from stored objects by fixed rules, so every signal can say exactly why it fired. Time is a parameter
//! (`now_ms`) so the rules are testable. There is no background process: `watch_tick` runs when a session, a command or a person asks.

use crate::{Actor, Filter, Object, Scope, Workspace, WsError, MAX_SCAN};
use nexdra_kernel::json::Value;
use std::collections::BTreeMap;

const DAY: u64 = 86_400_000;
const DEFAULT_REVIEW_DAYS: u64 = 30;
const DONE: [&str; 5] = ["done", "completed", "accepted", "closed", "superseded"];

#[derive(Debug, Clone, PartialEq)]
pub struct Signal {
    pub code: &'static str,
    /// info < attention < risk
    pub severity: &'static str,
    pub message: String,
    pub evidence: Vec<String>,
}
impl Signal {
    pub fn to_value(&self) -> Value {
        Value::obj()
            .with("code", Value::str(self.code))
            .with("severity", Value::str(self.severity))
            .with("message", Value::str(&self.message))
            .with("evidence", Value::Arr(self.evidence.iter().map(|e| Value::str(e)).collect()))
    }
}
fn rank(s: &str) -> u8 {
    match s {
        "risk" => 2,
        "attention" => 1,
        _ => 0,
    }
}

#[derive(Debug, Clone)]
pub struct Health {
    pub project_id: String,
    pub level: &'static str,
    pub signals: Vec<Signal>,
    pub last_activity: u64,
}

/// The statement without negation words, and whether it had any: two statements that differ only in negation may contradict each other.
fn negation_core(s: &str) -> (String, bool) {
    const NEG: [&str; 6] = ["not", "no", "never", "dont", "don't", "without"];
    const FILL: [&str; 5] = ["do", "does", "should", "must", "we"];
    let words: Vec<String> = s.to_lowercase().split_whitespace().map(String::from).collect();
    let neg = words.iter().any(|w| NEG.contains(&w.as_str()));
    (words.into_iter().filter(|w| !NEG.contains(&w.as_str()) && !FILL.contains(&w.as_str())).collect::<Vec<_>>().join(" "), neg)
}

fn parse_date_ms(d: &str) -> Option<u64> {
    // YYYY-MM-DD → days since the epoch (civil-from-days inverse), UTC midnight
    let p: Vec<&str> = d.split('-').collect();
    if p.len() != 3 {
        return None;
    }
    let (y, m, dd): (i64, i64, i64) = (p[0].parse().ok()?, p[1].parse().ok()?, p[2].parse().ok()?);
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = if y2 >= 0 { y2 } else { y2 - 399 } / 400;
    let yoe = y2 - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + dd - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    if days < 0 {
        None
    } else {
        Some(days as u64 * DAY)
    }
}

impl Workspace {
    fn project_objects(&self, project: &str) -> Result<Vec<Object>, WsError> {
        let f = Filter { project_id: Some(project.into()), ..Default::default() };
        let mut out = vec![];
        let mut after: Option<String> = None;
        loop {
            let page = self.list(&f, &Scope::Workspace, after.as_deref(), 200)?;
            let Some(l) = page.last() else { break };
            after = Some(Workspace::cursor_after(&f, l));
            let full = page.len() == 200;
            out.extend(page);
            if !full || out.len() >= MAX_SCAN {
                break;
            }
        }
        Ok(out)
    }

    fn open_conflicts(&self, project: Option<&str>) -> Result<Vec<Object>, WsError> {
        Ok(self
            .list(&Filter { ty: Some("sync_conflict".into()), ..Default::default() }, &Scope::Workspace, None, 500)
            .unwrap_or_default()
            .into_iter()
            .filter(|c| c.text("state") == "open" && project.map(|p| c.text("project") == p).unwrap_or(true))
            .collect())
    }

    /// Deterministic health for one project. A project that is on hold, completed or archived is not nagged about inactivity.
    pub fn health(&self, project: &str, now_ms: u64) -> Result<Health, WsError> {
        let p = self.get(project, &Scope::Workspace)?;
        if p.ty != "project" {
            return Err(WsError::Invalid(vec![format!("{} is not a project", project)]));
        }
        let objs = self.project_objects(project)?;
        let last = objs.iter().map(|o| o.updated_at).chain(std::iter::once(p.updated_at)).max().unwrap_or(0);
        let status = p.text("status").to_string();
        let mut s: Vec<Signal> = vec![];
        let interval = p.fields.get("review_interval_days").and_then(|x| x.as_i64()).filter(|d| *d > 0).map(|d| d as u64).unwrap_or(DEFAULT_REVIEW_DAYS);
        if status == "active" && now_ms.saturating_sub(last) > interval * DAY {
            s.push(Signal {
                code: "stale",
                severity: "attention",
                message: format!("no change for {} days; this project's review interval is {} days", now_ms.saturating_sub(last) / DAY, interval),
                evidence: vec![project.into()],
            });
        }
        if matches!(status.as_str(), "active" | "planned") {
            if let Some(t) = p.fields.get("target_date").and_then(|x| x.as_str()).and_then(parse_date_ms) {
                if now_ms > t + DAY {
                    s.push(Signal {
                        code: "past_target_date",
                        severity: "risk",
                        message: format!("the target date {} has passed and the project is still {}", p.text("target_date"), status),
                        evidence: vec![project.into()],
                    });
                }
            }
        }
        let overdue: Vec<&Object> = objs
            .iter()
            .filter(|o| o.ty == "milestone" && o.text("status") == "open" && o.fields.get("due").and_then(|x| x.as_str()).and_then(parse_date_ms).map(|t| now_ms > t + DAY).unwrap_or(false))
            .collect();
        if !overdue.is_empty() {
            s.push(Signal {
                code: "overdue_milestones",
                severity: "risk",
                message: format!("{} milestone(s) past their due date: {}", overdue.len(), overdue.iter().map(|o| o.name().to_string()).collect::<Vec<_>>().join(", ")),
                evidence: overdue.iter().map(|o| o.id.clone()).collect(),
            });
        }
        let old_props: Vec<&Object> = objs.iter().filter(|o| o.ty == "decision" && o.text("status") == "proposed" && now_ms.saturating_sub(o.created_at) > 14 * DAY).collect();
        if !old_props.is_empty() {
            s.push(Signal {
                code: "unresolved_decisions",
                severity: "attention",
                message: format!("{} decision(s) proposed more than 14 days ago and still open", old_props.len()),
                evidence: old_props.iter().map(|o| o.id.clone()).collect(),
            });
        }
        // blocked: depends on something that is not finished yet
        let mut blocked = vec![];
        for o in objs.iter().filter(|o| matches!(o.ty.as_str(), "task_ref" | "milestone" | "decision")) {
            if DONE.contains(&o.text("status")) || DONE.contains(&o.text("status_snapshot")) {
                continue;
            }
            for e in self.relations(&o.id, &Scope::Workspace)? {
                if e.rel == "depends_on" && e.from == o.id {
                    if let Ok(t) = self.get(&e.to, &Scope::Workspace) {
                        if !(DONE.contains(&t.text("status")) || DONE.contains(&t.text("status_snapshot"))) {
                            blocked.push(o.id.clone());
                            break;
                        }
                    }
                }
            }
        }
        if !blocked.is_empty() {
            s.push(Signal { code: "blocked_items", severity: "attention", message: format!("{} item(s) wait on something unfinished", blocked.len()), evidence: blocked });
        }
        let bad_files: Vec<String> = objs
            .iter()
            .filter(|o| o.ty == "file_asset" && o.text("state") == "active")
            .filter_map(|o| self.check_asset(&o.id, &Scope::Workspace).ok().filter(|c| !c.ok).map(|_| o.id.clone()))
            .collect();
        if !bad_files.is_empty() {
            s.push(Signal { code: "files_unavailable", severity: "attention", message: format!("{} file(s) are unavailable, changed or damaged", bad_files.len()), evidence: bad_files });
        }
        let conflicts = self.open_conflicts(Some(project))?;
        if !conflicts.is_empty() {
            s.push(Signal {
                code: "sync_conflicts",
                severity: "attention",
                message: format!("{} unresolved sync conflict(s)", conflicts.len()),
                evidence: conflicts.iter().map(|c| c.id.clone()).collect(),
            });
        }
        s.sort_by(|a, b| rank(b.severity).cmp(&rank(a.severity)).then(a.code.cmp(b.code)));
        let level = match s.iter().map(|x| rank(x.severity)).max() {
            Some(2) => "at_risk",
            Some(1) => "needs_attention",
            _ => "ok",
        };
        Ok(Health { project_id: project.into(), level, signals: s, last_activity: last })
    }

    pub fn health_value(&self, project: &str, now_ms: u64) -> Result<Value, WsError> {
        let h = self.health(project, now_ms)?;
        Ok(Value::obj()
            .with("project_id", Value::str(&h.project_id))
            .with("level", Value::str(h.level))
            .with("last_activity", Value::Num(h.last_activity as f64))
            .with("signals", Value::Arr(h.signals.iter().map(|x| x.to_value()).collect())))
    }

    fn projects(&self, include_archived: bool) -> Result<Vec<Object>, WsError> {
        let f = Filter { ty: Some("project".into()), ..Default::default() };
        let mut out = vec![];
        let mut after = None::<String>;
        loop {
            let page = self.list(&f, &Scope::Workspace, after.as_deref(), 200)?;
            let Some(l) = page.last() else { break };
            after = Some(l.id.clone());
            let full = page.len() == 200;
            out.extend(page.into_iter().filter(|p| include_archived || p.text("status") != "archived"));
            if !full {
                break;
            }
        }
        Ok(out)
    }

    /// One row per project: status, priority, health and what is in it.
    pub fn portfolio(&self, now_ms: u64) -> Result<Vec<Value>, WsError> {
        let mut rows = vec![];
        for p in self.projects(false)? {
            let h = self.health(&p.id, now_ms)?;
            let mut counts: BTreeMap<String, u64> = BTreeMap::new();
            for o in self.project_objects(&p.id)? {
                *counts.entry(o.ty).or_default() += 1;
            }
            rows.push(
                Value::obj()
                    .with("id", Value::str(&p.id))
                    .with("name", Value::str(p.name()))
                    .with("status", Value::str(p.text("status")))
                    .with("priority", Value::str(p.text("priority")))
                    .with("health", Value::str(h.level))
                    .with("signals", Value::Num(h.signals.len() as f64))
                    .with("last_activity", Value::Num(h.last_activity as f64))
                    .with("objects", Value::Obj(counts.into_iter().map(|(k, v)| (k, Value::Num(v as f64))).collect())),
            );
        }
        Ok(rows)
    }

    /// Everything that needs a person across all non-archived projects, most urgent first, each with its reason.
    pub fn attention(&self, now_ms: u64, limit: usize) -> Result<Vec<Value>, WsError> {
        let mut items: Vec<(u8, Value)> = vec![];
        for p in self.projects(false)? {
            for sg in self.health(&p.id, now_ms)?.signals {
                items.push((rank(sg.severity), sg.to_value().with("project_id", Value::str(&p.id)).with("project", Value::str(p.name()))));
            }
        }
        let new = self.inbox_list(true, None, 1000)?;
        if !new.is_empty() {
            items.push((
                1,
                Value::obj()
                    .with("code", Value::str("inbox"))
                    .with("severity", Value::str("attention"))
                    .with("message", Value::str(&format!("{} Inbox item(s) wait to be sorted", new.len())))
                    .with("evidence", Value::Arr(new.iter().take(20).map(|o| Value::str(&o.id)).collect())),
            ));
        }
        items.sort_by_key(|x| std::cmp::Reverse(x.0));
        Ok(items.into_iter().map(|x| x.1).take(limit).collect())
    }

    /// A compact, sourced snapshot of a project for an agent or a person picking the work up. Each entry names its source object and when it
    /// last changed; entries that are only proposed or inferred say so, entries older than the review interval are marked outdated.
    pub fn context_package(&self, project: &str, now_ms: u64) -> Result<Value, WsError> {
        let p = self.get(project, &Scope::Workspace)?;
        let objs = self.project_objects(project)?;
        let interval = p.fields.get("review_interval_days").and_then(|x| x.as_i64()).filter(|d| *d > 0).map(|d| d as u64).unwrap_or(DEFAULT_REVIEW_DAYS);
        let entry = |o: &Object| {
            let mut v = Value::obj()
                .with("source", Value::str(&o.id))
                .with("type", Value::str(&o.ty))
                .with("title", Value::str(o.name()))
                .with("updated_at", Value::Num(o.updated_at as f64))
                .with("provenance", Value::str(&o.label));
            if matches!(o.label.as_str(), "proposed" | "inferred") {
                v = v.with("unconfirmed", Value::Bool(true));
            }
            if now_ms.saturating_sub(o.updated_at) > interval * DAY {
                v = v.with("outdated", Value::Bool(true));
            }
            v
        };
        let mut recent: Vec<&Object> = objs.iter().filter(|o| o.ty != "folder" && !(o.ty == "file_asset" && o.text("state") == "trashed")).collect();
        recent.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then(a.id.cmp(&b.id)));
        let of = |ty: &str, pred: &dyn Fn(&Object) -> bool| -> Value { Value::Arr(objs.iter().filter(|o| o.ty == ty && pred(o)).take(20).map(&entry).collect()) };
        let mut decisions = of("decision", &|o| o.text("status") == "accepted");
        // two accepted decisions that none supersedes may contradict each other: flag, never resolve
        let mut conflicting = vec![];
        if let Value::Arr(d) = &decisions {
            for a in d.iter() {
                for b in d.iter() {
                    let (x, y) = (a.get("title").and_then(|t| t.as_str()).unwrap_or(""), b.get("title").and_then(|t| t.as_str()).unwrap_or(""));
                    let (nx, ny) = (negation_core(x), negation_core(y));
                    if x < y && nx.0 == ny.0 && nx.1 != ny.1 {
                        conflicting.push(Value::Arr(vec![a.get("source").cloned().unwrap_or(Value::Null), b.get("source").cloned().unwrap_or(Value::Null)]));
                    }
                }
            }
        }
        if let Value::Arr(d) = &mut decisions {
            d.truncate(20);
        }
        let h = self.health(project, now_ms)?;
        Ok(Value::obj()
            .with("project", Value::obj().with("id", Value::str(project)).with("name", Value::str(p.name())).with("purpose", Value::str(p.text("purpose"))).with("status", Value::str(p.text("status"))).with("provenance", Value::str(&p.label)))
            .with("generated_at", Value::Num(now_ms as f64))
            .with("health", Value::str(h.level))
            .with("signals", Value::Arr(h.signals.iter().map(|x| x.to_value()).collect()))
            .with("accepted_decisions", decisions)
            .with("possibly_conflicting_decisions", Value::Arr(conflicting))
            .with("open_milestones", of("milestone", &|o| o.text("status") == "open"))
            .with("open_decisions", of("decision", &|o| o.text("status") == "proposed"))
            .with("recently_changed", Value::Arr(recent.iter().take(10).map(|o| entry(o)).collect()))
            .with("counts", Value::obj().with("objects", Value::Num(objs.len() as f64)).with("files", Value::Num(objs.iter().filter(|o| o.ty == "file_asset").count() as f64)))
            .with("note", Value::str("Built from what is stored in the workspace. Items marked unconfirmed were proposed or inferred, not confirmed by a person; items marked outdated have not changed within the review interval.")))
    }

    /// Where to pick up: last change, open items and suggested next steps, each tied to the signal that suggests it.
    pub fn resume(&self, project: &str, now_ms: u64) -> Result<Value, WsError> {
        let h = self.health(project, now_ms)?;
        let mut objs = self.project_objects(project)?;
        objs.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then(a.id.cmp(&b.id)));
        let steps: Vec<Value> = h
            .signals
            .iter()
            .map(|s| {
                Value::obj()
                    .with(
                        "next",
                        Value::str(match s.code {
                            "overdue_milestones" => "review the overdue milestones: finish, move the date, or mark missed",
                            "unresolved_decisions" => "decide, or reject, the open proposals",
                            "blocked_items" => "look at what the blocked items wait on",
                            "files_unavailable" => "check the unavailable files (grant, restore or remove them)",
                            "sync_conflicts" => "resolve the sync conflicts",
                            "stale" => "review the project: is it still active?",
                            _ => "check the target date",
                        }),
                    )
                    .with("because", Value::str(&s.message))
            })
            .collect();
        Ok(Value::obj()
            .with("project_id", Value::str(project))
            .with("last_activity", Value::Num(h.last_activity as f64))
            .with(
                "last_changed",
                Value::Arr(
                    objs.iter()
                        .filter(|o| o.ty != "folder")
                        .take(5)
                        .map(|o| Value::obj().with("id", Value::str(&o.id)).with("title", Value::str(o.name())).with("type", Value::str(&o.ty)).with("updated_at", Value::Num(o.updated_at as f64)))
                        .collect(),
                ),
            )
            .with("next_steps", Value::Arr(steps)))
    }

    /// A handover: the context package plus a readable summary a new owner (or agent) can start from.
    pub fn handover(&self, project: &str, now_ms: u64) -> Result<(Value, String), WsError> {
        let pkg = self.context_package(project, now_ms)?;
        let p = pkg.get("project").cloned().unwrap_or(Value::Null);
        let mut t = format!(
            "# Handover: {}\n\nPurpose: {}\nStatus: {}\nHealth: {}\n\n",
            p.get("name").and_then(|x| x.as_str()).unwrap_or(""),
            p.get("purpose").and_then(|x| x.as_str()).unwrap_or(""),
            p.get("status").and_then(|x| x.as_str()).unwrap_or(""),
            pkg.get("health").and_then(|x| x.as_str()).unwrap_or("")
        );
        for (k, title) in [
            ("signals", "Needs attention"),
            ("accepted_decisions", "Accepted decisions"),
            ("open_decisions", "Open decisions"),
            ("open_milestones", "Open milestones"),
            ("recently_changed", "Recently changed"),
        ] {
            let items = pkg.get(k).and_then(|x| x.as_array()).cloned().unwrap_or_default();
            if items.is_empty() {
                continue;
            }
            t.push_str(&format!("## {}\n", title));
            for i in items {
                let line = i.get("message").or_else(|| i.get("title")).and_then(|x| x.as_str()).unwrap_or("");
                let src = i.get("source").and_then(|x| x.as_str()).map(|s| format!(" [{}]", s)).unwrap_or_default();
                let flags = [("unconfirmed", " (unconfirmed)"), ("outdated", " (outdated)")].iter().filter(|(f, _)| i.get(f).is_some()).map(|(_, l)| *l).collect::<String>();
                t.push_str(&format!("- {}{}{}\n", line, src, flags));
            }
            t.push('\n');
        }
        t.push_str("Generated from the workspace's stored records; items in brackets are object ids.\n");
        Ok((pkg, t))
    }

    /// Runs the checks now and records that it did. Triggered by a session start, a command or a person; there is no background process.
    pub fn watch_tick(&self, actor: &Actor, now_ms: u64) -> Result<Value, WsError> {
        let filed = self.inbox_apply_rules(actor)?.len();
        let att = self.attention(now_ms, 100)?;
        let ev = self.event(actor, "watch_tick", &[], "committed", Value::obj().with("attention_items", Value::Num(att.len() as f64)).with("inbox_filed_by_rules", Value::Num(filed as f64)));
        self.commit(vec![ev])?;
        Ok(Value::obj()
            .with("ran_at", Value::Num(now_ms as f64))
            .with("attention_items", Value::Num(att.len() as f64))
            .with("inbox_filed_by_rules", Value::Num(filed as f64))
            .with("runs", Value::str("only when asked (session start, command or person); there is no background process")))
    }
}
