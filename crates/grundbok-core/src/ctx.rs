//! Exekveringskontext för företagsisolering och spårbarhet.
//!
//! Till skillnad från trådlokala globala variabler kräver varje funktion i `grundbok-core`
//! en explicit `ForetagCtx`, vilket gör att kompilatorn garanterar att inget anrop kan
//! blanda ihop data mellan företag.

use std::sync::{Arc, OnceLock};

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
    pub(crate) kommando: Option<Arc<Kommando>>,
}

/// Ett pågående kommando. Alla dess transaktioner hör till samma rad i `handelse`.
#[derive(Debug)]
pub(crate) struct Kommando {
    pub namn: String,
    pub orsakad_av: Option<i64>,
    /// Händelsen som kommandot ångrar.
    pub angrar: Option<i64>,
    /// En provkörning. Inget som kommandot skriver sparas.
    pub prov: bool,
    /// Sätts när kommandots första transaktion har sparats.
    pub handelse_id: OnceLock<i64>,
}

impl ForetagCtx {
    pub fn new(foretag_id: i64, actor: Actor) -> Self {
        Self {
            foretag_id: ForetagId(foretag_id),
            actor,
            kommando: None,
        }
    }

    /// Samma företag och aktör, för ett nytt kommando.
    pub fn for_kommando(&self, namn: impl Into<String>) -> Self {
        self.med_kommando(namn.into(), None, None)
    }

    /// Samma företag och aktör, för något som händer till följd av det här kommandot.
    pub fn for_foljd(&self, namn: impl Into<String>) -> Self {
        self.med_kommando(namn.into(), self.handelse_id(), None)
    }

    /// Samma företag och aktör, för att ångra en händelse.
    pub(crate) fn for_angra(&self, handelse_id: i64) -> Self {
        self.med_kommando("angra_handelse".into(), None, Some(handelse_id))
    }

    /// Samma företag och aktör, för att provköra ett kommando. Transaktionerna rullas tillbaka i stället för att sparas.
    pub(crate) fn for_prov(&self, namn: impl Into<String>) -> Self {
        let kommando = Kommando {
            namn: namn.into(),
            orsakad_av: None,
            angrar: None,
            prov: true,
            handelse_id: OnceLock::new(),
        };
        Self { kommando: Some(Arc::new(kommando)), ..self.clone() }
    }

    fn med_kommando(&self, namn: String, orsakad_av: Option<i64>, angrar: Option<i64>) -> Self {
        // Det ett prov leder till är också ett prov
        let prov = self.kommando.as_ref().is_some_and(|k| k.prov);
        let kommando = Kommando { namn, orsakad_av, angrar, prov, handelse_id: OnceLock::new() };
        Self { kommando: Some(Arc::new(kommando)), ..self.clone() }
    }

    /// Kommandots rad i händelseloggen, när något har sparats.
    pub fn handelse_id(&self) -> Option<i64> {
        self.kommando.as_ref().and_then(|k| k.handelse_id.get().copied())
    }

    pub fn id(&self) -> i64 {
        self.foretag_id.0
    }
}
