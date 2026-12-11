//! Conversation records the person manages: a title (made once from the first message, or set by the person), the project folder a
//! conversation works in, and deleting a conversation together with everything that was kept for it.
//!
//! * `<state>/convmeta/<id>.json` holds `title`, `title_source` (`auto`, `fallback` or `user`), `project_path` and `project_owned`.
//! * A title the person sets is never replaced; the automatic one is made once, when the first request of a conversation ends.
//! * The default project folder (`NEXDRA_PROJECTS_DIR`, or `projects_dir.json` in the configuration folder, or `~/nexdra-projects`) is
//!   created on demand, is never the home folder itself, and holds one sub-folder per conversation that has no project of its own.
//!   A project is "owned" only when Nexdra created it there: deleting the conversation then deletes it; a project the person pointed at
//!   (`project_owned` false) is never deleted.
//! * Deleting removes the conversation's saved sessions and snapshots, context and intent logs, rollback copies, shell spills, tool
//!   memory, suspended task, trace, attachments and their links, its conversation-scoped memory (physically erased through the memory
//!   engine's purge), its workspace registration, its meta and, if owned, its project folder. What it cannot remove is said in the
//!   report: the append-only event log keeps content-free events (ids, types, times), and a copy-on-write file system or a backup may
//!   still hold old blocks.

use nexdra_agent_loop::ModelClient;
use nexdra_kernel::json::{self, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

pub const MAX_TITLE_CHARS: usize = 80;

fn safe(id: &str) -> String {
    id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect()
}

pub fn valid_conversation_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 100 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

// ------------------------------------------------------------------------------------------------------------- meta

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Meta {
    pub title: String,
    /// "auto" (made by the model), "fallback" (made from the first words), "user" (set by the person) or "" (none yet).
    pub title_source: String,
    pub project_path: String,
    pub project_owned: bool,
    pub created_at: u64,
}

fn meta_path(state: &Path, conv: &str) -> PathBuf {
    state.join("convmeta").join(format!("{}.json", safe(conv)))
}

pub fn load(state: &Path, conv: &str) -> Meta {
    let Some(v) = std::fs::read_to_string(meta_path(state, conv)).ok().and_then(|t| json::parse(&t).ok()) else { return Meta::default() };
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    Meta {
        title: s("title"),
        title_source: s("title_source"),
        project_path: s("project_path"),
        project_owned: v.get("project_owned").and_then(|b| b.as_bool()).unwrap_or(false),
        created_at: v.get("created_at").and_then(|n| n.as_i64()).unwrap_or(0).max(0) as u64,
    }
}

pub fn save(state: &Path, conv: &str, m: &Meta) -> Result<(), String> {
    if !valid_conversation_id(conv) {
        return Err("invalid conversation id".into());
    }
    let v = Value::obj()
        .with("version", Value::Num(1.0))
        .with("title", Value::str(&m.title))
        .with("title_source", Value::str(&m.title_source))
        .with("project_path", Value::str(&m.project_path))
        .with("project_owned", Value::Bool(m.project_owned))
        .with("created_at", Value::Num(if m.created_at == 0 { now_secs() } else { m.created_at } as f64));
    write_atomic(&meta_path(state, conv), &json::to_string(&v))
}

// ------------------------------------------------------------------------------------------------------------ titles

/// A title the person may read: one line, no control characters, at most `MAX_TITLE_CHARS`.
pub fn clean_title(raw: &str) -> Option<String> {
    let line = raw.lines().map(|l| l.trim()).find(|l| !l.is_empty())?;
    let t: String = line.chars().filter(|c| !c.is_control()).collect();
    let t = t.trim().trim_matches(|c: char| matches!(c, '"' | '\'' | '`' | '*' | '#' | '«' | '»' | '“' | '”')).trim().trim_end_matches(['.', ':', '،']).trim().to_string();
    let t: String = t.chars().take(MAX_TITLE_CHARS).collect();
    if t.chars().count() < 2 {
        None
    } else {
        Some(t)
    }
}

/// The title made from the first words of the first message, used when the model cannot make one.
pub fn fallback_title(prompt: &str) -> String {
    let line = prompt.lines().map(|l| l.trim()).find(|l| !l.is_empty()).unwrap_or("New conversation");
    let words: Vec<&str> = line.split_whitespace().take(8).collect();
    let t = clean_title(&words.join(" ")).unwrap_or_else(|| "New conversation".to_string());
    if t.chars().count() > 48 {
        let cut: String = t.chars().take(48).collect();
        format!("{}…", cut.trim_end())
    } else {
        t
    }
}

/// Asks the model for a short title in the language of the first message. None when it fails, is slow, or answers nonsense.
pub fn generate_title(model: &dyn ModelClient, prompt: &str, answer: &str, timeout_secs: u64) -> Option<String> {
    let clip = |s: &str, n: usize| s.chars().take(n).collect::<String>();
    let user = format!("First message of the conversation:\n{}\n\nStart of the answer:\n{}", clip(prompt, 600), clip(answer, 300));
    let request = Value::obj()
        .with(
            "system",
            Value::str("You name conversations. Reply with ONLY a short title of at most six words, in the same language as the first message. No quotes, no punctuation at the end, no explanation."),
        )
        .with("messages", Value::Arr(vec![Value::obj().with("role", Value::str("user")).with("content", Value::str(&user))]))
        .with("tools", Value::Arr(vec![]))
        .with("quiet", Value::Bool(true))
        .with("max_tokens", Value::Num(40.0))
        .with("timeout", Value::Num(timeout_secs as f64));
    let reply = model.generate(&Value::obj(), &request, &Arc::new(AtomicBool::new(false))).ok()?;
    let t = clean_title(&reply.text)?;
    // a model that explains instead of titling is not trusted
    if t.split_whitespace().count() > 12 {
        return None;
    }
    Some(t)
}

/// Makes the conversation's title once: only when it has none. The person's own title (or an earlier automatic one) is never touched.
/// Returns the title now in force and its source.
pub fn ensure_title(state: &Path, conv: &str, prompt: &str, answer: &str, model: Option<&dyn ModelClient>) -> Result<(String, String), String> {
    let mut m = load(state, conv);
    if !m.title.is_empty() {
        return Ok((m.title, m.title_source));
    }
    let (title, source) = match model.and_then(|md| generate_title(md, prompt, answer, 20)) {
        Some(t) => (t, "auto"),
        None => (fallback_title(prompt), "fallback"),
    };
    m.title = title.clone();
    m.title_source = source.to_string();
    save(state, conv, &m)?;
    Ok((title, source.to_string()))
}

/// The person renames a conversation. It always wins over an automatic title, and a later automatic one never replaces it.
pub fn rename(state: &Path, conv: &str, title: &str) -> Result<String, String> {
    let t = clean_title(title).ok_or("the title must be 2 to 80 characters on one line")?;
    let mut m = load(state, conv);
    m.title = t.clone();
    m.title_source = "user".into();
    save(state, conv, &m)?;
    Ok(t)
}

// ---------------------------------------------------------------------------------------------------------- projects

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from)
}

/// Where conversation projects live: NEXDRA_PROJECTS_DIR, then `projects_dir.json`, then `~/nexdra-projects`.
pub fn projects_dir(config: Option<&Path>) -> Result<PathBuf, String> {
    let chosen = std::env::var("NEXDRA_PROJECTS_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            config.and_then(|c| std::fs::read_to_string(c.join("projects_dir.json")).ok()).and_then(|t| json::parse(&t).ok()).and_then(|v| v.get("dir").and_then(|d| d.as_str()).map(PathBuf::from))
        })
        .or_else(|| home().map(|h| h.join("nexdra-projects")))
        .ok_or("no home folder to put projects in: set NEXDRA_PROJECTS_DIR")?;
    if let Some(h) = home().and_then(|h| std::fs::canonicalize(h).ok()) {
        if let Ok(c) = std::fs::canonicalize(&chosen) {
            if c == h {
                return Err("the projects folder cannot be the home folder itself".into());
            }
        }
    }
    Ok(chosen)
}

pub fn set_projects_dir(config: &Path, dir: &Path) -> Result<PathBuf, String> {
    if !dir.is_absolute() {
        return Err("the projects folder must be an absolute path".into());
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {}", dir.display(), e))?;
    let c = std::fs::canonicalize(dir).map_err(|e| e.to_string())?;
    if home().and_then(|h| std::fs::canonicalize(h).ok()) == Some(c.clone()) {
        return Err("the projects folder cannot be the home folder itself; choose a folder inside it".into());
    }
    write_atomic(&config.join("projects_dir.json"), &json::to_string(&Value::obj().with("dir", Value::str(&c.display().to_string()))))?;
    Ok(c)
}

fn slug(s: &str) -> String {
    let t: String = s.chars().map(|c| if c.is_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect::<String>().split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-");
    let t: String = t.chars().take(32).collect();
    if t.is_empty() {
        "project".into()
    } else {
        t
    }
}

/// True when `dir` is the home folder or a parent of it (never usable as a workspace: it holds credentials and everything else).
pub fn is_home_or_parent(dir: &Path) -> bool {
    let Some(h) = home().and_then(|h| std::fs::canonicalize(h).ok()) else { return false };
    let Ok(d) = std::fs::canonicalize(dir) else { return false };
    h.starts_with(&d)
}

/// The project folder of `conv`: the recorded one if it still exists, else a new folder in the projects folder (owned by Nexdra), recorded.
/// `hint` names the folder (the conversation's title or its first words).
pub fn project_for(state: &Path, config: Option<&Path>, conv: &str, hint: &str) -> Result<PathBuf, String> {
    let mut m = load(state, conv);
    if !m.project_path.is_empty() && Path::new(&m.project_path).is_dir() {
        return Ok(PathBuf::from(&m.project_path));
    }
    let root = projects_dir(config)?;
    std::fs::create_dir_all(&root).map_err(|e| format!("{}: {}", root.display(), e))?;
    let tag: String = conv.chars().rev().take(6).collect::<Vec<_>>().into_iter().rev().collect();
    let dir = root.join(format!("{}-{}", slug(if hint.is_empty() { &m.title } else { hint }), safe(&tag)));
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {}", dir.display(), e))?;
    let canon = std::fs::canonicalize(&dir).map_err(|e| e.to_string())?;
    m.project_path = plain(&canon);
    m.project_owned = true;
    save(state, conv, &m)?;
    Ok(PathBuf::from(&m.project_path))
}

/// Records the folder a conversation works in when it is one the person chose (never deleted with the conversation).
pub fn remember_project(state: &Path, conv: &str, dir: &Path) -> Result<(), String> {
    let mut m = load(state, conv);
    let p = plain(&std::fs::canonicalize(dir).map_err(|e| e.to_string())?);
    if m.project_path == p {
        return Ok(());
    }
    // a different folder than the owned default one: the person's own choice from now on
    m.project_path = p;
    m.project_owned = false;
    save(state, conv, &m)
}

/// A path as text without the `\?\` prefix Windows puts on canonical paths.
pub fn plain(p: &Path) -> String {
    let s = p.display().to_string();
    s.strip_prefix("\\\\?\\").map(String::from).unwrap_or(s)
}

// -------------------------------------------------------------------------------------------------------- deleting

fn remove_dir(p: &Path, removed: &mut Vec<String>, what: &str) {
    if p.is_dir() && std::fs::remove_dir_all(p).is_ok() {
        removed.push(what.to_string());
    }
}

fn remove_file(p: &Path, removed: &mut Vec<String>, what: &str) {
    if p.is_file() && std::fs::remove_file(p).is_ok() {
        removed.push(what.to_string());
    }
}

/// Deletes the conversation with everything kept for it. `sessions` are the session ids that belong to it (see `inspect::sessions_of`).
/// `delete_project` false keeps an owned project folder too. Returns what was removed and what could not be.
pub fn delete(state: &Path, config: Option<&Path>, conv: &str, sessions: &[String], delete_project: bool) -> Result<Value, String> {
    if !valid_conversation_id(conv) {
        return Err("invalid conversation id".into());
    }
    let meta = load(state, conv);
    let mut removed: Vec<String> = Vec::new();
    let mut keys: Vec<String> = sessions.to_vec();
    if !keys.iter().any(|k| k == conv) {
        keys.push(conv.to_string());
    }
    // snapshots (the saved conversation: prompt, transcript) of every session
    if let Ok(rd) = std::fs::read_dir(state.join("snapshots")) {
        for e in rd.flatten() {
            let f = e.file_name().to_string_lossy().into_owned();
            if keys.iter().any(|k| f.starts_with(&format!("session-{}.", k)) || f.starts_with(&format!("{}.", k))) {
                remove_file(&e.path(), &mut removed, "snapshot");
            }
        }
    }
    for k in &keys {
        let s = safe(k);
        remove_file(&state.join("context").join(format!("{}.jsonl", s)), &mut removed, "context log");
        remove_file(&state.join("intent").join(format!("{}.jsonl", s)), &mut removed, "intent log");
        remove_file(&state.join("trace").join(format!("{}.jsonl", s)), &mut removed, "trace");
        remove_file(&crate::persist::tool_memory_file(state, k), &mut removed, "tool memory");
        remove_file(&crate::persist::task_file(state, k), &mut removed, "suspended task");
        remove_dir(&state.join("journal").join(k), &mut removed, "rollback copies");
        remove_dir(&state.join("artifacts").join(k), &mut removed, "shell output files");
    }
    // attachments linked to this conversation (the files too) and their links
    let links = state.join("attachments").join("links.json");
    if let Some(v) = std::fs::read_to_string(&links).ok().and_then(|t| json::parse(&t).ok()) {
        if let Some(files) = v.get("files").and_then(|f| f.as_object()) {
            let mut keep = Value::obj();
            for (name, c) in files {
                if c.as_str() == Some(conv) {
                    remove_file(&state.join("attachments").join(name), &mut removed, "attachment");
                    remove_file(&state.join("attachments").join(format!("{}.meta.json", name)), &mut removed, "attachment details");
                } else {
                    keep = keep.with(name, c.clone());
                }
            }
            let _ = write_atomic(&links, &json::to_string(&Value::obj().with("version", Value::Num(1.0)).with("files", keep)));
        }
    }
    // conversation-scoped memory: physically erased
    let mem_dir = state.join("memory2");
    let mut memory_erased = 0usize;
    let mut cannot: Vec<String> = Vec::new();
    if mem_dir.join("store").is_dir() {
        match nexdra_memory::engine::Engine::open(&mem_dir, nexdra_memory::engine::EngineConfig::default()) {
            Ok(engine) => {
                let ns = format!("conversation:{}", conv);
                let mut ids: Vec<String> = Vec::new();
                let mut after: Option<String> = None;
                loop {
                    match engine.in_namespace(&ns, after.as_deref(), 500) {
                        Ok(page) if !page.is_empty() => {
                            after = page.last().map(|r| r.id.clone());
                            ids.extend(page.into_iter().map(|r| r.id));
                        }
                        _ => break,
                    }
                    if ids.len() >= 10_000 {
                        break;
                    }
                }
                for chunk in ids.chunks(1000) {
                    match engine.purge(chunk) {
                        Ok(_) => memory_erased += chunk.len(),
                        Err(e) => cannot.push(format!("some memory could not be erased: {}", e)),
                    }
                }
            }
            Err(e) => cannot.push(format!("the memory store could not be opened ({}); conversation memory was not erased", e)),
        }
    }
    // workspace registration
    let reg = state.join("workspaces").join("registry.json");
    if let Some(v) = std::fs::read_to_string(&reg).ok().and_then(|t| json::parse(&t).ok()) {
        let list: Vec<Value> = v
            .get("workspaces")
            .and_then(|w| w.as_array())
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|w| {
                let convs: Vec<Value> = w.get("conversation_ids").and_then(|c| c.as_array()).cloned().unwrap_or_default().into_iter().filter(|c| c.as_str() != Some(conv)).collect();
                w.with("conversation_ids", Value::Arr(convs))
            })
            .collect();
        let _ = write_atomic(&reg, &json::to_string(&Value::obj().with("version", Value::Num(1.0)).with("workspaces", Value::Arr(list))));
    }
    // the project: only one Nexdra created inside the projects folder, never one the person chose
    let mut project = Value::str("none");
    if !meta.project_path.is_empty() {
        let p = PathBuf::from(&meta.project_path);
        let inside =
            projects_dir(config).ok().and_then(|root| std::fs::canonicalize(root).ok()).zip(std::fs::canonicalize(&p).ok()).map(|(root, c)| c != root && c.starts_with(&root)).unwrap_or(false);
        project = if !meta.project_owned {
            Value::str("kept: it is your own folder, not one Nexdra created")
        } else if !delete_project {
            Value::str("kept: you asked to keep it")
        } else if !inside {
            Value::str("kept: it is not inside the projects folder, so it is not deleted automatically")
        } else if p.is_dir() && std::fs::remove_dir_all(&p).is_ok() {
            removed.push("project folder".into());
            Value::str(&format!("deleted {}", meta.project_path))
        } else {
            Value::str("not found or could not be deleted")
        };
    }
    remove_file(&meta_path(state, conv), &mut removed, "conversation record");
    cannot.push("the append-only event log keeps content-free events (ids, types and times, never your text) and the request journal keeps ids; a backup or a copy-on-write file system may still hold old blocks".into());
    let mut counts: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for r in &removed {
        *counts.entry(r.clone()).or_insert(0) += 1;
    }
    let mut c = Value::obj();
    for (k, n) in counts {
        c = c.with(&k, Value::Num(n as f64));
    }
    Ok(Value::obj()
        .with("type", Value::str("conversation_deleted"))
        .with("conversation_id", Value::str(conv))
        .with("sessions", Value::Num(sessions.len() as f64))
        .with("removed", c)
        .with("memory_records_erased", Value::Num(memory_erased as f64))
        .with("project", project)
        .with("not_removed", Value::Arr(cannot.iter().map(|s| Value::str(s)).collect())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexdra_agent_loop::{ModelError, ModelReply};
    use std::sync::Mutex;

    /// Two tests set NEXDRA_PROJECTS_DIR (a process-wide variable): they take turns.
    static ENV_TURN: Mutex<()> = Mutex::new(());

    struct Fake {
        answer: Result<String, String>,
        asked: Mutex<usize>,
    }
    impl ModelClient for Fake {
        fn generate(&self, _r: &Value, _q: &Value, _c: &Arc<AtomicBool>) -> Result<ModelReply, ModelError> {
            *self.asked.lock().unwrap() += 1;
            match &self.answer {
                Ok(t) => Ok(ModelReply {
                    text: t.clone(),
                    tool_calls: vec![],
                    finish_reason: "stop".into(),
                    input_tokens: None,
                    output_tokens: None,
                    cached_tokens: None,
                    reasoning_summary: None,
                    model: "m".into(),
                    model_changed: false,
                }),
                Err(e) => Err(ModelError { message: e.clone(), retryable: false }),
            }
        }
    }
    fn fake(a: Result<&str, &str>) -> Fake {
        Fake { answer: a.map(String::from).map_err(String::from), asked: Mutex::new(0) }
    }
    fn tmp(tag: &str) -> PathBuf {
        let p = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("nexdra-conv-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn titles_are_cleaned_and_the_fallback_uses_the_first_words_in_any_language() {
        assert_eq!(clean_title("  \"Fix the login bug.\"  ").as_deref(), Some("Fix the login bug"));
        assert_eq!(clean_title("**إصلاح مشكلة الدخول**\nشرح طويل").as_deref(), Some("إصلاح مشكلة الدخول"));
        assert!(clean_title("").is_none() && clean_title("x").is_none() && clean_title("\n\n").is_none());
        assert!(clean_title(&"a".repeat(500)).unwrap().chars().count() <= MAX_TITLE_CHARS);
        assert_eq!(fallback_title("اكتب لي برنامج يحسب الضريبة\nوبعدها اختبره"), "اكتب لي برنامج يحسب الضريبة", "the first line only");
        assert!(fallback_title("one two three four five six seven eight nine ten eleven twelve").split_whitespace().count() <= 8 + 1);
        assert_eq!(fallback_title(""), "New conversation");
    }

    #[test]
    fn the_automatic_title_is_made_once_falls_back_when_the_model_fails_and_never_replaces_the_persons() {
        let s = tmp("title");
        let good = fake(Ok("Tax calculator in Python"));
        let (t, src) = ensure_title(&s, "c1", "write me a tax calculator", "Sure", Some(&good)).unwrap();
        assert_eq!((t.as_str(), src.as_str()), ("Tax calculator in Python", "auto"));
        // a second request does not ask the model again nor change the title
        let again = fake(Ok("Something else"));
        assert_eq!(ensure_title(&s, "c1", "now add tests", "ok", Some(&again)).unwrap().0, "Tax calculator in Python");
        assert_eq!(*again.asked.lock().unwrap(), 0, "once only");
        // the model fails: the first words, marked as a fallback
        let bad = fake(Err("provider down"));
        let (t, src) = ensure_title(&s, "c2", "debug the payment webhook please", "", Some(&bad)).unwrap();
        assert_eq!((t.as_str(), src.as_str()), ("debug the payment webhook please", "fallback"));
        // a model that explains instead of titling is not trusted
        let chatty = fake(Ok("Here is a title for this conversation that I think captures what you are asking about in detail"));
        assert_eq!(ensure_title(&s, "c3", "hello world program", "", Some(&chatty)).unwrap().1, "fallback");
        // the person renames: it wins now and a later automatic title cannot replace it
        assert_eq!(rename(&s, "c1", "  My tax tool ").unwrap(), "My tax tool");
        assert_eq!(load(&s, "c1").title_source, "user");
        assert_eq!(ensure_title(&s, "c1", "x", "y", Some(&good)).unwrap().0, "My tax tool");
        assert!(rename(&s, "c1", "x").is_err());
        assert!(rename(&s, "bad/id", "ok title").is_err(), "an id that is not plain is refused");
    }

    #[test]
    fn the_projects_folder_is_created_on_demand_outside_home_and_each_conversation_keeps_its_own_project() {
        let _turn = ENV_TURN.lock().unwrap_or_else(|e| e.into_inner());
        let base = tmp("proj");
        let (state, root) = (base.join("state"), base.join("nexdra-projects"));
        std::fs::create_dir_all(&state).unwrap();
        std::env::set_var("NEXDRA_PROJECTS_DIR", &root);
        let a = project_for(&state, None, "conv-aaaaaa-111111", "Tax calculator").unwrap();
        assert!(a.is_dir() && a.starts_with(plain(&std::fs::canonicalize(&root).unwrap())));
        assert!(a.file_name().unwrap().to_string_lossy().starts_with("tax-calculator-"), "{}", a.display());
        // the same conversation finds it again (from anywhere); a different one gets another
        assert_eq!(project_for(&state, None, "conv-aaaaaa-111111", "ignored").unwrap(), a);
        let b = project_for(&state, None, "conv-bbbbbb-222222", "Tax calculator").unwrap();
        assert_ne!(a, b);
        assert!(load(&state, "conv-aaaaaa-111111").project_owned);
        // a folder the person chose is remembered but is theirs
        let mine = base.join("mine");
        std::fs::create_dir_all(&mine).unwrap();
        remember_project(&state, "conv-cccccc-333333", &mine).unwrap();
        assert!(!load(&state, "conv-cccccc-333333").project_owned);
        // a recorded project that is gone is replaced by a new one, not an error
        std::fs::remove_dir_all(&a).unwrap();
        assert!(project_for(&state, None, "conv-aaaaaa-111111", "Again").unwrap().is_dir());
        // the home folder is never the projects folder
        if let Some(h) = home() {
            std::env::set_var("NEXDRA_PROJECTS_DIR", &h);
            assert!(projects_dir(None).is_err());
            assert!(is_home_or_parent(&h) && is_home_or_parent(h.parent().unwrap_or(&h)));
        }
        std::env::remove_var("NEXDRA_PROJECTS_DIR");
    }

    #[test]
    fn deleting_a_conversation_removes_everything_kept_for_it_and_only_an_owned_project() {
        let _turn = ENV_TURN.lock().unwrap_or_else(|e| e.into_inner());
        let base = tmp("del");
        let (state, root) = (base.join("state"), base.join("nexdra-projects"));
        std::env::set_var("NEXDRA_PROJECTS_DIR", &root);
        let (conv, other) = ("conv-del-111111", "conv-keep-222222");
        let (s1, s2) = ("s100-1", "s100-2");
        for (c, s) in [(conv, s1), (conv, s2), (other, "s200-1")] {
            for (dir, name) in
                [("snapshots", format!("session-{}.0000000007.snap", s)), ("context", format!("{}.jsonl", s)), ("intent", format!("{}.jsonl", s)), ("tool_memory", format!("{}.json", safe(c)))]
            {
                std::fs::create_dir_all(state.join(dir)).unwrap();
                std::fs::write(state.join(dir).join(name), "secret conversation text").unwrap();
            }
            std::fs::create_dir_all(state.join("journal").join(s)).unwrap();
            std::fs::write(state.join("journal").join(s).join("journal.jsonl"), "copy of a file").unwrap();
            std::fs::create_dir_all(state.join("trace")).unwrap();
            std::fs::write(state.join("trace").join(format!("{}.jsonl", safe(c))), "x").unwrap();
        }
        std::fs::create_dir_all(state.join("attachments")).unwrap();
        for (n, c) in [("pasted-content-001.txt", conv), ("pasted-content-002.txt", other)] {
            std::fs::write(state.join("attachments").join(n), "long pasted text").unwrap();
            std::fs::write(state.join("attachments").join(format!("{}.meta.json", n)), "{}").unwrap();
            let _ = c;
        }
        std::fs::write(state.join("attachments").join("links.json"), r#"{"version":1,"files":{"pasted-content-001.txt":"conv-del-111111","pasted-content-002.txt":"conv-keep-222222"}}"#).unwrap();
        // memory: one record scoped to the conversation, one to the other
        {
            let e = nexdra_memory::engine::Engine::open(&state.join("memory2"), nexdra_memory::engine::EngineConfig::default()).unwrap();
            for (ns, text) in [(format!("conversation:{}", conv), "the password hint of the deleted chat"), (format!("conversation:{}", other), "something to keep")] {
                e.put(nexdra_memory::engine::NewRecord::new(&ns, "note", "test", Value::obj().with("text", Value::str(text)))).unwrap();
            }
        }
        let owned = project_for(&state, None, conv, "Deleted work").unwrap();
        std::fs::write(owned.join("main.py"), "print(1)").unwrap();
        let kept_project = base.join("my-own-repo");
        std::fs::create_dir_all(&kept_project).unwrap();
        remember_project(&state, other, &kept_project).unwrap();
        save(&state, conv, &Meta { project_path: plain(&std::fs::canonicalize(&owned).unwrap()), project_owned: true, title: "Deleted work".into(), title_source: "user".into(), created_at: 1 })
            .unwrap();

        let rep = delete(&state, None, conv, &[s1.to_string(), s2.to_string()], true).unwrap();
        let text = json::to_string(&rep);
        assert!(!owned.exists(), "the project Nexdra made is deleted: {}", text);
        assert!(!state.join("snapshots").join(format!("session-{}.0000000007.snap", s1)).exists() && !state.join("snapshots").join(format!("session-{}.0000000007.snap", s2)).exists());
        assert!(!state.join("context").join(format!("{}.jsonl", s1)).exists() && !state.join("journal").join(s1).exists() && !state.join("trace").join(format!("{}.jsonl", safe(conv))).exists());
        assert!(!state.join("attachments").join("pasted-content-001.txt").exists() && state.join("attachments").join("pasted-content-002.txt").exists(), "only its own attachment");
        assert!(!meta_path(&state, conv).exists());
        // the other conversation, its files and its own project are untouched
        assert!(state.join("snapshots").join("session-s200-1.0000000007.snap").exists() && state.join("tool_memory").join(format!("{}.json", safe(other))).exists());
        assert!(kept_project.is_dir() && load(&state, other).project_path.ends_with("my-own-repo"));
        // memory: gone for this conversation, kept for the other
        let e = nexdra_memory::engine::Engine::open(&state.join("memory2"), nexdra_memory::engine::EngineConfig::default()).unwrap();
        assert!(e.in_namespace(&format!("conversation:{}", conv), None, 10).unwrap().is_empty(), "{}", text);
        assert_eq!(e.in_namespace(&format!("conversation:{}", other), None, 10).unwrap().len(), 1);
        assert!(rep.get("memory_records_erased").and_then(|n| n.as_i64()).unwrap_or(0) >= 1);
        assert!(text.contains("append-only event log"), "what cannot be removed is said");
        // a person's own project is never deleted, even when asked to delete the project
        let rep2 = delete(&state, None, other, &["s200-1".to_string()], true).unwrap();
        assert!(kept_project.is_dir(), "{}", json::to_string(&rep2));
        assert!(json::to_string(&rep2).contains("your own folder"));
        std::env::remove_var("NEXDRA_PROJECTS_DIR");
    }
}

/// The files of a conversation's project folder, for the interface's file list, preview and export: relative paths (forward slashes), sizes
/// and a rough kind. Bounded (at most 2000 entries, 8 levels), skips version-control and dependency folders, never follows links out of the
/// folder, and lists nothing when the conversation has no folder yet. The interface may only read paths that appear in this list.
pub fn files(state: &Path, conv: &str) -> Value {
    let meta = load(state, conv);
    let root = PathBuf::from(&meta.project_path);
    let mut out: Vec<Value> = Vec::new();
    let mut truncated = false;
    if !meta.project_path.is_empty() && root.is_dir() {
        let mut stack = vec![(root.clone(), 0usize)];
        while let Some((dir, depth)) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            let mut entries: Vec<_> = rd.flatten().collect();
            entries.sort_by_key(|e| e.file_name());
            for e in entries {
                let name = e.file_name().to_string_lossy().to_string();
                let Ok(ft) = e.file_type() else { continue };
                if ft.is_symlink() {
                    continue;
                }
                let path = e.path();
                if ft.is_dir() {
                    if !matches!(name.as_str(), ".git" | "node_modules" | "target" | "__pycache__" | ".venv") && depth < 8 {
                        stack.push((path, depth + 1));
                    }
                } else if ft.is_file() {
                    if out.len() >= 2000 {
                        truncated = true;
                        continue;
                    }
                    let rel = path.strip_prefix(&root).map(|r| r.to_string_lossy().replace('\\', "/")).unwrap_or(name.clone());
                    let size = e.metadata().map(|m| m.len()).unwrap_or(0);
                    let ext = name.rsplit_once('.').map(|(_, x)| x.to_lowercase()).unwrap_or_default();
                    let kind = match ext.as_str() {
                        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" => "image",
                        "html" | "htm" => "html",
                        "md" | "markdown" => "markdown",
                        "zip" | "gz" | "tar" | "exe" | "bin" | "so" | "dll" | "pdf" => "binary",
                        _ => "text",
                    };
                    out.push(Value::obj().with("path", Value::str(&rel)).with("size", Value::Num(size as f64)).with("kind", Value::str(kind)));
                }
            }
        }
    }
    out.sort_by(|a, b| a.get("path").and_then(|p| p.as_str()).cmp(&b.get("path").and_then(|p| p.as_str())));
    Value::obj().with("type", Value::str("conversation_files")).with("project_path", Value::str(&meta.project_path)).with("files", Value::Arr(out)).with("truncated", Value::Bool(truncated))
}

#[cfg(test)]
mod files_tests {
    use super::*;

    #[test]
    fn the_file_list_is_bounded_relative_and_skips_dependency_folders() {
        let base = std::env::temp_dir().join(format!("nx-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let state = base.join("state");
        let proj = base.join("proj");
        std::fs::create_dir_all(proj.join("src")).unwrap();
        std::fs::create_dir_all(proj.join("node_modules/x")).unwrap();
        std::fs::write(proj.join("src/a.rs"), "fn main(){}").unwrap();
        std::fs::write(proj.join("README.md"), "# hi").unwrap();
        std::fs::write(proj.join("node_modules/x/skip.js"), "x").unwrap();
        remember_project(&state, "c1", &proj).unwrap();
        let v = files(&state, "c1");
        let list: Vec<String> = v.get("files").and_then(|f| f.as_array()).unwrap().iter().map(|f| f.get("path").and_then(|p| p.as_str()).unwrap().to_string()).collect();
        assert_eq!(list, vec!["README.md".to_string(), "src/a.rs".to_string()]);
        assert!(files(&state, "none").get("files").and_then(|f| f.as_array()).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }
}
