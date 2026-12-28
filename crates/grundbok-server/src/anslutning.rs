//! Var skrivbordsprogrammet arbetar: på den här datorn eller mot en annan Grundbok-server.
//!
//! Valet görs på en egen sida i webbläsaren, på en tillfällig port. Adressen innehåller en slumpad nyckel, så att
//! ingen annan på datorn kan peka om programmet till en främmande server.

use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use axum::extract::State;
use axum::response::Response;
use axum::routing::get;
use axum::{Form, Router};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;

use crate::skrivbord::{html, skapa_katalog};
use crate::start::slumpad_token;
use crate::webb::{sida, stilmall};

const FIL: &str = "anslutning.json";
/// Så länge väntar sidan på ett val innan programmet avslutas.
const VANTETID: Duration = Duration::from_secs(30 * 60);
const SVARSTID: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Anslutning {
    /// Bokföringen ligger på den här datorn.
    #[serde(rename = "lokal")]
    Lokal,
    /// Adressen till servern, till exempel `https://bokforing.example.se`.
    #[serde(rename = "server")]
    Server(String),
}

impl Anslutning {
    /// Det sparade valet. `None` om inget är valt.
    pub fn las(katalog: &Path) -> Result<Option<Self>> {
        let fil = katalog.join(FIL);
        let text = match std::fs::read_to_string(&fil) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).with_context(|| format!("Kan inte läsa {}", fil.display())),
        };
        // En trasig fil ska inte hindra start. Då får man välja igen.
        Ok(match serde_json::from_str(&text) {
            Ok(Self::Server(s)) => tolka_adress(&s).ok().map(Self::Server),
            Ok(Self::Lokal) => Some(Self::Lokal),
            Err(_) => None,
        })
    }

    pub fn spara(&self, katalog: &Path) -> Result<()> {
        skapa_katalog(katalog)?;
        let fil = katalog.join(FIL);
        std::fs::write(&fil, serde_json::to_string(self)?).with_context(|| format!("Kan inte skriva {}", fil.display()))
    }
}

/// Serverns adress som den ska sparas. Utan `https://` läggs det till.
pub fn tolka_adress(text: &str) -> Result<String> {
    let text = text.trim();
    if text.is_empty() {
        anyhow::bail!("Skriv serverns adress");
    }
    let hel = if text.contains("://") { text.to_string() } else { format!("https://{text}") };
    let url = Url::parse(&hel).ok().filter(|u| u.host_str().is_some()).context("Adressen går inte att läsa. Skriv till exempel https://bokforing.example.se")?;
    let egen_dator = matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
    match url.scheme() {
        "https" => {}
        "http" if egen_dator => {}
        _ => anyhow::bail!("Adressen måste börja med https://, så att ingen kan läsa lösenord och bokföring på vägen"),
    }
    if url.path() != "/" || url.query().is_some() || url.fragment().is_some() || !url.username().is_empty() || url.password().is_some() {
        anyhow::bail!("Skriv bara serverns adress, utan sida eller användarnamn");
    }
    Ok(url.origin().ascii_serialization())
}

/// Frågar adressen om det är en Grundbok-server.
pub async fn kontrollera(adress: &str) -> Result<()> {
    let klient = reqwest::Client::builder().timeout(SVARSTID).redirect(reqwest::redirect::Policy::none()).build()?;
    let svar = klient.get(format!("{adress}/api/v1/auth/session")).send().await.map_err(|e| {
        // Orsaken ligger innerst, till exempel ett ogiltigt certifikat
        let mut orsak: &dyn std::error::Error = &e;
        while let Some(o) = orsak.source() {
            orsak = o;
        }
        anyhow::anyhow!("{adress} svarar inte ({orsak}). Kontrollera adressen, och att du är ansluten till rätt nät eller VPN.")
    })?;
    if svar.status() == reqwest::StatusCode::FORBIDDEN {
        anyhow::bail!("{adress} nekar anropet. Servern behöver startas med --server-name för den här adressen.");
    }
    let grundbok = svar.status().is_success()
        && svar.json::<serde_json::Value>().await.is_ok_and(|v| v.get("forsta_start").is_some());
    if !grundbok {
        anyhow::bail!("{adress} svarar, men är ingen Grundbok-server");
    }
    Ok(())
}

struct Valsida {
    /// Serverns adress i fältet, och vad som är fel med den.
    adress: String,
    fel: String,
    vald: Mutex<Option<Anslutning>>,
    klar: Notify,
}

#[derive(Deserialize)]
struct Val {
    var: String,
    #[serde(default)]
    adress: String,
}

fn formularet(adress: &str, fel: &str) -> Response {
    let server = if adress.is_empty() { "" } else { " checked" };
    let lokal = if adress.is_empty() { " checked" } else { "" };
    let fel = if fel.is_empty() { String::new() } else { format!("<p class=\"fel\" role=\"alert\">{}</p>", html(fel)) };
    sida(format!(
        "<!doctype html><html lang=\"sv\"><head><meta charset=\"utf-8\"><title>Var ska du arbeta? – Grundbok</title>\
         <meta name=\"viewport\" content=\"width=device-width\"><link rel=\"stylesheet\" href=\"style.css\"></head><body>\
         <main class=\"smal\"><p class=\"marke\">Grundbok</p><h1>Var ska du arbeta?</h1>{fel}<form method=\"post\">\
         <fieldset class=\"val\"><label><input type=\"radio\" name=\"var\" value=\"lokal\"{lokal}>På den här datorn</label>\
         <label><input type=\"radio\" name=\"var\" value=\"server\"{server}>Mot en server, tillsammans med andra</label></fieldset>\
         <div class=\"falt\"><label for=\"adress\">Serverns adress</label>\
         <input id=\"adress\" name=\"adress\" value=\"{}\" placeholder=\"https://bokforing.example.se\" autocomplete=\"url\" spellcheck=\"false\">\
         <small>Behövs bara för en server. Du får den av den som sköter servern.</small></div>\
         <button type=\"submit\">Fortsätt</button></form>\
         <p>Bokföring som redan finns på den här datorn ligger kvar om du väljer en server.</p></main></body></html>",
        html(adress)
    ))
}

async fn visa(State(s): State<Arc<Valsida>>) -> Response {
    formularet(&s.adress, &s.fel)
}

async fn valj(State(s): State<Arc<Valsida>>, Form(val): Form<Val>) -> Response {
    let vald = if val.var == "server" {
        let adress = match tolka_adress(&val.adress) {
            Ok(a) => a,
            Err(e) => return formularet(&val.adress, &e.to_string()),
        };
        if let Err(e) = kontrollera(&adress).await {
            return formularet(&adress, &e.to_string());
        }
        Anslutning::Server(adress)
    } else {
        Anslutning::Lokal
    };
    *s.vald.lock().unwrap() = Some(vald);
    s.klar.notify_one();
    sida(
        "<!doctype html><html lang=\"sv\"><head><meta charset=\"utf-8\"><title>Grundbok</title><link rel=\"stylesheet\" href=\"style.css\"></head>\
         <body><main class=\"smal\"><p class=\"marke\">Grundbok</p><h1>Klart</h1><p>Grundbok öppnas i en ny flik. Du kan stänga den här.</p>\
         <p>Vill du byta senare väljer du <b>Byt server</b> för Grundbok i programmenyn.</p></main></body></html>"
            .to_string(),
    )
}

/// Låter användaren välja i webbläsaren. `fel` är varför den sparade servern inte går att använda.
/// `None` om inget valdes i tid.
pub async fn fraga(nuvarande: Option<&str>, fel: &str, oppna: impl FnOnce(&str)) -> Result<Option<Anslutning>> {
    let listener = tokio::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).await?;
    let nyckel = slumpad_token();
    let s = Arc::new(Valsida {
        adress: nuvarande.unwrap_or_default().to_string(),
        fel: fel.to_string(),
        vald: Mutex::new(None),
        klar: Notify::new(),
    });
    let app = Router::new()
        .route(&format!("/{nyckel}/"), get(visa).post(valj))
        .route(&format!("/{nyckel}/style.css"), get(stilmall))
        .with_state(s.clone());
    oppna(&format!("http://{}/{nyckel}/", listener.local_addr()?));
    let klar = Arc::new(Notify::new());
    let (vantar, stopp) = (s.clone(), klar.clone());
    let server = axum::serve(listener, app).with_graceful_shutdown(async move {
        let _ = tokio::time::timeout(VANTETID, vantar.klar.notified()).await;
        stopp.notify_one();
    });
    tokio::select! {
        r = async { server.await } => r?,
        // Webbläsaren kan hålla en anslutning öppen. Svaret har hunnit fram då.
        () = async { klar.notified().await; tokio::time::sleep(Duration::from_secs(2)).await } => {}
    }
    let vald = s.vald.lock().unwrap().take();
    Ok(vald)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adressen_ska_vara_krypterad_och_bara_en_server() {
        for (in_, ut) in [
            ("bok.example.se", "https://bok.example.se"),
            (" https://Bok.Example.se/ ", "https://bok.example.se"),
            ("https://bok.example.se:8443", "https://bok.example.se:8443"),
            ("http://127.0.0.1:8100/", "http://127.0.0.1:8100"),
        ] {
            assert_eq!(tolka_adress(in_).unwrap(), ut, "{in_}");
        }
        for fel in ["", "http://bok.example.se", "http://192.168.1.10:8100", "ftp://bok.example.se", "file:///etc/passwd", "javascript:alert(1)",
            "https://anna@bok.example.se", "https://bok.example.se/sida", "https://bok.example.se/?a=1", "http://127.0.0.1.example.se", "https://"] {
            assert!(tolka_adress(fel).is_err(), "{fel}");
        }
    }

    #[test]
    fn valet_sparas_och_en_trasig_fil_ger_fragan_igen() {
        let dir = tempfile::tempdir().unwrap();
        let katalog = dir.path().join("ny");
        assert_eq!(Anslutning::las(&katalog).unwrap(), None);
        for val in [Anslutning::Server("https://bok.example.se".into()), Anslutning::Lokal] {
            val.spara(&katalog).unwrap();
            assert_eq!(Anslutning::las(&katalog).unwrap(), Some(val));
        }
        for trasig in ["", "{}", "{\"server\":\"http://bok.example.se\"}"] {
            std::fs::write(katalog.join(FIL), trasig).unwrap();
            assert_eq!(Anslutning::las(&katalog).unwrap(), None, "{trasig}");
        }
    }
}
