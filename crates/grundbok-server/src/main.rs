//! Startpunkt för `grundbok-server` (fristående HTTP-tjänst för Linux och Windows).

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use clap::Parser;
use grundbok_core::auth::hash_token;
use grundbok_core::modul::ModulRegistry;
use grundbok_core::{demo, Db, FileStore};
use grundbok_server::events::EventBus;
use grundbok_server::{build_router, logg, AppState};
use rand::RngCore;

#[derive(Parser)]
#[command(name = "grundbok-server", about = "Fristående bokföringstjänst med OpenAPI 3.1",
    after_help = "Miljövariabler:\n  RUST_LOG  Hur mycket som loggas: error, warn, info (standard), debug eller trace. Loggen skrivs till standard ut.")]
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

    /// Öppna demoföretaget med påhittade uppgifter i stället för den egna bokföringen. Skapas om det saknas.
    #[arg(long, conflicts_with = "data_dir")]
    demo: bool,

    /// Katalog för demon.
    #[arg(long, default_value = "./demo-data", requires = "demo")]
    demo_dir: PathBuf,

    /// Ta bort demon och skapa den på nytt.
    #[arg(long, requires = "demo")]
    aterstall_demo: bool,

    /// Valfri fast tjänstetoken för betrodda klienter. Om tom genereras en slumpad token vid start.
    #[arg(long, env = "GRUNDBOK_TOKEN")]
    token: Option<String>,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    tracing_subscriber::fmt()
        .with_env_filter(logg::niva(std::env::var("RUST_LOG").ok().as_deref())?)
        .init();

    if cli.local && !cli.bind.ip().is_loopback() {
        anyhow::bail!("I lokalt läge (--local) får servern endast binda till 127.0.0.1 / ::1");
    }

    // Porten tas först, så att en server som redan är igång inte får sin demo återställd
    let listener = tokio::net::TcpListener::bind(cli.bind).await?;
    let (db, store) = if cli.demo {
        demo::oppna(&cli.demo_dir, cli.aterstall_demo).await?
    } else {
        if demo::ar_demokatalog(&cli.data_dir) {
            anyhow::bail!("{} innehåller demodata. Starta med --demo.", cli.data_dir.display());
        }
        std::fs::create_dir_all(&cli.data_dir)?;
        let db = Db::connect_sqlite(cli.data_dir.join(demo::DATABASFIL)).await?;
        (db, FileStore::new(cli.data_dir.join(demo::FILKATALOG))?)
    };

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

    let state = Arc::new(AppState {
        db,
        store,
        moduler,
        events: EventBus::new(),
        service_token_hash: hash_token(&token),
        local_mode: cli.local,
        sessioner: Default::default(),
    });

    let app = build_router(state);
    tracing::info!("Grundbok-server lyssnar på http://{}", cli.bind);
    println!("Öppna http://{} i webbläsaren", cli.bind);
    tracing::info!("OpenAPI-dokumentation: http://{}/docs", cli.bind);
    if std::env::var("GRUNDBOK_TOKEN").is_err() {
        println!("Lokal start-token (Authorization: Bearer): {token}");
    }
    if cli.demo {
        println!("Demo med påhittade uppgifter: företag 1, användare 1 (X-Actor-Id: 1)");
        println!("Logga in i webbläsaren med {} och {}", demo::ANVANDARNAMN, demo::LOSENORD);
    }
    // Adressen behövs för att logga nekade anrop
    axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await?;
    Ok(())
}
