//! Task dependency manager: validates a dependency graph and orders it into waves. Tasks in one
//! wave are independent and may run together; a task never runs before its dependencies finish.

use std::collections::HashMap;

/// `tasks[i] = (id, depends_on ids)`. Returns waves of indices.
pub fn waves(tasks: &[(String, Vec<String>)]) -> Result<Vec<Vec<usize>>, String> {
    let index: HashMap<&str, usize> = tasks.iter().enumerate().map(|(i, (id, _))| (id.as_str(), i)).collect();
    if index.len() != tasks.len() {
        return Err("duplicate task ids".into());
    }
    let mut deps: Vec<Vec<usize>> = Vec::new();
    for (id, d) in tasks {
        let mut v = Vec::new();
        for name in d {
            if name == id {
                return Err(format!("task '{}' depends on itself", id));
            }
            v.push(*index.get(name.as_str()).ok_or_else(|| format!("task '{}' depends on unknown task '{}'", id, name))?);
        }
        deps.push(v);
    }
    let mut level: Vec<Option<usize>> = vec![None; tasks.len()];
    let mut placed = 0;
    let mut out: Vec<Vec<usize>> = Vec::new();
    while placed < tasks.len() {
        let ready: Vec<usize> = (0..tasks.len()).filter(|i| level[*i].is_none() && deps[*i].iter().all(|d| level[*d].is_some_and(|l| l < out.len()))).collect();
        if ready.is_empty() {
            return Err("dependency cycle between tasks".into());
        }
        for i in &ready {
            level[*i] = Some(out.len());
        }
        placed += ready.len();
        out.push(ready);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(id: &str, d: &[&str]) -> (String, Vec<String>) {
        (id.to_string(), d.iter().map(|s| s.to_string()).collect())
    }

    #[test]
    fn independent_tasks_share_a_wave_and_dependents_wait() {
        let w = waves(&[t("a", &[]), t("b", &[]), t("c", &["a", "b"]), t("d", &["c"])]).unwrap();
        assert_eq!(w, vec![vec![0, 1], vec![2], vec![3]]);
    }

    #[test]
    fn cycles_unknown_self_and_duplicate_are_rejected() {
        assert!(waves(&[t("a", &["b"]), t("b", &["a"])]).unwrap_err().contains("cycle"));
        assert!(waves(&[t("a", &["z"])]).unwrap_err().contains("unknown"));
        assert!(waves(&[t("a", &["a"])]).unwrap_err().contains("itself"));
        assert!(waves(&[t("a", &[]), t("a", &[])]).unwrap_err().contains("duplicate"));
        assert_eq!(waves(&[]).unwrap(), Vec::<Vec<usize>>::new());
    }
}
