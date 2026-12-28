//! Det som är gemensamt när `grundbok-server` och skrivbordsprogrammet `grundbok` startar.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use grundbok_core::auth::hash_token;
use grundbok_core::modul::ModulRegistry;
use grundbok_core::{demo, Db, FileStore};
use rand::RngCore;
use tokio::sync::watch;

use crate::events::EventBus;
use crate::losenord::Aterstallning;
use crate::AppState;

/// Avslutar programmet på begäran från webbklienten. Går bara när det är startat från skrivbordet.
#[derive(Clone, Default)]
pub struct Avslut(Option<watch::Sender<bool>>);

impl Avslut {
    pub fn mojligt() -> Self {
        Self(Some(watch::Sender::new(false)))
    }

    pub(crate) fn gar(&self) -> bool {
        self.0.is_some()
    }

    pub(crate) fn begar(&self) {
        if let Some(s) = &self.0 {
            s.send_replace(true);
        }
    }

    /// Väntar tills någon har begärt det.
    pub(crate) async fn begart(&self) {
        match &self.0 {
            Some(s) => drop(s.subscribe().wait_for(|v| *v).await),
            None => std::future::pending().await,
        }
    }
}

/// Öppnar bokföringen i katalogen. En katalog med demodata nekas.
pub async fn oppna(data_dir: &Path) -> Result<(Db, FileStore)> {
    if demo::ar_demokatalog(data_dir) {
        anyhow::bail!("{} innehåller demodata. Starta med grundbok-server --demo.", data_dir.display());
    }
    std::fs::create_dir_all(data_dir)?;
    let db = Db::connect_sqlite(data_dir.join(demo::DATABASFIL)).await?;
    Ok((db, FileStore::new(data_dir.join(demo::FILKATALOG))?))
}

pub fn slumpad_token() -> String {
    let mut bytes = [0u8; 24];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    format!("gb_local_{}", hex::encode(bytes))
}

/// Startar modulerna och rensningen av händelseloggen. `data_dir` är katalogen som `db` och `store` ligger i.
pub async fn tillstand(
    db: Db,
    store: FileStore,
    data_dir: &Path,
    token: &str,
    local_mode: bool,
    avslut: Avslut,
) -> Result<Arc<AppState>> {
    #[allow(unused_mut)]
    let mut moduler = ModulRegistry::new();
    #[cfg(feature = "lager")]
    moduler.registrera(Arc::new(grundbok_mod_lager::LagerModul));
    moduler.init_alla(&db).await?;

    let logg = db.clone();
    tokio::spawn(async move {
        let mut dygn = tokio::time::interval(Duration::from_secs(24 * 60 * 60));
        loop {
            dygn.tick().await;
            match grundbok_core::handelselogg::rensa(&logg).await {
                Ok(0) => {}
                Ok(n) => tracing::info!("{n} gamla rader rensades ur händelseloggen"),
                Err(e) => tracing::warn!("Händelseloggen kunde inte rensas: {e}"),
            }
        }
    });

    Ok(Arc::new(AppState {
        db,
        store,
        moduler,
        events: EventBus::new(),
        service_token_hash: hash_token(token),
        local_mode,
        sessioner: Default::default(),
        avslut,
        aterstallning: Aterstallning::i_katalog(data_dir),
    }))
}
