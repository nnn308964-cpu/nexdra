//! Secret access. The model sees aliases and public metadata only. A [`Secret`] can be read only by code that holds it
//! (the broker passing it to a trusted adapter); its Debug/Display never print the value.
//!
//! STATUS: [`MemoryVault`] is volatile. [`FileVault`] persists secrets ENCRYPTED through the project's existing sealing
//! module (`kernel::ossl::Sealer`: AES-256-CBC + PBKDF2 and an Ed25519 signature via the system OpenSSL 3 tool; the project
//! forbids in-tree cryptography). If OpenSSL is missing or the sealed file does not verify, opening FAILS: there is no
//! plaintext fallback. Limit: the key directory sits beside the data, so this protects a copied/backed-up file and detects
//! tampering, not a process running as the same user (see docs/FEATURES.md).

use std::collections::BTreeMap;
use std::sync::Mutex;

#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    pub fn new(v: &str) -> Secret {
        Secret(v.to_string())
    }
    /// For trusted adapter code only.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}
impl std::fmt::Display for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

pub trait SecretStore: Send + Sync {
    fn get(&self, alias: &str) -> Option<Secret>;
    fn has(&self, alias: &str) -> bool;
    fn aliases(&self) -> Vec<String>;
    fn revoke(&self, alias: &str) -> bool;
}

#[derive(Default)]
pub struct MemoryVault {
    items: Mutex<BTreeMap<String, Secret>>,
}

impl MemoryVault {
    pub fn new() -> MemoryVault {
        MemoryVault::default()
    }
    pub fn put(&self, alias: &str, value: &str) -> Result<(), String> {
        if alias.is_empty() || alias.len() > 48 || !alias.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
            return Err("a secret alias is 1-48 letters, digits, `_` or `-`".into());
        }
        if value.is_empty() {
            return Err("an empty secret is refused".into());
        }
        self.items.lock().unwrap_or_else(|e| e.into_inner()).insert(alias.to_string(), Secret::new(value));
        Ok(())
    }
}

impl SecretStore for MemoryVault {
    fn get(&self, alias: &str) -> Option<Secret> {
        self.items.lock().unwrap_or_else(|e| e.into_inner()).get(alias).cloned()
    }
    fn has(&self, alias: &str) -> bool {
        self.items.lock().unwrap_or_else(|e| e.into_inner()).contains_key(alias)
    }
    fn aliases(&self) -> Vec<String> {
        self.items.lock().unwrap_or_else(|e| e.into_inner()).keys().cloned().collect()
    }
    fn revoke(&self, alias: &str) -> bool {
        self.items.lock().unwrap_or_else(|e| e.into_inner()).remove(alias).is_some()
    }
}

/// Removes every occurrence of a secret value from text (adapter output, errors) before it leaves the broker.
pub fn redact(text: &str, secrets: &[&Secret]) -> String {
    let mut out = text.to_string();
    for s in secrets {
        if s.0.len() >= 4 {
            out = out.replace(&s.0, "[redacted]");
        }
    }
    out
}

/// Persistent encrypted vault: `<state>/resources/vault.sealed` (+ keys in `<state>/resources/vault-keys`, mode 0700).
pub struct FileVault {
    path: std::path::PathBuf,
    sealer: nexdra_kernel::ossl::Sealer,
    items: Mutex<BTreeMap<String, Secret>>,
}

impl FileVault {
    pub fn open(state: &std::path::Path) -> Result<FileVault, String> {
        let dir = state.join("resources");
        std::fs::create_dir_all(&dir).map_err(|e| format!("vault: {}", e))?;
        let sealer = nexdra_kernel::ossl::Sealer::open(&dir.join("vault-keys"))?;
        let path = dir.join("vault.sealed");
        let mut items = BTreeMap::new();
        if path.exists() {
            let raw = std::fs::read(&path).map_err(|e| format!("vault: {}", e))?;
            let plain = sealer.unseal(&raw).map_err(|e| format!("the vault cannot be opened and was not modified: {}", e))?;
            let text = String::from_utf8(plain).map_err(|_| "vault content is not valid text".to_string())?;
            let v = nexdra_kernel::json::parse(&text).map_err(|e| format!("vault content is damaged: {}", e))?;
            for (k, val) in v.as_object().ok_or("vault content is damaged")? {
                items.insert(k.clone(), Secret::new(val.as_str().ok_or("vault content is damaged")?));
            }
        }
        Ok(FileVault { path, sealer, items: Mutex::new(items) })
    }

    fn persist(&self, items: &BTreeMap<String, Secret>) -> Result<(), String> {
        let mut o = nexdra_kernel::json::Value::obj();
        for (k, v) in items {
            o = o.with(k, nexdra_kernel::json::Value::str(v.expose()));
        }
        let sealed = self.sealer.seal(nexdra_kernel::json::to_string(&o).as_bytes())?;
        let tmp = self.path.with_extension("sealed.tmp");
        std::fs::write(&tmp, sealed).and_then(|_| std::fs::rename(&tmp, &self.path)).map_err(|e| format!("vault: {}", e))
    }

    pub fn put(&self, alias: &str, value: &str) -> Result<(), String> {
        if alias.is_empty() || alias.len() > 48 || !alias.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
            return Err("a secret alias is 1-48 letters, digits, `_` or `-`".into());
        }
        if value.is_empty() {
            return Err("an empty secret is refused".into());
        }
        let mut g = self.items.lock().unwrap_or_else(|e| e.into_inner());
        let mut next = g.clone();
        next.insert(alias.to_string(), Secret::new(value));
        self.persist(&next)?;
        *g = next;
        Ok(())
    }
}

impl SecretStore for FileVault {
    fn get(&self, alias: &str) -> Option<Secret> {
        self.items.lock().unwrap_or_else(|e| e.into_inner()).get(alias).cloned()
    }
    fn has(&self, alias: &str) -> bool {
        self.items.lock().unwrap_or_else(|e| e.into_inner()).contains_key(alias)
    }
    fn aliases(&self) -> Vec<String> {
        self.items.lock().unwrap_or_else(|e| e.into_inner()).keys().cloned().collect()
    }
    fn revoke(&self, alias: &str) -> bool {
        let mut g = self.items.lock().unwrap_or_else(|e| e.into_inner());
        let mut next = g.clone();
        if next.remove(alias).is_none() {
            return false;
        }
        if self.persist(&next).is_err() {
            return false;
        }
        *g = next;
        true
    }
}
