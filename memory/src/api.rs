//! Public traits: the stable surface other code programs against, so a backend can be replaced without touching
//! callers. `Engine` and `ContextManager` implement them.
use crate::context::{ContextManager, ContextRequest, Session};
use crate::engine::{Engine, EngineError, NewRecord, Record, Stored};
use crate::hybrid::{self, Response, SearchRequest};
use std::sync::Arc;

pub trait MemoryEngine: Send + Sync {
    fn put(&self, r: NewRecord) -> Result<Stored, EngineError>;
    fn get(&self, id: &str) -> Result<Option<Record>, EngineError>;
    fn search(&self, req: &SearchRequest) -> Result<Response, EngineError>;
    fn stats(&self) -> nexdra_kernel::json::Value;
}

impl MemoryEngine for Arc<Engine> {
    fn put(&self, r: NewRecord) -> Result<Stored, EngineError> {
        Engine::put(self, r)
    }
    fn get(&self, id: &str) -> Result<Option<Record>, EngineError> {
        Engine::get(self, id)
    }
    fn search(&self, req: &SearchRequest) -> Result<Response, EngineError> {
        hybrid::search(self, req)
    }
    fn stats(&self) -> nexdra_kernel::json::Value {
        Engine::stats(self)
    }
}

pub trait ContextProvider: Send + Sync {
    fn assemble(&self, req: ContextRequest) -> Result<Session, EngineError>;
}

impl ContextProvider for ContextManager {
    fn assemble(&self, req: ContextRequest) -> Result<Session, EngineError> {
        self.build(req)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::EngineConfig;
    fn use_any(m: &dyn MemoryEngine) -> usize {
        m.search(&SearchRequest::new("hello", &["global"])).map(|r| r.hits.len()).unwrap_or(99)
    }
    #[test]
    fn engine_is_usable_through_the_trait() {
        let e = Arc::new(Engine::open(&crate::util::tmp_dir("api"), EngineConfig::default()).unwrap());
        assert_eq!(use_any(&e), 0);
    }
}
