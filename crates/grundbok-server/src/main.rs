//! Startpunkt för `grundbok-server` (fristående HTTP-tjänst för Linux och Windows).

use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::Result;
use clap::Parser;
use grundbok_core::demo;
use grundbok_server::{build_router, logg, start};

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
        start::oppna(&cli.data_dir).await?
    };

    let token = cli.token.unwrap_or_else(start::slumpad_token);
    let state = start::tillstand(db, store, if cli.demo { &cli.demo_dir } else { &cli.data_dir }, &token, cli.local, Default::default()).await?;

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
