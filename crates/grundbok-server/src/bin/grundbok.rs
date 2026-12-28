//! Grundbok för skrivbordet: servern utan konsolfönster, med gränssnittet i webbläsaren.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::fs::File;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::Result;
use clap::Parser;
use grundbok_server::{logg, skrivbord};

#[derive(Parser)]
#[command(name = "grundbok", about = "Startar Grundbok och öppnar det i webbläsaren")]
struct Cli {
    /// Var bokföringen ligger. Standard är användarens egen datakatalog.
    #[arg(long)]
    data_dir: Option<PathBuf>,

    /// Porten på den här datorn.
    #[arg(long, default_value_t = 8100)]
    port: u16,
}

const LOGG: &str = "grundbok.log";

async fn starta(adress: SocketAddr, katalog: &Path) -> Result<()> {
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
    let katalog = cli.data_dir.map_or_else(skrivbord::datakatalog, Ok);
    let resultat = match &katalog {
        Ok(k) => starta((Ipv4Addr::LOCALHOST, cli.port).into(), k).await,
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
