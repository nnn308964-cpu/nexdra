//! Local feature registries: a directory with an `index.json` listing packages (each a feature directory next to it) and
//! the SHA-256 digest of each package's contents. Nothing is fetched over a network: a registry is a path on this machine
//! (a checkout, a mounted share, an unpacked archive), so what is installed is exactly what the person can inspect first.
//!
//! Safety, in order: the index entry must be a plain relative path inside the registry; the package must pass the same
//! validation as a direct install (no links, size limits, manifest rules, Nexdra version range); its manifest id and
//! version must equal the index entry; its content digest must equal the index digest; dependencies are resolved from
//! installed features first, then from registries (highest matching version, with backtracking); every package of the plan
//! is checked BEFORE anything is installed; installation is all-or-nothing (packages this call installed are removed again
//! if a later step fails); and installed features stay disabled unless the person asks for `enable`.
//! Authentication: a registry added with a public key (`--key`) must carry `index.sig`, an Ed25519 signature (system
//! OpenSSL 3; see `nexdra_kernel::ossl`) over the exact bytes of `index.json`; a missing or invalid signature, or a missing
//! OpenSSL, refuses the registry (fail closed). The signed index pins every package's SHA-256, so the chain is
//! key -> index -> package digests -> files. A registry added without a key is UNSIGNED: its digests catch accidental or
//! later modification of a package but not a malicious publisher, and the host requires `--allow-unsigned` to add one.
//! Key rotation or revocation: remove the registry and add it again with the new key (the old key is deleted).

use crate::manifest::{self, FeatureManifest};
use crate::store::FeatureStore;
use crate::version::{Req, Version};
use nexdra_kernel::checksum::sha256_hex;
use nexdra_kernel::json::{self, Value};
use nexdra_kernel::ossl;
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub struct IndexEntry {
    pub id: String,
    pub version: Version,
    pub path: String,
    pub sha256: String,
}

#[derive(Debug, Clone)]
pub struct Registry {
    pub name: String,
    pub root: PathBuf,
    pub entries: Vec<IndexEntry>,
    /// The index signature was checked against a trusted public key.
    pub signed: bool,
}

/// SHA-256 over the sorted `relative-path NUL file-sha256 LF` lines of every file in the package.
pub fn package_digest(dir: &Path) -> Result<String, String> {
    let mut lines = String::new();
    for (rel, _) in manifest::walk(dir)? {
        let bytes = std::fs::read(dir.join(&rel)).map_err(|e| format!("{}: {}", rel, e))?;
        lines.push_str(&format!("{}\0{}\n", rel, sha256_hex(&bytes)));
    }
    Ok(sha256_hex(lines.as_bytes()))
}

fn plain_relative(p: &str) -> bool {
    !p.is_empty() && !Path::new(p).is_absolute() && Path::new(p).components().all(|c| matches!(c, Component::Normal(_)))
}

impl Registry {
    /// Loads an UNSIGNED registry (digests only). See `load_trusted`.
    pub fn load(name: &str, root: &Path) -> Result<Registry, String> {
        Self::load_trusted(name, root, None)
    }

    /// With a public key the index must carry a valid `index.sig` (fail closed); the verified bytes are the bytes parsed.
    pub fn load_trusted(name: &str, root: &Path, key: Option<&Path>) -> Result<Registry, String> {
        let raw = std::fs::read(root.join("index.json")).map_err(|e| format!("registry '{}': cannot read index.json: {}", name, e))?;
        let signed = if let Some(k) = key {
            let sig = std::fs::read(root.join("index.sig")).map_err(|_| format!("registry '{}': index.sig is missing but this registry is trusted by key; refusing it", name))?;
            // Unique per call: several loads in one process (threads) must not share, or remove, one another's directory.
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let tmp = std::env::temp_dir().join(format!("nexdra-verify-{}-{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
            let ok = ossl::ed25519_verify(&ossl::binary(), k, &raw, &sig, &tmp).map_err(|e| format!("registry '{}': cannot verify the signature: {}", name, e));
            let _ = std::fs::remove_dir(&tmp);
            if !ok? {
                return Err(format!("registry '{}': the index signature is invalid (the index was changed or was signed by another key); refusing it", name));
            }
            true
        } else {
            false
        };
        let text = String::from_utf8(raw).map_err(|_| format!("registry '{}': index.json is not UTF-8", name))?;
        if text.len() > 1_000_000 {
            return Err(format!("registry '{}': index.json is too large", name));
        }
        let v = json::parse(&text).map_err(|e| format!("registry '{}': index.json is not valid JSON: {:?}", name, e))?;
        if v.get("registry").and_then(|x| x.as_i64()) != Some(1) {
            return Err(format!("registry '{}': index.json must have \"registry\": 1", name));
        }
        let arr = v.get("features").and_then(|f| f.as_array()).ok_or_else(|| format!("registry '{}': 'features' must be a list", name))?;
        let mut entries = Vec::new();
        for (i, e) in arr.iter().enumerate() {
            let s = |k: &str| e.get(k).and_then(|x| x.as_str()).ok_or_else(|| format!("registry '{}': entry {} needs '{}'", name, i, k));
            let (id, ver, path, sha) = (s("id")?, s("version")?, s("path")?, s("sha256")?);
            if !manifest::id_ok(id) {
                return Err(format!("registry '{}': entry {} has an invalid id", name, i));
            }
            if !plain_relative(path) {
                return Err(format!("registry '{}': entry '{}' has a path outside the registry", name, id));
            }
            if sha.len() != 64 || !sha.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err(format!("registry '{}': entry '{}' has an invalid sha256", name, id));
            }
            let version = Version::parse(ver).map_err(|e| format!("registry '{}': entry '{}': {}", name, id, e))?;
            entries.push(IndexEntry { id: id.into(), version, path: path.into(), sha256: sha.to_lowercase() });
        }
        Ok(Registry { name: name.into(), root: root.to_path_buf(), entries, signed })
    }

    /// Writes `index.json` for every feature directory directly below `dir` (the publishing helper).
    pub fn build_index(dir: &Path) -> Result<Value, String> {
        let mut rows = Vec::new();
        let mut rd: Vec<_> = std::fs::read_dir(dir).map_err(|e| e.to_string())?.flatten().map(|e| e.path()).filter(|p| p.join("feature.json").is_file()).collect();
        rd.sort();
        for p in rd {
            let m = manifest::validate(&p).map_err(|e| format!("{}: {}", p.display(), e.join("; ")))?;
            let rel = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            rows.push(Value::obj().with("id", Value::str(&m.id)).with("version", Value::str(&m.version.to_string())).with("path", Value::str(&rel)).with("sha256", Value::str(&package_digest(&p)?)));
        }
        Ok(Value::obj().with("registry", Value::Num(1.0)).with("features", Value::Arr(rows)))
    }

    fn package(&self, e: &IndexEntry) -> PathBuf {
        self.root.join(&e.path)
    }
}

/// Registries configured for this installation (`<features root>/registries.json`), managed by the person.
pub fn load_config(root: &Path) -> Result<BTreeMap<String, PathBuf>, String> {
    let p = root.join("registries.json");
    let Ok(t) = std::fs::read_to_string(&p) else { return Ok(BTreeMap::new()) };
    let v = json::parse(&t).map_err(|e| format!("registries.json is not valid JSON: {:?}", e))?;
    let obj = v.get("registries").and_then(|r| r.as_object()).ok_or("registries.json needs a 'registries' object")?;
    Ok(obj.iter().filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), PathBuf::from(s)))).collect())
}

pub fn save_config(root: &Path, regs: &BTreeMap<String, PathBuf>) -> Result<(), String> {
    std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let mut o = Value::obj();
    for (k, v) in regs {
        o = o.with(k, Value::str(&v.to_string_lossy()));
    }
    let text = json::to_string(&Value::obj().with("registries", o));
    let tmp = root.join("registries.json.tmp");
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, root.join("registries.json")).map_err(|e| e.to_string())
}

pub fn key_path(root: &Path, name: &str) -> PathBuf {
    root.join("keys").join(format!("{}.pub.pem", name))
}

/// Short fingerprint of a registry's trusted public key (SHA-256 of the PEM text), to compare with the publisher out of band.
pub fn key_fingerprint(root: &Path, name: &str) -> Option<String> {
    std::fs::read(key_path(root, name)).ok().map(|b| sha256_hex(&b)[..16].to_string())
}

/// Adds an unsigned registry (digests only). The host requires an explicit `--allow-unsigned` before calling this.
pub fn add_registry(root: &Path, name: &str, path: &str) -> Result<(), String> {
    add_registry_with(root, name, path, None)
}

/// Adds a registry trusted by `key` (a public key PEM file): the index signature is verified now and on every load.
pub fn add_registry_with(root: &Path, name: &str, path: &str, key: Option<&Path>) -> Result<(), String> {
    if !manifest::id_ok(name) {
        return Err("a registry name may only use a-z, 0-9, '-' and '_'".into());
    }
    if path.contains("://") {
        return Err("only local registries are supported: a registry is a directory on this machine (network registries are not implemented)".into());
    }
    let p = std::fs::canonicalize(path).map_err(|e| format!("{}: {}", path, e))?;
    let mut regs = load_config(root)?;
    if regs.contains_key(name) {
        return Err(format!("a registry named '{}' already exists", name));
    }
    if let Some(k) = key {
        let pem = std::fs::read(k).map_err(|e| format!("{}: {}", k.display(), e))?;
        if !String::from_utf8_lossy(&pem).contains("BEGIN PUBLIC KEY") {
            return Err("--key must be a public key in PEM form (BEGIN PUBLIC KEY); never give a private key".into());
        }
        ossl::private_dir(&root.join("keys"))?;
        std::fs::write(key_path(root, name), &pem).map_err(|e| e.to_string())?;
        if let Err(e) = Registry::load_trusted(name, &p, Some(&key_path(root, name))) {
            let _ = std::fs::remove_file(key_path(root, name));
            return Err(e);
        }
    } else {
        Registry::load(name, &p)?; // must be a readable, well-formed registry
    }
    regs.insert(name.into(), p);
    save_config(root, &regs)
}

/// Creates a signing key pair for publishing registries: `<prefix>.key.pem` (private, 0600, keep it secret and offline)
/// and `<prefix>.pub.pem` (give this to the people who add your registry).
pub fn keygen(prefix: &Path) -> Result<(PathBuf, PathBuf), String> {
    let (k, p) = (PathBuf::from(format!("{}.key.pem", prefix.display())), PathBuf::from(format!("{}.pub.pem", prefix.display())));
    ossl::ed25519_keygen(&ossl::binary(), &k, &p)?;
    Ok((k, p))
}

/// Builds `index.json` for the feature directories in `dir` and, with a private key, signs it (`index.sig`).
pub fn publish_index(dir: &Path, sign_key: Option<&Path>) -> Result<Value, String> {
    let v = Registry::build_index(dir)?;
    let text = json::to_string(&v);
    std::fs::write(dir.join("index.json"), &text).map_err(|e| e.to_string())?;
    match sign_key {
        Some(k) => {
            let tmp = std::env::temp_dir().join(format!("nexdra-sign-{}", std::process::id()));
            let sig = ossl::ed25519_sign(&ossl::binary(), k, text.as_bytes(), &tmp)?;
            let _ = std::fs::remove_dir(&tmp);
            std::fs::write(dir.join("index.sig"), sig).map_err(|e| e.to_string())?;
        }
        None => {
            let _ = std::fs::remove_file(dir.join("index.sig")); // a stale signature must not outlive its index
        }
    }
    Ok(v)
}

pub fn remove_registry(root: &Path, name: &str) -> Result<(), String> {
    let mut regs = load_config(root)?;
    regs.remove(name).ok_or_else(|| format!("no registry named '{}'", name))?;
    let _ = std::fs::remove_file(key_path(root, name));
    save_config(root, &regs)
}

pub fn load_all(root: &Path) -> Result<Vec<Registry>, String> {
    load_config(root)?
        .iter()
        .map(|(n, p)| {
            let k = key_path(root, n);
            Registry::load_trusted(n, p, k.exists().then_some(k.as_path()))
        })
        .collect()
}

pub fn search(regs: &[Registry], query: &str) -> Vec<(String, Version, String)> {
    let q = query.to_lowercase();
    let mut out = Vec::new();
    for r in regs {
        for e in &r.entries {
            let summary = manifest::validate(&r.package(e)).map(|m| m.summary).unwrap_or_default();
            if q.is_empty() || e.id.contains(&q) || summary.to_lowercase().contains(&q) {
                out.push((e.id.clone(), e.version, format!("{} — {}", r.name, summary)));
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
    out
}

#[derive(Debug, Clone)]
pub struct Step {
    pub id: String,
    pub version: Version,
    pub dir: PathBuf,
    pub registry: String,
    pub manifest: FeatureManifest,
}

/// A package checked against its index entry: manifest id/version and content digest.
fn verified(store: &FeatureStore, r: &Registry, e: &IndexEntry) -> Result<Step, String> {
    let dir = r.package(e);
    let canon = std::fs::canonicalize(&dir).map_err(|er| format!("{} {} ({}): {}", e.id, e.version, r.name, er))?;
    let base = std::fs::canonicalize(&r.root).map_err(|er| er.to_string())?;
    if !canon.starts_with(&base) {
        return Err(format!("{} {} ({}): the package is outside the registry", e.id, e.version, r.name));
    }
    let m = store.validate(&canon).map_err(|p| format!("{} {} ({}): {}", e.id, e.version, r.name, p.join("; ")))?;
    if m.id != e.id || m.version != e.version {
        return Err(format!("{} {} ({}): the package says it is {} {}", e.id, e.version, r.name, m.id, m.version));
    }
    let got = package_digest(&canon)?;
    if got != e.sha256 {
        return Err(format!("{} {} ({}): integrity check failed (the package does not match the registry index)", e.id, e.version, r.name));
    }
    Ok(Step { id: e.id.clone(), version: e.version, dir: canon, registry: r.name.clone(), manifest: m })
}

/// Resolution: installed features satisfy requirements as they are (never changed here); anything else is chosen from the
/// registries, highest version first, backtracking when a later requirement conflicts. Returns steps with dependencies
/// BEFORE the features that need them.
pub fn plan(store: &FeatureStore, regs: &[Registry], id: &str, req: &Req) -> Result<Vec<Step>, String> {
    let installed: BTreeMap<String, Version> = store.state()?.features.into_iter().filter_map(|(k, e)| Version::parse(&e.active).ok().map(|v| (k, v))).collect();
    struct Ctx<'a> {
        store: &'a FeatureStore,
        regs: &'a [Registry],
        installed: BTreeMap<String, Version>,
    }
    fn solve(c: &Ctx, want: Vec<(String, Req)>, chosen: &mut Vec<Step>, order: &mut Vec<String>, why: &mut String) -> bool {
        let Some(((id, req), rest)) = want.split_first().map(|(f, r)| (f.clone(), r.to_vec())) else { return true };
        if let Some(have) = c.installed.get(&id) {
            if req.matches(have) {
                return solve(c, rest, chosen, order, why);
            }
            *why = format!("'{}' {} is installed but {} is required; upgrade it yourself first (installed features are never changed by a dependency)", id, have, req.text());
            return false;
        }
        if let Some(step) = chosen.iter().find(|s| s.id == id) {
            if req.matches(&step.version) {
                return solve(c, rest, chosen, order, why);
            }
            *why = format!("conflicting requirements on '{}': {} chosen but {} also required", id, step.version, req.text());
            return false;
        }
        let mut cands: Vec<(&Registry, &IndexEntry)> = c.regs.iter().flat_map(|r| r.entries.iter().filter(|e| e.id == id && req.matches(&e.version)).map(move |e| (r, e))).collect();
        cands.sort_by_key(|c| std::cmp::Reverse(c.1.version));
        if cands.is_empty() {
            *why = format!("no registry has '{}' {}", id, req.text());
            return false;
        }
        for (r, e) in cands {
            let step = match verified(c.store, r, e) {
                Ok(s) => s,
                Err(e) => {
                    *why = e;
                    continue;
                }
            };
            let mut next: Vec<(String, Req)> = step.manifest.requires.iter().map(|d| (d.feature.clone(), d.req.clone())).collect();
            next.extend(rest.clone());
            chosen.push(step);
            let (olen, clen) = (order.len(), chosen.len());
            if solve(c, next, chosen, order, why) {
                if !order.contains(&id) {
                    order.push(id.clone());
                }
                return true;
            }
            chosen.truncate(clen - 1);
            order.truncate(olen);
        }
        false
    }
    let ctx = Ctx { store, regs, installed };
    let (mut chosen, mut order, mut why) = (Vec::new(), Vec::new(), String::new());
    if !solve(&ctx, vec![(id.to_string(), req.clone())], &mut chosen, &mut order, &mut why) {
        return Err(why);
    }
    // dependencies first: topological order over the chosen steps
    let mut out: Vec<Step> = Vec::new();
    fn place(chosen: &[Step], id: &str, out: &mut Vec<Step>, depth: usize) -> Result<(), String> {
        if out.iter().any(|s| s.id == id) {
            return Ok(());
        }
        if depth > 32 {
            return Err("circular dependency".into());
        }
        let Some(s) = chosen.iter().find(|s| s.id == id) else { return Ok(()) };
        for d in &s.manifest.requires {
            place(chosen, &d.feature, out, depth + 1)?;
        }
        out.push(s.clone());
        Ok(())
    }
    place(&chosen, id, &mut out, 0)?;
    Ok(out)
}

/// Installs `id` (and what it needs) from the registries. All-or-nothing: if any step fails, the packages installed by
/// this call are removed again. With `enable`, features are enabled dependencies-first (and removed again on failure).
pub fn install(store: &FeatureStore, regs: &[Registry], id: &str, req: &Req, enable: bool) -> Result<Vec<String>, String> {
    let steps = plan(store, regs, id, req)?;
    if steps.is_empty() {
        return Ok(vec![format!("'{}' is already installed and satisfies {}", id, req.text())]);
    }
    let mut notes = Vec::new();
    let mut done: Vec<String> = Vec::new();
    for s in &steps {
        // Re-verify immediately before use: the package could have changed since the plan was made.
        let again = package_digest(&s.dir)?;
        let r = regs.iter().find(|r| r.name == s.registry).and_then(|r| r.entries.iter().find(|e| e.id == s.id && e.version == s.version));
        let result = match r {
            Some(e) if e.sha256 == again => store.install(&s.dir).inspect(|_| done.push(s.id.clone())).and_then(|n| if enable { store.enable(&s.id).map(|m| [n, m].concat()) } else { Ok(n) }),
            _ => Err(format!("{} {}: the package changed while installing", s.id, s.version)),
        };
        match result {
            Ok(n) => {
                notes.push(format!(
                    "{} {} from registry '{}' (sha256 verified; {})",
                    s.id,
                    s.version,
                    s.registry,
                    if regs.iter().any(|r| r.name == s.registry && r.signed) { "index signature verified" } else { "UNSIGNED registry: the publisher is not authenticated" }
                ));
                notes.extend(n);
            }
            Err(e) => {
                let mut msg = format!("{} {}: {}", s.id, s.version, e);
                // Undo in reverse order (dependents before what they need). This call's packages only; features that were
                // installed before it are never touched.
                for d in done.iter().rev() {
                    let _ = store.disable(d);
                    if let Err(re) = store.remove(d) {
                        msg.push_str(&format!("; could not undo '{}': {}", d, re));
                    }
                }
                return Err(format!("installation of '{}' was stopped and undone: {}", id, msg));
            }
        }
    }
    Ok(notes)
}
