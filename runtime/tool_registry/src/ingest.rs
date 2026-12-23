//! Catalogue ingestion and recommendations (NUCS). A catalogue document (JSON text a person or a fetcher supplies) lists
//! capabilities that could be installed. It is parsed strictly, every entry is validated, and the entries are offered as
//! RECOMMENDATIONS: searchable, inspectable, never installed or run by listing or loading them. Installing stays a
//! separate, permissioned step the person approves.
//!
//! Document shape: {"source":"name","entries":[{"id","name","description","tags":[..],"transport":"stdio"|"http","install":"text shown to the person"}]}
//! This module does no network access: fetching the document is the caller's job.

use crate::catalog::{score, Bundle, CapabilitySource, Descriptor, Status};
use nexdra_kernel::json::{self, Value};

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub description: String,
    pub tags: Vec<String>,
    pub transport: String,
    pub install: String,
}

#[derive(Debug, Default)]
pub struct Ingested {
    pub source: String,
    pub entries: Vec<Entry>,
    /// Entries refused, with why. A bad entry never hides the good ones, and is never silently dropped.
    pub rejected: Vec<String>,
}

const MAX_ENTRIES: usize = 2000;
const MAX_TEXT: usize = 600;

fn valid_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Text that carries a credential in a URL (user:pass@host) or an obvious secret is refused.
fn leaks_secret(s: &str) -> bool {
    let l = s.to_lowercase();
    (l.contains("://") && l.split("://").nth(1).map(|r| r.split('/').next().unwrap_or("").contains('@')).unwrap_or(false)) || l.contains("api_key=") || l.contains("token=") || l.contains("password=")
}

pub fn parse(text: &str) -> Result<Ingested, String> {
    let v = json::parse(text).map_err(|e| format!("the catalogue is not valid JSON: {:?}", e))?;
    let source = v.get("source").and_then(|s| s.as_str()).filter(|s| valid_id(s)).ok_or("the catalogue needs a \"source\" (letters, digits, - _ .)")?.to_string();
    let list = v.get("entries").and_then(|e| e.as_array()).ok_or("the catalogue has no \"entries\" list")?;
    let mut out = Ingested { source, ..Default::default() };
    for (i, e) in list.iter().enumerate() {
        if out.entries.len() >= MAX_ENTRIES {
            out.rejected.push(format!("entry {}: more than {} entries, the rest were not read", i, MAX_ENTRIES));
            break;
        }
        let g = |k: &str| e.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
        let (id, name, description, transport, install) = (g("id"), g("name"), g("description"), g("transport"), g("install"));
        let why = if !valid_id(&id) {
            Some("bad id".to_string())
        } else if name.is_empty() || description.is_empty() {
            Some("a name and a description are required".into())
        } else if !matches!(transport.as_str(), "stdio" | "http") {
            Some("transport must be stdio or http".into())
        } else if [&name, &description, &install].iter().any(|t| t.chars().count() > MAX_TEXT) {
            Some("text too long".into())
        } else if [&name, &description, &install].iter().any(|t| leaks_secret(t)) {
            Some("it contains a credential".into())
        } else if out.entries.iter().any(|x| x.id == id) {
            Some("duplicate id".into())
        } else {
            None
        };
        match why {
            Some(w) => out.rejected.push(format!("entry {} ('{}'): {}", i, id, w)),
            None => {
                let tags = e.get("tags").and_then(|t| t.as_array()).map(|a| a.iter().filter_map(|t| t.as_str()).map(String::from).take(12).collect()).unwrap_or_default();
                out.entries.push(Entry { id, name, description, tags, transport, install });
            }
        }
    }
    Ok(out)
}

/// The recommendations of one ingested catalogue, as a capability source of kind "recommendation".
pub struct RecommendationSource {
    pub ingested: Ingested,
    /// Ids already installed (from the installed sources): they are not recommended again.
    pub installed: Vec<String>,
}

impl RecommendationSource {
    fn visible(&self) -> impl Iterator<Item = &Entry> {
        self.ingested.entries.iter().filter(|e| !self.installed.contains(&e.id))
    }
    fn descriptor(&self, e: &Entry) -> Descriptor {
        Descriptor {
            id: e.id.clone(),
            kind: "recommendation".into(),
            name: e.name.clone(),
            version: "catalogue".into(),
            summary: e.description.clone(),
            tags: e.tags.clone(),
            source: self.ingested.source.clone(),
            status: Status::Available,
            requires: vec![],
        }
    }
    /// The best matches for a need, best first; ties break by id. Read-only.
    pub fn recommend(&self, query: &str, limit: usize) -> Vec<Descriptor> {
        let mut v: Vec<(usize, Descriptor)> = self.visible().map(|e| self.descriptor(e)).map(|d| (score(&d, query), d)).filter(|(s, _)| *s > 0).collect();
        v.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.id.cmp(&b.1.id)));
        v.into_iter().take(limit).map(|(_, d)| d).collect()
    }
}

impl CapabilitySource for RecommendationSource {
    fn kind(&self) -> &str {
        "recommendation"
    }
    fn source_id(&self) -> &str {
        &self.ingested.source
    }
    fn list(&self) -> Vec<Descriptor> {
        self.visible().map(|e| self.descriptor(e)).collect()
    }
    fn inspect(&self, id: &str) -> Result<Value, String> {
        let e = self.visible().find(|e| e.id == id).ok_or_else(|| format!("no recommendation '{}'", id))?;
        Ok(Value::obj()
            .with("id", Value::str(&e.id))
            .with("name", Value::str(&e.name))
            .with("description", Value::str(&e.description))
            .with("transport", Value::str(&e.transport))
            .with("install", Value::str(&e.install))
            .with("installed", Value::Bool(false)))
    }
    /// Loading a recommendation shows it; it installs and runs nothing.
    fn load(&self, id: &str) -> Result<Bundle, String> {
        let details = self.inspect(id)?;
        Ok(Bundle {
            id: id.into(),
            kind: "recommendation".into(),
            details,
            guidance:
                "This is a suggestion from a catalogue, not an installed capability. Tell the person what it does and how it would be installed, and let them decide; installing needs their approval."
                    .into(),
            activates: vec![],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const DOC: &str = r#"{"source":"community","entries":[
      {"id":"github","name":"GitHub","description":"Work with issues and pull requests","tags":["git","issues"],"transport":"stdio","install":"npx github-mcp"},
      {"id":"files","name":"Files","description":"Read and write local files","tags":["filesystem"],"transport":"stdio","install":"npx files-mcp"},
      {"id":"bad id","name":"X","description":"y","transport":"stdio"},
      {"id":"leaky","name":"L","description":"uses https://user:pw@host/x","transport":"http","install":""},
      {"id":"github","name":"Dup","description":"again","transport":"stdio","install":""},
      {"id":"odd","name":"O","description":"d","transport":"carrier-pigeon","install":""}]}"#;

    #[test]
    fn good_entries_are_kept_and_every_bad_one_is_reported_with_its_reason() {
        let g = parse(DOC).unwrap();
        assert_eq!(g.entries.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), vec!["github", "files"]);
        assert_eq!(g.rejected.len(), 4);
        for want in ["bad id", "credential", "duplicate", "transport"] {
            assert!(g.rejected.iter().any(|r| r.contains(want)), "{}: {:?}", want, g.rejected);
        }
        assert!(parse("not json").is_err());
        assert!(parse(r#"{"entries":[]}"#).is_err(), "a catalogue must name its source");
    }
    #[test]
    fn recommendations_match_the_need_skip_what_is_installed_and_load_installs_nothing() {
        let src = RecommendationSource { ingested: parse(DOC).unwrap(), installed: vec![] };
        assert_eq!(src.recommend("pull requests on git", 3)[0].id, "github");
        assert_eq!(src.recommend("read a local file", 3)[0].id, "files");
        assert!(src.recommend("quantum teleportation", 3).is_empty());
        let b = src.load("github").unwrap();
        assert!(b.activates.is_empty(), "nothing becomes callable");
        assert!(b.guidance.contains("not an installed capability"));
        let installed = RecommendationSource { ingested: parse(DOC).unwrap(), installed: vec!["github".into()] };
        assert!(installed.recommend("pull requests", 3).iter().all(|d| d.id != "github"));
        assert!(installed.inspect("github").is_err());
    }
    #[test]
    fn two_catalogues_coexist_in_the_catalogue_as_separate_sources() {
        let c = crate::catalog::Catalog::new();
        c.add_source(std::sync::Arc::new(RecommendationSource { ingested: parse(DOC).unwrap(), installed: vec![] }));
        let other = DOC.replace("community", "vendor").replace("\"github\"", "\"gitlab\"");
        c.add_source(std::sync::Arc::new(RecommendationSource { ingested: parse(&other).unwrap(), installed: vec![] }));
        assert_eq!(c.source_ids("recommendation"), vec!["community", "vendor"]);
    }
}
