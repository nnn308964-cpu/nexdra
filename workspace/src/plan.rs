//! The safe command engine for file operations (spec BN-10): plan → validate → preview → approve → execute → verify → record → undo.
//!
//! A plan is a list of steps that is stored before anything runs. Its hash covers the steps, so an approval applies to exactly what was
//! previewed. Plans that delete for good, or touch more than `BULK_THRESHOLD` files, need the person's approval; an agent can propose and
//! run an approved plan but can never approve one. Every step is checked again right before it runs (the world may have changed since the
//! preview); a failure stops the plan and reports what ran and what did not. Reversible steps can be undone; permanent deletes cannot.

use crate::{invalid, now, rid, Actor, Scope, Workspace, WsError, SRC};
use nexdra_kernel::json::{self, Value};
use nexdra_memory::engine::NewRecord;

pub const NS_PLAN: &str = "wos:plan";
pub const BULK_THRESHOLD: usize = 5;
pub const MAX_STEPS: usize = 500;

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Trash(String),
    Restore(String),
    Move(String, Option<String>),
    Rename(String, String),
    /// Permanent delete of an already trashed file. Irreversible.
    Purge(String),
}
impl Step {
    pub fn id(&self) -> &str {
        match self {
            Step::Trash(i) | Step::Restore(i) | Step::Move(i, _) | Step::Rename(i, _) | Step::Purge(i) => i,
        }
    }
    pub fn op(&self) -> &'static str {
        match self {
            Step::Trash(_) => "trash",
            Step::Restore(_) => "restore",
            Step::Move(..) => "move",
            Step::Rename(..) => "rename",
            Step::Purge(_) => "purge",
        }
    }
    pub fn destructive(&self) -> bool {
        matches!(self, Step::Purge(_))
    }
    pub fn to_value(&self) -> Value {
        let v = Value::obj().with("op", Value::str(self.op())).with("id", Value::str(self.id()));
        match self {
            Step::Move(_, f) => v.with("to", f.as_deref().map(Value::str).unwrap_or(Value::Null)),
            Step::Rename(_, n) => v.with("name", Value::str(n)),
            _ => v,
        }
    }
    pub fn from_value(v: &Value) -> Result<Step, String> {
        let id = v.get("id").and_then(|x| x.as_str()).ok_or("a step needs an id")?.to_string();
        Ok(match v.get("op").and_then(|x| x.as_str()).ok_or("a step needs an op")? {
            "trash" => Step::Trash(id),
            "restore" => Step::Restore(id),
            "move" => Step::Move(id, v.get("to").and_then(|x| x.as_str()).map(String::from)),
            "rename" => Step::Rename(id, v.get("name").and_then(|x| x.as_str()).ok_or("rename needs a name")?.to_string()),
            "purge" => Step::Purge(id),
            o => return Err(format!("unknown operation '{}' (supported: trash, restore, move, rename, purge)", o)),
        })
    }
}

#[derive(Debug, Clone)]
pub struct Plan {
    pub id: String,
    pub ver: u64,
    pub steps: Vec<Step>,
    pub hash: String,
    pub project: Option<String>,
    pub proposed_by: String,
    /// proposed | approved | executed | failed | undone | cancelled
    pub status: String,
    pub needs_approval: bool,
    pub approved_by: Option<String>,
    pub warnings: Vec<String>,
    pub problems: Vec<String>,
    pub results: Vec<Value>,
    pub preview: Vec<Value>,
}
impl Plan {
    pub fn to_value(&self) -> Value {
        Value::obj()
            .with("id", Value::str(&self.id))
            .with("status", Value::str(&self.status))
            .with("hash", Value::str(&self.hash))
            .with("needs_approval", Value::Bool(self.needs_approval))
            .with("approved_by", self.approved_by.as_deref().map(Value::str).unwrap_or(Value::Null))
            .with("proposed_by", Value::str(&self.proposed_by))
            .with("steps", Value::Arr(self.steps.iter().map(|s| s.to_value()).collect()))
            .with("preview", Value::Arr(self.preview.clone()))
            .with("warnings", Value::Arr(self.warnings.iter().map(|w| Value::str(w)).collect()))
            .with("problems", Value::Arr(self.problems.iter().map(|w| Value::str(w)).collect()))
            .with("results", Value::Arr(self.results.clone()))
    }
    fn body(&self) -> Value {
        Value::obj()
            .with("steps", Value::Arr(self.steps.iter().map(|s| s.to_value()).collect()))
            .with("hash", Value::str(&self.hash))
            .with("project", self.project.as_deref().map(Value::str).unwrap_or(Value::Null))
            .with("proposed_by", Value::str(&self.proposed_by))
            .with("status", Value::str(&self.status))
            .with("needs_approval", Value::Bool(self.needs_approval))
            .with("approved_by", self.approved_by.as_deref().map(Value::str).unwrap_or(Value::Null))
            .with("warnings", Value::Arr(self.warnings.iter().map(|w| Value::str(w)).collect()))
            .with("problems", Value::Arr(self.problems.iter().map(|w| Value::str(w)).collect()))
            .with("results", Value::Arr(self.results.clone()))
            .with("preview", Value::Arr(self.preview.clone()))
            .with("at", Value::Num(now() as f64))
    }
}

fn strs(v: Option<&Value>) -> Vec<String> {
    v.and_then(|x| x.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default()
}

impl Workspace {
    fn scope_of(project: &Option<String>) -> Scope {
        match project {
            Some(p) => Scope::Project(p.clone()),
            None => Scope::Workspace,
        }
    }

    fn plan_from(r: &nexdra_memory::engine::Record) -> Result<Plan, WsError> {
        let b = &r.body;
        let steps = b
            .get("steps")
            .and_then(|x| x.as_array())
            .ok_or_else(|| WsError::Storage("plan without steps".into()))?
            .iter()
            .map(|s| Step::from_value(s).map_err(WsError::Storage))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Plan {
            id: r.id.clone(),
            ver: r.ver,
            steps,
            hash: b.get("hash").and_then(|x| x.as_str()).unwrap_or("").into(),
            project: b.get("project").and_then(|x| x.as_str()).map(String::from),
            proposed_by: b.get("proposed_by").and_then(|x| x.as_str()).unwrap_or("").into(),
            status: b.get("status").and_then(|x| x.as_str()).unwrap_or("proposed").into(),
            needs_approval: b.get("needs_approval").and_then(|x| x.as_bool()).unwrap_or(true),
            approved_by: b.get("approved_by").and_then(|x| x.as_str()).map(String::from),
            warnings: strs(b.get("warnings")),
            problems: strs(b.get("problems")),
            results: b.get("results").and_then(|x| x.as_array()).cloned().unwrap_or_default(),
            preview: b.get("preview").and_then(|x| x.as_array()).cloned().unwrap_or_default(),
        })
    }

    pub fn plan_get(&self, id: &str) -> Result<Plan, WsError> {
        let r = self.engine.get(id)?.filter(|r| !r.deleted && r.kind == "plan").ok_or_else(|| WsError::NotFound(format!("plan {}", id)))?;
        Self::plan_from(&r)
    }

    /// Checks a step against the current state. Returns the problems, a one-line preview and warnings. Reads only.
    fn check_step(&self, s: &Step, scope: &Scope, taken: &mut std::collections::BTreeMap<(String, String), String>) -> (Vec<String>, Value, Vec<String>) {
        let mut problems = vec![];
        let mut warns = vec![];
        let a = match self.get(s.id(), scope) {
            Ok(o) if o.ty == "file_asset" => o,
            Ok(_) => return (vec![format!("{} is not a file", s.id())], Value::obj().with("op", Value::str(s.op())).with("id", Value::str(s.id())), warns),
            Err(_) => return (vec![format!("{} was not found", s.id())], Value::obj().with("op", Value::str(s.op())).with("id", Value::str(s.id())), warns),
        };
        let name = a.text("name").to_string();
        let folder = a.text("folder").to_string();
        let proj = a.project_id.clone().unwrap_or_default();
        let state = a.text("state");
        let clash = |this: &Workspace, name: &str, folder: &str, except: &str| -> Option<String> {
            this.assets(Some(&proj), &Scope::Workspace).ok()?.into_iter().find(|o| o.id != except && o.text("state") == "active" && o.text("name") == name && o.text("folder") == folder).map(|o| o.id)
        };
        let mut line = format!("{} '{}'", s.op(), name);
        match s {
            Step::Trash(_) => {
                if state == "trashed" {
                    problems.push(format!("'{}' is already in the trash", name));
                }
            }
            Step::Restore(_) => {
                if state != "trashed" {
                    problems.push(format!("'{}' is not in the trash", name));
                } else if let Some(c) = clash(self, &name, &folder, &a.id) {
                    problems.push(format!("restoring '{}' would collide with {}", name, c));
                }
            }
            Step::Move(_, to) => {
                let to = to.clone().unwrap_or_default();
                line = format!("move '{}' to {}", name, if to.is_empty() { "the project root".into() } else { to.clone() });
                if to == folder {
                    problems.push(format!("'{}' is already there", name));
                } else if let Some(c) = taken.get(&(to.clone(), name.clone())).cloned().or_else(|| clash(self, &name, &to, &a.id)) {
                    problems.push(format!("'{}' would collide with {} in the target folder", name, c));
                } else {
                    taken.insert((to, name.clone()), a.id.clone());
                }
                if a.text("storage") == "reference" {
                    warns.push(format!("'{}' is a reference: only its place in the workspace changes, the file on disk does not move", name));
                }
            }
            Step::Rename(_, n) => {
                line = format!("rename '{}' to '{}'", name, n);
                if let Some(c) = taken.get(&(folder.clone(), n.clone())).cloned().or_else(|| clash(self, n, &folder, &a.id)) {
                    problems.push(format!("the name '{}' is already used by {}", n, c));
                } else {
                    taken.insert((folder.clone(), n.clone()), a.id.clone());
                }
                if a.text("storage") == "reference" {
                    warns.push(format!("'{}' is a reference: the file on disk keeps its name", name));
                }
            }
            Step::Purge(_) => {
                line = format!("delete '{}' permanently (cannot be undone)", name);
                if state != "trashed" {
                    problems.push(format!("'{}' must be in the trash before it can be deleted permanently", name));
                }
                if a.text("storage") == "reference" {
                    warns.push(format!("'{}' is a reference: only the record is deleted, the file on disk stays", name));
                }
            }
        }
        let deps = self.dependents(&a.id, &Scope::Workspace).map(|d| d.len()).unwrap_or(0);
        if deps > 0 && matches!(s, Step::Trash(_) | Step::Purge(_) | Step::Move(..) | Step::Rename(..)) {
            warns.push(format!("{} other item(s) depend on or point at '{}'", deps, name));
        }
        (
            problems,
            Value::obj()
                .with("op", Value::str(s.op()))
                .with("id", Value::str(s.id()))
                .with("summary", Value::str(&line))
                .with("destructive", Value::Bool(s.destructive()))
                .with("dependents", Value::Num(deps as f64)),
            warns,
        )
    }

    /// Builds and stores a plan with its preview. Nothing is changed. Problems found now are listed; a plan with problems cannot be approved.
    pub fn plan_create(&self, actor: &Actor, project: Option<&str>, steps: Vec<Step>) -> Result<Plan, WsError> {
        let plan = self.plan_build(actor, project, steps)?;
        let ev = self.event(actor, "plan_create", &[&plan.id], "committed", Value::obj().with("steps", Value::Num(plan.steps.len() as f64)).with("needs_approval", Value::Bool(plan.needs_approval)));
        let rec = NewRecord::new(NS_PLAN, "plan", SRC, plan.body()).id(&plan.id).expect(0);
        self.commit(vec![rec, ev])?;
        self.plan_get(&plan.id)
    }

    /// Simulation: exactly the checks and preview of `plan_create`, but nothing is stored, nothing is recorded and nothing can be run from it.
    pub fn plan_simulate(&self, actor: &Actor, project: Option<&str>, steps: Vec<Step>) -> Result<Plan, WsError> {
        let mut p = self.plan_build(actor, project, steps)?;
        p.id = "simulation".into();
        p.status = "simulated".into();
        Ok(p)
    }

    fn plan_build(&self, actor: &Actor, project: Option<&str>, steps: Vec<Step>) -> Result<Plan, WsError> {
        if steps.is_empty() || steps.len() > MAX_STEPS {
            return invalid(format!("a plan has 1-{} steps", MAX_STEPS));
        }
        let project = project.map(String::from);
        let scope = Self::scope_of(&project);
        let mut taken = Default::default();
        let (mut problems, mut warnings, mut preview) = (vec![], vec![], vec![]);
        let mut seen = std::collections::BTreeSet::new();
        for s in &steps {
            if !seen.insert((s.op(), s.id().to_string())) {
                problems.push(format!("{} {} appears twice", s.op(), s.id()));
            }
            let (p, v, w) = self.check_step(s, &scope, &mut taken);
            problems.extend(p);
            warnings.extend(w);
            preview.push(v);
        }
        warnings.push("Impact covers relations recorded in the workspace; files used by things outside it (other programs, links elsewhere) are not known, so coverage may be incomplete.".into());
        let hash = nexdra_kernel::checksum::sha256_hex(json::to_string(&Value::Arr(steps.iter().map(|s| s.to_value()).collect())).as_bytes());
        let needs_approval = steps.iter().any(|s| s.destructive()) || steps.len() > BULK_THRESHOLD;
        Ok(Plan {
            id: rid("plan"),
            ver: 0,
            steps,
            hash,
            project,
            proposed_by: actor.id.clone(),
            status: "proposed".into(),
            needs_approval,
            approved_by: None,
            warnings,
            problems,
            results: vec![],
            preview,
        })
    }

    /// Only a person approves, and only the exact steps that were previewed (`hash`).
    pub fn plan_approve(&self, approver: &Actor, id: &str, hash: &str) -> Result<Plan, WsError> {
        if approver.kind != "user" {
            return Err(WsError::Refused("only the person can approve a plan; an agent can propose it".into()));
        }
        let mut p = self.plan_get(id)?;
        if p.status != "proposed" {
            return Err(WsError::Conflict(format!("the plan is {}", p.status)));
        }
        if p.hash != hash {
            return Err(WsError::Conflict("the approval does not match the previewed steps".into()));
        }
        if !p.problems.is_empty() {
            return Err(WsError::Refused(format!("the plan has problems and cannot be approved: {}", p.problems.join("; "))));
        }
        p.status = "approved".into();
        p.approved_by = Some(approver.id.clone());
        let ev = self.event(approver, "plan_approve", &[id], "committed", Value::obj().with("hash", Value::str(hash)));
        let rec = NewRecord::new(NS_PLAN, "plan", SRC, p.body()).id(id).expect(p.ver);
        self.commit(vec![rec, ev])?;
        self.plan_get(id)
    }

    pub fn plan_cancel(&self, actor: &Actor, id: &str) -> Result<Plan, WsError> {
        let mut p = self.plan_get(id)?;
        if p.status != "proposed" && p.status != "approved" {
            return Err(WsError::Conflict(format!("the plan is {}", p.status)));
        }
        p.status = "cancelled".into();
        let ev = self.event(actor, "plan_cancel", &[id], "committed", Value::obj());
        self.commit(vec![NewRecord::new(NS_PLAN, "plan", SRC, p.body()).id(id).expect(p.ver), ev])?;
        self.plan_get(id)
    }

    fn run_step(&self, actor: &Actor, s: &Step, scope: &Scope) -> Result<Value, WsError> {
        // the undo information is read first, because the step changes it
        let before = self.get(s.id(), scope)?;
        let undo = match s {
            Step::Trash(_) => Value::obj().with("op", Value::str("restore")),
            Step::Restore(_) => Value::obj().with("op", Value::str("trash")),
            Step::Move(..) => Value::obj().with("op", Value::str("move")).with("to", Some(before.text("folder")).filter(|f| !f.is_empty()).map(Value::str).unwrap_or(Value::Null)),
            Step::Rename(..) => Value::obj().with("op", Value::str("rename")).with("name", Value::str(before.text("name"))),
            Step::Purge(_) => Value::Null,
        };
        match s {
            Step::Trash(i) => self.trash_asset(actor, i, scope).map(|_| ()),
            Step::Restore(i) => self.restore_asset(actor, i, scope).map(|_| ()),
            Step::Move(i, f) => self.move_asset(actor, i, f.as_deref(), scope).map(|_| ()),
            Step::Rename(i, n) => self.rename_asset(actor, i, n, scope).map(|_| ()),
            Step::Purge(i) => self.purge_asset_and_blobs(actor, i, i, scope).map(|_| ()),
        }?;
        // verify: read the state back
        let after = self.get(s.id(), scope);
        let ok = match (s, &after) {
            (Step::Purge(_), Err(WsError::NotFound(_))) => true,
            (Step::Trash(_), Ok(o)) => o.text("state") == "trashed",
            (Step::Restore(_), Ok(o)) => o.text("state") == "active",
            (Step::Move(_, f), Ok(o)) => o.text("folder") == f.as_deref().unwrap_or(""),
            (Step::Rename(_, n), Ok(o)) => o.text("name") == n,
            _ => false,
        };
        if !ok {
            return Err(WsError::Unverified(format!("{} {} did not read back as expected", s.op(), s.id())));
        }
        Ok(undo)
    }

    /// Runs an approved plan (or an unapproved small, non-destructive one). Returns the plan with a result per step.
    pub fn plan_execute(&self, actor: &Actor, id: &str) -> Result<Plan, WsError> {
        let mut p = self.plan_get(id)?;
        match p.status.as_str() {
            "executed" | "failed" => return Ok(p), // a repeated request returns the recorded outcome and runs nothing again
            "proposed" if p.needs_approval => return Err(WsError::Refused("this plan needs the person's approval first (bulk or permanent delete)".into())),
            "proposed" | "approved" => {}
            s => return Err(WsError::Conflict(format!("the plan is {}", s))),
        }
        if !p.problems.is_empty() {
            return Err(WsError::Refused(format!("the plan has problems: {}", p.problems.join("; "))));
        }
        let scope = Self::scope_of(&p.project);
        p.results.clear();
        let mut failed = false;
        for (i, s) in p.steps.clone().iter().enumerate() {
            if failed {
                p.results.push(Value::obj().with("step", Value::Num(i as f64)).with("status", Value::str("not_run")));
                continue;
            }
            match self.run_step(actor, s, &scope) {
                Ok(undo) => p.results.push(Value::obj().with("step", Value::Num(i as f64)).with("status", Value::str("ok")).with("undo", undo)),
                Err(e) => {
                    failed = true;
                    p.results.push(Value::obj().with("step", Value::Num(i as f64)).with("status", Value::str("failed")).with("detail", Value::str(&e.to_string())));
                }
            }
        }
        p.status = if failed { "failed" } else { "executed" }.into();
        let done = p.results.iter().filter(|r| r.get("status").and_then(|x| x.as_str()) == Some("ok")).count();
        let ev = self.event(
            actor,
            "plan_execute",
            &[id],
            if failed { "partial_failure" } else { "committed" },
            Value::obj().with("steps_done", Value::Num(done as f64)).with("steps_total", Value::Num(p.steps.len() as f64)),
        );
        self.commit(vec![NewRecord::new(NS_PLAN, "plan", SRC, p.body()).id(id).expect(p.ver), ev])?;
        self.plan_get(id)
    }

    /// Reverses the executed, reversible steps (last first). Permanent deletes stay deleted and are reported as such.
    pub fn plan_undo(&self, actor: &Actor, id: &str) -> Result<Plan, WsError> {
        let mut p = self.plan_get(id)?;
        if p.status != "executed" && p.status != "failed" {
            return Err(WsError::Conflict(format!("the plan is {}; only an executed plan can be undone", p.status)));
        }
        let scope = Self::scope_of(&p.project);
        let mut results = p.results.clone();
        for i in (0..p.steps.len()).rev() {
            let r = results[i].clone();
            if r.get("status").and_then(|x| x.as_str()) != Some("ok") {
                continue;
            }
            let u = r.get("undo").cloned().unwrap_or(Value::Null);
            let sid = p.steps[i].id().to_string();
            let res = match u.get("op").and_then(|x| x.as_str()) {
                None => Err(WsError::Refused("a permanent delete cannot be undone".into())),
                Some("restore") => self.restore_asset(actor, &sid, &scope).map(|_| ()),
                Some("trash") => self.trash_asset(actor, &sid, &scope).map(|_| ()),
                Some("move") => self.move_asset(actor, &sid, u.get("to").and_then(|x| x.as_str()), &scope).map(|_| ()),
                Some("rename") => self.rename_asset(actor, &sid, u.get("name").and_then(|x| x.as_str()).unwrap_or(""), &scope).map(|_| ()),
                Some(_) => Err(WsError::Storage("unknown undo".into())),
            };
            let (status, detail) = match res {
                Ok(()) => ("undone", String::new()),
                Err(WsError::Refused(m)) if m.contains("permanent") => ("irreversible", m),
                Err(e) => ("undo_failed", e.to_string()),
            };
            results[i] = r.with("status", Value::str(status)).with("detail", Value::str(&detail));
        }
        p.results = results;
        p.status = "undone".into();
        let bad = p.results.iter().filter(|r| matches!(r.get("status").and_then(|x| x.as_str()), Some("irreversible") | Some("undo_failed"))).count();
        let ev = self.event(actor, "plan_undo", &[id], if bad > 0 { "partial" } else { "committed" }, Value::obj().with("not_undone", Value::Num(bad as f64)));
        self.commit(vec![NewRecord::new(NS_PLAN, "plan", SRC, p.body()).id(id).expect(p.ver), ev])?;
        self.plan_get(id)
    }
}
