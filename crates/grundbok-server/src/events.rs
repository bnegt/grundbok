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
            // Börjar på klockslaget, så att numren fortsätter uppåt även efter en omstart
            seq: Arc::new(AtomicU64::new(Utc::now().timestamp_millis().max(1) as u64)),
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
        // Låset hålls tills händelsen är skickad, så att historiken och strömmen får samma ordning
        let mut hist = self.history.lock().unwrap_or_else(|e| e.into_inner());
        let ev = LiveEvent {
            seq: self.seq.fetch_add(1, Ordering::Relaxed),
            foretag_id,
            event: event.into(),
            actor: actor.into(),
            timestamp: Utc::now().to_rfc3339(),
            data,
        };
        if hist.len() >= BUFFER_CAP {
            hist.pop_front();
        }
        hist.push_back(ev.clone());
        let _ = self.tx.send(ev.clone());
        ev
    }

    /// Prenumererar på händelseströmmen.
    pub fn subscribe(&self) -> broadcast::Receiver<LiveEvent> {
        self.tx.subscribe()
    }

    /// Hämtar missade händelser för ett företag efter `last_event_id`.
    pub fn replay_since(&self, foretag_id: i64, last_event_id: u64) -> ReplayResult {
        let hist = self.history.lock().unwrap_or_else(|e| e.into_inner());
        let nasta = self.seq.load(Ordering::Relaxed);
        let aldsta = hist.front().map_or(nasta, |ev| ev.seq);
        // Före bufferten, eller från före en omstart: klienten kan ha missat händelser som inte finns kvar.
        if last_event_id.saturating_add(1) < aldsta || last_event_id >= nasta {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn antal(bus: &EventBus, efter: u64) -> Option<usize> {
        match bus.replay_since(1, efter) {
            ReplayResult::Events(e) => Some(e.len()),
            ReplayResult::ResyncRequired => None,
        }
    }

    #[test]
    fn klienten_far_det_missade_eller_far_veta_att_den_ska_lasa_om() {
        let bus = EventBus::new();
        let forsta = bus.publish(1, "a", "x", Value::Null).seq;
        bus.publish(2, "annat företag", "x", Value::Null);
        let sista = bus.publish(1, "b", "x", Value::Null).seq;
        assert_eq!(antal(&bus, forsta), Some(1));
        assert_eq!(antal(&bus, sista), Some(0));
        assert_eq!(antal(&bus, sista + 10), None, "numret finns inte");
        for _ in 0..BUFFER_CAP {
            bus.publish(1, "c", "x", Value::Null);
        }
        assert_eq!(antal(&bus, forsta), None, "har fallit ur bufferten");
    }

    #[test]
    fn efter_en_omstart_ska_klienten_lasa_om() {
        let fore = EventBus::new().publish(1, "a", "x", Value::Null).seq;
        std::thread::sleep(std::time::Duration::from_millis(5));
        let bus = EventBus::new();
        assert_eq!(antal(&bus, fore), None);
        bus.publish(1, "b", "x", Value::Null);
        assert_eq!(antal(&bus, fore), None);
    }
}
