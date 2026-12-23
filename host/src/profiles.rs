//! Starting permission profiles: Read Only, Assistant, Developer, Autonomous (and Custom = no profile, explicit flags).
//!
//! A profile is nothing new in the engine: it is a named choice of the three existing run settings (`--mode`, `--allow`, `--ask`).
//! `--profile NAME` fills in whichever of those the person did not pass; an explicit flag always wins. So a profile can never grant
//! more than the same flags could, and the rules, Emergency Lockdown and the person's approvals apply exactly as before.

use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{Category, ALL_CATEGORIES};

pub struct Profile {
    pub name: &'static str,
    pub summary: &'static str,
    pub mode: &'static str,
    pub allow: &'static str,
    pub ask: &'static str,
}

pub const PROFILES: [Profile; 4] = [
    Profile { name: "read-only", summary: "The AI can look but not change anything, and cannot ask to.", mode: "read", allow: "READ", ask: "none" },
    Profile { name: "assistant", summary: "The AI can read; each change or command is a question to you.", mode: "ask", allow: "READ", ask: "WRITE,EXECUTE" },
    Profile {
        name: "developer",
        summary: "The AI can read, edit files and run commands in the workspace; deleting, installing, network use and outside side effects ask you each time.",
        mode: "dynamic",
        allow: "READ,WRITE,EXECUTE",
        ask: "DELETE,INSTALL,NETWORK,EXTERNAL_SIDE_EFFECT",
    },
    Profile {
        name: "autonomous",
        summary: "The AI works on its own inside the workspace (audited grants); the risky categories still ask you.",
        mode: "dynamic",
        allow: "READ",
        ask: "WRITE,EXECUTE,DELETE,INSTALL,NETWORK,EXTERNAL_SIDE_EFFECT",
    },
];

pub fn find(name: &str) -> Result<&'static Profile, String> {
    PROFILES
        .iter()
        .find(|p| p.name == name.to_ascii_lowercase())
        .ok_or_else(|| format!("unknown profile '{}': use {} (or none, for your own --allow/--ask/--mode)", name, PROFILES.iter().map(|p| p.name).collect::<Vec<_>>().join(", ")))
}

fn cats(list: &str) -> Vec<Category> {
    list.split(',').filter_map(|c| Category::parse(&c.trim().to_uppercase())).collect()
}

/// The effective-permission preview of a profile: for every category, what the AI could do before it starts.
pub fn preview(p: &Profile) -> Value {
    let (allow, ask) = (cats(p.allow), cats(p.ask));
    let rows = ALL_CATEGORIES.iter().map(|c| {
        let (e, why) = if matches!(c, Category::Administration | Category::AccessSecret) {
            ("never", "can never be given to the AI")
        } else if allow.contains(c) {
            ("allowed", "inside the workspace folders")
        } else if ask.contains(c) {
            ("asks you", "each time (or as an audited grant in dynamic mode)")
        } else {
            ("refused", "not granted and cannot be asked for")
        };
        Value::obj().with("category", Value::str(c.name())).with("effect", Value::str(e)).with("meaning", Value::str(why))
    });
    Value::obj()
        .with("profile", Value::str(p.name))
        .with("summary", Value::str(p.summary))
        .with("mode", Value::str(p.mode))
        .with("flags", Value::str(&format!("--mode {} --allow {} --ask {}", p.mode, p.allow, p.ask)))
        .with("categories", Value::Arr(rows.collect()))
}

pub fn list() -> Value {
    Value::obj().with("profiles", Value::Arr(PROFILES.iter().map(preview).collect())).with("custom", Value::str("Custom: pass --mode, --allow and --ask yourself; they override any profile."))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn effect(v: &Value, cat: &str) -> String {
        v.get("categories")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r.get("category").and_then(|c| c.as_str()) == Some(cat))
            .and_then(|r| r.get("effect").and_then(|e| e.as_str()))
            .unwrap()
            .to_string()
    }

    #[test]
    fn every_profile_uses_only_existing_settings_and_never_grants_what_cannot_be_granted() {
        for p in &PROFILES {
            assert!(["read", "ask", "dynamic"].contains(&p.mode), "{}", p.name);
            let v = preview(p);
            assert_eq!(effect(&v, "ADMINISTRATION"), "never");
            assert_eq!(effect(&v, "ACCESS_SECRET"), "never");
            assert!(!cats(p.allow).contains(&Category::Administration) && !cats(p.ask).contains(&Category::AccessSecret));
        }
    }

    #[test]
    fn the_profiles_get_wider_in_the_order_they_are_named() {
        let (ro, asst, dev) = (preview(find("read-only").unwrap()), preview(find("assistant").unwrap()), preview(find("developer").unwrap()));
        assert_eq!((effect(&ro, "WRITE").as_str(), effect(&ro, "EXECUTE").as_str()), ("refused", "refused"));
        assert_eq!(effect(&asst, "WRITE"), "asks you");
        assert_eq!((effect(&dev, "WRITE").as_str(), effect(&dev, "DELETE").as_str(), effect(&dev, "NETWORK").as_str()), ("allowed", "asks you", "asks you"));
        assert_eq!(effect(&preview(find("autonomous").unwrap()), "DELETE"), "asks you");
        assert!(find("root").is_err() && find("DEVELOPER").is_ok());
    }
}
