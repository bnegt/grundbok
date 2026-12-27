//! Exekveringskontext för företagsisolering och spårbarhet.
//!
//! Till skillnad från trådlokala globala variabler kräver varje funktion i `grundbok-core`
//! en explicit `ForetagCtx`, vilket gör att kompilatorn garanterar att inget anrop kan
//! blanda ihop data mellan företag.

use crate::types::ForetagId;

/// Vem som utför en åtgärd (hamnar i `skapad_av`, `Handelse` och `Andring`).
#[derive(Debug, Clone)]
pub struct Actor {
    pub user_id: i64,
    pub username: String,
    pub via: String,
}

impl Actor {
    pub fn new(user_id: i64, username: impl Into<String>, via: impl Into<String>) -> Self {
        Self {
            user_id,
            username: username.into(),
            via: via.into(),
        }
    }
}

/// Kontext för ett valt företag och en aktör.
#[derive(Debug, Clone)]
pub struct ForetagCtx {
    pub foretag_id: ForetagId,
    pub actor: Actor,
}

impl ForetagCtx {
    pub fn new(foretag_id: i64, actor: Actor) -> Self {
        Self {
            foretag_id: ForetagId(foretag_id),
            actor,
        }
    }

    pub fn id(&self) -> i64 {
        self.foretag_id.0
    }
}
