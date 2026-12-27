//! Realtids-kommunikationslager (SSE / pub-sub) i `grundbok-server`.
//!
//! När APP1 kör ett kommando (t.ex. `bokfor_verifikation`) får alla anslutna klienter (APP2, UI, tjänster)
//! för samma `foretag_id` händelsen direkt över `GET /api/v1/companies/{company_id}/events`.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::broadcast;

const BUFFER_CAP: usize = 512;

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

/// Resultat vid återupptagning via `Last-Event-ID`.
pub enum ReplayResult {
    /// Missade händelser i ordning (kan vara tom om klienten är ikapp).
    Events(Vec<LiveEvent>),
    /// Klientens `Last-Event-ID` har redan passerat bufferten – klienten behöver läsa om.
    ResyncRequired,
}

/// Företags-isolerad in-memory broadcast-buss för SSE-klienter med ringbuffert för `Last-Event-ID`.
#[derive(Clone)]
pub struct EventBus {
    tx: broadcast::Sender<LiveEvent>,
    seq: Arc<AtomicU64>,
    history: Arc<Mutex<VecDeque<LiveEvent>>>,
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}

impl EventBus {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(BUFFER_CAP);
        Self {
            tx,
            seq: Arc::new(AtomicU64::new(1)),
            history: Arc::new(Mutex::new(VecDeque::with_capacity(BUFFER_CAP))),
        }
    }

    /// Publicerar en händelse till alla aktiva prenumeranter och sparar den i ringbufferten.
    pub fn publish(
        &self,
        foretag_id: i64,
        event: impl Into<String>,
        actor: impl Into<String>,
        data: Value,
    ) -> LiveEvent {
        let ev = LiveEvent {
            seq: self.seq.fetch_add(1, Ordering::Relaxed),
            foretag_id,
            event: event.into(),
            actor: actor.into(),
            timestamp: Utc::now().to_rfc3339(),
            data,
        };
        if let Ok(mut hist) = self.history.lock() {
            if hist.len() >= BUFFER_CAP {
                hist.pop_front();
            }
            hist.push_back(ev.clone());
        }
        let _ = self.tx.send(ev.clone());
        ev
    }

    /// Prenumererar på händelseströmmen.
    pub fn subscribe(&self) -> broadcast::Receiver<LiveEvent> {
        self.tx.subscribe()
    }

    /// Hämtar missade händelser för ett företag efter `last_event_id`.
    pub fn replay_since(&self, foretag_id: i64, last_event_id: u64) -> ReplayResult {
        let Ok(hist) = self.history.lock() else {
            return ReplayResult::ResyncRequired;
        };
        let Some(first) = hist.front() else {
            return ReplayResult::Events(Vec::new());
        };
        // Om bufferten har slagit runt förbi last_event_id kan klienten ha missat händelser.
        if first.seq > last_event_id + 1 {
            return ReplayResult::ResyncRequired;
        }
        let missed = hist
            .iter()
            .filter(|ev| ev.foretag_id == foretag_id && ev.seq > last_event_id)
            .cloned()
            .collect();
        ReplayResult::Events(missed)
    }
}
