//! The Workspace Intent and Context Resolver: decides whether a request means "use something that exists" or "make something new",
//! and where it goes, BEFORE any plan is made. It is deterministic. The model turns the person's words into an `Intent` (it reads
//! language); this code applies the rules, so a model slip cannot create a project nobody asked for.
//!
//! Rules: reuse before create; minimal change; context continuity; no unrequested creation; "new" does not mean "new project".

use crate::{Filter, Object, Scope, Workspace, WsError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    Create,
    Add,
    Save,
    Move,
    Modify,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Noun {
    Project,
    Folder,
    File,
    Note,
    Idea,
    Decision,
    Task,
    Resource,
    Collection,
    Custom(String),
}
impl Noun {
    pub fn type_name(&self) -> Option<&str> {
        Some(match self {
            Noun::Project => "project",
            Noun::Folder => "folder",
            Noun::Note => "note",
            Noun::Idea => "idea",
            Noun::Decision => "decision",
            Noun::Task => "task_ref",
            Noun::Resource => "resource",
            Noun::Collection => "collection",
            Noun::Custom(t) => t,
            Noun::File => return None,
        })
    }
}

#[derive(Debug, Clone)]
pub struct Intent {
    pub verb: Verb,
    pub noun: Noun,
    pub name: Option<String>,
    /// A project the person named ("in the Browser project").
    pub project_hint: Option<String>,
    /// The person said the thing belongs to the whole workspace ("a general Research folder").
    pub workspace_level: bool,
    /// For a project: the person clearly asked for a new project/workspace (not just the word "new").
    pub explicit_new_project: bool,
    /// For Move: the folder the item should go to.
    pub destination_folder: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Context {
    pub current_project: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Resolution {
    CreateProject {
        name: String,
    },
    /// Create an object of `ty` inside `project` (None = workspace level).
    CreateObject {
        ty: String,
        project: Option<String>,
    },
    UseExistingProject {
        id: String,
    },
    ModifyProject {
        id: String,
    },
    MoveInto {
        folder: String,
    },
    /// Nothing is created or changed; keep it in the Inbox for classification (the safe default for a capture with no context).
    Inbox,
    Ask {
        question: String,
        candidates: Vec<(String, String)>,
    },
    Refuse {
        reason: String,
    },
}

fn label(o: &Object) -> (String, String) {
    (o.id.clone(), o.name().to_string())
}

pub fn resolve(ws: &Workspace, intent: &Intent, ctx: &Context) -> Result<Resolution, WsError> {
    // 1. A project is created only when the person clearly asked for one.
    if intent.noun == Noun::Project {
        match intent.verb {
            Verb::Modify => {
                if let Some(h) = &intent.project_hint {
                    return pick_project(ws, h, |id| Resolution::ModifyProject { id });
                }
                return Ok(match &ctx.current_project {
                    Some(p) => Resolution::ModifyProject { id: p.clone() },
                    None => Resolution::Ask { question: "Which project do you want to change?".into(), candidates: active_projects(ws)? },
                });
            }
            _ => {
                if !intent.explicit_new_project {
                    return Ok(match &ctx.current_project {
                        Some(p) => Resolution::UseExistingProject { id: p.clone() },
                        None => Resolution::Ask { question: "Do you want a new project, or to use an existing one?".into(), candidates: active_projects(ws)? },
                    });
                }
                let name = intent.name.clone().unwrap_or_default();
                if name.trim().is_empty() {
                    return Ok(Resolution::Ask { question: "What should the new project be called?".into(), candidates: vec![] });
                }
                let same: Vec<Object> = ws.projects_named(&name)?.into_iter().filter(|o| o.text("status") != "archived").collect();
                if !same.is_empty() {
                    return Ok(Resolution::Ask { question: format!("A project named '{}' already exists. Use it, or create a second one?", name), candidates: same.iter().map(label).collect() });
                }
                return Ok(Resolution::CreateProject { name });
            }
        }
    }
    // 2. Moving something: the destination folder must be unambiguous.
    if intent.verb == Verb::Move {
        let Some(fname) = &intent.destination_folder else { return Ok(Resolution::Ask { question: "Where should it go?".into(), candidates: vec![] }) };
        let project = match &intent.project_hint {
            Some(h) => match pick_project(ws, h, |id| Resolution::UseExistingProject { id })? {
                Resolution::UseExistingProject { id } => Some(id),
                other => return Ok(other),
            },
            None => ctx.current_project.clone(),
        };
        let mut folders = ws.list(&Filter { ty: Some("folder".into()), name_contains: Some(fname.clone()), ..Default::default() }, &Scope::Workspace, None, 200)?;
        folders.retain(|f| f.text("name").eq_ignore_ascii_case(fname));
        if let Some(p) = &project {
            folders.retain(|f| f.project_id.as_deref() == Some(p));
        }
        return Ok(match folders.len() {
            0 => Resolution::Ask { question: format!("There is no folder called '{}' there. Create it, or choose another?", fname), candidates: vec![] },
            1 => Resolution::MoveInto { folder: folders[0].id.clone() },
            _ => Resolution::Ask {
                question: format!("More than one folder is called '{}'. Which one?", fname),
                candidates: folders.iter().map(|f| (f.id.clone(), format!("{} (in project {})", f.name(), f.project_id.as_deref().unwrap_or("workspace")))).collect(),
            },
        });
    }
    // 3. Anything else being created or saved goes INTO an existing context; the word "new" never makes a project.
    let ty = match intent.noun.type_name() {
        Some(t) => t.to_string(),
        None => return Ok(Resolution::Inbox), // a file is placed by the storage layer; with no destination it waits in the Inbox
    };
    if let Noun::Custom(t) = &intent.noun {
        if ws.schema(t).is_err() {
            return Ok(Resolution::Refuse { reason: format!("there is no object type '{}'; define it first", t) });
        }
    }
    if let Some(h) = &intent.project_hint {
        return pick_project(ws, h, |id| Resolution::CreateObject { ty: ty.clone(), project: Some(id) });
    }
    if let Some(p) = &ctx.current_project {
        return Ok(Resolution::CreateObject { ty, project: Some(p.clone()) });
    }
    if intent.workspace_level {
        return Ok(Resolution::CreateObject { ty, project: None });
    }
    Ok(match ty.as_str() {
        "note" | "idea" => Resolution::Inbox,
        _ => Resolution::Ask { question: "Which project is this for, or should it be general?".into(), candidates: active_projects(ws)? },
    })
}

fn active_projects(ws: &Workspace) -> Result<Vec<(String, String)>, WsError> {
    Ok(ws.list(&Filter { ty: Some("project".into()), ..Default::default() }, &Scope::Workspace, None, 20)?.iter().filter(|o| o.text("status") != "archived").map(label).collect())
}

fn pick_project(ws: &Workspace, hint: &str, ok: impl Fn(String) -> Resolution) -> Result<Resolution, WsError> {
    if ws.get(hint, &Scope::Workspace).map(|o| o.ty == "project").unwrap_or(false) {
        return Ok(ok(hint.to_string()));
    }
    let named: Vec<Object> = ws.projects_named(hint)?.into_iter().filter(|o| o.text("status") != "archived").collect();
    Ok(match named.len() {
        1 => ok(named[0].id.clone()),
        0 => {
            let like = ws.list(&Filter { ty: Some("project".into()), name_contains: Some(hint.into()), ..Default::default() }, &Scope::Workspace, None, 5)?;
            Resolution::Ask { question: format!("I found no project called '{}'. Did you mean one of these?", hint), candidates: like.iter().map(label).collect() }
        }
        _ => Resolution::Ask { question: format!("More than one project is called '{}'. Which one?", hint), candidates: named.iter().map(label).collect() },
    })
}
