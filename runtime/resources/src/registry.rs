//! Persistent resource registry with the activation lifecycle. State lives in `<state>/resources/`:
//! `registry.json` (+ `registry.sha256` integrity record), written atomically. A file this build does not understand
//! (newer schema, damaged, hash mismatch) is refused and left untouched, never overwritten.

use crate::adapter::AdapterRegistry;
use crate::model::*;
use nexdra_kernel::checksum::sha256_hex;
use nexdra_kernel::json::{self, Value};
use nexdra_kernel::tracelog;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub struct NewResource {
    pub name: String,
    pub aliases: Vec<String>,
    pub rtype: String,
    pub provider: String,
    pub description: String,
    pub sensitivity: String,
    pub auth_method: String,
    pub scope: String,
    pub adapter: Option<String>,
    pub secret_alias: Option<String>,
}

pub struct Registry {
    dir: PathBuf,
    resources: Vec<Resource>,
    specs: BTreeMap<String, Vec<UsageSpec>>,
}

pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn slug(name: &str) -> String {
    let mut s: String = name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    while s.contains("--") {
        s = s.replace("--", "-");
    }
    let s = s.trim_matches('-').to_string();
    if s.is_empty() {
        "resource".into()
    } else {
        s.chars().take(24).collect()
    }
}

impl Registry {
    pub fn open(state: &Path) -> Result<Registry, String> {
        let dir = state.join("resources");
        let mut r = Registry { dir: dir.clone(), resources: vec![], specs: BTreeMap::new() };
        let file = dir.join("registry.json");
        if !file.exists() {
            return Ok(r);
        }
        let text = std::fs::read_to_string(&file).map_err(|e| format!("cannot read the resource registry: {}", e))?;
        if let Ok(want) = std::fs::read_to_string(dir.join("registry.sha256")) {
            if want.trim() != sha256_hex(text.as_bytes()) {
                return Err("the resource registry failed its integrity check; it was left untouched (restore registry.json or its .sha256)".into());
            }
        }
        let v = json::parse(&text).map_err(|e| format!("the resource registry is damaged: {:?}; it was left untouched", e))?;
        match v.get("schema_version") {
            Some(Value::Num(n)) if *n == SCHEMA_VERSION as f64 => {}
            Some(Value::Num(n)) => return Err(format!("the resource registry has schema_version {} (newer than this build understands); it was left untouched", n)),
            _ => return Err("the resource registry has no schema_version; it was left untouched".into()),
        }
        for rv in v.get("resources").and_then(|a| a.as_array()).cloned().unwrap_or_default() {
            r.resources.push(Resource::from_json(&rv)?);
        }
        if let Some(Value::Obj(m)) = v.get("specs") {
            for (id, arr) in m {
                let mut list = Vec::new();
                for sv in arr.as_array().cloned().unwrap_or_default() {
                    list.push(UsageSpec::from_json(&sv)?);
                }
                r.specs.insert(id.clone(), list);
            }
        }
        Ok(r)
    }

    fn save(&self) -> Result<(), String> {
        std::fs::create_dir_all(&self.dir).map_err(|e| format!("cannot create {}: {}", self.dir.display(), e))?;
        let specs = {
            let mut o = Value::obj();
            for (id, list) in &self.specs {
                o = o.with(id, Value::Arr(list.iter().map(|s| s.to_json()).collect()));
            }
            o
        };
        let doc = Value::obj().with("schema_version", Value::Num(SCHEMA_VERSION as f64)).with("resources", Value::Arr(self.resources.iter().map(|r| r.to_json()).collect())).with("specs", specs);
        let text = json::to_string(&doc);
        let write = |name: &str, body: &str| -> Result<(), String> {
            let tmp = self.dir.join(format!("{}.tmp", name));
            std::fs::write(&tmp, body).map_err(|e| format!("cannot write {}: {}", tmp.display(), e))?;
            std::fs::rename(&tmp, self.dir.join(name)).map_err(|e| format!("cannot replace {}: {}", name, e))
        };
        write("registry.json", &text)?;
        write("registry.sha256", &sha256_hex(text.as_bytes()))
    }

    /// Audit trail: references and metadata only (no secret values, no spec contents).
    pub fn audit(&self, event: &str, id: &str, detail: &str) {
        let line = Value::obj().with("ts", Value::Num(now() as f64)).with("event", Value::str(event)).with("resource", Value::str(id)).with("detail", Value::str(&clean(detail, 200)));
        let _ = tracelog::append(&self.dir.join("audit.jsonl"), &line, 2000, 2_000_000);
    }

    pub fn audit_log(&self) -> Vec<Value> {
        tracelog::read(&self.dir.join("audit.jsonl"))
    }

    pub fn list(&self) -> &[Resource] {
        &self.resources
    }

    pub fn get(&self, id: &str) -> Option<&Resource> {
        self.resources.iter().find(|r| r.id == id)
    }

    /// Exact match on id, name or alias (case-insensitive). Returns every match: more than one means ambiguity.
    pub fn find(&self, text: &str) -> Vec<&Resource> {
        let t = text.trim().to_lowercase();
        self.resources.iter().filter(|r| r.id == t || r.name.to_lowercase() == t || r.aliases.iter().any(|a| a.to_lowercase() == t)).collect()
    }

    pub fn spec(&self, id: &str) -> Option<&UsageSpec> {
        let r = self.get(id)?;
        self.specs.get(id)?.iter().find(|s| s.version == r.spec_version)
    }

    pub fn spec_history(&self, id: &str) -> &[UsageSpec] {
        self.specs.get(id).map(|v| v.as_slice()).unwrap_or(&[])
    }

    fn idx(&self, id: &str) -> Result<usize, String> {
        self.resources.iter().position(|r| r.id == id).ok_or_else(|| format!("no resource `{}`", clean(id, 40)))
    }

    fn set_status(&mut self, i: usize, st: Status, why: &str) {
        let r = &mut self.resources[i];
        r.status = st;
        r.status_reason = clean(why, MAX_TEXT);
        r.modified = now();
        r.version += 1;
    }

    pub fn register(&mut self, n: NewResource) -> Result<String, String> {
        let mut id = slug(&n.name);
        let mut k = 2;
        while self.get(&id).is_some() {
            id = format!("{}-{}", slug(&n.name), k);
            k += 1;
        }
        let t = now();
        let r = Resource {
            id: id.clone(),
            name: clean(&n.name, 80),
            aliases: n.aliases.iter().map(|a| clean(a, 60)).filter(|a| !a.trim().is_empty()).take(16).collect(),
            rtype: n.rtype,
            provider: clean(&n.provider, 80),
            description: clean(&n.description, MAX_TEXT),
            sensitivity: n.sensitivity,
            auth_method: n.auth_method,
            adapter: n.adapter,
            secret_alias: n.secret_alias,
            scope: n.scope,
            status: Status::SpecificationRequired,
            status_reason: "no usage specification yet: provide one or discover one; execution is blocked until it is validated and reviewed".into(),
            spec_version: 0,
            version: 1,
            created: t,
            modified: t,
        };
        r.check()?;
        self.resources.push(r);
        self.save()?;
        self.audit("resource.registered", &id, "pending: specification required");
        Ok(id)
    }

    /// Stores a new specification version (history is kept). It is validated structurally; it is NOT yet reviewed.
    pub fn set_spec(&mut self, id: &str, mut spec: UsageSpec) -> Result<Status, String> {
        let i = self.idx(id)?;
        if self.resources[i].status == Status::Revoked {
            return Err("this resource was revoked; register it again to use it".into());
        }
        let hist = self.specs.entry(id.to_string()).or_default();
        spec.resource_id = id.to_string();
        spec.version = hist.iter().map(|s| s.version).max().unwrap_or(0) + 1;
        spec.user_reviewed = false;
        let issues = spec.validate();
        spec.validation = if issues.is_empty() { "validated".into() } else { "invalid".into() };
        spec.issues = issues.clone();
        let ver = spec.version;
        hist.push(spec);
        hist.drain(..hist.len().saturating_sub(20));
        self.resources[i].spec_version = ver;
        let (st, why) = if issues.is_empty() {
            (Status::SpecificationValidated, "specification is structurally valid; review it (usage inspect) and confirm (usage review)".to_string())
        } else {
            (Status::Invalid, format!("specification is invalid: {}", issues.join("; ")))
        };
        self.set_status(i, st, &why);
        self.save()?;
        self.audit(if issues.is_empty() { "resource.specification.validated" } else { "resource.specification.invalidated" }, id, &format!("v{}", ver));
        Ok(st)
    }

    /// The person accepts the current specification after inspecting it.
    pub fn review(&mut self, id: &str) -> Result<(), String> {
        let i = self.idx(id)?;
        let ver = self.resources[i].spec_version;
        let h = self.specs.get_mut(id).ok_or("this resource has no specification to review")?;
        let s = h.iter_mut().find(|s| s.version == ver).ok_or("no current specification")?;
        if s.validation != "validated" {
            return Err("only a structurally valid specification can be reviewed".into());
        }
        s.user_reviewed = true;
        self.save()?;
        self.audit("resource.specification.reviewed", id, &format!("v{}", ver));
        Ok(())
    }

    /// Moves a resource with a validated, reviewed specification as far toward READY as the facts allow, stopping with
    /// the reason at the first gate that is not met. Never activates.
    pub fn advance(&mut self, id: &str, adapters: &AdapterRegistry) -> Result<Status, String> {
        let i = self.idx(id)?;
        let res = self.resources[i].clone();
        if matches!(res.status, Status::Revoked | Status::Disabled) {
            return Ok(res.status);
        }
        let Some(spec) = self.spec(id).cloned() else {
            self.set_status(i, Status::SpecificationRequired, "no usage specification: execution is blocked");
            self.save()?;
            return Ok(Status::SpecificationRequired);
        };
        if spec.validation != "validated" {
            self.set_status(i, Status::Invalid, &format!("specification is invalid: {}", spec.issues.join("; ")));
            self.save()?;
            return Ok(Status::Invalid);
        }
        if !spec.user_reviewed {
            self.set_status(i, Status::SpecificationValidated, "the specification has not been reviewed by you yet");
            self.save()?;
            return Ok(Status::SpecificationValidated);
        }
        let candidates = match &res.adapter {
            Some(a) => adapters.manifest(a).into_iter().collect::<Vec<_>>(),
            None => adapters.for_type(&res.rtype),
        };
        let blocked = |me: &mut Registry, st: Status, why: String| -> Result<Status, String> {
            me.set_status(i, st, &why);
            me.save()?;
            me.audit("resource.adapter.failed", id, &why);
            Ok(st)
        };
        let manifest = match candidates.as_slice() {
            [] => {
                return blocked(
                    self,
                    Status::SpecificationValidated,
                    format!("no adapter is available for resource type `{}`; the specification is valid but the resource cannot run (adapter generation is not implemented)", res.rtype),
                )
            }
            [m] => m.clone(),
            _ => return blocked(self, Status::SpecificationValidated, "more than one adapter supports this type; choose one explicitly".into()),
        };
        if !adapters.is_enabled(&manifest.id) {
            return blocked(self, Status::Unavailable, format!("adapter `{}` is disabled", manifest.id));
        }
        if !manifest.resource_types.contains(&res.rtype) {
            return blocked(self, Status::Invalid, format!("adapter `{}` does not support type `{}`", manifest.id, res.rtype));
        }
        if !manifest.supports_platform() {
            return blocked(self, Status::Unavailable, format!("adapter `{}` is not available on this platform", manifest.id));
        }
        if res.auth_method != "none" && !manifest.auth_methods.contains(&res.auth_method) {
            return blocked(self, Status::Invalid, format!("adapter `{}` does not support authentication `{}`", manifest.id, res.auth_method));
        }
        self.resources[i].adapter = Some(manifest.id.clone());
        // every specified capability must be a real adapter operation, and the specification may not understate its effect
        let mut problems = Vec::new();
        for c in &spec.capabilities {
            match manifest.op(&c.id) {
                None => problems.push(format!("`{}` is not an operation of adapter `{}`", c.id, manifest.id)),
                Some(op) if c.effect < op.effect => problems.push(format!("`{}` is declared {} but the adapter operation is {}", c.id, c.effect.name(), op.effect.name())),
                _ => {}
            }
        }
        if !problems.is_empty() {
            return blocked(self, Status::Invalid, format!("capabilities do not map to the adapter: {}", problems.join("; ")));
        }
        self.set_status(
            i,
            Status::Ready,
            &format!(
                "ready: adapter `{}` v{} resolved, {} capabilities mapped; activate to allow use (every call is still authorized separately)",
                manifest.id,
                manifest.version,
                spec.capabilities.len()
            ),
        );
        self.save()?;
        self.audit("resource.validated", id, &format!("adapter {}", manifest.id));
        Ok(Status::Ready)
    }

    pub fn activate(&mut self, id: &str) -> Result<(), String> {
        let i = self.idx(id)?;
        if self.resources[i].status != Status::Ready {
            return Err(format!("cannot activate: status is {} ({})", self.resources[i].status.name(), self.resources[i].status_reason));
        }
        self.set_status(i, Status::Active, "active");
        self.save()?;
        self.audit("resource.activated", id, "");
        Ok(())
    }

    pub fn disable(&mut self, id: &str) -> Result<(), String> {
        let i = self.idx(id)?;
        if self.resources[i].status == Status::Revoked {
            return Err("a revoked resource cannot be disabled or enabled".into());
        }
        self.set_status(i, Status::Disabled, "disabled by the user");
        self.save()?;
        self.audit("resource.disabled", id, "");
        Ok(())
    }

    /// Re-enables: runs the gates again and activates only if every one still holds.
    pub fn enable(&mut self, id: &str, adapters: &AdapterRegistry) -> Result<Status, String> {
        let i = self.idx(id)?;
        if self.resources[i].status == Status::Revoked {
            return Err("a revoked resource cannot be enabled".into());
        }
        self.set_status(i, Status::SpecificationValidated, "re-validating");
        let st = self.advance(id, adapters)?;
        if st == Status::Ready {
            self.activate(id)?;
            return Ok(Status::Active);
        }
        Ok(st)
    }

    pub fn revoke(&mut self, id: &str, reason: &str) -> Result<(), String> {
        let i = self.idx(id)?;
        self.set_status(i, Status::Revoked, &format!("revoked: {}", clean(reason, 120)));
        self.save()?;
        self.audit("resource.revoked", id, reason);
        Ok(())
    }

    pub fn remove(&mut self, id: &str) -> Result<(), String> {
        let i = self.idx(id)?;
        self.resources.remove(i);
        self.specs.remove(id);
        self.save()?;
        self.audit("resource.removed", id, "registry entry removed; credentials are not touched");
        Ok(())
    }

    /// An adapter was replaced or changed: everything that uses it must be re-validated before it can run again.
    pub fn adapter_changed(&mut self, adapter_id: &str) -> Result<Vec<String>, String> {
        let hit: Vec<usize> = self
            .resources
            .iter()
            .enumerate()
            .filter(|(_, r)| r.adapter.as_deref() == Some(adapter_id) && matches!(r.status, Status::Active | Status::Ready | Status::CapabilitiesMapped))
            .map(|(i, _)| i)
            .collect();
        let ids: Vec<String> = hit.iter().map(|i| self.resources[*i].id.clone()).collect();
        for i in hit {
            self.set_status(i, Status::NeedsRevalidation, &format!("adapter `{}` changed", adapter_id));
        }
        if !ids.is_empty() {
            self.save()?;
            for id in &ids {
                self.audit("resource.updated", id, "needs revalidation");
            }
        }
        Ok(ids)
    }
}
