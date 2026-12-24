//! The `workspace` tool: the ONLY way the model touches Workspace OS. Every action goes through the same validated domain calls the UI will use.
//! The model proposes; this tool applies the resolver (reuse before create), the schemas, the scope rules and atomic commits, and reports
//! what was read back. A project-focused session reads inside that project only unless the call says it crosses projects on purpose.

use crate::resolver::{resolve, Context, Intent, Noun, Resolution, Verb};
use crate::schema::{Field, FieldType, Schema};
use crate::*;
use nexdra_kernel::json::{self, Value};
use nexdra_kernel::permissions::{Category, Grant, Target};
use nexdra_tool_runtime::{Classification, ExecContext, Executor, Need, Tool, ToolError, ToolSpec};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const ACTIONS: [&str; 16] =
    ["status", "types", "define_type", "focus", "resolve", "check_design", "create_project", "create_object", "get", "list", "update", "link", "unlink", "relations", "dependents", "events"];

pub struct WorkspaceTool {
    spec: ToolSpec,
    ws: Workspace,
    focus: Mutex<Option<String>>,
    /// What a permanent delete from the model path needs: a lockdown check (the prepared actions live in the workspace folder, shared with the person's process). Without it, such plans are refused.
    pub(crate) guard: Mutex<Option<Guard>>,
}

pub(crate) struct Guard {
    pub lockdown: Box<dyn Fn() -> bool + Send + Sync>,
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("")
}
fn bad<T>(m: impl Into<String>) -> Result<T, ToolError> {
    Err(ToolError::Failed(m.into()))
}
fn err(e: WsError) -> ToolError {
    ToolError::Failed(e.to_string())
}
fn opt(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(|x| x.as_str()).filter(|x| !x.is_empty()).map(String::from)
}
fn flag(v: &Value, k: &str) -> bool {
    v.get(k).and_then(|x| x.as_bool()).unwrap_or(false)
}

impl WorkspaceTool {
    /// Enables permanent deletes from the model path (still only after the person's plan_approve). `lockdown` is asked on every call.
    pub fn set_guard(&self, lockdown: Box<dyn Fn() -> bool + Send + Sync>) {
        *self.guard.lock().unwrap_or_else(|e| e.into_inner()) = Some(Guard { lockdown });
    }

    pub fn new(ws: Workspace) -> WorkspaceTool {
        let schema = |t: &str| json::parse(t).expect("static schema");
        let spec = ToolSpec {
            id: "workspace".into(),
            name: "Workspace".into(),
            description:
                "Projects, folders, notes, ideas, decisions, resources and their relationships in the user's workspace. Use resolve first when a request might mean a new thing or an existing one."
                    .into(),
            version: "1.0.0".into(),
            input_schema: schema(&format!(
                r#"{{"type":"object","required":["action"],"additionalProperties":false,"properties":{{"action":{{"type":"string","enum":[{}]}},"type":{{"type":"string","maxLength":40}},"project":{{"type":"string","maxLength":200}},"id":{{"type":"string","maxLength":200}},"from":{{"type":"string","maxLength":200}},"to":{{"type":"string","maxLength":200}},"relation":{{"type":"string","maxLength":40}},"fields":{{"type":"object"}},"tags":{{"type":"array","maxItems":20,"items":{{"type":"string","maxLength":40}}}},"name":{{"type":"string","maxLength":200}},"purpose":{{"type":"string","maxLength":4000}},"label":{{"type":"string","enum":["proposed","inferred","observed"]}},"source":{{"type":"string","maxLength":200}},"op_key":{{"type":"string","maxLength":100}},"expect_version":{{"type":"integer","minimum":1}},"after":{{"type":"string","maxLength":200}},"limit":{{"type":"integer","minimum":1,"maximum":100}},"status":{{"type":"string","maxLength":40}},"tag":{{"type":"string","maxLength":40}},"contains":{{"type":"string","maxLength":200}},"cross_project":{{"type":"boolean"}},"verb":{{"type":"string","enum":["create","add","save","move","modify"]}},"noun":{{"type":"string","maxLength":40}},"explicit_new_project":{{"type":"boolean"}},"workspace_level":{{"type":"boolean"}},"destination_folder":{{"type":"string","maxLength":200}},"allow_same_name":{{"type":"boolean"}},"path":{{"type":"string","maxLength":4096}},"content":{{"type":"string","maxLength":1000000}},"text":{{"type":"string","maxLength":20000}},"folder":{{"type":"string","maxLength":200}},"writable":{{"type":"boolean"}},"revision":{{"type":"integer","minimum":1}},"offset":{{"type":"integer","minimum":0}},"hash":{{"type":"string","maxLength":100}},"prepared_id":{{"type":"string","maxLength":100}},"all":{{"type":"boolean"}},"query":{{"type":"object"}},"steps":{{"type":"array","maxItems":500,"items":{{"type":"object"}}}},"design":{{"type":"object"}},"schema":{{"type":"object"}}}}}}"#,
                ACTIONS.iter().chain(crate::tool_ext::EXT_ACTIONS.iter()).map(|a| format!("\"{}\"", a)).collect::<Vec<_>>().join(",")
            )),
            output_schema: schema(r#"{"type":"object"}"#),
            permissions: vec![Category::Write, Category::Read, Category::Delete],
            platforms: vec![
                ("linux", nexdra_kernel::platform::Support::Supported),
                ("android", nexdra_kernel::platform::Support::SupportedWithLimitations("not yet tested on Termux")),
                ("macos", nexdra_kernel::platform::Support::SupportedWithLimitations("not tested")),
                ("windows", nexdra_kernel::platform::Support::SupportedWithLimitations("not yet tested on Windows")),
            ],
            timeout: Duration::from_secs(30),
            classification: Classification::WRITE,
        };
        WorkspaceTool { spec, ws, focus: Mutex::new(None), guard: Mutex::new(None) }
    }

    pub fn workspace(&self) -> &Workspace {
        &self.ws
    }

    pub(crate) fn scope(&self, input: &Value) -> Scope {
        if flag(input, "cross_project") {
            return Scope::Workspace;
        }
        let p = opt(input, "project").or_else(|| self.focus.lock().unwrap_or_else(|e| e.into_inner()).clone());
        match p {
            Some(p) => Scope::Project(p),
            None => Scope::Workspace,
        }
    }

    fn actor(ctx: &ExecContext) -> Actor {
        Actor::agent(ctx.principal.id())
    }

    fn label(input: &Value, actor: &Actor) -> Result<Label, ToolError> {
        Ok(match s(input, "label") {
            "" if actor.kind == "user" => Label::UserConfirmed,
            "" | "proposed" => Label::Proposed,
            "inferred" => Label::Inferred,
            "observed" => Label::Observed,
            other => return bad(format!("label '{}' is not allowed for the model", other)),
        })
    }

    fn parse_design(&self, v: &Value) -> Result<Design, ToolError> {
        let complexity = match s(v, "complexity") {
            "simple" => Complexity::Simple,
            "medium" => Complexity::Medium,
            "large" => Complexity::Large,
            _ => return bad("design.complexity must be simple, medium or large: size the structure to the objective"),
        };
        let folders = v.get("folders").and_then(|a| a.as_array()).map(|a| a.iter().map(|f| FolderSpec { name: s(f, "name").to_string(), parent: opt(f, "parent") }).collect()).unwrap_or_default();
        let notes = v.get("notes").and_then(|a| a.as_array()).map(|a| a.iter().map(|n| (s(n, "title").to_string(), s(n, "content").to_string())).collect()).unwrap_or_default();
        let types_used = v.get("types_used").and_then(|a| a.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
        Ok(Design { complexity, rationale: s(v, "rationale").to_string(), folders, notes, types_used })
    }

    fn intent(input: &Value) -> Result<Intent, ToolError> {
        let verb = match s(input, "verb") {
            "create" => Verb::Create,
            "add" => Verb::Add,
            "save" => Verb::Save,
            "move" => Verb::Move,
            "modify" => Verb::Modify,
            _ => return bad("verb is required: create, add, save, move or modify"),
        };
        let noun = match s(input, "noun") {
            "project" => Noun::Project,
            "folder" => Noun::Folder,
            "file" => Noun::File,
            "note" => Noun::Note,
            "idea" => Noun::Idea,
            "decision" => Noun::Decision,
            "task" => Noun::Task,
            "resource" => Noun::Resource,
            "collection" => Noun::Collection,
            "" => return bad("noun is required"),
            other => Noun::Custom(other.to_string()),
        };
        Ok(Intent {
            verb,
            noun,
            name: opt(input, "name"),
            project_hint: opt(input, "project"),
            workspace_level: flag(input, "workspace_level"),
            explicit_new_project: flag(input, "explicit_new_project"),
            destination_folder: opt(input, "destination_folder"),
        })
    }

    fn res_value(r: &Resolution) -> Value {
        let cands = |c: &Vec<(String, String)>| Value::Arr(c.iter().map(|(id, n)| Value::obj().with("id", Value::str(id)).with("name", Value::str(n))).collect());
        match r {
            Resolution::CreateProject { name } => Value::obj().with("decision", Value::str("create_project")).with("name", Value::str(name)),
            Resolution::CreateObject { ty, project } => {
                Value::obj().with("decision", Value::str("create_object")).with("type", Value::str(ty)).with("project", project.as_ref().map(|p| Value::str(p)).unwrap_or(Value::Null))
            }
            Resolution::UseExistingProject { id } => Value::obj().with("decision", Value::str("use_existing_project")).with("project", Value::str(id)),
            Resolution::ModifyProject { id } => Value::obj().with("decision", Value::str("modify_project")).with("project", Value::str(id)),
            Resolution::MoveInto { folder } => Value::obj().with("decision", Value::str("move_into")).with("folder", Value::str(folder)),
            Resolution::Inbox => Value::obj().with("decision", Value::str("inbox")).with("note", Value::str("nothing is created; keep it in the Inbox until the person says where it belongs")),
            Resolution::Ask { question, candidates } => Value::obj().with("decision", Value::str("ask_the_user")).with("question", Value::str(question)).with("candidates", cands(candidates)),
            Resolution::Refuse { reason } => Value::obj().with("decision", Value::str("refuse")).with("reason", Value::str(reason)),
        }
    }

    fn schema_from_input(v: &Value) -> Result<Schema, ToolError> {
        let mut sc = Schema::from_value(v).map_err(ToolError::Failed)?;
        sc.builtin = false;
        let _ = (Field { name: String::new(), ty: FieldType::Text, required: false },);
        Ok(sc)
    }
}

impl Tool for WorkspaceTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    fn skill(&self) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
        Some(nexdra_tool_runtime::catalog::ToolSkill { version: "1.0.0".into(), tool_version: "1.0.0".into(), body: include_str!("../skills/workspace.md").into() })
    }
    fn needs(&self, input: &Value) -> Result<Vec<Need>, String> {
        if let Some(r) = self.needs_ext(input) {
            return r;
        }
        match s(input, "action") {
            "status" | "types" | "focus" | "resolve" | "check_design" | "get" | "list" | "relations" | "dependents" | "events" => Ok(vec![]),
            // auto_safe: ordinary in-workspace edits run without a prompt (the person chose that); nothing destructive is in this list.
            "define_type" | "create_project" | "create_object" | "update" | "link" | "unlink" if self.ws.mode() == "auto_safe" => Ok(vec![]),
            "define_type" | "create_project" | "create_object" | "update" | "link" | "unlink" => {
                Ok(vec![Need { category: Category::Write, target: Target::Path(self.ws.dir().to_path_buf()), cwd: None }])
            }
            "" => Err("action is required".into()),
            other => Err(format!("unknown action '{}'", other)),
        }
    }

    fn execute(&self, ctx: &ExecContext, _grants: &[Grant], input: &Value) -> Result<Value, ToolError> {
        self.run(&Self::actor(ctx), ctx.principal.id(), input)
    }
}

impl WorkspaceTool {
    /// Runs one action as `actor`. The tool passes the model; the host's `workspace` command passes the person (the web interface).
    /// `who` names the principal for audit text. Permission checks happen before this, in the executor, for the tool; the person's own
    /// command is authenticated by the bridge token.
    pub fn run(&self, actor: &Actor, who: &str, input: &Value) -> Result<Value, ToolError> {
        let scope = self.scope(input);
        let ctx = who;
        if actor.kind != "user" && self.ws.mode() == "suggest" && !crate::mode::allowed_in_suggest(s(input, "action")) {
            return Err(ToolError::Failed(format!(
                "the workspace is in 'suggest' mode: the model may read, search, simulate and propose plans but not change anything ('{}' was not done). The person can change this in Settings.",
                s(input, "action")
            )));
        }
        match s(input, "action") {
            "status" => {
                let projects = self.ws.list(&Filter { ty: Some("project".into()), ..Default::default() }, &Scope::Workspace, None, 1).map_err(err)?;
                Ok(Value::obj()
                    .with("workspace_id", Value::str(&self.ws.id))
                    .with("name", Value::str(&self.ws.name))
                    .with("device_id", Value::str(&self.ws.device_id))
                    .with("focus", self.focus.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|p| Value::str(p)).unwrap_or(Value::Null))
                    .with("has_projects", Value::Bool(!projects.is_empty()))
                    .with("store_verified", Value::Bool(self.ws.verify_store().map_err(err)?)))
            }
            "types" => Ok(Value::obj().with("types", Value::Arr(self.ws.types().map_err(err)?.iter().map(|t| t.to_value()).collect()))),
            "define_type" => {
                let sc = Self::schema_from_input(input.get("schema").ok_or_else(|| ToolError::Failed("schema is required".into()))?)?;
                let d = self.ws.define_type(&actor, sc).map_err(err)?;
                Ok(Value::obj().with("outcome", Value::str("defined")).with("type", Value::str(d.id.trim_start_matches("schema:"))).with("verified", Value::Bool(true)))
            }
            "focus" => {
                let id = s(input, "id");
                if id.is_empty() {
                    *self.focus.lock().unwrap_or_else(|e| e.into_inner()) = None;
                    return Ok(Value::obj().with("focus", Value::Null));
                }
                let o = self.ws.get(id, &Scope::Workspace).map_err(err)?;
                if o.ty != "project" {
                    return bad("focus takes a project id");
                }
                *self.focus.lock().unwrap_or_else(|e| e.into_inner()) = Some(o.id.clone());
                Ok(Value::obj().with("focus", Value::str(&o.id)).with("name", Value::str(o.name())))
            }
            "resolve" => {
                let ctxx = Context { current_project: self.focus.lock().unwrap_or_else(|e| e.into_inner()).clone() };
                let r = resolve(&self.ws, &Self::intent(input)?, &ctxx).map_err(err)?;
                Ok(Self::res_value(&r))
            }
            "check_design" => {
                let d = self.parse_design(input.get("design").ok_or_else(|| ToolError::Failed("design is required".into()))?)?;
                self.ws.check_design(&d).map_err(err)?;
                Ok(Value::obj().with("valid", Value::Bool(true)).with("objects", Value::Num((d.folders.len() + d.notes.len()) as f64)).with("note", Value::str("nothing was written")))
            }
            "create_project" => {
                let name = s(input, "name");
                // The resolver, not the model, decides whether this may be a NEW project.
                let intent = Intent {
                    verb: Verb::Create,
                    noun: Noun::Project,
                    name: Some(name.to_string()),
                    project_hint: None,
                    workspace_level: false,
                    explicit_new_project: flag(input, "explicit_new_project"),
                    destination_folder: None,
                };
                let ctxx = Context { current_project: self.focus.lock().unwrap_or_else(|e| e.into_inner()).clone() };
                let allow_same = flag(input, "allow_same_name");
                match resolve(&self.ws, &intent, &ctxx).map_err(err)? {
                    Resolution::CreateProject { .. } => {}
                    Resolution::Ask { .. } if allow_same && flag(input, "explicit_new_project") && !name.trim().is_empty() => {}
                    other => {
                        return Ok(Value::obj()
                            .with("outcome", Value::str("not_created"))
                            .with("resolution", Self::res_value(&other))
                            .with("note", Value::str("nothing was created; follow the resolution")))
                    }
                }
                let design = match input.get("design") {
                    Some(d) => Some(self.parse_design(d)?),
                    None => None,
                };
                let n = design.as_ref().map(|d| d.folders.len() + d.notes.len()).unwrap_or(0);
                let d = self
                    .ws
                    .create_project(NewProject {
                        actor: &actor,
                        name,
                        purpose: s(input, "purpose"),
                        design,
                        label: Self::label(input, actor)?,
                        op_key: opt(input, "op_key").as_deref(),
                        allow_same_name: allow_same,
                    })
                    .map_err(err)?;
                Ok(Value::obj()
                    .with("outcome", Value::str(if d.replayed { "already_created" } else { "created" }))
                    .with("project_id", Value::str(&d.id))
                    .with("objects_created", Value::Num(n as f64))
                    .with("verified", Value::Bool(true)))
            }
            "create_object" => {
                let ty = s(input, "type");
                let proj = match opt(input, "project") {
                    Some(p) => Some(p),
                    None => match &scope {
                        Scope::Project(p) => Some(p.clone()),
                        Scope::Workspace => None,
                    },
                };
                let d = self
                    .ws
                    .create_object(NewObject {
                        actor: &actor,
                        ty,
                        project_id: proj.as_deref(),
                        fields: input.get("fields").cloned().unwrap_or_else(Value::obj),
                        tags: input.get("tags").and_then(|t| t.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default(),
                        label: Self::label(input, actor)?,
                        source: if s(input, "source").is_empty() { "model" } else { s(input, "source") },
                        op_key: opt(input, "op_key").as_deref(),
                    })
                    .map_err(err)?;
                Ok(Value::obj()
                    .with("outcome", Value::str(if d.replayed { "already_created" } else { "created" }))
                    .with("id", Value::str(&d.id))
                    .with("project_id", proj.map(|p| Value::str(&p)).unwrap_or(Value::Null))
                    .with("verified", Value::Bool(true)))
            }
            "get" => Ok(self.ws.get(s(input, "id"), &scope).map_err(err)?.to_value()),
            "list" => {
                let f = Filter { ty: opt(input, "type"), project_id: None, tag: opt(input, "tag"), status: opt(input, "status"), name_contains: opt(input, "contains") };
                let limit = input.get("limit").and_then(|x| x.as_i64()).unwrap_or(25) as usize;
                let items = self.ws.list(&f, &scope, opt(input, "after").as_deref(), limit).map_err(err)?;
                let next = if items.len() >= limit { items.last().map(|o| Value::str(&Workspace::cursor_after(&f, o))).unwrap_or(Value::Null) } else { Value::Null };
                Ok(Value::obj().with("count", Value::Num(items.len() as f64)).with("objects", Value::Arr(items.iter().map(|o| o.to_value()).collect())).with("next_after", next))
            }
            "update" => {
                let d = self
                    .ws
                    .update_object(
                        &actor,
                        s(input, "id"),
                        input.get("fields").unwrap_or(&Value::obj()),
                        input.get("tags").and_then(|t| t.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()),
                        input.get("expect_version").and_then(|x| x.as_i64()).map(|x| x as u64),
                        &scope,
                    )
                    .map_err(err)?;
                Ok(Value::obj().with("outcome", Value::str("updated")).with("id", Value::str(&d.id)).with("version", Value::Num(d.ver as f64)).with("verified", Value::Bool(true)))
            }
            "link" => {
                self.ws.link(&actor, s(input, "from"), s(input, "relation"), s(input, "to"), &scope).map_err(err)?;
                Ok(Value::obj().with("outcome", Value::str("linked")).with("blocking", Value::Bool(is_blocking(s(input, "relation")))).with("verified", Value::Bool(true)))
            }
            "unlink" => {
                self.ws.unlink(&actor, s(input, "from"), s(input, "relation"), s(input, "to")).map_err(err)?;
                Ok(Value::obj().with("outcome", Value::str("unlinked")).with("verified", Value::Bool(true)))
            }
            "relations" | "dependents" => {
                let edges = if s(input, "action") == "relations" { self.ws.relations(s(input, "id"), &scope) } else { self.ws.dependents(s(input, "id"), &scope) }.map_err(err)?;
                Ok(Value::obj()
                    .with(
                        "edges",
                        Value::Arr(
                            edges
                                .iter()
                                .map(|e| Value::obj().with("from", Value::str(&e.from)).with("relation", Value::str(&e.rel)).with("to", Value::str(&e.to)).with("blocking", Value::Bool(e.blocking)))
                                .collect(),
                        ),
                    )
                    .with("note", Value::str("edges that lead outside the current project are not shown unless cross_project is set")))
            }
            "events" => {
                if let Scope::Project(_) = &scope {
                    // an audit view is workspace-wide; a project-focused session may only ask about an object it can see
                    if s(input, "id").is_empty() {
                        return bad("in a project-focused session, give the id of the object whose history you want (or set cross_project)");
                    }
                    self.ws.get(s(input, "id"), &scope).map_err(err)?;
                }
                let limit = input.get("limit").and_then(|x| x.as_i64()).unwrap_or(25) as usize;
                Ok(Value::obj().with("events", Value::Arr(self.ws.events(opt(input, "id").as_deref(), limit).map_err(err)?)))
            }
            other => match self.execute_ext(ctx, input, actor, &scope) {
                Some(r) => r,
                None => bad(format!("unknown action '{}'", other)),
            },
        }
    }
}

pub fn register(exec: &Executor, ws: Workspace) -> Result<Arc<WorkspaceTool>, String> {
    register_guarded(exec, ws, None)
}

/// Like `register`, with the guard that lets the model run a permanent delete the person has approved.
pub fn register_guarded(exec: &Executor, ws: Workspace, guard: Option<Box<dyn Fn() -> bool + Send + Sync>>) -> Result<Arc<WorkspaceTool>, String> {
    let t = Arc::new(WorkspaceTool::new(ws));
    if let Some(lockdown) = guard {
        t.set_guard(lockdown);
    }
    exec.register(t.clone())?;
    Ok(t)
}
