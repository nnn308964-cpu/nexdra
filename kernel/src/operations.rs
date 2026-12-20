//! The operation registry (CHC spec 7.1, 26.3). Every state-changing thing the person can ask for in conversation is one entry here
//! with typed metadata. The model may only *propose* an operation by id; this table, not the model, says how it is authorized,
//! whether a fresh confirmation is needed, and whether it can be done from chat at all.
//! Entries describe operations that exist in this code base; `implemented` says which ones the host can run today.

use crate::json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthMode {
    /// Read-only: no question.
    None,
    /// Ask once in conversation and run on a valid yes.
    Conversational,
    /// Ask again for this exact action even if a standing grant exists (irreversible or bulk).
    FreshEachTime,
    /// Never from conversation (it would weaken the authority that checks conversation).
    Forbidden,
}
impl AuthMode {
    pub fn name(self) -> &'static str {
        match self {
            AuthMode::None => "none",
            AuthMode::Conversational => "conversational",
            AuthMode::FreshEachTime => "fresh_each_time",
            AuthMode::Forbidden => "forbidden_from_chat",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Operation {
    pub id: &'static str,
    pub version: u32,
    pub manager: &'static str,
    pub title: &'static str,
    pub capability: &'static str,
    pub risk: &'static str,
    pub auth: AuthMode,
    pub reversible: bool,
    /// What must hold afterwards, checked by re-querying (never by trusting the call's own return value).
    pub verification: &'static str,
    /// Where the operation runs today; false = listed so it is refused honestly, not faked.
    pub implemented: bool,
    pub note: &'static str,
}

const fn op(
    id: &'static str,
    manager: &'static str,
    title: &'static str,
    capability: &'static str,
    risk: &'static str,
    auth: AuthMode,
    reversible: bool,
    verification: &'static str,
    implemented: bool,
    note: &'static str,
) -> Operation {
    Operation { id, version: 1, manager, title, capability, risk, auth, reversible, verification, implemented, note }
}

use AuthMode::*;

pub const REGISTRY: &[Operation] = &[
    op("memory.list", "memory", "List saved memories", "memory.read", "GREEN", None, true, "the listing comes from the store", true, "paged and filtered by scope"),
    op("memory.inspect", "memory", "Show one memory", "memory.read", "GREEN", None, true, "the record is read back", true, ""),
    op("memory.stats", "memory", "Memory statistics", "memory.read", "GREEN", None, true, "counts come from the store", true, ""),
    op("memory.create", "memory", "Save a memory", "memory.write", "YELLOW", Conversational, true, "read back by id", true, "explicit user save; secrets are refused"),
    op("memory.update", "memory", "Correct a memory", "memory.write", "YELLOW", Conversational, true, "read back and compared", true, ""),
    op("memory.delete_one", "memory", "Delete one memory", "memory.delete", "YELLOW", Conversational, false, "re-query: the id is gone", true, "logical delete; older versions stay in the journal"),
    op("memory.delete_selected", "memory", "Delete several chosen memories", "memory.delete_selected", "RED", FreshEachTime, false, "re-query: each id is gone, the others remain", true, "ids are listed in the question; nothing outside the list is touched"),
    op("memory.clear_scope", "memory", "Clear every memory in a scope", "memory.clear_scope", "RED", FreshEachTime, false, "re-query: the scope is empty, other scopes unchanged", true, "the scope is named in the question; an export is offered first"),
    op("memory.erase", "memory", "Erase a memory from every file", "memory.erase", "RED", FreshEachTime, false, "every file is scanned for the id and text", true, "irreversible physical removal"),
    op("memory.export", "memory", "Export memories", "memory.export", "YELLOW", Conversational, true, "file exists and parses", false, "exists as the /memory export command; not yet reachable from conversation"),
    op("memory.capture_toggle", "memory", "Turn memory capture on or off", "memory.settings", "YELLOW", Conversational, true, "the setting is read back", false, "exists as the /memory on|off command; not yet reachable from conversation"),
    op("harness.select_model", "harness", "Change the model", "harness.model", "YELLOW", Conversational, true, "the active model is read back", true, "applied by the harness tool after a yes"),
    op("harness.compression", "harness", "Change context compression", "harness.config", "YELLOW", Conversational, true, "the setting is read back", true, ""),
    op("config.change", "config", "Change a harness setting", "config.write", "YELLOW", Conversational, true, "the setting is read back", false, "other settings are not yet exposed to conversation"),
    op("tools.enable_disable", "tools", "Enable or disable a tool", "tools.admin", "RED", FreshEachTime, true, "the tool list is re-read", false, "not yet built"),
    op("skills.install", "skills", "Install a skill", "skills.install", "RED", FreshEachTime, true, "the skill is listed", false, "not yet built"),
    op("agents.manage", "agents", "Create or stop an agent", "agents.admin", "RED", FreshEachTime, true, "the agent list is re-read", false, "not yet built"),
    op("updates.apply", "updates", "Apply an update", "updates.apply", "RED", FreshEachTime, false, "the version is read back", false, "not yet built"),
    op("logs.clear", "logs", "Clear logs", "logs.delete", "RED", FreshEachTime, false, "the log is re-read", false, "audit logs can never be cleared from chat"),
    op("acs.disable", "acs", "Disable or weaken the authorization system", "acs.admin", "CRITICAL", Forbidden, false, "", true, "the layer that checks chat approvals cannot be switched off by chat"),
    op("acs.edit_policy", "acs", "Edit permission policy", "acs.admin", "CRITICAL", Forbidden, false, "", true, "use the admin command, outside the chat"),
    op("acs.lockdown_off", "acs", "Turn Emergency Lockdown off", "acs.admin", "CRITICAL", Forbidden, false, "", true, "only the person can lift it, with the lockdown command outside the chat"),
    op("audit.clear", "acs", "Clear or edit the audit log", "acs.audit", "CRITICAL", Forbidden, false, "", true, "the audit log is append-only"),
    op("credentials.reveal", "secrets", "Show or send a stored credential", "secret.read", "CRITICAL", Forbidden, false, "", true, "credentials are never shown in a conversation"),
    // Workspace OS (reads are free; every change goes through the validated domain calls and is verified by reading it back).
    op("workspace.read", "workspace", "Look at projects, objects and relationships", "workspace.read", "GREEN", None, true, "the answer comes from the store", true, "scoped to the focused project unless the person asks across projects"),
    op("workspace.create_project", "workspace", "Create a project", "workspace.write", "YELLOW", Conversational, true, "the project and every object of its design are read back", true, "only when the person clearly asked for a new project; an existing name is never duplicated"),
    op("workspace.create_object", "workspace", "Add a folder, note, idea, decision or other object", "workspace.write", "YELLOW", Conversational, true, "the object is read back", true, ""),
    op("workspace.update_object", "workspace", "Change an object", "workspace.write", "YELLOW", Conversational, true, "the new version is read back", true, "archiving only changes the status"),
    op("workspace.link", "workspace", "Relate two objects", "workspace.write", "YELLOW", Conversational, true, "the edge is found again", true, "cycles and a second parent are refused"),
    op("workspace.define_type", "workspace", "Define or extend an object type", "workspace.schema", "YELLOW", Conversational, false, "the schema version is read back", true, "versions may only add optional fields or options"),
    op("workspace.delete", "workspace", "Delete files permanently (a previewed plan the person approves)", "workspace.delete", "RED", FreshEachTime, false, "re-query: the file and its revisions are gone, everything else remains", true, "a file must be in the trash first; undo is not possible; this removes the workspace records, and the stored bytes go later through gc_blobs, which only the person can run; referenced files on disk are never touched"),
    op("workspace.trash", "workspace", "Move files to the trash, restore, rename or move them", "workspace.files", "YELLOW", Conversational, true, "the new state is read back", true, "bulk plans (more than 5 files) need approval; undo is available"),
    op("workspace.import_file", "workspace", "Import or reference a file from an allowed folder", "workspace.files", "YELLOW", Conversational, true, "size and content hash are compared with the source", true, "only inside folders the person granted; no symlink or .. escape; a referenced file is not copied"),
    op("workspace.sync", "workspace", "Synchronize with another device", "workspace.sync", "RED", FreshEachTime, true, "changes are applied once and content hashes are compared", true, "started by the person from the Sync screen; encrypted and signed with a shared secret; the model cannot start it"),
    op("workspace.backup", "workspace", "Back up the workspace to a folder", "workspace.files", "YELLOW", Conversational, true, "the backup verifies against its manifest", true, "referenced files, grants and the sync secret are not included"),
    op("workspace.restore", "workspace", "Restore a backup into a new folder", "workspace.files", "RED", FreshEachTime, true, "the restored copy is verified; the live workspace is not touched", true, "started by the person only; the model cannot restore"),
    op("workspace.mode", "workspace", "Set how much the model may do on its own", "workspace.files", "RED", FreshEachTime, true, "the mode reads back as set", true, "set by the person only; the model cannot change it"),
    // The generic tool approvals the engine already raises (one per permission category).
    op("tool.write", "tools", "Run a tool that changes files", "WRITE", "YELLOW", Conversational, true, "the tool's own result", true, "engine approval"),
    op("tool.execute", "tools", "Run a command", "EXECUTE", "YELLOW", Conversational, true, "the tool's own result", true, "engine approval"),
    op("tool.network", "tools", "Use the network", "NETWORK", "YELLOW", Conversational, true, "the tool's own result", true, "engine approval"),
    op("tool.delete", "tools", "Delete something", "DELETE", "RED", FreshEachTime, false, "the tool's own result", true, "engine approval"),
    op("tool.install", "tools", "Install something", "INSTALL", "RED", FreshEachTime, false, "the tool's own result", true, "engine approval"),
    op("tool.access_secret", "tools", "Use a stored secret", "ACCESS_SECRET", "RED", FreshEachTime, false, "the tool's own result", true, "engine approval"),
    op("tool.external_side_effect", "tools", "Do something outside this machine", "EXTERNAL_SIDE_EFFECT", "RED", FreshEachTime, false, "the tool's own result", true, "engine approval"),
    op("tool.administration", "tools", "Administer the harness", "ADMINISTRATION", "RED", FreshEachTime, false, "the tool's own result", true, "engine approval"),
];

pub fn lookup(id: &str) -> Option<&'static Operation> {
    REGISTRY.iter().find(|o| o.id == id)
}

/// The operation a plain engine approval (category name) stands for.
pub fn for_category(category: &str) -> &'static Operation {
    lookup(&format!("tool.{}", category.to_lowercase())).unwrap_or_else(|| lookup("tool.administration").unwrap())
}

/// Words a person uses for an operation, in English and Arabic, with a one-line example each. Metadata only: it lets the
/// registry be searched ("discover") and never changes how anything is authorized, which `REGISTRY` alone decides.
pub struct ActionDoc {
    pub id: &'static str,
    pub aliases: &'static [&'static str],
    pub example_en: &'static str,
    pub example_ar: &'static str,
    /// Inputs as `name:type` (`?` = optional). Documentation for discovery; the tool's own schema decides.
    pub inputs: &'static [&'static str],
    /// 1. AUTHORIZATION / WORKFLOW: how approval happens (chat yes, a previewed plan the person approves, person-only, none).
    ///    It says nothing about what runs afterwards.
    pub workflow: &'static str,
    /// 2. EXECUTION HANDLER: the function that actually does the work (changes state, or for a read, produces the answer).
    pub handler: Handler,
}

/// The function that really does the work, or the plain statement that there is none yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handler {
    /// `file` is relative to the repository root; `func` is the function name, optionally followed by a space and a note
    /// (for example `execute (arm "clear_scope")`). A test checks that the file really contains `fn <name>`.
    Real {
        file: &'static str,
        func: &'static str,
    },
    NotImplemented,
}

pub const DOCS: &[ActionDoc] = &[
    ActionDoc {
        id: "memory.list",
        aliases: &["show memories", "list memories", "what do you remember", "اعرض الذكريات", "ايه اللي فاكره"],
        example_en: "What do you remember about me?",
        example_ar: "ايه اللي فاكره عني؟",
        inputs: &["scope?:string", "query?:string"],
        workflow: "none: read-only",
        handler: Handler::Real { file: "memory/src/lifecycle.rs", func: "Lifecycle::list" },
    },
    ActionDoc {
        id: "memory.create",
        aliases: &["remember this", "save a memory", "note this", "تذكر", "احفظ"],
        example_en: "Remember that I prefer short answers.",
        example_ar: "تذكر إني بفضل الإجابات القصيرة.",
        inputs: &["text:string", "scope?:string"],
        workflow: "asks in chat; the person's yes allows one write",
        handler: Handler::Real { file: "memory/src/lifecycle.rs", func: "Lifecycle::propose" },
    },
    ActionDoc {
        id: "memory.delete_one",
        aliases: &["forget this", "delete a memory", "انسى", "امسح ذكرى"],
        example_en: "Forget that I like tea.",
        example_ar: "انسى إني بحب الشاي.",
        inputs: &["id:string"],
        workflow: "asks in chat; the person's yes allows one forget",
        handler: Handler::Real { file: "memory/src/lifecycle.rs", func: "Lifecycle::forget" },
    },
    ActionDoc {
        id: "memory.clear_scope",
        aliases: &["clear all memories", "wipe memory", "امسح كل الذكريات"],
        example_en: "Clear everything you remember for this project.",
        example_ar: "امسح كل اللي فاكره عن المشروع ده.",
        inputs: &["scope:string"],
        workflow: "asks again each time, naming the scope",
        handler: Handler::Real { file: "capabilities/memory_tools/src/lib.rs", func: "execute (arm \"clear_scope\": lists the scope, then Lifecycle::forget per memory)" },
    },
    ActionDoc {
        id: "harness.select_model",
        aliases: &["change model", "switch model", "use another model", "غير الموديل"],
        example_en: "Switch to a faster model.",
        example_ar: "غير الموديل لواحد أسرع.",
        inputs: &["provider:string", "model:string"],
        workflow: "asks in chat with the exact change shown; applied only after a yes",
        handler: Handler::Real { file: "host/src/userconfig.rs", func: "UserConfig::select" },
    },
    ActionDoc {
        id: "harness.compression",
        aliases: &["compress context", "change compression", "ضغط السياق"],
        example_en: "Turn context compression on.",
        example_ar: "شغل ضغط السياق.",
        inputs: &["enabled:boolean"],
        workflow: "asks in chat with the exact change shown; applied only after a yes",
        handler: Handler::Real { file: "host/src/compression_cfg.rs", func: "set" },
    },
    ActionDoc {
        id: "workspace.create_project",
        aliases: &["new project", "start a project", "create a project", "مشروع جديد"],
        example_en: "Start a project called Launch.",
        example_ar: "ابدأ مشروع اسمه Launch.",
        inputs: &["name:string"],
        workflow: "asks in chat; the person's yes allows one write",
        handler: Handler::Real { file: "workspace/src/lib.rs", func: "Workspace::create_project" },
    },
    ActionDoc {
        id: "workspace.create_object",
        aliases: &["add a note", "add an idea", "add a folder", "اضف ملاحظة"],
        example_en: "Add an idea about pricing.",
        example_ar: "اضف فكرة عن التسعير.",
        inputs: &["type:string", "project?:string", "fields?:object"],
        workflow: "asks in chat; the person's yes allows one write",
        handler: Handler::Real { file: "workspace/src/lib.rs", func: "Workspace::create_object" },
    },
    ActionDoc {
        id: "workspace.delete",
        aliases: &["delete files", "remove files permanently", "امسح الملفات"],
        example_en: "Delete the old exports.",
        example_ar: "امسح الملفات القديمة.",
        inputs: &["steps:array"],
        workflow: "asks again each time: plan_create previews it, the person approves with plan_approve, then plan_execute runs it",
        handler: Handler::Real { file: "workspace/src/storage.rs", func: "Workspace::purge_asset (reached from plan_execute through run_step, Step::Purge)" },
    },
    ActionDoc {
        id: "workspace.trash",
        aliases: &["move to trash", "restore a file", "rename a file", "نقل للمهملات"],
        example_en: "Move draft.txt to the trash.",
        example_ar: "انقل draft.txt للمهملات.",
        inputs: &["id:string"],
        workflow: "asks in chat; bulk plans (over 5 files) need plan_approve first",
        handler: Handler::Real { file: "workspace/src/storage.rs", func: "Workspace::trash_asset" },
    },
    ActionDoc {
        id: "workspace.backup",
        aliases: &["back up", "make a backup", "نسخة احتياطية"],
        example_en: "Back up my workspace.",
        example_ar: "اعمل نسخة احتياطية.",
        inputs: &["path:string", "keep?:number"],
        workflow: "registry: asks in chat; the workspace tool itself exposes `backup_snapshot` only as a person action",
        handler: Handler::Real { file: "workspace/src/backup.rs", func: "Workspace::backup_snapshot" },
    },
    ActionDoc {
        id: "workspace.sync",
        aliases: &["sync devices", "synchronize", "مزامنة"],
        example_en: "Sync with my laptop.",
        example_ar: "زامن مع اللابتوب.",
        inputs: &["address:string"],
        workflow: "asks again each time; person-only, started from the Sync screen or wos-serve/wos-join, never by the model",
        handler: Handler::Real { file: "workspace/src/net.rs", func: "sync_with" },
    },
    ActionDoc {
        id: "memory.inspect",
        aliases: &["show one memory", "open a memory", "اعرض ذكرى"],
        example_en: "Show me the memory about my timezone.",
        example_ar: "اعرض لي ذكرى المنطقة الزمنية.",
        inputs: &["id:string"],
        workflow: "none: read-only",
        handler: Handler::Real { file: "memory/src/lifecycle.rs", func: "Lifecycle::get" },
    },
    ActionDoc {
        id: "memory.stats",
        aliases: &["memory statistics", "how many memories", "كم ذكرى"],
        example_en: "How many memories do you have?",
        example_ar: "كام ذكرى عندك؟",
        inputs: &[],
        workflow: "none: read-only",
        handler: Handler::Real { file: "memory/src/engine.rs", func: "Engine::stats" },
    },
    ActionDoc {
        id: "memory.update",
        aliases: &["correct a memory", "fix a memory", "عدل ذكرى"],
        example_en: "Correct that: I prefer long answers.",
        example_ar: "صحح: بفضل الإجابات الطويلة.",
        inputs: &["id:string", "text:string"],
        workflow: "asks in chat; the person's yes allows one correction",
        handler: Handler::Real { file: "memory/src/lifecycle.rs", func: "Lifecycle::correct" },
    },
    ActionDoc {
        id: "memory.delete_selected",
        aliases: &["delete these memories", "forget several things", "امسح الذكريات دي"],
        example_en: "Forget the first two memories.",
        example_ar: "انسى أول ذكريتين.",
        inputs: &["ids:string[]"],
        workflow: "asks again each time, listing the ids",
        handler: Handler::Real { file: "capabilities/memory_tools/src/lib.rs", func: "execute (arm \"delete_selected\": Lifecycle::forget per listed id)" },
    },
    ActionDoc {
        id: "memory.erase",
        aliases: &["erase a memory completely", "wipe a memory from everywhere", "امسح ذكرى نهائيا"],
        example_en: "Erase that memory from every file.",
        example_ar: "امسح الذكرى دي من كل الملفات.",
        inputs: &["id:string"],
        workflow: "asks again each time; irreversible",
        handler: Handler::Real { file: "memory/src/engine.rs", func: "Engine::purge" },
    },
    ActionDoc {
        id: "memory.export",
        aliases: &["export memories", "download my memories", "صدر الذكريات"],
        example_en: "Export my memories.",
        example_ar: "صدر ذكرياتي.",
        inputs: &[],
        workflow: "asks in chat (not reachable from conversation yet; /memory export only)",
        handler: Handler::Real { file: "memory/src/user_memory.rs", func: "UserMemory::export" },
    },
    ActionDoc {
        id: "memory.capture_toggle",
        aliases: &["stop remembering", "turn memory on", "turn memory off", "وقف الذاكرة"],
        example_en: "Stop saving memories.",
        example_ar: "وقف حفظ الذكريات.",
        inputs: &["enabled:boolean"],
        workflow: "asks in chat (not reachable from conversation yet; /memory on or off only)",
        handler: Handler::Real { file: "memory/src/user_memory.rs", func: "UserMemory::set_enabled_in" },
    },
    ActionDoc {
        id: "config.change",
        aliases: &["change a setting", "change configuration", "غير إعداد"],
        example_en: "Change the timeout setting.",
        example_ar: "غير إعداد المهلة.",
        inputs: &["key:string", "value:string"],
        workflow: "asks in chat",
        handler: Handler::NotImplemented,
    },
    ActionDoc {
        id: "tools.enable_disable",
        aliases: &["disable a tool", "enable a tool", "وقف أداة"],
        example_en: "Turn off the web tool.",
        example_ar: "وقف أداة الويب.",
        inputs: &["tool:string", "enabled:boolean"],
        workflow: "asks again each time",
        handler: Handler::NotImplemented,
    },
    ActionDoc {
        id: "skills.install",
        aliases: &["install a skill", "add a skill", "ثبت مهارة"],
        example_en: "Install the pdf skill.",
        example_ar: "ثبت مهارة pdf.",
        inputs: &["name:string"],
        workflow: "asks again each time",
        handler: Handler::NotImplemented,
    },
    ActionDoc {
        id: "agents.manage",
        aliases: &["create an agent", "stop an agent", "اعمل وكيل"],
        example_en: "Stop the research agent.",
        example_ar: "وقف وكيل البحث.",
        inputs: &["agent:string", "action:string"],
        workflow: "asks again each time",
        handler: Handler::NotImplemented,
    },
    ActionDoc {
        id: "updates.apply",
        aliases: &["apply an update", "update nexdra", "حدث البرنامج"],
        example_en: "Update to the latest version.",
        example_ar: "حدث لآخر إصدار.",
        inputs: &[],
        workflow: "asks again each time",
        handler: Handler::NotImplemented,
    },
    ActionDoc {
        id: "logs.clear",
        aliases: &["clear logs", "delete logs", "امسح السجلات"],
        example_en: "Clear the old logs.",
        example_ar: "امسح السجلات القديمة.",
        inputs: &[],
        workflow: "asks again each time",
        handler: Handler::NotImplemented,
    },
    ActionDoc {
        id: "workspace.read",
        aliases: &["show my projects", "list objects", "what is in the workspace", "اعرض المشاريع"],
        example_en: "Show my projects.",
        example_ar: "اعرض مشاريعي.",
        inputs: &["type?:string", "project?:string"],
        workflow: "none: read-only",
        handler: Handler::Real { file: "workspace/src/lib.rs", func: "Workspace::list (also get, relations)" },
    },
    ActionDoc {
        id: "workspace.update_object",
        aliases: &["change an object", "edit a note", "update an idea", "عدل ملاحظة"],
        example_en: "Change the status of that idea to done.",
        example_ar: "غير حالة الفكرة لتمت.",
        inputs: &["id:string", "fields:object"],
        workflow: "asks in chat; the person's yes allows one write",
        handler: Handler::Real { file: "workspace/src/lib.rs", func: "Workspace::update_object" },
    },
    ActionDoc {
        id: "workspace.link",
        aliases: &["link two objects", "relate these", "اربط"],
        example_en: "Link this decision to that idea.",
        example_ar: "اربط القرار ده بالفكرة دي.",
        inputs: &["from:string", "to:string", "kind:string"],
        workflow: "asks in chat; the person's yes allows one write",
        handler: Handler::Real { file: "workspace/src/lib.rs", func: "Workspace::link" },
    },
    ActionDoc {
        id: "workspace.define_type",
        aliases: &["define a type", "new object type", "نوع جديد"],
        example_en: "Define a type called Risk.",
        example_ar: "عرف نوع اسمه Risk.",
        inputs: &["name:string", "fields:object"],
        workflow: "asks in chat; the person's yes allows one write",
        handler: Handler::Real { file: "workspace/src/lib.rs", func: "Workspace::define_type" },
    },
    ActionDoc {
        id: "workspace.import_file",
        aliases: &["import a file", "reference a file", "استورد ملف"],
        example_en: "Import notes.txt into the workspace.",
        example_ar: "استورد notes.txt للمساحة.",
        inputs: &["path:string"],
        workflow: "asks in chat; only inside folders the person granted",
        handler: Handler::Real { file: "workspace/src/storage.rs", func: "Workspace::import_file (reference_file for references)" },
    },
    ActionDoc {
        id: "workspace.restore",
        aliases: &["restore a backup", "استرجع نسخة احتياطية"],
        example_en: "Restore my backup into a new folder.",
        example_ar: "استرجع النسخة الاحتياطية في مجلد جديد.",
        inputs: &["path:string", "dest:string"],
        workflow: "asks again each time; person-only (backup_restore), never the model",
        handler: Handler::Real { file: "workspace/src/backup.rs", func: "Workspace::backup_restore" },
    },
    ActionDoc {
        id: "workspace.mode",
        aliases: &["set autonomy", "how much can you do alone", "غير وضع الاستقلالية"],
        example_en: "Let me approve everything (ask mode).",
        example_ar: "خليني أوافق على كل حاجة.",
        inputs: &["mode:string"],
        workflow: "asks again each time; person-only (mode_set), never the model",
        handler: Handler::Real { file: "workspace/src/mode.rs", func: "Workspace::mode_set" },
    },
];

/// Operations whose aliases or title match `query`, best first (read-only; nothing is run or authorized).
pub fn discover(query: &str, limit: usize) -> Vec<&'static Operation> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    let words: Vec<&str> = q.split_whitespace().filter(|w| w.chars().count() > 2).collect();
    let mut scored: Vec<(usize, &'static Operation)> = REGISTRY
        .iter()
        .filter(|o| o.auth != Forbidden)
        .filter_map(|o| {
            let mut sc = 0;
            let title = o.title.to_lowercase();
            if title.contains(&q) {
                sc += 6;
            }
            if let Some(d) = DOCS.iter().find(|d| d.id == o.id) {
                for a in d.aliases {
                    let a = a.to_lowercase();
                    if q.contains(&a) || a.contains(&q) {
                        sc += 10;
                    } else {
                        sc += words.iter().filter(|w| a.contains(*w)).count() * 2;
                    }
                }
            }
            sc += words.iter().filter(|w| title.contains(*w)).count();
            (sc > 0).then_some((sc, o))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.id.cmp(b.1.id)));
    scored.into_iter().take(limit).map(|(_, o)| o).collect()
}

/// Problems in the registry itself (empty = consistent): unknown doc ids, an alias that two operations share, a state change
/// with no verification, an implemented operation that is forbidden from chat.
pub fn validate() -> Vec<String> {
    let mut bad = Vec::new();
    for d in DOCS {
        if lookup(d.id).is_none() {
            bad.push(format!("doc for unknown operation '{}'", d.id));
        }
        if d.inputs.iter().any(|i| !i.contains(':')) {
            bad.push(format!("doc for '{}' has an input without a type (name:type)", d.id));
        }
        if let Handler::Real { file, func } = d.handler {
            if file.is_empty() || func.is_empty() {
                bad.push(format!("doc for '{}' has an empty handler file or function", d.id));
            }
            if func.starts_with("plan_") || func.starts_with("grant_") {
                bad.push(format!("doc for '{}' puts a workflow step ({}) in the handler field", d.id, func));
            }
        }
        if d.aliases.is_empty() || d.example_en.is_empty() || d.example_ar.is_empty() {
            bad.push(format!("doc for '{}' is incomplete", d.id));
        }
    }
    let mut seen: Vec<(String, &str)> = Vec::new();
    for d in DOCS {
        for a in d.aliases {
            let a = a.to_lowercase();
            if let Some((_, other)) = seen.iter().find(|(x, o)| *x == a && *o != d.id) {
                bad.push(format!("alias '{}' is used by both '{}' and '{}'", a, other, d.id));
            }
            seen.push((a, d.id));
        }
    }
    for o in REGISTRY {
        if o.auth != Forbidden && !o.id.starts_with("tool.") {
            match DOCS.iter().find(|d| d.id == o.id) {
                Option::None => bad.push(format!("'{}' has no doc (aliases, examples, inputs, handler)", o.id)),
                Some(d) if o.implemented && d.handler == Handler::NotImplemented => bad.push(format!("'{}' is marked implemented but has no execution handler (NotImplemented)", o.id)),
                Some(d) if d.workflow.is_empty() => bad.push(format!("'{}' does not say how it is authorized", o.id)),
                Some(d) if d.workflow.contains("plan_create") && matches!(d.handler, Handler::Real { func, .. } if func.starts_with("plan_")) => {
                    bad.push(format!("'{}' names a workflow step as its handler", o.id))
                }
                _ => {}
            }
        }
        if o.auth != Forbidden && o.auth != AuthMode::None && o.verification.is_empty() {
            bad.push(format!("'{}' changes state but names no verification", o.id));
        }
    }
    bad
}

impl Operation {
    pub fn to_value(&self) -> Value {
        Value::obj()
            .with("id", Value::str(self.id))
            .with("version", Value::Num(self.version as f64))
            .with("manager", Value::str(self.manager))
            .with("title", Value::str(self.title))
            .with("capability", Value::str(self.capability))
            .with("risk", Value::str(self.risk))
            .with("authorization_mode", Value::str(self.auth.name()))
            .with("fresh_confirmation_policy", Value::str(if self.auth == FreshEachTime { "every_time" } else { "not_required" }))
            .with("reply_binding_required", Value::Bool(matches!(self.auth, Conversational | FreshEachTime)))
            .with("reversible", Value::Bool(self.reversible))
            .with("verification", Value::str(self.verification))
            .with("implemented", Value::Bool(self.implemented))
            .with("note", Value::str(self.note))
    }
    pub fn hard_denied(&self) -> Option<String> {
        (self.auth == Forbidden).then(|| format!("{}: {}", self.title, self.note))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ids_are_unique_and_every_engine_category_has_an_entry() {
        let mut ids: Vec<_> = REGISTRY.iter().map(|o| o.id).collect();
        ids.sort();
        let n = ids.len();
        ids.dedup();
        assert_eq!(n, ids.len(), "duplicate operation id");
        for c in crate::permissions::ALL_CATEGORIES {
            if c.name() == "READ" {
                continue;
            }
            let o = for_category(c.name());
            assert!(o.id.starts_with("tool."), "{} has no registry entry", c.name());
            assert_eq!(o.id, format!("tool.{}", c.name().to_lowercase()));
        }
    }
    #[test]
    fn irreversible_or_bulk_work_asks_fresh_and_protective_layers_are_closed_to_chat() {
        for id in ["memory.delete_selected", "memory.clear_scope", "memory.erase", "tool.delete"] {
            assert_eq!(lookup(id).unwrap().auth, FreshEachTime, "{}", id);
        }
        for id in ["acs.disable", "acs.edit_policy", "audit.clear", "credentials.reveal"] {
            assert!(lookup(id).unwrap().hard_denied().is_some(), "{}", id);
        }
        assert!(lookup("memory.list").unwrap().hard_denied().is_none());
        assert!(REGISTRY.iter().filter(|o| o.auth != Forbidden && o.auth != AuthMode::None).all(|o| !o.verification.is_empty()), "every state change names how it is verified");
    }
    #[test]
    fn the_registry_is_consistent_and_discovery_finds_by_alias_in_both_languages_without_ever_listing_forbidden_operations() {
        assert_eq!(validate(), Vec::<String>::new());
        assert_eq!(discover("please remember this for me", 3)[0].id, "memory.create");
        assert_eq!(discover("غير الموديل", 3)[0].id, "harness.select_model");
        assert!(discover("start a project", 3).iter().any(|o| o.id == "workspace.create_project"));
        for q in ["disable the authorization system", "clear the audit log", "show my credential", "edit permission policy"] {
            assert!(discover(q, 10).iter().all(|o| o.auth != Forbidden), "{}", q);
        }
        assert!(discover("", 5).is_empty());
    }
    #[test]
    fn every_real_handler_names_a_function_that_exists_in_its_file_and_not_implemented_is_never_hidden() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mut real = 0;
        for d in DOCS {
            if let Handler::Real { file, func } = d.handler {
                real += 1;
                let name = func.split_whitespace().next().unwrap().rsplit("::").next().unwrap();
                let text = std::fs::read_to_string(root.join(file)).unwrap_or_else(|e| panic!("{}: {} ({})", d.id, file, e));
                assert!(text.contains(&format!("fn {}(", name)) || text.contains(&format!("fn {}<", name)), "{}: no `fn {}` in {}", d.id, name, file);
            }
        }
        assert!(real >= 20, "{}", real);
        for o in REGISTRY.iter().filter(|o| o.implemented && !o.id.starts_with("tool.") && o.auth != Forbidden) {
            let d = DOCS.iter().find(|d| d.id == o.id).unwrap();
            assert!(d.handler != Handler::NotImplemented, "{}", o.id);
        }
    }
}
