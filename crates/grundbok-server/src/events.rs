//! Realtids-kommunikationslager (SSE / pub-sub) i `grundbok-server`.
//!
//! När APP1 kör ett kommando (t.ex. `bokfor_verifikation`) får alla anslutna klienter (APP2, UI, tjänster)
//! för samma `foretag_id` händelsen direkt över `GET /api/v1/companies/{company_id}/events`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::broadcast;

/// En realtidshändelse som sänds ut till prenumeranter för ett specifikt företag.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveEvent {
    pub seq: u64,
    pub foretag_id: i64,
    pub event: String,
    pub actor: String,
    pub timestamp: String,
    pub data: Value,
}

/// Företags-isolerad in-memory broadcast-buss för SSE-klienter.
#[derive(Clone)]
pub struct EventBus {
    tx: broadcast::Sender<LiveEvent>,
    seq: Arc<AtomicU64>,
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}

impl EventBus {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(512);
        Self {
            tx,
            seq: Arc::new(AtomicU64::new(1)),
        }
    }

    /// Publicerar en händelse till alla aktiva prenumeranter.
    pub fn publish(&self, foretag_id: i64, event: impl Into<String>, actor: impl Into<String>, data: Value) -> LiveEvent {
        let ev = LiveEvent {
            seq: self.seq.fetch_add(1, Ordering::Relaxed),
            foretag_id,
            event: event.into(),
            actor: actor.into(),
            timestamp: Utc::now().to_rfc3339(),
            data,
        };
        let _ = self.tx.send(ev.clone());
        ev
    }

    /// Prenumererar på händelseströmmen.
    pub fn subscribe(&self) -> broadcast::Receiver<LiveEvent> {
        self.tx.subscribe()
    }
}
