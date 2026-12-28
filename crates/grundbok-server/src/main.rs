//! Startpunkt för `grundbok-server` (fristående HTTP-tjänst för Linux och Windows).

use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};
use grundbok_core::demo;
use grundbok_server::{build_router, logg, plugin, start};

#[derive(Subcommand)]
enum Kommando {
    /// Installera, uppdatera, ta bort eller lista plugin på en server.
    Plugin {
        #[command(subcommand)]
        atgard: PluginAtgard,
    },
}

#[derive(Subcommand)]
enum PluginAtgard {
    /// Installera ett plugin från GitHub (ägare/projekt eller https://github.com/ägare/projekt).
    Installera {
        repo: String,
        /// Bekräfta installation av tredjepartsplugin (utanför bnegt/*).
        #[arg(long)]
        bekrafta_tredjepart: bool,
    },
    /// Uppdatera ett installerat plugin till senaste GitHub-releasen.
    Uppdatera { namn: String },
    /// Ta bort ett installerat plugin (data behålls om inte --ta-bort-data anges).
    TaBort {
        namn: String,
        #[arg(long)]
        ta_bort_data: bool,
    },
    /// Lista installerade plugin.
    Lista,
}

#[derive(Parser)]
#[command(name = "grundbok-server", about = "Fristående bokföringstjänst med OpenAPI 3.1",
    after_help = "Miljövariabler:\n  RUST_LOG  Hur mycket som loggas: error, warn, info (standard), debug eller trace. Loggen skrivs till standard ut.")]
struct Cli {
    /// Gör ingen skillnad. Lokalt läge gäller alltid utan --server-name.
    #[arg(long, hide = true)]
    local: bool,

    /// Namnet som andra datorer når servern på genom en proxy med HTTPS, till exempel bokforing.example.se.
    /// Kan anges flera gånger. Utan det tas bara anrop från den egna datorn emot.
    #[arg(long, env = "GRUNDBOK_SERVER_NAME", value_delimiter = ',', value_parser = start::tolka_servernamn, conflicts_with = "demo")]
    server_name: Vec<String>,

    /// Adress att lyssna på. Måste vara på den egna datorn.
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

    #[command(subcommand)]
    kommando: Option<Kommando>,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    tracing_subscriber::fmt()
        .with_env_filter(logg::niva(std::env::var("RUST_LOG").ok().as_deref())?)
        .init();

    if let Some(Kommando::Plugin { atgard }) = cli.kommando {
        if cli.demo || demo::ar_demokatalog(&cli.data_dir) {
            anyhow::bail!("Plugin är avstängda i demoläget.");
        }
        let kalla = plugin::installera::GitHubKalla::default();
        match atgard {
            PluginAtgard::Lista => {
                let alla = plugin::installera::lista(&cli.data_dir)?;
                if alla.is_empty() {
                    println!("Inga plugin är installerade.");
                } else {
                    for p in alla {
                        println!("{} {} ({}) [{}]", p.namn, p.version, p.titel, p.repo);
                    }
                }
            }
            PluginAtgard::Installera { repo, bekrafta_tredjepart } => {
                let info = plugin::installera::installera(&cli.data_dir, &kalla, &repo, bekrafta_tredjepart).await?;
                println!("Installerade {} {} från {}", info.namn, info.version, info.repo);
            }
            PluginAtgard::Uppdatera { namn } => {
                let info = plugin::installera::uppdatera(&cli.data_dir, &kalla, &namn).await?;
                println!("Uppdaterade {} till {}", info.namn, info.version);
            }
            PluginAtgard::TaBort { namn, ta_bort_data } => {
                plugin::installera::ta_bort(&cli.data_dir, &namn, ta_bort_data)?;
                println!("Tog bort pluginet {namn}");
            }
        }
        return Ok(());
    }

    if !cli.bind.ip().is_loopback() {
        anyhow::bail!(
            "Grundbok lyssnar bara på den egna datorn (127.0.0.1 eller ::1), eftersom trafiken annars hade varit okrypterad. \
             Låt en proxy med HTTPS ta emot andra datorer och ange namnet med --server-name. Se manualen."
        );
    }

    // Porten tas först, så att en server som redan är igång inte får sin demo återställd
    let listener = tokio::net::TcpListener::bind(cli.bind).await?;
    let (db, store) = if cli.demo {
        demo::oppna(&cli.demo_dir, cli.aterstall_demo).await?
    } else {
        start::oppna(&cli.data_dir).await?
    };

    let token = cli.token.unwrap_or_else(start::slumpad_token);
    let data_rot = if cli.demo { &cli.demo_dir } else { &cli.data_dir };
    let state = start::tillstand(db, store, data_rot, &token, cli.server_name.clone(), Default::default()).await?;
    state.plugins.satt_grundbok_url(format!("http://{}", listener.local_addr()?));
    if !cli.demo {
        let plg = state.plugins.clone();
        let db_plg = state.db.clone();
        let dir_plg = data_rot.to_path_buf();
        tokio::spawn(async move {
            plg.starta_aktiva(&db_plg, &dir_plg).await;
        });
    }

    let app = build_router(state.clone());
    tracing::info!("Grundbok-server lyssnar på http://{}", cli.bind);
    println!("Öppna http://{} i webbläsaren", cli.bind);
    for namn in &cli.server_name {
        println!("Andra datorer når servern på https://{namn} genom din proxy");
    }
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
