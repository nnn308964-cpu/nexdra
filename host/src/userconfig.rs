//! User-level configuration: which model APIs exist, which model is selected, and (only if the user
//! chooses to) the API keys.
//!
//! Files in the config directory (`--config`, `NEXDRA_CONFIG_DIR`, `$XDG_CONFIG_HOME/nexdra` or `~/.config/nexdra`):
//!   providers.json     list of providers in the intelligence module's format; NEVER contains a key
//!   selection.json     the selected provider and model
//!   credentials.json   keys the user chose to store here, plaintext, mode 0600 (directory 0700). Not encrypted, until the person runs
//!                      `nexdra config encrypt-credentials`: the keys then live in credentials.sealed (AES-256 + signature through OpenSSL,
//!                      key material in credentials-keys/) and the plaintext file and its backup are removed.
//! A key can instead be referenced by environment variable name (`key_env`); then nothing secret is stored.

use nexdra_kernel::json::{self, Value};
use std::path::{Path, PathBuf};

pub const KINDS: [(&str, &str, &str); 8] = [
    // (kind, intelligence module type, default base URL)
    ("gemini", "gemini", "https://generativelanguage.googleapis.com"),
    ("openrouter", "openrouter", "https://openrouter.ai/api/v1"),
    ("openai", "openai_compat", "https://api.openai.com/v1"),
    ("anthropic", "anthropic", "https://api.anthropic.com"),
    // OpenAI-compatible services with a fixed endpoint (checked against each service's documentation, not run
    // against the real services from here).
    ("groq", "openai_compat", "https://api.groq.com/openai/v1"),
    ("ollama-cloud", "openai_compat", "https://ollama.com/v1"),
    // Cloudflare Workers AI: the URL contains the account id, so there is no fixed default (`--account-id`).
    ("cloudflare", "cloudflare", ""),
    ("custom", "openai_compat", ""), // any OpenAI-compatible endpoint; the URL is required
];

#[derive(Debug, Clone, PartialEq)]
pub struct ProviderEntry {
    pub name: String,
    pub kind: String,
    pub base_url: String,
    /// Name of the environment variable that holds the key (for stored keys: NEXDRA_KEY_<NAME>).
    pub key_env: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Selection {
    pub provider: String,
    pub model: String,
    /// The user's statement that this model can call tools (the agent needs that).
    pub declare_tools: bool,
}

pub struct UserConfig {
    pub dir: PathBuf,
}

fn valid_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 32 && n.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') && !n.starts_with('-')
}

fn valid_model(m: &str) -> bool {
    !m.is_empty() && m.len() <= 200 && m.chars().all(|c| c.is_ascii_alphanumeric() || "._-/:@+".contains(c))
}

fn valid_env_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 64 && n.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_') && !n.starts_with(|c: char| c.is_ascii_digit())
}

const CLOUDFLARE_PREFIX: &str = "https://api.cloudflare.com/client/v4/accounts/";

/// The Workers AI OpenAI-compatible base URL for an account id (32 hexadecimal characters, shown in the Cloudflare
/// dashboard). Validated so a typo or a pasted URL fails here instead of as a confusing 404 later.
pub fn cloudflare_url(account_id: &str) -> Result<String, String> {
    if account_id.len() == 32 && account_id.chars().all(|c| c.is_ascii_hexdigit()) {
        Ok(format!("{}{}/ai/v1", CLOUDFLARE_PREFIX, account_id))
    } else {
        Err("the Cloudflare account id is 32 hexadecimal characters (Cloudflare dashboard > Workers AI)".into())
    }
}

pub fn stored_key_env(name: &str) -> String {
    format!("NEXDRA_KEY_{}", name.to_uppercase().replace('-', "_"))
}

fn is_loopback(url: &str) -> bool {
    let rest = url.strip_prefix("http://").unwrap_or("");
    let host = rest.split(['/', ':']).next().unwrap_or("");
    matches!(host, "127.0.0.1" | "localhost" | "[::1]")
}

pub fn check_url(url: &str) -> Result<(), String> {
    if url.starts_with("https://") && url.len() > 8 && !url.contains(char::is_whitespace) {
        return Ok(());
    }
    if is_loopback(url) {
        return Ok(());
    }
    Err("the base URL must be https (plain http only for localhost): API keys travel in a header".into())
}

impl UserConfig {
    pub fn locate(explicit: Option<&str>) -> Result<UserConfig, String> {
        let dir = if let Some(d) = explicit {
            PathBuf::from(d)
        } else if let Ok(d) = std::env::var("NEXDRA_CONFIG_DIR") {
            PathBuf::from(d)
        } else if let Ok(x) = std::env::var("XDG_CONFIG_HOME") {
            PathBuf::from(x).join("nexdra")
        } else if let Ok(h) = std::env::var("HOME") {
            PathBuf::from(h).join(".config").join("nexdra")
        } else {
            return Err("cannot locate a config directory: set NEXDRA_CONFIG_DIR or pass --config".into());
        };
        Ok(UserConfig { dir })
    }

    pub fn providers_path(&self) -> PathBuf {
        self.dir.join("providers.json")
    }

    pub fn registry_path(&self) -> PathBuf {
        self.dir.join("model_registry.json")
    }

    pub(crate) fn read_json(&self, file: &str) -> Result<Option<Value>, String> {
        match std::fs::read_to_string(self.dir.join(file)) {
            Ok(t) => json::parse(&t).map(Some).map_err(|e| format!("{}: {} (run `nexdra config repair`: it sets the damaged file aside and restores the last good copy)", file, e)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("{}: {}", file, e)),
        }
    }

    fn ensure_dir(&self) -> Result<(), String> {
        std::fs::create_dir_all(&self.dir).map_err(|e| format!("config dir: {}", e))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o700));
        }
        Ok(())
    }

    /// Atomic write (temp file + rename). `private` files are created with mode 0600 from the start.
    pub(crate) fn write(&self, file: &str, v: &Value, private: bool) -> Result<(), String> {
        self.ensure_dir()?;
        let tmp = self.dir.join(format!(".{}.tmp", file));
        let _ = std::fs::remove_file(&tmp);
        {
            use std::io::Write;
            let mut o = std::fs::OpenOptions::new();
            o.write(true).create_new(true);
            #[cfg(unix)]
            if private {
                use std::os::unix::fs::OpenOptionsExt;
                o.mode(0o600);
            }
            let mut f = o.open(&tmp).map_err(|e| format!("{}: {}", file, e))?;
            f.write_all(json::to_string(v).as_bytes()).map_err(|e| e.to_string())?;
            f.sync_all().map_err(|e| e.to_string())?;
        }
        // Keep the last good version, so one bad edit or an interrupted disk never leaves the person with nothing.
        // fs::copy keeps the owner-only mode of a credentials file.
        let live = self.dir.join(file);
        if std::fs::read_to_string(&live).ok().is_some_and(|t| json::parse(&t).is_ok()) {
            let _ = std::fs::copy(&live, self.dir.join(format!("{}.bak", file)));
        }
        std::fs::rename(&tmp, live).map_err(|e| format!("{}: {}", file, e))
    }

    /// Sets aside any damaged configuration file (renamed to `<file>.broken-<unix time>`, never deleted) and restores
    /// the last good copy (`<file>.bak`) when there is one. Returns one line per file it touched.
    pub fn repair(&self) -> Result<Vec<String>, String> {
        let mut report = Vec::new();
        let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        for file in ["providers.json", "selection.json", "credentials.json", "network.json", "limits.json"] {
            let live = self.dir.join(file);
            let Ok(text) = std::fs::read_to_string(&live) else { continue };
            if json::parse(&text).is_ok() {
                continue;
            }
            let aside = format!("{}.broken-{}", file, ts);
            std::fs::rename(&live, self.dir.join(&aside)).map_err(|e| format!("{}: {}", file, e))?;
            let bak = self.dir.join(format!("{}.bak", file));
            let restored = std::fs::read_to_string(&bak).ok().is_some_and(|t| json::parse(&t).is_ok()) && std::fs::copy(&bak, &live).is_ok();
            report.push(if restored {
                format!("{}: damaged; kept as {} and restored the last good copy", file, aside)
            } else {
                format!("{}: damaged; kept as {}; there was no good copy, so it starts empty (add the provider again)", file, aside)
            });
        }
        Ok(report)
    }

    pub fn providers(&self) -> Result<Vec<ProviderEntry>, String> {
        let Some(v) = self.read_json("providers.json")? else { return Ok(vec![]) };
        let mut out = Vec::new();
        for it in v.as_array().ok_or("providers.json must be a list")? {
            let name = it.get("name").and_then(|n| n.as_str()).ok_or("provider without name")?.to_string();
            let mtype = it.get("type").and_then(|n| n.as_str()).unwrap_or("");
            let base_url = it.get("base_url").and_then(|n| n.as_str()).unwrap_or("").to_string();
            // providers.json holds only what the module understands; the kind is derived (an OpenAI-compatible
            // entry whose URL is not OpenAI's own is a "custom" one).
            let kind = KINDS
                .iter()
                .find(|k| k.1 == mtype && !k.2.is_empty() && (k.2 == base_url || mtype != "openai_compat"))
                .or_else(|| KINDS.iter().find(|k| k.0 == "cloudflare" && (k.1 == mtype || mtype == "openai_compat") && base_url.starts_with(CLOUDFLARE_PREFIX)))
                .or_else(|| KINDS.iter().find(|k| k.0 == "custom" && k.1 == mtype))
                .map(|k| k.0.to_string())
                .unwrap_or_else(|| mtype.to_string());
            out.push(ProviderEntry { name, kind, base_url, key_env: it.get("api_key_env").and_then(|n| n.as_str()).map(|s| s.to_string()) });
        }
        Ok(out)
    }

    fn save_providers(&self, list: &[ProviderEntry]) -> Result<(), String> {
        let arr: Vec<Value> = list
            .iter()
            .map(|p| {
                let mtype = KINDS.iter().find(|k| k.0 == p.kind).map(|k| k.1).unwrap_or("openai_compat");
                let mut v = Value::obj().with("name", Value::str(&p.name)).with("type", Value::str(mtype)).with("base_url", Value::str(&p.base_url));
                if let Some(e) = &p.key_env {
                    v = v.with("api_key_env", Value::str(e));
                }
                v
            })
            .collect();
        self.write("providers.json", &Value::Arr(arr), false)
    }

    fn credentials(&self) -> Result<Vec<(String, String)>, String> {
        let v = if self.sealed_path().exists() {
            // Encrypted at rest: if it cannot be opened (no OpenSSL, changed or foreign file) there are NO keys, never a plaintext guess.
            let raw = std::fs::read(self.sealed_path()).map_err(|e| format!("credentials.sealed: {}", e))?;
            let plain = self.sealer()?.unseal(&raw).map_err(|e| format!("the stored keys cannot be opened and were not modified: {}", e))?;
            json::parse(&String::from_utf8(plain).map_err(|_| "the stored keys are not valid text".to_string())?).map_err(|e| format!("the stored keys are damaged: {}", e))?
        } else {
            let Some(v) = self.read_json("credentials.json")? else { return Ok(vec![]) };
            v
        };
        match v {
            Value::Obj(m) => Ok(m.iter().filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string()))).collect()),
            _ => Err("credentials.json must be an object".into()),
        }
    }

    fn sealed_path(&self) -> PathBuf {
        self.dir.join("credentials.sealed")
    }

    fn sealer(&self) -> Result<nexdra_kernel::ossl::Sealer, String> {
        nexdra_kernel::ossl::Sealer::open(&self.dir.join("credentials-keys"))
    }

    /// True once the keys are kept encrypted (`nexdra config encrypt-credentials`).
    pub fn credentials_encrypted(&self) -> bool {
        self.sealed_path().exists()
    }

    fn save_credentials(&self, creds: &[(String, String)]) -> Result<(), String> {
        let mut o = Value::obj();
        for (k, v) in creds {
            o = o.with(k, Value::str(v));
        }
        if self.credentials_encrypted() {
            return self.write_sealed(&o);
        }
        self.write("credentials.json", &o, true)
    }

    fn write_sealed(&self, o: &Value) -> Result<(), String> {
        self.ensure_dir()?;
        let sealed = self.sealer()?.seal(json::to_string(o).as_bytes())?;
        let tmp = self.dir.join(".credentials.sealed.tmp");
        let _ = std::fs::remove_file(&tmp);
        {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new();
            f.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                f.mode(0o600);
            }
            let mut f = f.open(&tmp).map_err(|e| format!("credentials.sealed: {}", e))?;
            f.write_all(&sealed).and_then(|_| f.sync_all()).map_err(|e| e.to_string())?;
        }
        std::fs::rename(&tmp, self.sealed_path()).map_err(|e| format!("credentials.sealed: {}", e))
    }

    /// Moves the stored keys from the plaintext file into the encrypted one. The encrypted copy is opened again and compared BEFORE
    /// anything is removed; only then the plaintext file and its backup are deleted. Returns what was done, one line.
    /// Limit: the key material sits in this configuration directory too, so this protects a copied or backed-up file, not another
    /// process of the same user (see SECURITY.md); deleting a file does not wipe it from the disk.
    pub fn encrypt_credentials(&self) -> Result<String, String> {
        if self.credentials_encrypted() {
            return Ok("the stored keys are already encrypted".into());
        }
        let plain = self.credentials()?;
        if plain.is_empty() && !self.dir.join("credentials.json").exists() {
            return Ok("there are no stored keys to encrypt (keys in environment variables are not stored by Nexdra)".into());
        }
        let mut o = Value::obj();
        for (k, v) in &plain {
            o = o.with(k, Value::str(v));
        }
        self.write_sealed(&o)?;
        let mut back = self.credentials().inspect_err(|_| {
            let _ = std::fs::remove_file(self.sealed_path());
        })?;
        let mut want = plain.clone();
        back.sort();
        want.sort();
        if back != want {
            let _ = std::fs::remove_file(self.sealed_path());
            return Err("the encrypted copy did not read back the same, so nothing was changed".into());
        }
        for f in ["credentials.json", "credentials.json.bak"] {
            let _ = std::fs::remove_file(self.dir.join(f));
        }
        Ok(format!("{} key(s) are now stored encrypted in credentials.sealed; the plaintext file and its backup were removed", plain.len()))
    }

    /// Adds or replaces a provider. `key`: Some = store it (plaintext, 0600, or encrypted once `encrypt_credentials` was run) and reference it as NEXDRA_KEY_<NAME>;
    /// `key_env`: reference an environment variable instead. Both None = no key (local servers).
    pub fn add_provider(&self, name: &str, kind: &str, base_url: Option<&str>, key_env: Option<&str>, key: Option<&str>) -> Result<ProviderEntry, String> {
        if !valid_name(name) {
            return Err("provider name: 1-32 characters, lowercase letters, digits and '-', not starting with '-'".into());
        }
        let (_, _, default_url) =
            KINDS.iter().find(|k| k.0 == kind).ok_or_else(|| format!("unknown provider kind '{}'; use one of: {}", kind, KINDS.iter().map(|k| k.0).collect::<Vec<_>>().join(", ")))?;
        let url = match base_url.filter(|u| !u.is_empty()) {
            Some(u) => u.trim_end_matches('/').to_string(),
            None if kind == "cloudflare" => return Err("a Cloudflare provider needs --account-id (or --base-url)".into()),
            None if default_url.is_empty() => return Err("a custom provider needs --base-url".into()),
            None => default_url.to_string(),
        };
        check_url(&url)?;
        if key.is_some() && key_env.is_some() {
            return Err("give either a key or a key environment variable, not both".into());
        }
        if let Some(k) = key {
            if k.trim().is_empty() || k.contains(['\n', '\r']) || k.len() > 4096 {
                return Err("the key is empty or malformed".into());
            }
            if !cfg!(unix) {
                return Err("storing keys needs Unix file permissions; use a key environment variable instead".into());
            }
        }
        if let Some(e) = key_env {
            if !valid_env_name(e) {
                return Err("key environment variable name: uppercase letters, digits and '_'".into());
            }
        }
        let entry_env = match (key, key_env) {
            (Some(_), _) => Some(stored_key_env(name)),
            (None, Some(e)) => Some(e.to_string()),
            _ => None,
        };
        let mut list = self.providers()?;
        let entry = ProviderEntry { name: name.to_string(), kind: kind.to_string(), base_url: url, key_env: entry_env };
        list.retain(|p| p.name != name);
        list.push(entry.clone());
        // Credentials first: a failure must never leave a provider that points at a key that was not stored.
        let mut creds = self.credentials()?;
        creds.retain(|(k, _)| k != &stored_key_env(name));
        if let Some(k) = key {
            creds.push((stored_key_env(name), k.trim().to_string()));
        }
        self.save_credentials(&creds)?;
        self.save_providers(&list)?;
        Ok(entry)
    }

    pub fn remove_provider(&self, name: &str) -> Result<bool, String> {
        let mut list = self.providers()?;
        let before = list.len();
        list.retain(|p| p.name != name);
        if list.len() == before {
            return Ok(false);
        }
        self.save_providers(&list)?;
        let mut creds = self.credentials()?;
        creds.retain(|(k, _)| k != &stored_key_env(name));
        self.save_credentials(&creds)?;
        if self.selection()?.is_some_and(|s| s.provider == name) {
            let _ = std::fs::remove_file(self.dir.join("selection.json"));
        }
        Ok(true)
    }

    pub fn has_stored_key(&self, name: &str) -> bool {
        self.credentials().map(|c| c.iter().any(|(k, _)| k == &stored_key_env(name))).unwrap_or(false)
    }

    pub fn selection(&self) -> Result<Option<Selection>, String> {
        let Some(v) = self.read_json("selection.json")? else { return Ok(None) };
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(|x| x.to_string());
        match (s("provider"), s("model")) {
            (Some(provider), Some(model)) => Ok(Some(Selection { provider, model, declare_tools: v.get("declare_tools").and_then(|b| b.as_bool()).unwrap_or(true) })),
            _ => Err("selection.json is incomplete".into()),
        }
    }

    pub fn select(&self, provider: &str, model: &str, declare_tools: bool) -> Result<Selection, String> {
        if !self.providers()?.iter().any(|p| p.name == provider) {
            return Err(format!("unknown provider '{}'; add it first", provider));
        }
        if !valid_model(model) {
            return Err("invalid model id".into());
        }
        let sel = Selection { provider: provider.to_string(), model: model.to_string(), declare_tools };
        self.write("selection.json", &Value::obj().with("provider", Value::str(provider)).with("model", Value::str(model)).with("declare_tools", Value::Bool(declare_tools)), false)?;
        Ok(sel)
    }

    /// Environment for the intelligence module: stored keys under their NEXDRA_KEY_* names, and keys the
    /// user referenced by variable name, copied from this process's environment (the module's own is cleared).
    pub fn module_env(&self) -> Result<Vec<(String, String)>, String> {
        let mut out = Vec::new();
        let creds = self.credentials()?;
        for p in self.providers()? {
            if let Some(e) = &p.key_env {
                if let Some((_, k)) = creds.iter().find(|(n, _)| n == e) {
                    out.push((e.clone(), k.clone()));
                } else if let Ok(v) = std::env::var(e) {
                    out.push((e.clone(), v));
                }
            }
        }
        Ok(out)
    }

    /// "stored", "env:NAME" (variable set), "env:NAME (not set)", or "none".
    pub fn key_status(&self, p: &ProviderEntry) -> String {
        match &p.key_env {
            None => "none".into(),
            Some(e) if self.has_stored_key(&p.name) && *e == stored_key_env(&p.name) => "stored".into(),
            Some(e) if std::env::var(e).is_ok() => format!("env:{}", e),
            Some(e) => format!("env:{} (not set)", e),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

/// Network behaviour the person can tune without recompiling (`network.json`). The defaults are guesses, not
/// measurements: they are here to be changed. (key, default, min, max)
pub const NET_NUMBERS: [(&str, i64, i64, i64); 6] =
    [("idle_timeout_s", 60, 5, 600), ("total_factor", 10, 1, 60), ("max_stream_s", 900, 30, 3600), ("retries_same", 1, 0, 5), ("continue_min_chars", 400, 50, 100000), ("status_after_s", 3, 1, 60)];
pub const NET_FLAGS: [(&str, bool); 2] = [("stream_fallback", true), ("partial_continue", true)];

#[derive(Debug, Clone, PartialEq)]
pub struct Network {
    pub numbers: Vec<(String, i64)>,
    pub flags: Vec<(String, bool)>,
    /// Set when the file was damaged or held a bad value; the defaults were used for what could not be read.
    pub warning: Option<String>,
}

impl Network {
    pub fn number(&self, key: &str) -> i64 {
        self.numbers.iter().find(|n| n.0 == key).map(|n| n.1).unwrap_or(0)
    }
    pub fn flag(&self, key: &str) -> bool {
        self.flags.iter().find(|n| n.0 == key).map(|n| n.1).unwrap_or(false)
    }
    /// What the Python module receives as `network` (its own keys only; idle_timeout_s travels as the call timeout).
    pub fn module_params(&self) -> Value {
        Value::obj()
            .with("total_factor", Value::Num(self.number("total_factor") as f64))
            .with("max_stream_s", Value::Num(self.number("max_stream_s") as f64))
            .with("retries_same", Value::Num(self.number("retries_same") as f64))
            .with("continue_min_chars", Value::Num(if self.flag("partial_continue") { self.number("continue_min_chars") } else { 0 } as f64))
            .with("stream_fallback", Value::Bool(self.flag("stream_fallback")))
    }
    pub fn to_value(&self) -> Value {
        let mut v = Value::obj();
        for (k, n) in &self.numbers {
            v = v.with(k, Value::Num(*n as f64));
        }
        for (k, b) in &self.flags {
            v = v.with(k, Value::Bool(*b));
        }
        v
    }
}

impl UserConfig {
    fn network_defaults() -> Network {
        Network { numbers: NET_NUMBERS.iter().map(|n| (n.0.to_string(), n.1)).collect(), flags: NET_FLAGS.iter().map(|f| (f.0.to_string(), f.1)).collect(), warning: None }
    }

    /// The effective settings. A missing file means defaults; a damaged file or a bad value never stops a run:
    /// the default is used and `warning` says so.
    pub fn network(&self) -> Network {
        let mut net = Self::network_defaults();
        let v = match self.read_json("network.json") {
            Ok(Some(v)) => v,
            Ok(None) => return net,
            Err(e) => {
                net.warning = Some(format!("{}; using the default network settings", e));
                return net;
            }
        };
        let mut problems = Vec::new();
        let Some(obj) = v.as_object() else {
            net.warning = Some("network.json must be an object; using the default network settings".into());
            return net;
        };
        for (k, val) in obj {
            if let Some(&(_, _, lo, hi)) = NET_NUMBERS.iter().find(|n| n.0 == k.as_str()) {
                match val.as_i64() {
                    Some(n) if (lo..=hi).contains(&n) => net.numbers.iter_mut().find(|e| e.0 == *k).unwrap().1 = n,
                    _ => problems.push(format!("{} must be a whole number from {} to {}", k, lo, hi)),
                }
            } else if NET_FLAGS.iter().any(|f| f.0 == k.as_str()) {
                match val.as_bool() {
                    Some(b) => net.flags.iter_mut().find(|e| e.0 == *k).unwrap().1 = b,
                    None => problems.push(format!("{} must be true or false", k)),
                }
            } else {
                problems.push(format!("unknown setting '{}'", k));
            }
        }
        if !problems.is_empty() {
            net.warning = Some(format!("network.json: {}; defaults used for those", problems.join("; ")));
        }
        net
    }

    /// Changes one setting after validating it; the rest of the file is kept as it is.
    pub fn network_set(&self, key: &str, value: &str) -> Result<Network, String> {
        let mut cur = match self.read_json("network.json")? {
            Some(v) if v.as_object().is_some() => v,
            _ => Value::obj(),
        };
        if let Some(&(_, _, lo, hi)) = NET_NUMBERS.iter().find(|n| n.0 == key) {
            let n: i64 = value.trim().parse().map_err(|_| format!("{} must be a whole number from {} to {}", key, lo, hi))?;
            if !(lo..=hi).contains(&n) {
                return Err(format!("{} must be from {} to {} (got {})", key, lo, hi, n));
            }
            cur = cur.with(key, Value::Num(n as f64));
        } else if NET_FLAGS.iter().any(|f| f.0 == key) {
            let b = match value.trim().to_lowercase().as_str() {
                "true" | "on" | "yes" | "1" => true,
                "false" | "off" | "no" | "0" => false,
                _ => return Err(format!("{} must be true or false", key)),
            };
            cur = cur.with(key, Value::Bool(b));
        } else {
            let all: Vec<&str> = NET_NUMBERS.iter().map(|n| n.0).chain(NET_FLAGS.iter().map(|f| f.0)).collect();
            return Err(format!("unknown network setting '{}'; use one of: {}", key, all.join(", ")));
        }
        self.write("network.json", &cur, false)?;
        Ok(self.network())
    }

    /// Back to the defaults. The previous file is kept as network.json.bak by the normal write path.
    pub fn network_reset(&self) -> Result<Network, String> {
        self.write("network.json", &Value::obj(), false)?;
        Ok(self.network())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(tag: &str) -> UserConfig {
        let d = std::env::temp_dir().join(format!("nexdra-uc-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        UserConfig { dir: d }
    }

    #[test]
    fn stored_keys_live_only_in_the_private_credentials_file() {
        let c = cfg("store");
        c.add_provider("gem", "gemini", None, None, Some("SECRET-1")).unwrap();
        assert!(!std::fs::read_to_string(c.providers_path()).unwrap().contains("SECRET-1"));
        assert!(c.has_stored_key("gem"));
        assert_eq!(c.module_env().unwrap(), vec![("NEXDRA_KEY_GEM".to_string(), "SECRET-1".to_string())]);
        assert_eq!(c.key_status(&c.providers().unwrap()[0]), "stored");
        let p = c.providers().unwrap();
        assert_eq!((p[0].kind.as_str(), p[0].base_url.as_str()), ("gemini", "https://generativelanguage.googleapis.com"));
        std::fs::remove_dir_all(&c.dir).unwrap();
    }

    #[test]
    fn groq_ollama_cloud_and_cloudflare_are_openai_compatible_kinds_with_their_own_names() {
        let c = cfg("kinds2");
        let g = c.add_provider("groq", "groq", None, Some("GROQ_API_KEY"), None).unwrap();
        assert_eq!(g.base_url, "https://api.groq.com/openai/v1");
        let o = c.add_provider("ollama-cloud", "ollama-cloud", None, Some("OLLAMA_API_KEY"), None).unwrap();
        assert_eq!(o.base_url, "https://ollama.com/v1");
        assert!(c.add_provider("cf", "cloudflare", None, Some("CLOUDFLARE_API_TOKEN"), None).is_err(), "needs the account id");
        assert!(cloudflare_url("not-an-id").is_err() && cloudflare_url("https://x").is_err());
        let id = "0123456789abcdef0123456789ABCDEF";
        let url = cloudflare_url(id).unwrap();
        assert_eq!(url, format!("https://api.cloudflare.com/client/v4/accounts/{}/ai/v1", id));
        c.add_provider("cf", "cloudflare", Some(&url), Some("CLOUDFLARE_API_TOKEN"), None).unwrap();
        // providers.json stores only the module type; the kind is derived back from the URL
        let kinds: Vec<String> = c.providers().unwrap().into_iter().map(|p| p.kind).collect();
        assert_eq!(kinds, vec!["groq", "ollama-cloud", "cloudflare"]);
        let _ = std::fs::remove_dir_all(&c.dir);
    }

    #[test]
    fn network_settings_default_validate_and_survive_damage() {
        let c = cfg("network");
        let n = c.network();
        assert_eq!((n.number("idle_timeout_s"), n.number("total_factor"), n.number("max_stream_s")), (60, 10, 900));
        assert!(n.warning.is_none() && n.flag("partial_continue"));
        assert!(c.network_set("idle_timeout_s", "4").is_err() && c.network_set("idle_timeout_s", "601").is_err());
        assert!(c.network_set("idle_timeout_s", "x").is_err() && c.network_set("nope", "1").is_err());
        assert!(c.network_set("partial_continue", "maybe").is_err());
        let n = c.network_set("idle_timeout_s", "20").unwrap();
        assert_eq!(n.number("idle_timeout_s"), 20);
        c.network_set("partial_continue", "off").unwrap();
        assert_eq!(c.network().module_params().get("continue_min_chars").and_then(|v| v.as_i64()), Some(0), "off turns continuation off");
        assert_eq!(c.network().number("idle_timeout_s"), 20, "other values are kept");
        // a bad hand edit: defaults for that key, a warning, the rest still read
        std::fs::write(c.dir.join("network.json"), "{\"idle_timeout_s\": 99999, \"total_factor\": 5, \"mystery\": 1}").unwrap();
        let n = c.network();
        assert_eq!((n.number("idle_timeout_s"), n.number("total_factor")), (60, 5));
        assert!(n.warning.unwrap().contains("idle_timeout_s"));
        // a damaged file never stops a run
        std::fs::write(c.dir.join("network.json"), "{not json").unwrap();
        let n = c.network();
        assert_eq!(n.number("idle_timeout_s"), 60);
        assert!(n.warning.unwrap().contains("config repair"));
        assert_eq!(c.network_reset().unwrap().number("total_factor"), 10);
        let _ = std::fs::remove_dir_all(&c.dir);
    }

    #[test]
    fn a_damaged_config_file_is_set_aside_and_the_last_good_copy_restored() {
        let c = cfg("repair");
        c.add_provider("a", "groq", None, Some("GROQ_API_KEY"), None).unwrap();
        c.add_provider("b", "ollama-cloud", None, Some("OLLAMA_API_KEY"), None).unwrap(); // the first write is now the .bak of the second
        std::fs::write(c.dir.join("providers.json"), "{ broken").unwrap();
        let err = c.providers().unwrap_err();
        assert!(err.contains("nexdra config repair"), "{}", err);
        let report = c.repair().unwrap();
        assert_eq!(report.len(), 1);
        assert!(report[0].contains("restored the last good copy"), "{:?}", report);
        assert_eq!(c.providers().unwrap().len(), 1, "the version before the last change is back");
        let kept: Vec<_> = std::fs::read_dir(&c.dir).unwrap().filter_map(|e| e.ok()).filter(|e| e.file_name().to_string_lossy().contains(".broken-")).collect();
        assert_eq!(kept.len(), 1, "the damaged file is kept, not deleted");
        assert_eq!(std::fs::read_to_string(kept[0].path()).unwrap(), "{ broken");
        assert!(c.repair().unwrap().is_empty(), "nothing left to repair");
        // no good copy: it starts empty, and the person is told
        std::fs::remove_file(c.dir.join("selection.json.bak")).ok();
        std::fs::write(c.dir.join("selection.json"), "x").unwrap();
        assert!(c.repair().unwrap()[0].contains("no good copy"));
        let _ = std::fs::remove_dir_all(&c.dir);
    }

    #[cfg(unix)]
    #[test]
    fn the_backup_of_the_credentials_file_is_as_private_as_the_original() {
        use std::os::unix::fs::PermissionsExt;
        let c = cfg("bakperm");
        c.add_provider("a", "groq", None, None, Some("gsk-1")).unwrap();
        c.add_provider("b", "groq", None, None, Some("gsk-2")).unwrap();
        let m = std::fs::metadata(c.dir.join("credentials.json.bak")).unwrap().permissions().mode() & 0o777;
        assert_eq!(m, 0o600);
        let _ = std::fs::remove_dir_all(&c.dir);
    }

    // Unix only (storing keys needs file permissions and the sealing module needs an OS random source); skipped without OpenSSL 3.
    #[cfg(unix)]
    #[test]
    fn encrypting_the_credentials_moves_them_keeps_every_key_readable_and_refuses_a_tampered_file() {
        if nexdra_kernel::ossl::check(&nexdra_kernel::ossl::binary()).is_err() {
            eprintln!("skipped: OpenSSL 3 is not available");
            return;
        }
        let c = cfg("encrypt");
        c.add_provider("a", "groq", None, None, Some("gsk-secret-AAAA")).unwrap();
        c.add_provider("b", "groq", None, None, Some("gsk-secret-BBBB")).unwrap();
        assert!(c.dir.join("credentials.json").exists() && !c.credentials_encrypted());
        let msg = c.encrypt_credentials().unwrap();
        assert!(msg.contains("2 key(s)"), "{}", msg);
        assert!(c.credentials_encrypted());
        assert!(!c.dir.join("credentials.json").exists() && !c.dir.join("credentials.json.bak").exists(), "no plaintext copy stays behind");
        let raw = std::fs::read(c.dir.join("credentials.sealed")).unwrap();
        assert!(!String::from_utf8_lossy(&raw).contains("gsk-secret"), "the file holds no readable key");
        assert!(c.has_stored_key("a") && c.has_stored_key("b"));
        let env = c.module_env().unwrap();
        assert!(env.iter().any(|(_, v)| v == "gsk-secret-AAAA") && env.iter().any(|(_, v)| v == "gsk-secret-BBBB"));
        // later keys go into the encrypted file, never back into a plaintext one
        c.add_provider("c", "groq", None, None, Some("gsk-secret-CCCC")).unwrap();
        assert!(!c.dir.join("credentials.json").exists() && c.has_stored_key("c"));
        assert!(c.encrypt_credentials().unwrap().contains("already"));
        assert!(c.remove_provider("a").unwrap());
        assert!(!c.has_stored_key("a") && c.has_stored_key("b"), "removing a provider keeps working with the encrypted file");
        // a changed file is refused: no keys, never a guess
        let mut bad = std::fs::read(c.dir.join("credentials.sealed")).unwrap();
        let last = bad.len() - 1;
        bad[last] ^= 0xff;
        std::fs::write(c.dir.join("credentials.sealed"), bad).unwrap();
        assert!(c.module_env().unwrap_err().contains("cannot be opened"), "a tampered file must not be read");
        let _ = std::fs::remove_dir_all(&c.dir);
    }

    #[test]
    fn invalid_input_is_refused_and_nothing_is_written() {
        let c = cfg("bad");
        assert!(c.add_provider("x", "custom", None, None, None).is_err(), "custom needs a URL");
        assert!(c.add_provider("x", "gemini", Some("http://evil.example"), None, None).is_err());
        assert!(c.add_provider("x", "gemini", None, Some("lower"), None).is_err());
        assert!(c.add_provider("x", "gemini", None, Some("A"), Some("k")).is_err(), "key and env together");
        assert!(c.add_provider("x", "gemini", None, None, Some("a\nb")).is_err());
        assert!(c.select("x", "m", true).is_err());
        assert!(c.providers().unwrap().is_empty());
        assert!(c.add_provider("loc", "custom", Some("http://127.0.0.1:11434/v1"), None, None).is_ok());
        assert_eq!(c.providers().unwrap()[0].kind, "custom");
        let _ = std::fs::remove_dir_all(&c.dir);
    }

    #[test]
    fn selection_round_trips_and_is_dropped_with_its_provider() {
        let c = cfg("sel");
        c.add_provider("or", "openrouter", None, Some("MY_KEY"), None).unwrap();
        c.select("or", "vendor/model:free", false).unwrap();
        let s = c.selection().unwrap().unwrap();
        assert_eq!((s.provider.as_str(), s.model.as_str(), s.declare_tools), ("or", "vendor/model:free", false));
        assert!(c.select("or", "bad model!", true).is_err());
        assert!(c.remove_provider("or").unwrap());
        assert!(c.selection().unwrap().is_none());
        assert!(!c.remove_provider("or").unwrap());
        let _ = std::fs::remove_dir_all(&c.dir);
    }
}
