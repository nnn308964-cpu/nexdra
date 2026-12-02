//! The feature store: lifecycle (install, enable, disable, upgrade, rollback, remove, recover) over data-only feature
//! packages, with a dependency graph, version checks and crash safety.
//!
//! Layout under the store root:
//!   state.json                    the single source of truth (written atomically; it is the commit point)
//!   versions/<id>/<version>/      immutable payloads, each with a CHECKSUMS file verified before use
//!   staging/                      half-built copies; never trusted, swept by `recover`
//!   .lock                         one administrative operation at a time
//! Rules kept here:
//! - A change is staged, validated AS COPIED, checksummed, moved into place, and only then committed by rewriting
//!   state.json. A crash before the commit leaves the previous state untouched; after it, only leftovers to sweep.
//! - Nothing here is reachable by the model. These are administrative operations run by the person; the model can only
//!   discover (read) the result. A feature carries no code and no permission, so enabling one adds guidance and
//!   candidate agents, never authority: execution still passes through the permission engine.

use crate::manifest::{self, FeatureManifest};
use crate::version::{Req, Version};
use nexdra_kernel::checksum::sha256_hex;
use nexdra_kernel::json::{self, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const STATE_SCHEMA: i64 = 1;

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub active: String,
    pub enabled: bool,
    pub previous: Option<String>,
    /// Set by `recover` when the active payload failed verification; the feature is then disabled and cannot be enabled.
    pub damaged: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    pub features: BTreeMap<String, Entry>,
    /// Operation in flight (written before any file moves, cleared by the commit). Present after a crash.
    pub journal: Option<String>,
}

pub struct FeatureStore {
    root: PathBuf,
    nexdra_version: Version,
    crash_at: Mutex<Option<String>>,
}

struct Lock(PathBuf);
impl Drop for Lock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn io<T>(r: std::io::Result<T>, what: &str) -> Result<T, String> {
    r.map_err(|e| format!("{}: {}", what, e))
}

fn alive(pid: u32) -> bool {
    if cfg!(target_os = "linux") || cfg!(target_os = "android") {
        Path::new(&format!("/proc/{}", pid)).exists()
    } else {
        true
    }
}

impl FeatureStore {
    pub fn open(root: &Path, nexdra_version: &str) -> Result<FeatureStore, String> {
        io(std::fs::create_dir_all(root.join("versions")), "feature store")?;
        io(std::fs::create_dir_all(root.join("staging")), "feature store")?;
        Ok(FeatureStore { root: root.to_path_buf(), nexdra_version: Version::parse(nexdra_version)?, crash_at: Mutex::new(None) })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Test hook: the next operation stops (as if the process died) at the named point.
    #[doc(hidden)]
    pub fn crash_at(&self, point: Option<&str>) {
        *self.crash_at.lock().unwrap_or_else(|e| e.into_inner()) = point.map(String::from);
    }

    fn point(&self, name: &str) -> Result<(), String> {
        if self.crash_at.lock().unwrap_or_else(|e| e.into_inner()).as_deref() == Some(name) {
            return Err(format!("simulated interruption at {}", name));
        }
        Ok(())
    }

    fn lock(&self) -> Result<Lock, String> {
        let path = self.root.join(".lock");
        for _ in 0..2 {
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut f) => {
                    use std::io::Write;
                    let _ = write!(f, "{}", std::process::id());
                    return Ok(Lock(path));
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let pid = std::fs::read_to_string(&path).ok().and_then(|t| t.trim().parse::<u32>().ok());
                    let stale = match pid {
                        Some(p) => !alive(p),
                        None => std::fs::metadata(&path).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|d| d.as_secs() > 600),
                    };
                    if stale {
                        let _ = std::fs::remove_file(&path);
                        continue;
                    }
                    return Err("another feature operation is running (lock held); try again when it finishes".into());
                }
                Err(e) => return Err(format!("feature store lock: {}", e)),
            }
        }
        Err("feature store lock could not be taken".into())
    }

    // ---- state
    pub fn state(&self) -> Result<State, String> {
        let p = self.root.join("state.json");
        if !p.exists() {
            return Ok(State::default());
        }
        let t = io(std::fs::read_to_string(&p), "state.json")?;
        let v = json::parse(&t).map_err(|e| format!("state.json is damaged ({}); run `features recover`", e))?;
        if v.get("schema").and_then(|s| s.as_i64()) != Some(STATE_SCHEMA) {
            return Err("state.json has an unknown schema".into());
        }
        let mut st = State { journal: v.get("journal").and_then(|j| j.as_str()).map(String::from), ..State::default() };
        let feats = v.get("features").and_then(|f| f.as_object()).ok_or("state.json has no features table")?;
        for (id, e) in feats {
            st.features.insert(
                id.clone(),
                Entry {
                    active: e.get("active").and_then(|x| x.as_str()).ok_or("state entry without active version")?.to_string(),
                    enabled: e.get("enabled").and_then(|x| x.as_bool()).unwrap_or(false),
                    previous: e.get("previous").and_then(|x| x.as_str()).map(String::from),
                    damaged: e.get("damaged").and_then(|x| x.as_str()).map(String::from),
                },
            );
        }
        Ok(st)
    }

    fn write_state(&self, st: &State) -> Result<(), String> {
        let mut feats = Value::obj();
        for (id, e) in &st.features {
            let mut o = Value::obj().with("active", Value::str(&e.active)).with("enabled", Value::Bool(e.enabled));
            if let Some(p) = &e.previous {
                o = o.with("previous", Value::str(p));
            }
            if let Some(d) = &e.damaged {
                o = o.with("damaged", Value::str(d));
            }
            feats = feats.with(id, o);
        }
        let mut v = Value::obj().with("schema", Value::Num(STATE_SCHEMA as f64)).with("features", feats);
        if let Some(j) = &st.journal {
            v = v.with("journal", Value::str(j));
        }
        let tmp = self.root.join("state.json.tmp");
        {
            use std::io::Write;
            let mut f = io(std::fs::File::create(&tmp), "state.json")?;
            io(f.write_all(json::to_string(&v).as_bytes()), "state.json")?;
            io(f.sync_all(), "state.json")?;
        }
        self.point("before_commit")?;
        io(std::fs::rename(&tmp, self.root.join("state.json")), "state.json")
    }

    fn vdir(&self, id: &str, v: &str) -> PathBuf {
        self.root.join("versions").join(id).join(v)
    }

    // ---- payload integrity
    fn write_checksums(dir: &Path) -> Result<(), String> {
        let mut lines = Vec::new();
        for (rel, _) in manifest::walk(dir)? {
            if rel == "CHECKSUMS" {
                continue;
            }
            let data = io(std::fs::read(dir.join(&rel)), &rel)?;
            lines.push(format!("{}  {}", sha256_hex(&data), rel));
        }
        lines.sort_by(|a, b| a.split("  ").nth(1).cmp(&b.split("  ").nth(1)));
        io(std::fs::write(dir.join("CHECKSUMS"), lines.join("\n") + "\n"), "CHECKSUMS")
    }

    /// Recomputes every hash: a missing, extra or changed file is an error.
    pub fn verify_payload(dir: &Path) -> Result<(), String> {
        let want = io(std::fs::read_to_string(dir.join("CHECKSUMS")), "CHECKSUMS missing")?;
        let mut expected: BTreeMap<String, String> = BTreeMap::new();
        for l in want.lines().filter(|l| !l.trim().is_empty()) {
            let (h, p) = l.split_once("  ").ok_or("CHECKSUMS is malformed")?;
            expected.insert(p.to_string(), h.to_string());
        }
        for (rel, _) in manifest::walk(dir)? {
            if rel == "CHECKSUMS" {
                continue;
            }
            let data = io(std::fs::read(dir.join(&rel)), &rel)?;
            match expected.remove(&rel) {
                None => return Err(format!("unexpected file '{}'", rel)),
                Some(h) if h != sha256_hex(&data) => return Err(format!("'{}' was modified", rel)),
                _ => {}
            }
        }
        if let Some((p, _)) = expected.into_iter().next() {
            return Err(format!("'{}' is missing", p));
        }
        Ok(())
    }

    fn copy_tree(src: &Path, dst: &Path) -> Result<(), String> {
        manifest::walk(src)?; // refuses links, special files, oversized trees
        io(std::fs::create_dir_all(dst), "staging")?;
        for (rel, _) in manifest::walk(src)? {
            let to = dst.join(&rel);
            if let Some(p) = to.parent() {
                io(std::fs::create_dir_all(p), "staging")?;
            }
            io(std::fs::copy(src.join(&rel), &to), &rel)?;
        }
        Ok(())
    }

    fn manifest_of(&self, id: &str, v: &str) -> Result<FeatureManifest, String> {
        manifest::validate(&self.vdir(id, v)).map_err(|p| p.join("; "))
    }

    /// Validates a source directory without installing anything.
    pub fn validate(&self, src: &Path) -> Result<FeatureManifest, Vec<String>> {
        let m = manifest::validate(src)?;
        if !m.nexdra.matches(&self.nexdra_version) {
            return Err(vec![format!("needs Nexdra {} but this is {}", m.nexdra.text(), self.nexdra_version)]);
        }
        Ok(m)
    }

    // ---- graph
    /// Declared dependencies of every installed feature at its ACTIVE version, plus optional replacements.
    fn graph(&self, st: &State, replace: Option<&FeatureManifest>) -> Result<BTreeMap<String, FeatureManifest>, String> {
        let mut out = BTreeMap::new();
        for (id, e) in &st.features {
            if replace.is_some_and(|r| &r.id == id) {
                continue;
            }
            out.insert(id.clone(), self.manifest_of(id, &e.active).map_err(|e2| format!("installed feature '{}' is damaged: {}", id, e2))?);
        }
        if let Some(r) = replace {
            out.insert(r.id.clone(), r.clone());
        }
        Ok(out)
    }

    fn find_cycle(g: &BTreeMap<String, FeatureManifest>) -> Option<Vec<String>> {
        fn visit(g: &BTreeMap<String, FeatureManifest>, n: &str, path: &mut Vec<String>, done: &mut BTreeSet<String>) -> Option<Vec<String>> {
            if let Some(pos) = path.iter().position(|p| p == n) {
                let mut c = path[pos..].to_vec();
                c.push(n.to_string());
                return Some(c);
            }
            if done.contains(n) {
                return None;
            }
            path.push(n.to_string());
            if let Some(m) = g.get(n) {
                for d in &m.requires {
                    if let Some(c) = visit(g, &d.feature, path, done) {
                        return Some(c);
                    }
                }
            }
            path.pop();
            done.insert(n.to_string());
            None
        }
        let mut done = BTreeSet::new();
        g.keys().find_map(|k| visit(g, k, &mut Vec::new(), &mut done))
    }

    fn collisions(g: &BTreeMap<String, FeatureManifest>, st: &State, candidate: &FeatureManifest) -> Option<String> {
        for (id, m) in g {
            if id == &candidate.id || !st.features.get(id).is_some_and(|e| e.enabled) {
                continue;
            }
            for (kind, mine, theirs) in [
                ("skill", &candidate.provides.skills, &m.provides.skills),
                ("workflow", &candidate.provides.workflows, &m.provides.workflows),
                ("agent", &candidate.provides.agents, &m.provides.agents),
            ] {
                if let Some(x) = mine.iter().find(|x| theirs.contains(x)) {
                    return Some(format!("{} '{}' is already provided by the enabled feature '{}'", kind, x, id));
                }
            }
        }
        None
    }

    /// Why `m` cannot be enabled right now (None = fine). Looks at enabled dependencies, their versions, collisions.
    fn enable_blockers(&self, st: &State, g: &BTreeMap<String, FeatureManifest>, m: &FeatureManifest) -> Option<String> {
        if !m.nexdra.matches(&self.nexdra_version) {
            return Some(format!("needs Nexdra {} but this is {}", m.nexdra.text(), self.nexdra_version));
        }
        for d in &m.requires {
            match (st.features.get(&d.feature), g.get(&d.feature)) {
                (Some(e), Some(dm)) => {
                    if !e.enabled {
                        return Some(format!("requires '{}' which is installed but not enabled (enable it first)", d.feature));
                    }
                    if !d.req.matches(&dm.version) {
                        return Some(format!("requires {} {} but {} is installed", d.feature, d.req.text(), dm.version));
                    }
                }
                _ => return Some(format!("requires '{}' {} which is not installed", d.feature, d.req.text())),
            }
        }
        Self::collisions(g, st, m)
    }

    fn dependents(g: &BTreeMap<String, FeatureManifest>, st: &State, id: &str, only_enabled: bool) -> Vec<String> {
        g.values().filter(|m| m.requires.iter().any(|d| d.feature == id) && (!only_enabled || st.features.get(&m.id).is_some_and(|e| e.enabled))).map(|m| m.id.clone()).collect()
    }

    // ---- staging
    fn stage(&self, src: &Path) -> Result<(FeatureManifest, PathBuf), String> {
        self.validate(src).map_err(|p| p.join("; "))?; // early, cheap refusal of a bad source
        let tmp = self.root.join("staging").join(format!("{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)));
        let result = (|| {
            Self::copy_tree(src, &tmp)?;
            self.point("after_copy")?;
            // validate THE COPY: what is installed is exactly what was checked
            let m = self.validate(&tmp).map_err(|p| p.join("; "))?;
            Self::write_checksums(&tmp)?;
            Ok::<FeatureManifest, String>(m)
        })();
        match result {
            Ok(m) => Ok((m, tmp)),
            Err(e) => {
                if !self.crash_at.lock().unwrap_or_else(|x| x.into_inner()).is_some() {
                    let _ = std::fs::remove_dir_all(&tmp);
                }
                Err(e)
            }
        }
    }

    fn place(&self, m: &FeatureManifest, tmp: &Path) -> Result<(), String> {
        let dest = self.vdir(&m.id, &m.version.to_string());
        if dest.exists() {
            return Err(format!("{} {} is already present in the store", m.id, m.version));
        }
        io(std::fs::create_dir_all(dest.parent().unwrap_or(&self.root)), "versions")?;
        self.point("before_place")?;
        io(std::fs::rename(tmp, &dest), "moving into place")
    }

    fn begin(&self, st: &mut State, what: &str) -> Result<(), String> {
        st.journal = Some(what.to_string());
        self.write_state(st)?;
        self.point("after_journal")
    }

    // ---- operations
    /// Installs a new feature (disabled). Dependencies need not be present yet; they are required at `enable`.
    pub fn install(&self, src: &Path) -> Result<Vec<String>, String> {
        let _l = self.lock()?;
        let mut st = self.state()?;
        if st.journal.is_some() {
            return Err("an earlier operation was interrupted; run `features recover` first".into());
        }
        let (m, tmp) = self.stage(src)?;
        if st.features.contains_key(&m.id) {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(format!("'{}' is already installed (version {}); use upgrade", m.id, st.features[&m.id].active));
        }
        let g = self.graph(&st, Some(&m))?;
        if let Some(c) = Self::find_cycle(&g) {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(format!("circular dependency: {}", c.join(" -> ")));
        }
        self.begin(&mut st, &format!("install {} {}", m.id, m.version))?;
        self.place(&m, &tmp)?;
        self.point("after_place")?;
        st.features.insert(m.id.clone(), Entry { active: m.version.to_string(), enabled: false, previous: None, damaged: None });
        st.journal = None;
        self.write_state(&st)?;
        let mut notes = vec![format!("installed {} {} (disabled)", m.id, m.version)];
        for d in &m.requires {
            let have = st.features.get(&d.feature).and_then(|e| Version::parse(&e.active).ok());
            match have {
                None => notes.push(format!("needs '{}' {} which is not installed yet", d.feature, d.req.text())),
                Some(v) if !d.req.matches(&v) => notes.push(format!("needs {} {} but {} is installed", d.feature, d.req.text(), v)),
                _ => {}
            }
        }
        Ok(notes)
    }

    pub fn enable(&self, id: &str) -> Result<Vec<String>, String> {
        let _l = self.lock()?;
        let mut st = self.state()?;
        if st.journal.is_some() {
            return Err("an earlier operation was interrupted; run `features recover` first".into());
        }
        let e = st.features.get(id).cloned().ok_or_else(|| format!("'{}' is not installed", id))?;
        if let Some(d) = &e.damaged {
            return Err(format!("'{}' is damaged ({}); reinstall or roll back", id, d));
        }
        if e.enabled {
            return Ok(vec![format!("{} is already enabled", id)]);
        }
        Self::verify_payload(&self.vdir(id, &e.active)).map_err(|w| format!("'{}' failed its integrity check: {}", id, w))?;
        let g = self.graph(&st, None)?;
        let m = g.get(id).ok_or("feature manifest missing")?.clone();
        if let Some(why) = self.enable_blockers(&st, &g, &m) {
            return Err(format!("cannot enable '{}': {}", id, why));
        }
        if let Some(x) = st.features.get_mut(id) {
            x.enabled = true;
        }
        self.write_state(&st)?;
        Ok(vec![format!("enabled {} {}", id, e.active)])
    }

    pub fn disable(&self, id: &str) -> Result<Vec<String>, String> {
        let _l = self.lock()?;
        let mut st = self.state()?;
        if st.journal.is_some() {
            return Err("an earlier operation was interrupted; run `features recover` first".into());
        }
        let e = st.features.get(id).cloned().ok_or_else(|| format!("'{}' is not installed", id))?;
        if !e.enabled {
            return Ok(vec![format!("{} is already disabled", id)]);
        }
        let g = self.graph(&st, None).unwrap_or_default();
        let dep = Self::dependents(&g, &st, id, true);
        if !dep.is_empty() {
            return Err(format!("cannot disable '{}': enabled features depend on it ({}); disable those first", id, dep.join(", ")));
        }
        if let Some(x) = st.features.get_mut(id) {
            x.enabled = false;
        }
        self.write_state(&st)?;
        Ok(vec![format!("disabled {}", id)])
    }

    pub fn upgrade(&self, src: &Path) -> Result<Vec<String>, String> {
        let _l = self.lock()?;
        let mut st = self.state()?;
        if st.journal.is_some() {
            return Err("an earlier operation was interrupted; run `features recover` first".into());
        }
        let (m, tmp) = self.stage(src)?;
        let fail = |tmp: &Path, e: String| -> Result<Vec<String>, String> {
            let _ = std::fs::remove_dir_all(tmp);
            Err(e)
        };
        let Some(cur) = st.features.get(&m.id).cloned() else { return fail(&tmp, format!("'{}' is not installed; use install", m.id)) };
        let old = Version::parse(&cur.active)?;
        if m.version <= old {
            return fail(&tmp, format!("{} is not newer than the installed {} (use rollback to go back)", m.version, old));
        }
        let g = self.graph(&st, Some(&m))?;
        if let Some(c) = Self::find_cycle(&g) {
            return fail(&tmp, format!("circular dependency: {}", c.join(" -> ")));
        }
        // dependents that are enabled must still accept the new version
        for dep_id in Self::dependents(&g, &st, &m.id, true) {
            let ok = g.get(&dep_id).and_then(|d| d.requires.iter().find(|r| r.feature == m.id)).is_none_or(|r| r.req.matches(&m.version));
            if !ok {
                return fail(&tmp, format!("'{}' requires a different version of '{}' than {}", dep_id, m.id, m.version));
            }
        }
        if cur.enabled {
            if let Some(why) = self.enable_blockers(&st, &g, &m) {
                return fail(&tmp, format!("cannot upgrade an enabled feature: {}", why));
            }
        }
        self.begin(&mut st, &format!("upgrade {} {} -> {}", m.id, old, m.version))?;
        self.place(&m, &tmp)?;
        self.point("after_place")?;
        let drop_old = cur.previous.clone();
        st.features.insert(m.id.clone(), Entry { active: m.version.to_string(), enabled: cur.enabled, previous: Some(cur.active.clone()), damaged: None });
        st.journal = None;
        self.write_state(&st)?; // commit
        if let Some(p) = drop_old {
            let _ = std::fs::remove_dir_all(self.vdir(&m.id, &p)); // only the last two versions are kept
        }
        Ok(vec![format!("upgraded {} {} -> {}; `rollback` returns to {}", m.id, old, m.version, old)])
    }

    pub fn rollback(&self, id: &str) -> Result<Vec<String>, String> {
        let _l = self.lock()?;
        let mut st = self.state()?;
        if st.journal.is_some() {
            return Err("an earlier operation was interrupted; run `features recover` first".into());
        }
        let cur = st.features.get(id).cloned().ok_or_else(|| format!("'{}' is not installed", id))?;
        let prev = cur.previous.clone().ok_or_else(|| format!("'{}' has no earlier version to return to", id))?;
        let pdir = self.vdir(id, &prev);
        Self::verify_payload(&pdir).map_err(|w| format!("the earlier version failed its integrity check ({}); not rolling back", w))?;
        let pm = self.manifest_of(id, &prev)?;
        let g = self.graph(&st, Some(&pm))?;
        for dep_id in Self::dependents(&g, &st, id, true) {
            let ok = g.get(&dep_id).and_then(|d| d.requires.iter().find(|r| r.feature == id)).is_none_or(|r| r.req.matches(&pm.version));
            if !ok {
                return Err(format!("'{}' requires a different version of '{}' than {}", dep_id, id, prev));
            }
        }
        if cur.enabled {
            if let Some(why) = self.enable_blockers(&st, &g, &pm) {
                return Err(format!("cannot roll back an enabled feature: {}", why));
            }
        }
        self.begin(&mut st, &format!("rollback {} {} -> {}", id, cur.active, prev))?;
        st.features.insert(id.to_string(), Entry { active: prev.clone(), enabled: cur.enabled, previous: None, damaged: None });
        st.journal = None;
        self.write_state(&st)?;
        let _ = std::fs::remove_dir_all(self.vdir(id, &cur.active));
        Ok(vec![format!("rolled {} back from {} to {}", id, cur.active, prev)])
    }

    pub fn remove(&self, id: &str) -> Result<Vec<String>, String> {
        let _l = self.lock()?;
        let mut st = self.state()?;
        if st.journal.is_some() {
            return Err("an earlier operation was interrupted; run `features recover` first".into());
        }
        if !st.features.contains_key(id) {
            return Err(format!("'{}' is not installed", id));
        }
        let g = self.graph(&st, None).unwrap_or_default();
        let dep = Self::dependents(&g, &st, id, false);
        if !dep.is_empty() {
            return Err(format!("cannot remove '{}': installed features depend on it ({}); remove those first", id, dep.join(", ")));
        }
        self.begin(&mut st, &format!("remove {}", id))?;
        st.features.remove(id);
        st.journal = None;
        self.write_state(&st)?; // commit first: a crash afterwards leaves only an orphan directory, which `recover` sweeps
        self.point("after_commit")?;
        let _ = std::fs::remove_dir_all(self.root.join("versions").join(id));
        Ok(vec![format!("removed {}", id)])
    }

    /// Brings the store to a consistent state after a crash or damage. Never deletes state it cannot explain: a
    /// feature whose payload fails verification is disabled and flagged, not erased.
    pub fn recover(&self) -> Result<Vec<String>, String> {
        let _l = self.lock()?;
        let mut notes = Vec::new();
        let mut st = match self.state() {
            Ok(s) => s,
            Err(e) => return Err(format!("{}; the file was left untouched (copy it aside before removing it by hand)", e)),
        };
        if let Some(j) = st.journal.take() {
            notes.push(format!("an interrupted operation was found ({}); the committed state was kept", j));
        }
        if let Ok(rd) = std::fs::read_dir(self.root.join("staging")) {
            for e in rd.flatten() {
                let _ = std::fs::remove_dir_all(e.path());
                notes.push(format!("removed unfinished staging copy {}", e.file_name().to_string_lossy()));
            }
        }
        // payload directories nothing refers to are leftovers of an uncommitted install/upgrade or a half-finished removal
        if let Ok(rd) = std::fs::read_dir(self.root.join("versions")) {
            for fe in rd.flatten() {
                let id = fe.file_name().to_string_lossy().to_string();
                let keep: BTreeSet<String> = st.features.get(&id).map(|e| [Some(e.active.clone()), e.previous.clone()].into_iter().flatten().collect()).unwrap_or_default();
                if let Ok(vs) = std::fs::read_dir(fe.path()) {
                    for ve in vs.flatten() {
                        let v = ve.file_name().to_string_lossy().to_string();
                        if !keep.contains(&v) {
                            let _ = std::fs::remove_dir_all(ve.path());
                            notes.push(format!("removed orphan payload {} {}", id, v));
                        }
                    }
                }
                if !st.features.contains_key(&id) {
                    let _ = std::fs::remove_dir_all(fe.path());
                }
            }
        }
        let ids: Vec<String> = st.features.keys().cloned().collect();
        for id in ids {
            let (active, prev) = {
                let e = &st.features[&id];
                (e.active.clone(), e.previous.clone())
            };
            if let Err(w) = Self::verify_payload(&self.vdir(&id, &active)) {
                if let Some(e) = st.features.get_mut(&id) {
                    e.enabled = false;
                    e.damaged = Some(w.clone());
                }
                notes.push(format!("{} {} failed verification ({}); disabled and flagged damaged", id, active, w));
            } else if let Some(e) = st.features.get_mut(&id) {
                if e.damaged.take().is_some() {
                    notes.push(format!("{} verifies again; the damaged flag was cleared", id));
                }
            }
            if let Some(p) = prev {
                if Self::verify_payload(&self.vdir(&id, &p)).is_err() {
                    if let Some(e) = st.features.get_mut(&id) {
                        e.previous = None;
                    }
                    notes.push(format!("{}: the earlier version {} is damaged and was forgotten (rollback no longer possible)", id, p));
                }
            }
        }
        // features that lost a dependency (e.g. a damaged one) must not stay enabled
        loop {
            let g = self.graph(&st, None).unwrap_or_default();
            let bad: Option<String> = st.features.iter().filter(|(_, e)| e.enabled).find_map(|(id, _)| {
                let m = g.get(id)?;
                m.requires.iter().any(|d| !st.features.get(&d.feature).is_some_and(|e| e.enabled)).then(|| id.clone())
            });
            match bad {
                Some(id) => {
                    if let Some(e) = st.features.get_mut(&id) {
                        e.enabled = false;
                    }
                    notes.push(format!("{} was disabled because a dependency is not enabled", id));
                }
                None => break,
            }
        }
        self.write_state(&st)?;
        if notes.is_empty() {
            notes.push("nothing to repair".into());
        }
        Ok(notes)
    }

    // ---- read-only views
    /// `(id, entry, manifest)` of every installed feature whose payload can be read.
    pub fn list(&self) -> Vec<(String, Entry, Option<FeatureManifest>)> {
        let Ok(st) = self.state() else { return vec![] };
        st.features.iter().map(|(id, e)| (id.clone(), e.clone(), self.manifest_of(id, &e.active).ok())).collect()
    }

    /// Payload directories of ENABLED, undamaged features for one kind (`skills`, `workflows`, `agents`), each labelled
    /// `feature:<id>@<version>`. Read fresh on every call.
    pub fn enabled_dirs(&self, kind: &str) -> Vec<(PathBuf, String)> {
        let Ok(st) = self.state() else { return vec![] };
        st.features.iter().filter(|(_, e)| e.enabled && e.damaged.is_none()).map(|(id, e)| (self.vdir(id, &e.active).join(kind), format!("feature:{}@{}", id, e.active))).collect()
    }

    pub fn requirement_of(&self, id: &str) -> Option<Vec<(String, Req)>> {
        let st = self.state().ok()?;
        let e = st.features.get(id)?;
        self.manifest_of(id, &e.active).ok().map(|m| m.requires.into_iter().map(|d| (d.feature, d.req)).collect())
    }
}
