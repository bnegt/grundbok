//! Startpunkt för `grundbok-server` (fristående HTTP-tjänst för Linux och Windows).

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use clap::Parser;
use grundbok_core::auth::hash_token;
use grundbok_core::modul::ModulRegistry;
use grundbok_core::{Db, FileStore};
use grundbok_server::events::EventBus;
use grundbok_server::{build_router, AppState};
use rand::RngCore;

#[derive(Parser)]
#[command(name = "grundbok-server", about = "Fristående bokföringstjänst med OpenAPI 3.1")]
struct Cli {
    /// Lokalt läge (binder strikt till 127.0.0.1 med Origin-skydd).
    #[arg(long, default_value_t = true)]
    local: bool,

    /// Adress att lyssna på.
    #[arg(long, default_value = "127.0.0.1:8100")]
    bind: SocketAddr,

    /// Datakatalog för SQLite-databas och kvittofiler.
    #[arg(long, default_value = "./data")]
    data_dir: PathBuf,

    /// Valfri fast tjänstetoken för betrodda klienter. Om tom genereras en slumpad token vid start.
    #[arg(long, env = "GRUNDBOK_TOKEN")]
    token: Option<String>,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt::init();
    let cli = Cli::parse();

    if cli.local && !cli.bind.ip().is_loopback() {
        anyhow::bail!("I lokalt läge (--local) får servern endast binda till 127.0.0.1 / ::1");
    }

    std::fs::create_dir_all(&cli.data_dir)?;
    let db = Db::connect_sqlite(cli.data_dir.join("grundbok.sqlite3")).await?;
    let store = FileStore::new(cli.data_dir.join("filer"))?;

    let token = cli.token.unwrap_or_else(|| {
        let mut bytes = [0u8; 24];
        rand::rngs::OsRng.fill_bytes(&mut bytes);
        format!("gb_local_{}", hex::encode(bytes))
    });

    #[allow(unused_mut)]
    let mut moduler = ModulRegistry::new();
    #[cfg(feature = "lager")]
    moduler.registrera(Arc::new(grundbok_mod_lager::LagerModul));
    moduler.init_alla(&db).await?;

    let state = Arc::new(AppState {
        db,
        store,
        moduler,
        events: EventBus::new(),
        service_token_hash: hash_token(&token),
        local_mode: cli.local,
    });

    let app = build_router(state);
    let listener = tokio::net::TcpListener::bind(cli.bind).await?;
    tracing::info!("Grundbok-server lyssnar på http://{}", cli.bind);
    tracing::info!("OpenAPI-dokumentation: http://{}/docs", cli.bind);
    if std::env::var("GRUNDBOK_TOKEN").is_err() {
        println!("Lokal start-token (Authorization: Bearer): {token}");
    }
    axum::serve(listener, app).await?;
    Ok(())
}
