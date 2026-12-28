//! Realtidsströmmen (SSE) i `grundbok-server`.
//!
//! När APP1 kör ett kommando (t.ex. `bokfor_verifikation`) får alla anslutna klienter (APP2, UI, tjänster)
//! för samma `foretag_id` händelsen direkt över `GET /api/v1/companies/{company_id}/events`.
//! Numret är händelsens id i händelseloggen, så det missade läses därifrån, även efter en omstart.

use grundbok_core::handelselogg::Handelse;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::broadcast;

/// Har en klient missat fler händelser än så är det bättre att den läser om allt.
pub const MAX_MISSADE: usize = 512;

/// En realtidshändelse som sänds ut till prenumeranter för ett specifikt företag.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveEvent {
    /// Händelsens id i händelseloggen.
    pub seq: i64,
    pub foretag_id: i64,
    pub event: String,
    pub actor: String,
    pub timestamp: String,
    /// Kommandots svar. Tomt (`null`) för händelser som hämtats ur loggen i efterhand.
    pub data: Value,
}

impl LiveEvent {
    pub fn ur_loggen(foretag_id: i64, h: Handelse) -> Self {
        // Namnen som strömmen har haft sedan tidigare
        let event = match h.kommando.as_str() {
            "importera_bank" => "bank_importerad".to_string(),
            "ladda_upp_underlag" => "underlag_uppladdat".to_string(),
            _ => h.kommando,
        };
        Self {
            seq: h.id,
            foretag_id,
            event,
            actor: h.anvandarnamn.unwrap_or_else(|| "system".to_string()),
            timestamp: h.tid,
            data: Value::Null,
        }
    }
}

/// Skickar händelser till de klienter som är anslutna just nu.
#[derive(Clone)]
pub struct EventBus {
    tx: broadcast::Sender<LiveEvent>,
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}

impl EventBus {
    pub fn new() -> Self {
        Self { tx: broadcast::channel(MAX_MISSADE).0 }
    }

    pub fn publish(&self, ev: LiveEvent) {
        // Felet betyder bara att ingen lyssnar
        let _ = self.tx.send(ev);
    }

    /// Prenumererar på händelseströmmen.
    pub fn subscribe(&self) -> broadcast::Receiver<LiveEvent> {
        self.tx.subscribe()
    }
}
