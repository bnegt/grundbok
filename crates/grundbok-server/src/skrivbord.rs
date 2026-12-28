//! Skrivbordsprogrammet `grundbok`: startar servern utan konsolfönster och öppnar webbläsaren.

use std::io::ErrorKind;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::build_router;
use crate::start::{self, Avslut};

/// Hur länge pågående anrop får bli klara när programmet avslutas.
const AVSLUTSTID: Duration = Duration::from_secs(5);
/// En server som just har startat kan behöva uppgradera databasen innan den svarar.
const SVARSTID: Duration = Duration::from_secs(20);

/// Användarens egen katalog för bokföringen.
pub fn datakatalog() -> Result<PathBuf> {
    let env = |namn: &str| std::env::var_os(namn).map(PathBuf::from).filter(|p| p.is_absolute());
    let katalog = if cfg!(windows) {
        env("LOCALAPPDATA").map(|p| p.join("Grundbok"))
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|p| p.join("Library/Application Support/Grundbok"))
    } else {
        env("XDG_DATA_HOME").or_else(|| env("HOME").map(|p| p.join(".local/share"))).map(|p| p.join("grundbok"))
    };
    katalog.context("Hittar inte din hemkatalog. Ange var bokföringen ska ligga med --data-dir.")
}

/// Skapar katalogen så att andra användare på datorn inte kan läsa den.
pub fn skapa_katalog(katalog: &Path) -> Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(katalog).with_context(|| format!("Kan inte skapa katalogen {}", katalog.display()))
}

/// Tar porten. `None` om Grundbok redan är igång där, så att bara webbläsaren behöver öppnas.
pub async fn ta_porten(adress: SocketAddr) -> Result<Option<TcpListener>> {
    match TcpListener::bind(adress).await {
        Ok(l) => Ok(Some(l)),
        Err(e) if e.kind() == ErrorKind::AddrInUse => {
            if tokio::time::timeout(SVARSTID, ar_grundbok(adress)).await.is_ok_and(|r| r.unwrap_or(false)) {
                return Ok(None);
            }
            anyhow::bail!("Ett annat program använder port {}. Avsluta det och starta Grundbok igen.", adress.port())
        }
        Err(e) => Err(e).with_context(|| format!("Grundbok kan inte starta på {adress}")),
    }
}

/// Frågar det som svarar på adressen om det är Grundbok.
async fn ar_grundbok(adress: SocketAddr) -> std::io::Result<bool> {
    let mut s = TcpStream::connect(adress).await?;
    let fraga = format!("GET /api/v1/auth/session HTTP/1.1\r\nHost: {adress}\r\nConnection: close\r\n\r\n");
    s.write_all(fraga.as_bytes()).await?;
    let mut svar = Vec::new();
    s.take(64 * 1024).read_to_end(&mut svar).await?;
    let svar = String::from_utf8_lossy(&svar);
    Ok(svar.starts_with("HTTP/1.1 200") && svar.contains("\"forsta_start\""))
}

/// Kör tills användaren avslutar från webbklienten. `redo` anropas när sidan går att öppna.
pub async fn kor(listener: TcpListener, data_dir: &Path, redo: impl FnOnce()) -> Result<()> {
    let (db, store) = start::oppna(data_dir).await?;
    let avslut = Avslut::mojligt();
    let state = start::tillstand(db.clone(), store, data_dir, &start::slumpad_token(), Vec::new(), avslut.clone()).await?;
    state.plugins.satt_grundbok_url(format!("http://{}", listener.local_addr()?));
    {
        let plg = state.plugins.clone();
        let db_plg = db.clone();
        let dir_plg = data_dir.to_path_buf();
        tokio::spawn(async move {
            plg.starta_aktiva(&db_plg, &dir_plg).await;
        });
    }
    let plugins_avslut = state.plugins.clone();
    let app = build_router(state).into_make_service_with_connect_info::<SocketAddr>();
    tracing::info!("Grundbok är igång på http://{}", listener.local_addr()?);
    redo();
    let begart = avslut.clone();
    let server = axum::serve(listener, app).with_graceful_shutdown(async move { begart.begart().await });
    tokio::select! {
        r = async { server.await } => r?,
        // En öppen ström av händelser tar aldrig slut av sig själv
        () = async { avslut.begart().await; tokio::time::sleep(AVSLUTSTID).await } => {}
    }
    plugins_avslut.stoppa_alla();
    db.pool().close().await;
    tracing::info!("Grundbok är avslutat");
    Ok(())
}

/// Öppnar en adress eller fil i användarens webbläsare.
pub fn oppna_i_webblasaren(mal: &str) {
    let mut kommando = if cfg!(windows) {
        let mut k = Command::new("rundll32.exe");
        k.arg("url.dll,FileProtocolHandler");
        k
    } else if cfg!(target_os = "macos") {
        Command::new("open")
    } else {
        Command::new("xdg-open")
    };
    let resultat = kommando.arg(mal).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    if let Err(e) = resultat {
        tracing::error!("Webbläsaren kunde inte öppnas ({e}). Öppna {mal} själv.");
    }
}

/// Text som kan läggas in i HTML, även i ett attribut.
pub(crate) fn html(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Programmet har inget fönster, så felet visas som en sida i webbläsaren.
pub fn felsida(fel: &str, logg: &Path) -> String {
    format!(
        "<!doctype html><html lang=\"sv\"><meta charset=\"utf-8\"><title>Grundbok kunde inte starta</title>\
         <style>:root{{color-scheme:light dark}}body{{font:1rem/1.5 system-ui,sans-serif;max-width:36rem;margin:12vh auto;padding:0 1rem}}</style>\
         <h1>Grundbok kunde inte starta</h1><p>{}</p><p>Mer kan stå i loggen: {}</p></html>\n",
        html(fel),
        html(&logg.display().to_string())
    )
}
