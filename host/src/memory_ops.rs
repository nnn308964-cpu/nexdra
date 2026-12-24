//! Handlers for two memory operations that were only reachable from the person's `/memory` command:
//!   memory.export         -> `UserMemory::export`, written to a private file in the state folder (the memories are NOT returned to the model)
//!   memory.capture_toggle -> `UserMemory::set_enabled_in` (saving and retrieval on or off; stored facts are kept)
//! They run only through `Dispatcher::execute`, after the person said yes in chat to this exact call. Each reads its result back before it
//! reports success and writes an audit entry.

use nexdra_kernel::dispatch::Dispatcher;
use nexdra_kernel::json::{self, Value};
use nexdra_memory::user_memory::UserMemory;
use std::path::Path;
use std::time::SystemTime;

fn audit(state: &Path, op: &str, subject: &str, detail: &str) {
    let _ = nexdra_kernel::acs::audit(state, op, subject, detail, "dispatcher");
}

/// Writes every saved memory to `<state>/exports/memory-<time>.json` (owner-only), then reads the file back and checks that it parses and
/// holds as many facts as the memory does. Returns the file name and the count, never the contents.
pub fn memory_export(state: &Path) -> Result<Value, String> {
    let mem = UserMemory::open_in(&state.join("user_memory"));
    let body = mem.export();
    let dir = state.join("exports");
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create the exports folder: {}", e))?;
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let file = dir.join(format!("memory-{}.json", now));
    if file.exists() {
        return Err("an export from this very second already exists; try again in a moment".into());
    }
    std::fs::write(&file, &body).map_err(|e| format!("cannot write the export: {}", e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600));
    }
    let back = std::fs::read_to_string(&file).map_err(|e| format!("cannot read the export back: {}", e))?;
    let parsed = json::parse(&back).map_err(|e| format!("the export does not parse: {:?}", e))?;
    let n = parsed.get("facts").and_then(|f| f.as_array()).map(|a| a.len()).unwrap_or(usize::MAX);
    if n != mem.all().len() {
        return Err(format!("the export holds {} facts but the memory has {}; it was not trusted", n, mem.all().len()));
    }
    audit(state, "memory.export", &file.to_string_lossy(), &format!("{} memories exported to a file", n));
    Ok(Value::obj()
        .with("file", Value::str(&file.to_string_lossy()))
        .with("count", Value::Num(n as f64))
        .with("note", Value::str("The memories were written to that file on this device and are not shown here.")))
}

/// Turns memory saving and retrieval on or off and reads the setting back. Stored facts are not touched.
pub fn memory_capture_toggle(state: &Path, p: &Value) -> Result<Value, String> {
    let want = match p.get("enabled") {
        Some(Value::Bool(b)) => *b,
        _ => return Err("enabled must be true or false".into()),
    };
    let dir = state.join("user_memory");
    let before = UserMemory::open_in(&dir).enabled;
    UserMemory::set_enabled_in(&dir, want)?;
    let after = UserMemory::open_in(&dir).enabled;
    if after != want {
        return Err(format!("the setting did not take effect (memory is still {})", if after { "on" } else { "off" }));
    }
    audit(state, "memory.capture_toggle", if want { "on" } else { "off" }, &format!("was {}", if before { "on" } else { "off" }));
    Ok(Value::obj().with("enabled", Value::Bool(after)).with("was_enabled", Value::Bool(before)).with("undo", Value::str("call this operation again with the previous value")))
}

pub fn register(d: &Dispatcher, state: &Path) -> Result<Vec<&'static str>, String> {
    let s = state.to_path_buf();
    d.register("memory.export", Box::new(move |_, _| memory_export(&s)))?;
    let s = state.to_path_buf();
    d.register("memory.capture_toggle", Box::new(move |_, p| memory_capture_toggle(&s, p)))?;
    Ok(vec!["memory.export", "memory.capture_toggle"])
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexdra_memory::user_memory::Scope;

    fn state(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("nexdra-memops-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn export_writes_a_private_file_with_every_memory_and_does_not_return_them() {
        let s = state("export");
        let mut m = UserMemory::open_in(&s.join("user_memory"));
        m.save(Scope::User, None, "editor", "uses vim", "test");
        m.save(Scope::User, None, "shell", "uses fish", "test");
        let out = memory_export(&s).unwrap();
        assert_eq!(out.get("count").and_then(|n| n.as_i64()), Some(2));
        assert!(!json::to_string(&out).contains("vim"), "the contents are not handed to the model");
        let file = out.get("file").and_then(|f| f.as_str()).unwrap().to_string();
        assert!(std::fs::read_to_string(&file).unwrap().contains("uses fish"));
        assert!(std::fs::read_to_string(s.join(nexdra_kernel::acs::AUDIT_FILE)).unwrap().contains("memory.export"), "audited");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn capture_toggle_changes_the_setting_reads_it_back_and_keeps_the_facts() {
        let s = state("toggle");
        let mut m = UserMemory::open_in(&s.join("user_memory"));
        m.save(Scope::User, None, "k", "v", "test");
        let off = memory_capture_toggle(&s, &Value::obj().with("enabled", Value::Bool(false))).unwrap();
        assert_eq!(off.get("enabled").and_then(|b| b.as_bool()), Some(false));
        assert!(!UserMemory::open_in(&s.join("user_memory")).enabled);
        assert_eq!(UserMemory::open_in(&s.join("user_memory")).all().len(), 1, "stored facts are kept");
        let on = memory_capture_toggle(&s, &Value::obj().with("enabled", Value::Bool(true))).unwrap();
        assert_eq!(on.get("was_enabled").and_then(|b| b.as_bool()), Some(false));
        assert!(UserMemory::open_in(&s.join("user_memory")).enabled);
        assert!(std::fs::read_to_string(s.join(nexdra_kernel::acs::AUDIT_FILE)).unwrap().contains("memory.capture_toggle"), "audited");
        assert!(memory_capture_toggle(&s, &Value::obj().with("enabled", Value::str("yes"))).is_err(), "only a real boolean");
        assert!(memory_capture_toggle(&s, &Value::obj()).is_err());
    }
}
