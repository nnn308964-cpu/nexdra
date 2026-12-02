//! A command run through the shell tool changes files without going through the write tool. The journal cannot
//! restore those (it kept no copy), but it must see them and say so. Own test binary: the journal is process-wide.

use nexdra_builtin_tools::{journal, register_all};
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{Category, PermissionEngine, Principal};
use nexdra_tool_runtime::Executor;
use std::sync::Arc;

#[test]
fn files_changed_by_a_shell_command_are_listed_as_not_restorable_and_never_touched_by_rollback() {
    let base = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("nexdra-shj-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (ws, jd) = (base.join("ws"), base.join("journal"));
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(ws.join("keep.txt"), "before").unwrap();
    let bus = Arc::new(EventBus::new());
    let engine = Arc::new(PermissionEngine::new(bus.clone()));
    engine.set_approver(Some(Arc::new(|_| true)));
    let exec = Executor::new(bus, engine);
    register_all(&exec).unwrap();
    let p = Principal::root("agent", &[Category::Execute, Category::Write], std::slice::from_ref(&ws), std::slice::from_ref(&ws)).unwrap();
    journal::activate(&jd).unwrap();
    let cmd = "echo made > created.txt; echo changed-longer-than-before > keep.txt";
    let input = Value::obj().with("command", Value::str(cmd));
    exec.execute(&p, "shell", &input, None).unwrap();
    journal::deactivate();
    let rep = journal::rollback(&jd, true).unwrap();
    assert_eq!(rep.unrecoverable.len(), 2, "{:?}", rep);
    assert!(rep.restored.is_empty() && rep.removed.is_empty());
    let real = journal::rollback(&jd, false).unwrap();
    assert!(real.restored.is_empty());
    assert_eq!(std::fs::read_to_string(ws.join("keep.txt")).unwrap(), "changed-longer-than-before\n", "rollback never guesses at undoing a command");
    assert!(ws.join("created.txt").exists());
}
