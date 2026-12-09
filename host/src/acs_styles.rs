//! Permission styles (`nexdra acs style`): named, audited presets of the ACS policy, so a person can say "strict" or "read-only" instead of
//! setting nine knobs.
//!
//! A style is ONLY a bundle of the existing policy settings (automatic delegation, which categories may be granted by themselves, the
//! highest automatic risk, the baseline, grant durations). Choosing one goes through the same command as `acs policy`: it needs a reason, is
//! validated, is written atomically, is recorded in the hash-chained audit, and reaches a running session before its next decision. It cannot
//! grant anything a policy could not: RED and CRITICAL actions are never automatic in any style, and network, delete, install, secrets and
//! administration are never granted automatically here (they always ask).
//!
//! What a style is NOT: there is no separate "deny" in the policy, so `read-only` means "reading is automatic and everything else asks the
//! person every time", not "writing is impossible"; to forbid something outright use `nexdra rules` (deny rules always win). `unattended`
//! is the standard policy for a session in which nobody can answer a prompt: whatever needs a person is then refused (or queued, see
//! `nexdra pending`).

use crate::acs_admin::{acs_command, AcsInput};
use nexdra_kernel::acs::AcsPolicy;
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::Category;
use std::collections::BTreeSet;
use std::path::Path;

pub struct Style {
    pub name: &'static str,
    pub summary: &'static str,
    pub auto_delegation: bool,
    /// Categories that may be granted without asking the person.
    pub auto: &'static [&'static str],
    pub max_risk: &'static str,
    /// Categories every session starts with.
    pub baseline: &'static [&'static str],
    pub default_secs: u64,
    pub max_secs: u64,
    pub warning: Option<&'static str>,
}

pub const STYLES: [Style; 7] = [
    Style { name: "standard", summary: "The default: reading, writing and running commands in the workspace are granted automatically (up to YELLOW risk) for 15 minutes; everything else asks.", auto_delegation: true, auto: &["READ", "WRITE", "EXECUTE"], max_risk: "YELLOW", baseline: &["READ"], default_secs: 900, max_secs: 3600, warning: None },
    Style { name: "strict", summary: "Everything asks the person, reading included. Grants last 5 minutes (at most 15).", auto_delegation: false, auto: &[], max_risk: "YELLOW", baseline: &[], default_secs: 300, max_secs: 900, warning: None },
    Style { name: "read-only", summary: "Reading is automatic; every write, command or other action asks the person each time. (It does not forbid writing: use `nexdra rules` to forbid.)", auto_delegation: true, auto: &["READ"], max_risk: "GREEN", baseline: &["READ"], default_secs: 900, max_secs: 3600, warning: None },
    Style { name: "edit", summary: "Reading and writing files are automatic; running commands asks the person.", auto_delegation: true, auto: &["READ", "WRITE"], max_risk: "YELLOW", baseline: &["READ"], default_secs: 900, max_secs: 3600, warning: None },
    Style { name: "review", summary: "Reading is automatic; each write asks the person and a grant lasts 2 minutes (at most 5), so every change is looked at on its own.", auto_delegation: true, auto: &["READ"], max_risk: "GREEN", baseline: &["READ"], default_secs: 120, max_secs: 300, warning: None },
    Style {
        name: "turbo",
        summary: "For fast work: reading, writing and running commands are automatic (up to YELLOW risk) and grants last 4 hours (at most 24). Network, delete, install, secrets and administration still always ask.",
        auto_delegation: true,
        auto: &["READ", "WRITE", "EXECUTE"],
        max_risk: "YELLOW",
        baseline: &["READ", "WRITE"],
        default_secs: 14_400,
        max_secs: 86_400,
        warning: Some("Turbo gives a long, automatic grant to run commands with your user's rights. Without the sandbox (NEXDRA_SANDBOX=auto; see `nexdra sandbox`) a command is not isolated from the rest of your files. Prefer it only inside the sandbox."),
    },
    Style { name: "unattended", summary: "The standard policy, for a session in which nobody can answer a prompt: whatever needs a person is refused (a folder-access request is queued, see `nexdra pending`).", auto_delegation: true, auto: &["READ", "WRITE", "EXECUTE"], max_risk: "YELLOW", baseline: &["READ"], default_secs: 900, max_secs: 3600, warning: None },
];

pub fn find(name: &str) -> Option<&'static Style> {
    STYLES.iter().find(|s| s.name.eq_ignore_ascii_case(name.trim()))
}

fn set(list: &[&str]) -> BTreeSet<Category> {
    list.iter().filter_map(|c| Category::parse(c)).collect()
}

/// The style whose settings the policy matches exactly, if any (`standard` is tried before `unattended`, which has the same settings).
pub fn current(p: &AcsPolicy) -> Option<&'static Style> {
    STYLES.iter().find(|s| {
        p.auto_delegation == s.auto_delegation
            && p.auto_categories == set(s.auto)
            && p.auto_max_risk.name() == s.max_risk
            && p.baseline == set(s.baseline)
            && p.default_duration_secs == s.default_secs
            && p.max_duration_secs == s.max_secs
    })
}

fn csv(list: &[&str]) -> String {
    if list.is_empty() {
        "none".into()
    } else {
        list.join(",")
    }
}

pub fn list_value() -> Value {
    Value::Arr(
        STYLES
            .iter()
            .map(|s| {
                let v = Value::obj().with("style", Value::str(s.name)).with("summary", Value::str(s.summary));
                match s.warning {
                    Some(w) => v.with("warning", Value::str(w)),
                    None => v,
                }
            })
            .collect(),
    )
}

/// `acs style` (show the current style and the list) and `acs style --to NAME --reason TEXT` (apply one).
pub fn command(dir: &Path, agent: &str, to: Option<&str>, reason: Option<&str>) -> Result<Value, String> {
    let Some(to) = to else {
        let shown = acs_command("show", dir, &AcsInput { agent: Some(agent.to_string()), ..AcsInput::default() })?;
        let policy_value = shown.get("policy").cloned().unwrap_or(Value::Null);
        let mut w = Vec::new();
        let policy = AcsPolicy::from_json(&policy_value, &mut w);
        let cur = current(&policy).map(|s| s.name).unwrap_or("custom");
        return Ok(Value::obj().with("type", Value::str("acs_style")).with("agent", Value::str(agent)).with("current", Value::str(cur)).with("styles", list_value()).with("policy", policy_value).with(
            "note",
            Value::str("Choose one with: nexdra acs style --to NAME --reason TEXT. A style is a preset of the ACS policy; it is audited like any policy change. `custom` means the policy was changed by hand (`nexdra acs policy`)."),
        ));
    };
    let s = find(to).ok_or_else(|| format!("unknown style '{}': use one of {}", to, STYLES.iter().map(|s| s.name).collect::<Vec<_>>().join(", ")))?;
    let input = AcsInput {
        agent: Some(agent.to_string()),
        reason: Some(reason.ok_or("--reason is required: say why this is being changed")?.to_string()),
        auto_delegation: Some(if s.auto_delegation { "on" } else { "off" }.into()),
        temporary: Some("on".into()),
        auto_categories: Some(csv(s.auto)),
        auto_max_risk: Some(s.max_risk.into()),
        baseline: Some(csv(s.baseline)),
        default_duration: Some(s.default_secs.to_string()),
        max_duration: Some(s.max_secs.to_string()),
        ..AcsInput::default()
    };
    let changed = acs_command("policy", dir, &input)?;
    let mut v = changed.with("type", Value::str("acs_style_changed")).with("style", Value::str(s.name)).with("summary", Value::str(s.summary));
    if let Some(w) = s.warning {
        v = v.with("warning", Value::str(w));
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("nexdra-styles-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn every_style_is_valid_never_automatic_above_yellow_and_never_grants_the_dangerous_categories() {
        for s in &STYLES {
            assert!(matches!(s.max_risk, "GREEN" | "YELLOW"), "{}: RED and CRITICAL are never automatic", s.name);
            for c in s.auto.iter().chain(s.baseline) {
                let cat = Category::parse(c).unwrap_or_else(|| panic!("{}: unknown category {}", s.name, c));
                assert!(matches!(cat, Category::Read | Category::Write | Category::Execute), "{}: {} must always ask", s.name, c);
            }
            assert!(s.default_secs <= s.max_secs && s.max_secs <= 86_400, "{}", s.name);
            assert!(!s.summary.is_empty());
        }
        let names: Vec<_> = STYLES.iter().map(|s| s.name).collect();
        let mut dedup = names.clone();
        dedup.sort();
        dedup.dedup();
        assert_eq!(names.len(), dedup.len());
        assert!(find("TURBO").is_some() && find("yolo").is_none());
        assert!(find("turbo").unwrap().warning.unwrap().contains("sandbox"), "turbo says what it does not protect against");
    }

    #[test]
    fn the_default_policy_is_the_standard_style_and_a_style_is_applied_audited_and_recognised() {
        let d = temp("apply");
        let shown = command(&d, "agent", None, None).unwrap();
        assert_eq!(shown.get("current").and_then(|c| c.as_str()), Some("standard"));
        assert_eq!(shown.get("styles").and_then(|s| s.as_array()).map(|a| a.len()), Some(STYLES.len()));
        assert!(command(&d, "agent", Some("strict"), None).unwrap_err().contains("--reason"));
        assert!(command(&d, "agent", Some("yolo"), Some("because")).unwrap_err().contains("unknown style"));
        for s in &STYLES {
            if s.name == "unattended" {
                continue; // same settings as standard
            }
            let v = command(&d, "agent", Some(s.name), Some("testing this style as a person would")).unwrap();
            assert_eq!(v.get("style").and_then(|x| x.as_str()), Some(s.name));
            let now = command(&d, "agent", None, None).unwrap();
            assert_eq!(now.get("current").and_then(|c| c.as_str()), Some(s.name), "the policy that was written is recognised as that style");
        }
        let v = command(&d, "agent", Some("turbo"), Some("working inside the sandbox")).unwrap();
        assert!(v.get("warning").and_then(|w| w.as_str()).is_some_and(|w| w.contains("sandbox")));
        let audit = std::fs::read_to_string(d.join(nexdra_kernel::acs::AUDIT_FILE)).unwrap();
        assert!(audit.contains("working inside the sandbox"), "the reason is in the audit trail");
        assert!(nexdra_kernel::acs::verify_audit(&d).is_ok(), "the audit chain stays intact");
        // a hand-made policy is reported as custom, never as a style it only resembles
        acs_command("policy", &d, &AcsInput { agent: Some("agent".into()), reason: Some("by hand, for this test".into()), max_duration: Some("1234".into()), ..AcsInput::default() }).unwrap();
        assert_eq!(command(&d, "agent", None, None).unwrap().get("current").and_then(|c| c.as_str()), Some("custom"));
    }
}
