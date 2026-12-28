//! Grundbok för skrivbordet: servern utan konsolfönster, med gränssnittet i webbläsaren.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::fs::File;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::Result;
use clap::Parser;
use grundbok_core::demo::DATABASFIL;
use grundbok_server::anslutning::{self, Anslutning};
use grundbok_server::{logg, skrivbord};

#[derive(Parser)]
#[command(name = "grundbok", about = "Startar Grundbok och öppnar det i webbläsaren")]
struct Cli {
    /// Var bokföringen på den här datorn ligger. Standard är användarens egen datakatalog.
    #[arg(long)]
    data_dir: Option<PathBuf>,

    /// Porten på den här datorn, i stället för 8100.
    #[arg(long)]
    port: Option<u16>,

    /// Välj om du ska arbeta på den här datorn eller mot en server.
    #[arg(long, conflicts_with_all = ["data_dir", "port"])]
    valj_server: bool,

    /// Arbeta på den här datorn, utan att fråga.
    #[arg(long, conflicts_with = "valj_server")]
    lokal: bool,
}

/// Var programmet ska arbeta. Frågar i webbläsaren första gången och när den valda servern inte svarar.
/// `None` om användaren inte valde något.
async fn var_arbeta(cli: &Cli, katalog: &Path) -> Result<Option<Anslutning>> {
    if cli.lokal {
        Anslutning::Lokal.spara(katalog)?;
        return Ok(Some(Anslutning::Lokal));
    }
    if cli.port.is_some() || cli.data_dir.is_some() {
        return Ok(Some(Anslutning::Lokal));
    }
    let sparad = Anslutning::las(katalog)?;
    let mut fel = String::new();
    if !cli.valj_server {
        match &sparad {
            Some(Anslutning::Lokal) => return Ok(sparad),
            Some(Anslutning::Server(adress)) => match anslutning::kontrollera(adress).await {
                Ok(()) => return Ok(sparad),
                Err(e) => fel = e.to_string(),
            },
            // Den som redan har en bokföring här från en tidigare version behöver inte välja
            None if katalog.join(DATABASFIL).exists() => return Ok(Some(Anslutning::Lokal)),
            None => {}
        }
    }
    let nuvarande = match &sparad {
        Some(Anslutning::Server(adress)) => Some(adress.as_str()),
        _ => None,
    };
    let vald = anslutning::fraga(nuvarande, &fel, skrivbord::oppna_i_webblasaren).await?;
    if let Some(v) = &vald {
        v.spara(katalog)?;
    }
    Ok(vald)
}

const LOGG: &str = "grundbok.log";

async fn starta(cli: &Cli, katalog: &Path) -> Result<()> {
    match var_arbeta(cli, katalog).await? {
        Some(Anslutning::Lokal) => {}
        Some(Anslutning::Server(adress)) => {
            skrivbord::oppna_i_webblasaren(&format!("{adress}/"));
            return Ok(());
        }
        None => return Ok(()),
    }
    let adress = SocketAddr::from((Ipv4Addr::LOCALHOST, cli.port.unwrap_or(8100)));
    let url = format!("http://{adress}/");
    // Loggen öppnas först när porten är tagen, så att en andra start inte rör den som är igång
    let Some(listener) = skrivbord::ta_porten(adress).await? else {
        skrivbord::oppna_i_webblasaren(&url);
        return Ok(());
    };
    skrivbord::skapa_katalog(katalog)?;
    let fil = katalog.join(LOGG);
    if fil.exists() {
        std::fs::rename(&fil, katalog.join("grundbok.forra.log"))?;
    }
    tracing_subscriber::fmt()
        .with_env_filter(logg::niva(std::env::var("RUST_LOG").ok().as_deref())?)
        .with_ansi(false)
        .with_writer(Mutex::new(File::create(&fil)?))
        .init();
    skrivbord::kor(listener, katalog, || skrivbord::oppna_i_webblasaren(&url)).await
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let cli = Cli::parse();
    let katalog = cli.data_dir.clone().map_or_else(skrivbord::datakatalog, Ok);
    let resultat = match &katalog {
        Ok(k) => starta(&cli, k).await,
        Err(e) => Err(anyhow::anyhow!("{e}")),
    };
    let Err(fel) = resultat else { return std::process::ExitCode::SUCCESS };
    let fel = format!("{fel:#}");
    tracing::error!("{fel}");
    eprintln!("{fel}");
    let katalog = katalog.unwrap_or_default();
    let sida = skrivbord::felsida(&fel, &katalog.join(LOGG));
    // Går det inte att skriva i datakatalogen kan det vara just det som är felet
    let platser = [katalog.join("fel.html"), std::env::temp_dir().join(format!("grundbok-{}.html", uuid::Uuid::new_v4()))];
    if let Some(p) = platser.iter().find(|p| p.is_absolute() && std::fs::write(p, &sida).is_ok()) {
        skrivbord::oppna_i_webblasaren(&p.display().to_string());
    }
    std::process::ExitCode::FAILURE
}
