//! Actions of the `workspace` tool for files, plans, search, collections, the Inbox, insight, sync status and backup. They call the same domain
//! functions as the UI. Permissions: reading or writing the person's own folders needs a path grant from the permission engine (a Need on that
//! path); a plan with a permanent delete or more than a handful of files needs DELETE permission, which is the person's approval prompt.

use crate::discover::Query;
use crate::plan::Step;
use crate::storage::Import;
use crate::tool::WorkspaceTool;
use crate::*;
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{Category, Target};
use nexdra_tool_runtime::{Need, ToolError};
use std::path::PathBuf;

pub const EXT_ACTIONS: [&str; 46] = [
    "grant_add",
    "grants",
    "grant_revoke",
    "providers",
    "import_file",
    "reference_file",
    "create_content",
    "replace_content",
    "read_content",
    "revisions",
    "restore_revision",
    "rename_file",
    "move_file",
    "copy_file",
    "trash_file",
    "restore_file",
    "export_file",
    "check_file",
    "duplicates",
    "gc_blobs",
    "plan_create",
    "plan_get",
    "plan_execute",
    "plan_undo",
    "plan_cancel",
    "search",
    "collection_create",
    "collection_add",
    "collection_remove",
    "collection_members",
    "inbox_capture",
    "inbox_suggest",
    "inbox_file",
    "inbox_list",
    "rule_create",
    "health",
    "portfolio",
    "attention",
    "context",
    "resume",
    "handover",
    "watch",
    "sync_status",
    "backup_create",
    "simulate",
    "mode_get",
];

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("")
}
fn opt(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(|x| x.as_str()).filter(|x| !x.is_empty()).map(String::from)
}
fn flag(v: &Value, k: &str) -> bool {
    v.get(k).and_then(|x| x.as_bool()).unwrap_or(false)
}
fn num(v: &Value, k: &str, d: i64) -> i64 {
    v.get(k).and_then(|x| x.as_i64()).unwrap_or(d)
}
fn err(e: WsError) -> ToolError {
    ToolError::Failed(e.to_string())
}
fn bad<T>(m: impl Into<String>) -> Result<T, ToolError> {
    Err(ToolError::Failed(m.into()))
}
fn now_ms() -> u64 {
    nexdra_memory::util::now_ms()
}
fn need(c: Category, p: PathBuf) -> Need {
    Need { category: c, target: Target::Path(p), cwd: None }
}

fn parse_steps(input: &Value) -> Result<Vec<Step>, ToolError> {
    let a = input.get("steps").and_then(|x| x.as_array()).ok_or_else(|| ToolError::Failed("steps is required: a list of {op, id, to?, name?}".into()))?;
    a.iter().map(|v| Step::from_value(v).map_err(ToolError::Failed)).collect()
}

fn query_of(input: &Value) -> Query {
    let mut q = input.get("query").map(Query::from_value).unwrap_or_default();
    if q.text.is_none() {
        q.text = opt(input, "text");
    }
    q
}

impl WorkspaceTool {
    pub(crate) fn needs_ext(&self, input: &Value) -> Option<Result<Vec<Need>, String>> {
        let a = s(input, "action");
        if !EXT_ACTIONS.contains(&a) {
            return None;
        }
        let path = || -> Result<PathBuf, String> { opt(input, "path").map(PathBuf::from).ok_or_else(|| "path is required".to_string()) };
        Some(match a {
            "grant_add" => path().map(|p| vec![need(if flag(input, "writable") { Category::Write } else { Category::Read }, p)]),
            "import_file" | "reference_file" => path().map(|p| vec![need(Category::Read, p), need(Category::Write, self.workspace().dir().to_path_buf())]),
            "export_file" => path().map(|p| vec![need(Category::Write, p)]),
            "backup_create" => path().map(|p| vec![need(Category::Write, p)]),
            "plan_execute" => match self.workspace().plan_get(s(input, "id")) {
                // a permanent delete always asks the permission engine for DELETE (which Emergency Lockdown refuses)
                Ok(p) if p.steps.iter().any(|st| matches!(st, crate::plan::Step::Purge(_))) => Ok(vec![need(Category::Delete, self.workspace().dir().to_path_buf())]),
                Ok(p) if p.needs_approval && p.status == "proposed" => Ok(vec![need(Category::Delete, self.workspace().dir().to_path_buf())]),
                Ok(_) => Ok(vec![need(Category::Write, self.workspace().dir().to_path_buf())]),
                Err(e) => Err(e.to_string()),
            },
            "grants" | "providers" | "read_content" | "revisions" | "check_file" | "duplicates" | "plan_get" | "search" | "collection_members" | "inbox_list" | "health" | "portfolio"
            | "attention" | "context" | "resume" | "handover" | "sync_status" => Ok(vec![]),
            _ => Ok(vec![need(Category::Write, self.workspace().dir().to_path_buf())]),
        })
    }

    pub(crate) fn execute_ext(&self, ctx: &str, input: &Value, actor: &Actor, scope: &Scope) -> Option<Result<Value, ToolError>> {
        let a = s(input, "action");
        if !EXT_ACTIONS.contains(&a) {
            return None;
        }
        Some(self.run_ext(a, ctx, input, actor, scope))
    }

    fn run_ext(&self, a: &str, ctx: &str, input: &Value, actor: &Actor, scope: &Scope) -> Result<Value, ToolError> {
        let w = self.workspace();
        let id = s(input, "id");
        let project = || -> Result<String, ToolError> {
            opt(input, "project")
                .or_else(|| if let Scope::Project(p) = scope { Some(p.clone()) } else { None })
                .ok_or_else(|| ToolError::Failed("project is required (or focus a project first)".into()))
        };
        let done = |d: Done, what: &str| {
            Value::obj()
                .with("outcome", Value::str(what))
                .with("id", Value::str(&d.id))
                .with("version", Value::Num(d.ver as f64))
                .with("replayed", Value::Bool(d.replayed))
                .with("verified", Value::Bool(true))
        };
        let obj_list = |v: Vec<Object>| Value::Arr(v.iter().map(|o| o.to_value()).collect());
        match a {
            "providers" => Ok(Value::obj().with(
                "providers",
                Value::Arr(
                    storage::providers()
                        .iter()
                        .map(|p| {
                            Value::obj()
                                .with("name", Value::str(p.name))
                                .with("read", Value::Bool(p.read))
                                .with("write", Value::Bool(p.write))
                                .with("versioning", Value::Bool(p.versioning))
                                .with("trash", Value::Bool(p.trash))
                                .with("watch", Value::Bool(p.watch))
                                .with("needs_grant", Value::Bool(p.needs_grant))
                        })
                        .collect(),
                ),
            )),
            "grant_add" => {
                let g = w.grant_add(actor, &PathBuf::from(s(input, "path")), flag(input, "writable")).map_err(err)?;
                Ok(Value::obj().with("outcome", Value::str("granted")).with("grant", Value::str(&g.id)).with("root", Value::str(&g.root.to_string_lossy())).with("writable", Value::Bool(g.writable)))
            }
            "grants" => Ok(Value::obj().with(
                "grants",
                Value::Arr(
                    w.grants()
                        .map_err(err)?
                        .iter()
                        .map(|g| Value::obj().with("id", Value::str(&g.id)).with("root", Value::str(&g.root.to_string_lossy())).with("writable", Value::Bool(g.writable)))
                        .collect(),
                ),
            )),
            "grant_revoke" => {
                w.grant_revoke(actor, id).map_err(err)?;
                Ok(Value::obj().with("outcome", Value::str("revoked")).with("note", Value::str("files referenced below it are now unavailable; nothing was deleted")))
            }
            "import_file" | "reference_file" => {
                let p = PathBuf::from(s(input, "path"));
                let pr = project()?;
                let (folder, key) = (opt(input, "folder"), opt(input, "op_key"));
                let i = Import { actor, project_id: &pr, folder: folder.as_deref(), source: &p, op_key: key.as_deref() };
                let d = if a == "import_file" { w.import_file(i) } else { w.reference_file(i) }.map_err(err)?;
                Ok(done(d, if a == "import_file" { "imported" } else { "referenced" }))
            }
            "create_content" => {
                let d = w.create_content(actor, &project()?, opt(input, "folder").as_deref(), s(input, "name"), s(input, "content").as_bytes(), opt(input, "op_key").as_deref()).map_err(err)?;
                Ok(done(d, "created"))
            }
            "replace_content" => {
                Ok(done(w.replace_content(actor, id, s(input, "content").as_bytes(), input.get("expect_version").and_then(|x| x.as_i64()).map(|x| x as u64), scope).map_err(err)?, "replaced"))
            }
            "read_content" => {
                let b = w.read_content(id, scope).map_err(err)?;
                match String::from_utf8(b.clone()) {
                    Ok(t) => Ok(Value::obj().with("text", Value::str(&t)).with("bytes", Value::Num(b.len() as f64))),
                    Err(_) => Ok(Value::obj().with("text", Value::Null).with("bytes", Value::Num(b.len() as f64)).with("note", Value::str("binary content is not shown; export the file instead"))),
                }
            }
            "revisions" => Ok(Value::obj().with(
                "revisions",
                Value::Arr(
                    w.revisions(id, scope)
                        .map_err(err)?
                        .iter()
                        .map(|r| {
                            Value::obj()
                                .with("n", Value::Num(r.n as f64))
                                .with("sha256", Value::str(&r.sha256))
                                .with("size", Value::Num(r.size as f64))
                                .with("at", Value::Num(r.at as f64))
                                .with("by", Value::str(&r.by))
                        })
                        .collect(),
                ),
            )),
            "restore_revision" => Ok(done(w.restore_revision(actor, id, num(input, "revision", 0) as u64, scope).map_err(err)?, "restored")),
            "rename_file" => Ok(done(w.rename_asset(actor, id, s(input, "name"), scope).map_err(err)?, "renamed")),
            "move_file" => Ok(done(w.move_asset(actor, id, opt(input, "folder").as_deref(), scope).map_err(err)?, "moved")),
            "copy_file" => Ok(done(w.copy_asset(actor, id, opt(input, "name").as_deref(), opt(input, "folder").as_deref(), scope).map_err(err)?, "copied")),
            "trash_file" => Ok(done(w.trash_asset(actor, id, scope).map_err(err)?, "trashed")),
            "restore_file" => Ok(done(w.restore_asset(actor, id, scope).map_err(err)?, "restored")),
            "export_file" => {
                let t = w.export_asset(actor, id, &PathBuf::from(s(input, "path")), scope).map_err(err)?;
                Ok(Value::obj().with("outcome", Value::str("exported")).with("path", Value::str(&t.to_string_lossy())).with("verified", Value::Bool(true)))
            }
            "check_file" => {
                let r = if id.is_empty() { w.check_all(opt(input, "project").as_deref(), scope).map_err(err)? } else { vec![w.check_asset(id, scope).map_err(err)?] };
                Ok(Value::obj().with(
                    "files",
                    Value::Arr(
                        r.iter().map(|c| Value::obj().with("id", Value::str(&c.id)).with("ok", Value::Bool(c.ok)).with("state", Value::str(&c.state)).with("detail", Value::str(&c.detail))).collect(),
                    ),
                ))
            }
            "duplicates" => Ok(Value::obj()
                .with(
                    "groups",
                    Value::Arr(
                        w.duplicates(opt(input, "project").as_deref(), scope)
                            .map_err(err)?
                            .iter()
                            .map(|g| Value::obj().with("kind", Value::str(&g.kind)).with("ids", Value::Arr(g.ids.iter().map(|i| Value::str(i)).collect())))
                            .collect(),
                    ),
                )
                .with("note", Value::str("suggestions only; nothing is merged or deleted"))),
            "gc_blobs" => {
                let v = w.gc_blobs(false, 3600).map_err(err)?;
                Ok(Value::obj()
                    .with("unreferenced_content", Value::Arr(v.iter().map(|h| Value::str(h)).collect()))
                    .with("note", Value::str("listed only; removing stored content is done by the person from the Storage screen")))
            }
            "plan_create" => {
                let p = w.plan_create(actor, opt(input, "project").as_deref().or(if let Scope::Project(p) = scope { Some(p.as_str()) } else { None }), parse_steps(input)?).map_err(err)?;
                Ok(p.to_value().with("note", Value::str("nothing has been changed yet; show the preview to the person, then run plan_execute with this hash")))
            }
            "simulate" => {
                let p = w.plan_simulate(actor, opt(input, "project").as_deref().or(if let Scope::Project(p) = scope { Some(p.as_str()) } else { None }), parse_steps(input)?).map_err(err)?;
                Ok(p.to_value()
                    .with("simulated", Value::Bool(true))
                    .with("stored", Value::Bool(false))
                    .with("note", Value::str("this was a simulation: nothing was stored or changed and it cannot be run; use plan_create to make a plan that can be approved")))
            }
            "mode_get" => Ok(Value::obj().with("mode", Value::str(&w.mode())).with("modes", Value::Arr(crate::mode::MODES.iter().map(|m| Value::str(m)).collect()))),
            "plan_get" => Ok(w.plan_get(id).map_err(err)?.to_value()),
            "plan_execute" => {
                let p = w.plan_get(id).map_err(err)?;
                if p.steps.iter().any(|st| matches!(st, crate::plan::Step::Purge(_))) && p.status != "executed" && p.status != "failed" && ctx != "person" {
                    return self.execute_permanent(actor, &p, input);
                }
                if p.needs_approval && p.status == "proposed" {
                    if s(input, "hash") != p.hash {
                        return bad("this plan needs approval: pass the plan's hash exactly as previewed");
                    }
                    // reaching this point means the permission engine granted DELETE for this call, i.e. the person approved the prompt
                    w.plan_approve(&Actor::user(&format!("{} (approved at the permission prompt)", ctx)), id, &p.hash).map_err(err)?;
                }
                Ok(w.plan_execute(actor, id).map_err(err)?.to_value())
            }
            "plan_undo" => Ok(w.plan_undo(actor, id).map_err(err)?.to_value()),
            "plan_cancel" => Ok(w.plan_cancel(actor, id).map_err(err)?.to_value()),
            "search" => {
                let r = w.search(&query_of(input), scope, num(input, "offset", 0).max(0) as usize, num(input, "limit", 25).clamp(1, 100) as usize).map_err(err)?;
                Ok(Value::obj().with("total", Value::Num(r.total as f64)).with("truncated", Value::Bool(r.truncated)).with(
                    "hits",
                    Value::Arr(r.hits.iter().map(|h| h.object.to_value().with("score", Value::Num(h.score as f64)).with("why", Value::Arr(h.why.iter().map(|x| Value::str(x)).collect()))).collect()),
                ))
            }
            "collection_create" => {
                let q = input.get("query").map(Query::from_value);
                Ok(Value::obj().with("outcome", Value::str("created")).with("id", Value::str(&w.create_collection(actor, s(input, "name"), q.as_ref()).map_err(err)?)))
            }
            "collection_add" => {
                w.collection_add(actor, s(input, "to"), s(input, "from")).map_err(err)?;
                Ok(Value::obj().with("outcome", Value::str("added")).with("note", Value::str("the original stays where it is")))
            }
            "collection_remove" => {
                w.collection_remove(actor, s(input, "to"), s(input, "from")).map_err(err)?;
                Ok(Value::obj().with("outcome", Value::str("removed")))
            }
            "collection_members" => Ok(Value::obj().with(
                "members",
                Value::Arr(w.collection_members(id, scope).map_err(err)?.iter().map(|(o, warn)| o.to_value().with("warning", warn.as_deref().map(Value::str).unwrap_or(Value::Null))).collect()),
            )),
            "inbox_capture" => Ok(Value::obj()
                .with("outcome", Value::str("captured"))
                .with(
                    "id",
                    Value::str(&w.inbox_capture(actor, s(input, "text"), if s(input, "source").is_empty() { "model" } else { s(input, "source") }, opt(input, "op_key").as_deref()).map_err(err)?),
                )
                .with("note", Value::str("nothing was filed; it waits in the Inbox"))),
            "inbox_suggest" => Ok(w.inbox_suggest(actor, id).map_err(err)?.to_value().with("note", Value::str("a suggestion only; nothing was filed"))),
            "inbox_file" => Ok(Value::obj()
                .with("outcome", Value::str("filed"))
                .with("id", Value::str(&w.inbox_file(actor, id, &project()?, if s(input, "type").is_empty() { "note" } else { s(input, "type") }, "model").map_err(err)?))),
            "inbox_list" => Ok(Value::obj().with("items", obj_list(w.inbox_list(!flag(input, "all"), opt(input, "after").as_deref(), num(input, "limit", 25).clamp(1, 100) as usize).map_err(err)?))),
            "rule_create" => Ok(Value::obj()
                .with("outcome", Value::str("created_disabled"))
                .with("id", Value::str(&w.rule_create(actor, s(input, "name"), s(input, "contains"), &project()?, if s(input, "type").is_empty() { "note" } else { s(input, "type") }).map_err(err)?))
                .with("note", Value::str("a rule you propose is disabled until the person enables it"))),
            "health" => w.health_value(&project()?, now_ms()).map_err(err),
            "portfolio" => Ok(Value::obj().with("projects", Value::Arr(w.portfolio(now_ms()).map_err(err)?))),
            "attention" => Ok(Value::obj().with("items", Value::Arr(w.attention(now_ms(), num(input, "limit", 25).clamp(1, 100) as usize).map_err(err)?))),
            "context" => w.context_package(&project()?, now_ms()).map_err(err),
            "resume" => w.resume(&project()?, now_ms()).map_err(err),
            "handover" => {
                let (pkg, text) = w.handover(&project()?, now_ms()).map_err(err)?;
                Ok(Value::obj().with("text", Value::str(&text)).with("package", pkg))
            }
            "watch" => w.watch_tick(actor, now_ms()).map_err(err),
            "sync_status" => {
                let st = w.sync_status().map_err(err)?;
                Ok(st.with("conflicts", Value::Arr(w.conflicts(true).map_err(err)?.iter().map(|c| c.to_value()).collect())))
            }
            "backup_create" => {
                let i = w.backup_create(&PathBuf::from(s(input, "path"))).map_err(err)?;
                Ok(Value::obj()
                    .with("outcome", Value::str("backed_up"))
                    .with("path", Value::str(&i.path.to_string_lossy()))
                    .with("records", Value::Num(i.records as f64))
                    .with("blobs", Value::Num(i.blobs as f64))
                    .with("references_not_included", Value::Num(i.references_not_included as f64)))
            }
            _ => bad("unknown action"),
        }
    }
}

/// Actions only the person can take (they are not offered to the model: the tool's schema does not list them).
pub const USER_ACTIONS: [&str; 12] = [
    "mode_set",
    "backup_restore",
    "plan_approve",
    "resolve_conflict",
    "rule_enable",
    "purge_file",
    "gc_delete",
    "sync_now",
    "sync_secret_create",
    "sync_secret_import",
    "backup_verify",
    "backup_snapshot",
];

impl WorkspaceTool {
    /// The workspace's own store of prepared actions: one file in the workspace folder, opened by every process that uses the workspace
    /// (the person's command and the model's session), so an approval made in one is seen, once, by the other.
    fn prepared_store(&self) -> Result<nexdra_kernel::pending::Store, ToolError> {
        nexdra_kernel::pending::Store::open(self.workspace().dir().join("prepared-actions.json")).map_err(ToolError::Failed)
    }

    /// Called when the person approves a plan that permanently deletes. Their approval is the "yes": it is stored as an authorized prepared
    /// action for operation `workspace.delete`, bound to exactly {plan_id, hash}, and its id is handed back to the person to pass on.
    fn prepare_permanent(&self, p: &crate::plan::Plan) -> Result<String, ToolError> {
        use nexdra_kernel::pending::{NewPending, QuestionType};
        let store = self.prepared_store()?;
        let env = nexdra_kernel::envelope::Envelope::user("person", "workspace", "workspace-plan");
        let q = format!("Permanently delete {} file(s) (plan {})?", p.steps.len(), p.id);
        let params = Value::obj().with("plan_id", Value::str(&p.id)).with("hash", Value::str(&p.hash));
        let pending = store
            .create(
                NewPending {
                    envelope: &env,
                    session: "workspace",
                    conversation: &p.id,
                    operation_id: "workspace.delete",
                    operation_version: 1,
                    params,
                    target: &p.id,
                    scope: "workspace",
                    capability: "workspace.delete",
                    risk: "RED",
                    qtype: QuestionType::FreshConfirmation,
                    question: &q,
                    asked_turn: 0,
                    ttl_secs: 0,
                    task_id: None,
                    attempt_id: None,
                },
                None,
            )
            .map_err(ToolError::Failed)?;
        store.reply_to_exact(&env, "workspace", &p.id, 1, &pending.id, "yes");
        store.authorize(&pending.id, Ok(())).map_err(ToolError::Failed)?;
        Ok(pending.id)
    }

    /// A permanent delete from the model path. Every refusal below happens before anything is deleted, and refusals 1 to 4 happen before the
    /// approval is used up (it stays usable):
    ///   1. Emergency Lockdown is off;
    ///   2. the person approved this exact plan (plan_approve, person-only) and the caller names the same hash;
    ///   3. the caller names the `prepared_id` the person's approval produced;
    ///   4. that prepared action is for `workspace.delete` with exactly this plan id and hash (a plan changed after approval no longer matches);
    ///   5. it is redeemed, once; then the plan runs: purge_asset, then removal of those files' own blobs (`purge_asset_and_blobs`).
    fn execute_permanent(&self, actor: &Actor, p: &crate::plan::Plan, input: &Value) -> Result<Value, ToolError> {
        let guard = self.guard.lock().unwrap_or_else(|e| e.into_inner());
        let Some(g) = guard.as_ref() else { return bad("permanent deletes are not enabled in this session; nothing was deleted") };
        if (g.lockdown)() {
            return bad("Emergency Lockdown is on: nothing was deleted and the approval is unchanged");
        }
        if p.status != "approved" || p.approved_by.is_none() {
            return bad("a permanent delete runs only after the person approves this plan with plan_approve; nothing was deleted");
        }
        if s(input, "hash") != p.hash {
            return bad("the hash does not match the plan the person approved; nothing was deleted and the approval is unchanged");
        }
        let prepared = s(input, "prepared_id");
        if prepared.is_empty() {
            return bad("pass the prepared_id the person's approval returned (plan_execute with id, hash and prepared_id); nothing was deleted");
        }
        let params = Value::obj().with("plan_id", Value::str(&p.id)).with("hash", Value::str(&p.hash));
        let store = self.prepared_store()?;
        store.redeem(prepared, "workspace.delete", &params).map_err(|e| ToolError::Failed(format!("{}; nothing was deleted and the approval is unchanged", e)))?;
        let done = self.workspace().plan_execute(actor, &p.id);
        let _ = store.finish(prepared, matches!(&done, Ok(pl) if pl.status == "executed"), "permanent delete finished");
        Ok(done.map_err(err)?.to_value())
    }

    /// The person's entry point (the web interface through the host's `workspace` command). Everything the model can do, plus `USER_ACTIONS`.
    pub fn run_as_person(&self, input: &Value) -> Result<Value, String> {
        self.person(input).map_err(|e| match e {
            ToolError::Failed(m) => m,
            other => format!("{:?}", other),
        })
    }

    fn person(&self, input: &Value) -> Result<Value, ToolError> {
        let a = s(input, "action");
        if !USER_ACTIONS.contains(&a) {
            return self.run(&Actor::user("person"), "person", input);
        }
        let w = self.workspace();
        let me = Actor::user("person");
        let id = s(input, "id");
        match a {
            "plan_approve" => {
                let approved = w.plan_approve(&me, id, s(input, "hash")).map_err(err)?;
                let mut v = approved.to_value();
                if approved.steps.iter().any(|st| matches!(st, crate::plan::Step::Purge(_))) {
                    // the model needs this id to run the delete; it is single use and bound to this plan and hash
                    v = v.with("prepared_id", Value::str(&self.prepare_permanent(&approved)?));
                }
                Ok(v)
            }
            "resolve_conflict" => {
                w.resolve_conflict(&me, id, s(input, "choice")).map_err(err)?;
                Ok(Value::obj().with("outcome", Value::str("resolved")))
            }
            "rule_enable" => {
                w.rule_enable(&me, id, !flag(input, "off")).map_err(err)?;
                Ok(Value::obj().with("outcome", Value::str(if flag(input, "off") { "disabled" } else { "enabled" })))
            }
            "purge_file" => {
                let n = w.purge_asset(&me, id, s(input, "confirm"), &Scope::Workspace).map_err(err)?;
                Ok(Value::obj().with("outcome", Value::str("deleted_permanently")).with("revisions_removed", Value::Num(n as f64)))
            }
            "gc_delete" => {
                let v = w.gc_blobs(true, 3600).map_err(err)?;
                Ok(Value::obj().with("outcome", Value::str("removed")).with("count", Value::Num(v.len() as f64)))
            }
            "sync_secret_create" => Ok(Value::obj()
                .with("secret", Value::str(&net::secret_create(w.dir()).map_err(err)?))
                .with("note", Value::str("enter this on the other device (sync_secret_import); it is shown once; keep it private"))),
            "sync_secret_import" => {
                net::secret_import(w.dir(), s(input, "secret")).map_err(err)?;
                Ok(Value::obj().with("outcome", Value::str("stored")))
            }
            "sync_now" => {
                let secret = net::secret_load(w.dir()).map_err(err)?;
                Ok(net::sync_with(w, s(input, "address"), &secret).map_err(err)?.to_value())
            }
            "mode_set" => {
                let before = w.mode_set(&me, s(input, "mode")).map_err(err)?;
                Ok(Value::obj().with("outcome", Value::str("set")).with("mode", Value::str(&w.mode())).with("was", Value::str(&before)))
            }
            "backup_restore" => {
                // Restores into a NEW folder next to the live workspace, never over it. The person switches over deliberately.
                let dest = PathBuf::from(s(input, "dest"));
                if dest.as_os_str().is_empty() {
                    return bad("dest is required: a folder that does not exist yet");
                }
                let r = Workspace::backup_restore(&PathBuf::from(s(input, "path")), &dest, flag(input, "same_device")).map_err(err)?;
                Ok(Value::obj()
                    .with("outcome", Value::str("restored"))
                    .with("path", Value::str(&dest.to_string_lossy()))
                    .with("workspace_id", Value::str(&r.id))
                    .with("verified", Value::Bool(r.verify_store().map_err(err)?))
                    .with("note", Value::str("the live workspace was not touched; point the app at this folder to use the restored copy")))
            }
            "backup_verify" => {
                let v = Workspace::backup_verify(&PathBuf::from(s(input, "path"))).map_err(err)?;
                Ok(Value::obj()
                    .with("ok", Value::Bool(v.ok))
                    .with("problems", Value::Arr(v.problems.iter().map(|p| Value::str(p)).collect()))
                    .with("records", Value::Num(v.records as f64))
                    .with("blobs", Value::Num(v.blobs as f64)))
            }
            "backup_snapshot" => {
                let (i, removed) = w.backup_snapshot(&PathBuf::from(s(input, "path")), num(input, "keep", 5).max(1) as usize).map_err(err)?;
                Ok(Value::obj().with("outcome", Value::str("backed_up")).with("path", Value::str(&i.path.to_string_lossy())).with("removed_old", Value::Num(removed.len() as f64)))
            }
            _ => bad("unknown action"),
        }
    }
}
