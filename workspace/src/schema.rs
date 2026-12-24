//! Typed schemas for workspace objects. A built-in type and a user- or AI-defined type use the SAME structure; the engine contains
//! no per-domain logic. Schemas are versioned; a new version may only extend the old one in ways that cannot invalidate stored objects.

use nexdra_kernel::json::Value;

#[derive(Debug, Clone, PartialEq)]
pub enum FieldType {
    Text,
    Number,
    /// `YYYY-MM-DD`, or an ISO time `YYYY-MM-DDTHH:MM:SSZ`.
    Date,
    Bool,
    Select(Vec<String>),
    MultiSelect(Vec<String>),
    Url,
    /// The id of another object, optionally of one named type.
    Reference(Option<String>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub name: String,
    pub ty: FieldType,
    pub required: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Schema {
    pub name: String,
    pub version: u32,
    pub fields: Vec<Field>,
    pub builtin: bool,
}

pub const MAX_FIELDS: usize = 40;
pub const MAX_TEXT: usize = 20_000;

pub fn valid_type_name(n: &str) -> bool {
    let mut c = n.chars();
    matches!(c.next(), Some(f) if f.is_ascii_lowercase()) && n.len() <= 40 && n.len() >= 2 && n.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

fn f(name: &str, ty: FieldType, required: bool) -> Field {
    Field { name: name.into(), ty, required }
}
fn sel(v: &[&str]) -> FieldType {
    FieldType::Select(v.iter().map(|s| s.to_string()).collect())
}

pub const PROJECT_STATUSES: [&str; 5] = ["planned", "active", "on_hold", "completed", "archived"];

/// The object types every workspace has. They are ordinary schemas, not special cases in the engine.
pub fn builtin() -> Vec<Schema> {
    let mk = |name: &str, fields: Vec<Field>| Schema { name: name.into(), version: 1, fields, builtin: true };
    vec![
        mk(
            "project",
            vec![
                f("name", FieldType::Text, true),
                f("purpose", FieldType::Text, false),
                f("description", FieldType::Text, false),
                f("status", sel(&PROJECT_STATUSES), true),
                f("priority", sel(&["low", "normal", "high"]), false),
                f("owner", FieldType::Text, false),
                f("target_date", FieldType::Date, false),
                f("review_interval_days", FieldType::Number, false),
            ],
        ),
        mk("folder", vec![f("name", FieldType::Text, true), f("note", FieldType::Text, false)]),
        mk("note", vec![f("title", FieldType::Text, true), f("content", FieldType::Text, false)]),
        mk("idea", vec![f("title", FieldType::Text, true), f("content", FieldType::Text, false), f("promoted_to", FieldType::Reference(None), false)]),
        mk(
            "decision",
            vec![
                f("statement", FieldType::Text, true),
                f("rationale", FieldType::Text, false),
                f("alternatives", FieldType::Text, false),
                f("status", sel(&["proposed", "accepted", "superseded", "rejected"]), true),
                f("decided_on", FieldType::Date, false),
                f("superseded_by", FieldType::Reference(Some("decision".into())), false),
            ],
        ),
        mk("task_ref", vec![f("task_id", FieldType::Text, true), f("source_system", FieldType::Text, true), f("status_snapshot", FieldType::Text, false)]),
        mk(
            "resource",
            vec![
                f("label", FieldType::Text, true),
                f("kind", FieldType::Text, true),
                f("endpoint", FieldType::Url, false),
                f("secret_ref", FieldType::Text, false),
                f("expires_on", FieldType::Date, false),
            ],
        ),
        mk("collection", vec![f("name", FieldType::Text, true), f("saved_query", FieldType::Text, false)]),
        mk(
            "file_asset",
            vec![
                f("name", FieldType::Text, true),
                f("storage", sel(&["managed", "reference"]), true),
                f("size", FieldType::Number, true),
                f("sha256", FieldType::Text, true),
                f("mime", FieldType::Text, false),
                f("folder", FieldType::Reference(Some("folder".into())), false),
                f("path", FieldType::Text, false),
                f("grant", FieldType::Text, false),
                f("state", sel(&["active", "trashed"]), true),
                f("trashed_at", FieldType::Number, false),
                f("rev", FieldType::Number, true),
            ],
        ),
        mk(
            "inbox_item",
            vec![
                f("content", FieldType::Text, true),
                f("source", FieldType::Text, false),
                f("state", sel(&["new", "triaged"]), true),
                f("suggested_type", FieldType::Text, false),
                f("suggested_project", FieldType::Reference(Some("project".into())), false),
                f("confidence", FieldType::Number, false),
                f("reason", FieldType::Text, false),
                f("filed_as", FieldType::Reference(None), false),
            ],
        ),
        mk(
            "sync_conflict",
            vec![
                f("target", FieldType::Text, true),
                f("project", FieldType::Text, false),
                f("state", sel(&["open", "resolved"]), true),
                f("loser_fields", FieldType::Text, true),
                f("loser_updated_at", FieldType::Number, false),
                f("note", FieldType::Text, false),
            ],
        ),
        mk(
            "rule",
            vec![
                f("name", FieldType::Text, true),
                f("when_contains", FieldType::Text, true),
                f("then_project", FieldType::Reference(Some("project".into())), true),
                f("then_type", sel(&["note", "idea"]), true),
                f("enabled", FieldType::Bool, true),
            ],
        ),
        mk("milestone", vec![f("title", FieldType::Text, true), f("due", FieldType::Date, false), f("status", sel(&["open", "done", "missed"]), true)]),
    ]
}

pub fn builtin_names() -> Vec<String> {
    builtin().into_iter().map(|s| s.name).collect()
}

fn valid_date(s: &str) -> bool {
    let b = s.as_bytes();
    let ymd = |b: &[u8]| b.len() == 10 && b[4] == b'-' && b[7] == b'-' && b.iter().enumerate().all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit());
    if !ymd(b.get(..10).unwrap_or(b"")) {
        return false;
    }
    let (m, d): (u32, u32) = (s[5..7].parse().unwrap_or(0), s[8..10].parse().unwrap_or(0));
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return false;
    }
    s.len() == 10 || (s.len() == 20 && b[10] == b'T' && b[13] == b':' && b[16] == b':' && b[19] == b'Z')
}

impl Schema {
    pub fn field(&self, n: &str) -> Option<&Field> {
        self.fields.iter().find(|f| f.name == n)
    }

    /// Every problem found, not only the first. `reference_ok(id, type)` says whether an object exists (and is of that type).
    pub fn validate(&self, fields: &Value, reference_ok: &dyn Fn(&str, Option<&str>) -> bool) -> Result<(), Vec<String>> {
        let mut bad = vec![];
        let Some(obj) = fields.as_object() else { return Err(vec!["fields must be an object".into()]) };
        for k in obj.keys() {
            if self.field(k).is_none() {
                bad.push(format!("'{}' is not a field of {}", k, self.name));
            }
        }
        for fd in &self.fields {
            let v = obj.get(&fd.name);
            match v {
                None | Some(Value::Null) => {
                    if fd.required {
                        bad.push(format!("{} is required", fd.name));
                    }
                }
                Some(v) => {
                    if let Err(e) = check(&fd.ty, v, reference_ok) {
                        bad.push(format!("{}: {}", fd.name, e));
                    }
                }
            }
        }
        if bad.is_empty() {
            Ok(())
        } else {
            Err(bad)
        }
    }

    /// A new version may add optional fields, add select options, and nothing else: stored objects stay valid without migration.
    pub fn can_replace_with(&self, new: &Schema) -> Result<(), String> {
        if new.version != self.version + 1 {
            return Err(format!("the next version must be {}", self.version + 1));
        }
        for old in &self.fields {
            let Some(n) = new.field(&old.name) else { return Err(format!("field '{}' cannot be removed (it would orphan stored values)", old.name)) };
            let same = match (&old.ty, &n.ty) {
                (FieldType::Select(a), FieldType::Select(b)) | (FieldType::MultiSelect(a), FieldType::MultiSelect(b)) => a.iter().all(|x| b.contains(x)),
                (a, b) => a == b,
            };
            if !same {
                return Err(format!("field '{}' cannot change its type or drop options", old.name));
            }
            if n.required && !old.required {
                return Err(format!("field '{}' cannot become required", old.name));
            }
        }
        for n in &new.fields {
            if self.field(&n.name).is_none() && n.required {
                return Err(format!("new field '{}' must be optional", n.name));
            }
        }
        Ok(())
    }

    pub fn check_definition(&self) -> Result<(), String> {
        if !valid_type_name(&self.name) {
            return Err("a type name is 2-40 characters: lowercase letters, digits and _, starting with a letter".into());
        }
        if self.fields.is_empty() || self.fields.len() > MAX_FIELDS {
            return Err(format!("a type has 1-{} fields", MAX_FIELDS));
        }
        let mut seen = std::collections::BTreeSet::new();
        for fd in &self.fields {
            if !valid_type_name(&fd.name) {
                return Err(format!("field name '{}' is not valid", fd.name));
            }
            if !seen.insert(fd.name.clone()) {
                return Err(format!("field '{}' is defined twice", fd.name));
            }
            if let FieldType::Select(o) | FieldType::MultiSelect(o) = &fd.ty {
                if o.is_empty() || o.len() > 50 || o.iter().any(|x| x.is_empty() || x.len() > 60) {
                    return Err(format!("field '{}' needs 1-50 options of up to 60 characters", fd.name));
                }
            }
        }
        Ok(())
    }

    pub fn to_value(&self) -> Value {
        Value::obj().with("name", Value::str(&self.name)).with("version", Value::Num(self.version as f64)).with("builtin", Value::Bool(self.builtin)).with(
            "fields",
            Value::Arr(
                self.fields
                    .iter()
                    .map(|fd| {
                        let (t, extra) = match &fd.ty {
                            FieldType::Text => ("text", Value::Null),
                            FieldType::Number => ("number", Value::Null),
                            FieldType::Date => ("date", Value::Null),
                            FieldType::Bool => ("bool", Value::Null),
                            FieldType::Url => ("url", Value::Null),
                            FieldType::Select(o) => ("select", Value::Arr(o.iter().map(|x| Value::str(x)).collect())),
                            FieldType::MultiSelect(o) => ("multi_select", Value::Arr(o.iter().map(|x| Value::str(x)).collect())),
                            FieldType::Reference(t) => ("reference", t.as_ref().map(|x| Value::str(x)).unwrap_or(Value::Null)),
                        };
                        Value::obj().with("name", Value::str(&fd.name)).with("type", Value::str(t)).with("required", Value::Bool(fd.required)).with("options", extra)
                    })
                    .collect(),
            ),
        )
    }

    pub fn from_value(v: &Value) -> Result<Schema, String> {
        let name = v.get("name").and_then(|x| x.as_str()).ok_or("schema needs a name")?.to_string();
        let version = v.get("version").and_then(|x| x.as_i64()).unwrap_or(1).max(1) as u32;
        let mut fields = vec![];
        for fd in v.get("fields").and_then(|x| x.as_array()).ok_or("schema needs fields")? {
            let fname = fd.get("name").and_then(|x| x.as_str()).ok_or("a field needs a name")?.to_string();
            let opts = || -> Vec<String> { fd.get("options").and_then(|o| o.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default() };
            let ty = match fd.get("type").and_then(|x| x.as_str()).ok_or("a field needs a type")? {
                "text" => FieldType::Text,
                "number" => FieldType::Number,
                "date" => FieldType::Date,
                "bool" => FieldType::Bool,
                "url" => FieldType::Url,
                "select" => FieldType::Select(opts()),
                "multi_select" => FieldType::MultiSelect(opts()),
                "reference" => FieldType::Reference(fd.get("options").and_then(|x| x.as_str()).map(String::from)),
                other => return Err(format!("unknown field type '{}'", other)),
            };
            fields.push(Field { name: fname, ty, required: fd.get("required").and_then(|x| x.as_bool()).unwrap_or(false) });
        }
        let s = Schema { name, version, fields, builtin: v.get("builtin").and_then(|x| x.as_bool()).unwrap_or(false) };
        Ok(s)
    }
}

fn check(ty: &FieldType, v: &Value, reference_ok: &dyn Fn(&str, Option<&str>) -> bool) -> Result<(), String> {
    match (ty, v) {
        (FieldType::Text, Value::Str(s)) => {
            if s.chars().count() > MAX_TEXT {
                Err(format!("text is longer than {} characters", MAX_TEXT))
            } else {
                Ok(())
            }
        }
        (FieldType::Number, Value::Num(n)) if n.is_finite() => Ok(()),
        (FieldType::Bool, Value::Bool(_)) => Ok(()),
        (FieldType::Date, Value::Str(s)) => {
            if valid_date(s) {
                Ok(())
            } else {
                Err(format!("'{}' is not a date (YYYY-MM-DD)", s))
            }
        }
        (FieldType::Url, Value::Str(s)) => {
            if (s.starts_with("https://") || s.starts_with("http://")) && !s.contains(char::is_whitespace) && s.len() <= 2000 {
                Ok(())
            } else {
                Err("not an http(s) URL".into())
            }
        }
        (FieldType::Select(o), Value::Str(s)) => {
            if o.contains(s) {
                Ok(())
            } else {
                Err(format!("'{}' is not one of {}", s, o.join(", ")))
            }
        }
        (FieldType::MultiSelect(o), Value::Arr(a)) => {
            for x in a {
                match x.as_str() {
                    Some(s) if o.iter().any(|y| y == s) => {}
                    _ => return Err(format!("every value must be one of {}", o.join(", "))),
                }
            }
            Ok(())
        }
        (FieldType::Reference(t), Value::Str(id)) => {
            if reference_ok(id, t.as_deref()) {
                Ok(())
            } else {
                Err(format!("'{}' does not refer to an existing object{}", id, t.as_ref().map(|t| format!(" of type {}", t)).unwrap_or_default()))
            }
        }
        _ => Err("wrong kind of value".into()),
    }
}
