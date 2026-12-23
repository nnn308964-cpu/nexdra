//! Finding and sorting things: search (spec BN-09), virtual collections and saved searches (BN-05), the Inbox with triage suggestions and
//! user-written rules (BN-07). Search is lexical and computed from the stored objects (no vectors, no second index): every result says
//! why it matched. Nothing here moves or deletes an original: a collection is a set of `member_of` relations; an Inbox item is only
//! filed when a person (or an enabled rule the person wrote) says so, and is never discarded.

use crate::{invalid, Actor, Filter, Label, NewObject, Object, Scope, Workspace, WsError, MAX_SCAN};
use nexdra_kernel::json::{self, Value};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Query {
    pub text: Option<String>,
    pub ty: Option<String>,
    pub project_id: Option<String>,
    pub tag: Option<String>,
    /// Matches a `status` or `state` field.
    pub status: Option<String>,
    /// `managed` or `reference` (files only).
    pub storage: Option<String>,
    /// Exact match on a custom or built-in field: (field, value).
    pub fields: Vec<(String, String)>,
    pub updated_after: Option<u64>,
    pub updated_before: Option<u64>,
    /// Also look inside text files (managed, or referenced and unchanged) up to 1 MiB.
    pub content: bool,
    /// Include trashed files.
    pub include_trashed: bool,
}
impl Query {
    pub fn to_value(&self) -> Value {
        let mut v = Value::obj();
        for (k, x) in [("text", &self.text), ("type", &self.ty), ("project_id", &self.project_id), ("tag", &self.tag), ("status", &self.status), ("storage", &self.storage)] {
            if let Some(s) = x {
                v = v.with(k, Value::str(s));
            }
        }
        if !self.fields.is_empty() {
            v = v.with("fields", Value::Obj(self.fields.iter().map(|(k, x)| (k.clone(), Value::str(x))).collect()));
        }
        if let Some(n) = self.updated_after {
            v = v.with("updated_after", Value::Num(n as f64));
        }
        if let Some(n) = self.updated_before {
            v = v.with("updated_before", Value::Num(n as f64));
        }
        v.with("content", Value::Bool(self.content)).with("include_trashed", Value::Bool(self.include_trashed))
    }
    pub fn from_value(v: &Value) -> Query {
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(String::from);
        Query {
            text: s("text"),
            ty: s("type"),
            project_id: s("project_id"),
            tag: s("tag"),
            status: s("status"),
            storage: s("storage"),
            fields: v.get("fields").and_then(|x| x.as_object()).map(|m| m.iter().filter_map(|(k, x)| x.as_str().map(|x| (k.clone(), x.to_string()))).collect()).unwrap_or_default(),
            updated_after: v.get("updated_after").and_then(|x| x.as_i64()).map(|n| n as u64),
            updated_before: v.get("updated_before").and_then(|x| x.as_i64()).map(|n| n as u64),
            content: v.get("content").and_then(|x| x.as_bool()).unwrap_or(false),
            include_trashed: v.get("include_trashed").and_then(|x| x.as_bool()).unwrap_or(false),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Hit {
    pub object: Object,
    pub score: u32,
    /// Plain-language reasons, e.g. "name contains 'budget'", "tag 'q3'", "related to 'Budget plan' (references)".
    pub why: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct SearchPage {
    pub hits: Vec<Hit>,
    pub total: usize,
    /// More objects exist than one search reads (`MAX_SCAN`): narrow the query.
    pub truncated: bool,
}

fn status_of(o: &Object) -> String {
    let s = o.text("status");
    if s.is_empty() {
        o.text("state").to_string()
    } else {
        s.to_string()
    }
}

fn text_mime(o: &Object) -> bool {
    let m = o.text("mime");
    m.starts_with("text/") || m == "application/json"
}

impl Workspace {
    fn matches_filters(&self, q: &Query, o: &Object) -> bool {
        if q.ty.as_ref().map(|t| *t != o.ty).unwrap_or(false) || q.tag.as_ref().map(|t| !o.tags.iter().any(|x| x == t)).unwrap_or(false) {
            return false;
        }
        if q.status.as_ref().map(|s| status_of(o) != *s).unwrap_or(false) || q.storage.as_ref().map(|s| o.text("storage") != s).unwrap_or(false) {
            return false;
        }
        if !q.include_trashed && o.ty == "file_asset" && o.text("state") == "trashed" && q.status.as_deref() != Some("trashed") {
            return false;
        }
        if q.updated_after.map(|t| o.updated_at < t).unwrap_or(false) || q.updated_before.map(|t| o.updated_at > t).unwrap_or(false) {
            return false;
        }
        q.fields.iter().all(|(k, v)| match o.fields.get(k) {
            Some(Value::Str(s)) => s == v,
            Some(Value::Num(n)) => v.parse::<f64>().map(|x| x == *n).unwrap_or(false),
            Some(Value::Bool(b)) => b.to_string() == *v,
            Some(Value::Arr(a)) => a.iter().any(|x| x.as_str() == Some(v)),
            _ => false,
        })
    }

    /// Scores one object against the words of the query. Every word must match somewhere (name, tags, fields, or file content).
    fn score(&self, q: &Query, o: &Object, words: &[String]) -> Option<(u32, Vec<String>)> {
        if words.is_empty() {
            return Some((1, vec!["matches the filters".into()]));
        }
        let name = o.name().to_lowercase();
        let mut total = 0;
        let mut why = vec![];
        let mut content: Option<String> = None;
        for w in words {
            let mut hit = 0;
            if name.contains(w.as_str()) {
                hit = 10;
                why.push(format!("name contains '{}'", w));
            } else if let Some(t) = o.tags.iter().find(|t| t.to_lowercase().contains(w.as_str())) {
                hit = 6;
                why.push(format!("tag '{}'", t));
            } else if let Some((k, _)) = o.fields.as_object().into_iter().flatten().find(|(_, v)| v.as_str().map(|s| s.to_lowercase().contains(w.as_str())).unwrap_or(false)) {
                hit = 4;
                why.push(format!("field '{}' contains '{}'", k, w));
            } else if q.content && o.ty == "file_asset" && text_mime(o) && o.fields.get("size").and_then(|x| x.as_i64()).unwrap_or(0) <= 1 << 20 {
                if content.is_none() {
                    content = Some(self.read_content(&o.id, &Scope::Workspace).ok().map(|b| String::from_utf8_lossy(&b).to_lowercase()).unwrap_or_default());
                }
                if content.as_deref().unwrap_or("").contains(w.as_str()) {
                    hit = 2;
                    why.push(format!("file content contains '{}'", w));
                }
            }
            if hit == 0 {
                return None;
            }
            total += hit;
        }
        Some((total, why))
    }

    /// Searches the workspace (or one project). Results are ordered by score, then id; `offset`/`limit` page through them.
    pub fn search(&self, q: &Query, scope: &Scope, offset: usize, limit: usize) -> Result<SearchPage, WsError> {
        let words: Vec<String> = q.text.as_deref().unwrap_or("").to_lowercase().split_whitespace().map(String::from).collect();
        let f = Filter { ty: q.ty.clone(), project_id: q.project_id.clone(), ..Default::default() };
        let (mut after, mut seen, mut truncated) = (None::<String>, 0usize, false);
        let mut hits: Vec<Hit> = vec![];
        'outer: loop {
            let page = self.list(&f, scope, after.as_deref(), 200)?;
            let Some(last) = page.last() else { break };
            after = Some(Workspace::cursor_after(&f, last));
            let full = page.len() == 200;
            for o in page {
                seen += 1;
                if seen > MAX_SCAN {
                    truncated = true;
                    break 'outer;
                }
                if !self.matches_filters(q, &o) {
                    continue;
                }
                if let Some((score, why)) = self.score(q, &o, &words) {
                    hits.push(Hit { object: o, score, why });
                }
            }
            if !full {
                break;
            }
        }
        // objects linked to the strongest direct matches come after them, with the link as the reason
        if !words.is_empty() && !hits.is_empty() {
            let mut top: Vec<&Hit> = hits.iter().collect();
            top.sort_by(|a, b| b.score.cmp(&a.score).then(a.object.id.cmp(&b.object.id)));
            let mut extra = vec![];
            for h in top.iter().take(20) {
                for e in self.relations(&h.object.id, scope)?.into_iter().take(10) {
                    let other = if e.from == h.object.id { &e.to } else { &e.from };
                    if hits.iter().any(|x| x.object.id == *other) || extra.iter().any(|x: &Hit| x.object.id == *other) {
                        continue;
                    }
                    if let Ok(o) = self.get(other, scope) {
                        if self.matches_filters(q, &o) {
                            extra.push(Hit { why: vec![format!("related to '{}' ({})", h.object.name(), e.rel)], object: o, score: 1 });
                        }
                    }
                }
            }
            hits.extend(extra);
        }
        hits.sort_by(|a, b| b.score.cmp(&a.score).then(a.object.id.cmp(&b.object.id)));
        let total = hits.len();
        Ok(SearchPage { hits: hits.into_iter().skip(offset).take(limit.clamp(1, 200)).collect(), total, truncated })
    }

    // ---- collections -----------------------------------------------------------------------------------------------------------

    pub fn create_collection(&self, actor: &Actor, name: &str, saved: Option<&Query>) -> Result<String, WsError> {
        let mut f = Value::obj().with("name", Value::str(name));
        if let Some(q) = saved {
            f = f.with("saved_query", Value::str(&json::to_string(&q.to_value())));
        }
        let label = if actor.kind == "user" { Label::UserConfirmed } else { Label::Proposed };
        Ok(self.create_object(NewObject { actor, ty: "collection", project_id: None, fields: f, tags: vec![], label, source: "collections", op_key: None })?.id)
    }

    /// Puts something in a collection. The original stays where it is.
    pub fn collection_add(&self, actor: &Actor, collection: &str, member: &str) -> Result<(), WsError> {
        self.collection_of(collection)?;
        self.get(member, &Scope::Workspace)?;
        self.link(actor, member, "member_of", collection, &Scope::Workspace).map(|_| ())
    }
    pub fn collection_remove(&self, actor: &Actor, collection: &str, member: &str) -> Result<(), WsError> {
        self.collection_of(collection)?;
        self.unlink(actor, member, "member_of", collection)
    }
    fn collection_of(&self, id: &str) -> Result<Object, WsError> {
        let o = self.get(id, &Scope::Workspace)?;
        if o.ty != "collection" {
            return invalid(format!("{} is not a collection", id));
        }
        Ok(o)
    }

    /// Members (explicit and, for a saved search, the current results) with a warning for each one that is unavailable.
    pub fn collection_members(&self, id: &str, scope: &Scope) -> Result<Vec<(Object, Option<String>)>, WsError> {
        let c = self.collection_of(id)?;
        let mut out: Vec<Object> = vec![];
        for e in self.relations(id, &Scope::Workspace)? {
            if e.rel == "member_of" && e.to == id {
                if let Ok(o) = self.get(&e.from, scope) {
                    out.push(o);
                }
            }
        }
        if let Some(q) = c.fields.get("saved_query").and_then(|x| x.as_str()).and_then(|s| json::parse(s).ok()) {
            for h in self.search(&Query::from_value(&q), scope, 0, 200)?.hits {
                if !out.iter().any(|o| o.id == h.object.id) {
                    out.push(h.object);
                }
            }
        }
        let mut res = vec![];
        for o in out {
            let warn = if o.ty == "file_asset" {
                let c = self.check_asset(&o.id, &Scope::Workspace)?;
                if c.ok {
                    None
                } else {
                    Some(format!("{}: {}", c.state, c.detail))
                }
            } else {
                None
            };
            res.push((o, warn));
        }
        Ok(res)
    }

    // ---- inbox -----------------------------------------------------------------------------------------------------------------

    /// Captures anything into the Inbox without deciding where it belongs.
    pub fn inbox_capture(&self, actor: &Actor, content: &str, source: &str, op_key: Option<&str>) -> Result<String, WsError> {
        let label = if actor.kind == "user" { Label::UserConfirmed } else { Label::Observed };
        let f = Value::obj().with("content", Value::str(content)).with("source", Value::str(source)).with("state", Value::str("new"));
        Ok(self.create_object(NewObject { actor, ty: "inbox_item", project_id: None, fields: f, tags: vec![], label, source: "inbox", op_key })?.id)
    }

    /// A suggestion (never an action): the project whose name appears in the text, or a type guessed from the wording. Confidence is
    /// stated and the reason is given; the suggestion is stored on the item, labelled inferred.
    pub fn inbox_suggest(&self, actor: &Actor, id: &str) -> Result<Object, WsError> {
        let item = self.get(id, &Scope::Workspace)?;
        if item.ty != "inbox_item" {
            return invalid(format!("{} is not an Inbox item", id));
        }
        let text = item.text("content").to_lowercase();
        let mut patch = Value::obj();
        let ty = if text.starts_with("idea") || text.contains("what if") { "idea" } else { "note" };
        patch = patch.with("suggested_type", Value::str(ty));
        let (mut conf, mut reason) = (0.4, format!("worded like a {}", ty));
        let mut best: Option<(usize, String, String)> = None;
        let f = Filter { ty: Some("project".into()), ..Default::default() };
        let mut after = None::<String>;
        loop {
            let page = self.list(&f, &Scope::Workspace, after.as_deref(), 200)?;
            let Some(l) = page.last() else { break };
            after = Some(l.id.clone());
            let full = page.len() == 200;
            for p in page {
                let n = p.name().to_lowercase();
                if p.text("status") != "archived" && n.len() >= 3 && text.contains(&n) && best.as_ref().map(|b| n.len() > b.0).unwrap_or(true) {
                    best = Some((n.len(), p.id.clone(), p.name().to_string()));
                }
            }
            if !full {
                break;
            }
        }
        if let Some((_, pid, pname)) = best {
            patch = patch.with("suggested_project", Value::str(&pid));
            conf = 0.8;
            reason = format!("the text mentions the project '{}'; {}", pname, reason);
        }
        patch = patch.with("confidence", Value::Num(conf)).with("reason", Value::str(&reason));
        self.update_object(actor, id, &patch, None, None, &Scope::Workspace)?;
        self.get(id, &Scope::Workspace)
    }

    /// Files an Inbox item as a note or idea of a project. The item is kept (state `triaged`, pointing at what it became) and the new
    /// object is linked `derived_from` it, so nothing is discarded. Retrying is safe (the same operation key).
    pub fn inbox_file(&self, actor: &Actor, id: &str, project: &str, ty: &str, source: &str) -> Result<String, WsError> {
        let item = self.get(id, &Scope::Workspace)?;
        if item.ty != "inbox_item" {
            return invalid(format!("{} is not an Inbox item", id));
        }
        if item.text("state") == "triaged" {
            return Err(WsError::Conflict(format!("already filed as {}", item.text("filed_as"))));
        }
        if !matches!(ty, "note" | "idea") {
            return invalid("an Inbox item is filed as a note or an idea (create other kinds from the filed note)");
        }
        let content = item.text("content");
        let title: String = content.lines().next().unwrap_or("").chars().take(80).collect();
        let key = format!("triage:{}", id);
        let label = if actor.kind == "user" && !source.starts_with("rule:") { Label::UserConfirmed } else { Label::Inferred };
        let new = self.create_object(NewObject {
            actor,
            ty,
            project_id: Some(project),
            fields: Value::obj().with("title", Value::str(&title)).with("content", Value::str(content)),
            tags: vec![],
            label,
            source,
            op_key: Some(&key),
        })?;
        self.link(actor, &new.id, "derived_from", id, &Scope::Workspace)?;
        self.update_object(actor, id, &Value::obj().with("state", Value::str("triaged")).with("filed_as", Value::str(&new.id)), None, None, &Scope::Workspace)?;
        Ok(new.id)
    }

    pub fn inbox_list(&self, only_new: bool, after: Option<&str>, limit: usize) -> Result<Vec<Object>, WsError> {
        let f = Filter { ty: Some("inbox_item".into()), status: None, ..Default::default() };
        let mut out = vec![];
        let mut cur = after.map(String::from);
        loop {
            let page = self.list(&f, &Scope::Workspace, cur.as_deref(), 200)?;
            let Some(l) = page.last() else { break };
            cur = Some(l.id.clone());
            let full = page.len() == 200;
            for o in page {
                if !only_new || o.text("state") == "new" {
                    out.push(o);
                    if out.len() >= limit {
                        return Ok(out);
                    }
                }
            }
            if !full {
                break;
            }
        }
        Ok(out)
    }

    // ---- rules ---------------------------------------------------------------------------------------------------------------

    /// A rule the person writes: "when an Inbox item contains X, file it as a note/idea in project P". Rules start disabled when an agent
    /// proposes them; only an enabled rule ever acts, and what it does is labelled `inferred` with the rule's id as source.
    pub fn rule_create(&self, actor: &Actor, name: &str, when_contains: &str, project: &str, ty: &str) -> Result<String, WsError> {
        if when_contains.trim().chars().count() < 3 {
            return invalid("a rule's text to look for needs at least 3 characters");
        }
        let enabled = actor.kind == "user";
        let label = if enabled { Label::UserConfirmed } else { Label::Proposed };
        let f = Value::obj()
            .with("name", Value::str(name))
            .with("when_contains", Value::str(when_contains))
            .with("then_project", Value::str(project))
            .with("then_type", Value::str(ty))
            .with("enabled", Value::Bool(enabled));
        Ok(self.create_object(NewObject { actor, ty: "rule", project_id: None, fields: f, tags: vec![], label, source: "rules", op_key: None })?.id)
    }

    pub fn rule_enable(&self, actor: &Actor, id: &str, on: bool) -> Result<(), WsError> {
        if actor.kind != "user" {
            return Err(WsError::Refused("only the person can enable a rule".into()));
        }
        self.update_object(actor, id, &Value::obj().with("enabled", Value::Bool(on)), None, None, &Scope::Workspace).map(|_| ())
    }

    /// Applies enabled rules to new Inbox items. Returns (item, new object, rule) for each filing. First matching rule (by id) wins.
    pub fn inbox_apply_rules(&self, actor: &Actor) -> Result<Vec<(String, String, String)>, WsError> {
        let rules: Vec<Object> = self
            .list(&Filter { ty: Some("rule".into()), ..Default::default() }, &Scope::Workspace, None, 200)?
            .into_iter()
            .filter(|r| r.fields.get("enabled").and_then(|x| x.as_bool()).unwrap_or(false))
            .collect();
        let mut done = vec![];
        for item in self.inbox_list(true, None, 500)? {
            let t = item.text("content").to_lowercase();
            if let Some(r) = rules.iter().find(|r| t.contains(&r.text("when_contains").to_lowercase())) {
                match self.inbox_file(actor, &item.id, r.text("then_project"), r.text("then_type"), &format!("rule:{}", r.id)) {
                    Ok(n) => done.push((item.id.clone(), n, r.id.clone())),
                    Err(WsError::Refused(_)) | Err(WsError::NotFound(_)) => {} // e.g. the project was archived: the item stays in the Inbox
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(done)
    }
}
