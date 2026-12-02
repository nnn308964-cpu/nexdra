//! Trust and sensitivity labels used by context assembly. (The old FileMemory store that lived beside these was
//! removed: durable memory is the `nexdra-memory` engine.)

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trust {
    User,
    Tool,
    ModelClaim,
}

impl Trust {
    pub fn label(&self) -> &'static str {
        match self {
            Trust::User => "user",
            Trust::Tool => "tool",
            Trust::ModelClaim => "model_claim",
        }
    }
    pub fn parse(s: &str) -> Option<Trust> {
        Some(match s {
            "user" => Trust::User,
            "tool" => Trust::Tool,
            "model_claim" => Trust::ModelClaim,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sensitivity {
    Public,
    Normal,
    Private,
    /// Never stored: memory must not become a secret store.
    Secret,
}

impl Sensitivity {
    pub fn label(&self) -> &'static str {
        match self {
            Sensitivity::Public => "public",
            Sensitivity::Normal => "normal",
            Sensitivity::Private => "private",
            Sensitivity::Secret => "secret",
        }
    }
    pub fn parse(s: &str) -> Option<Sensitivity> {
        Some(match s {
            "public" => Sensitivity::Public,
            "normal" => Sensitivity::Normal,
            "private" => Sensitivity::Private,
            "secret" => Sensitivity::Secret,
            _ => return None,
        })
    }
}
