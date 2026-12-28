//! Byta lösenord, och återställa ett glömt.
//!
//! Den som har glömt sitt lösenord visar i stället att hen kommer åt datakatalogen: en engångskod skrivs
//! till en fil där och anges i webbläsaren. Koden finns aldrig i ett svar eller i loggen.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::Json;
use grundbok_core::auth::hash_token;
use grundbok_core::{foretag, Fel};
use rand::Rng;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::webb::{for_manga_forsok, logga_in, losenordshash, nekat_ursprung, samma_ursprung, session_actor, SessionSvar};
use crate::{ApiResult, AppState};

const FIL: &str = "aterstall-losenord.txt";
const GILTIGHET: Duration = Duration::from_secs(15 * 60);
/// Utan tecken som är lätta att blanda ihop.
const TECKEN: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
/// Räknas ihop med inloggningsförsöken. Ett användarnamn kan inte börja så.
const FORSOK_KOD: &str = "\0kod";

struct Kod {
    text: String,
    skapad: Instant,
}

/// Återställning av lösenord. Utan katalog går det inte.
#[derive(Clone, Default)]
pub struct Aterstallning(Option<Arc<Inre>>);

struct Inre {
    fil: PathBuf,
    kod: Mutex<Option<Kod>>,
}

impl Aterstallning {
    pub fn i_katalog(katalog: &Path) -> Self {
        let katalog = std::path::absolute(katalog).unwrap_or_else(|_| katalog.to_path_buf());
        Self(Some(Arc::new(Inre { fil: katalog.join(FIL), kod: Mutex::new(None) })))
    }

    pub(crate) fn gar(&self) -> bool {
        self.0.is_some()
    }
}

impl Inre {
    /// Skriver koden till filen. En kod som fortfarande gäller behålls, så att ingen annan kan göra den ogiltig.
    fn skriv(&self, anvandare: &[String]) -> std::io::Result<()> {
        let mut kod = self.kod.lock().unwrap();
        let text = match kod.as_ref().filter(|k| k.skapad.elapsed() < GILTIGHET) {
            Some(k) => k.text.clone(),
            None => {
                let mut slump = rand::rngs::OsRng;
                let tecken: Vec<u8> = (0..12).map(|_| TECKEN[slump.gen_range(0..TECKEN.len())]).collect();
                tecken.chunks(4).map(String::from_utf8_lossy).collect::<Vec<_>>().join("-")
            }
        };
        match std::fs::remove_file(&self.fil) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let mut val = std::fs::OpenOptions::new();
        val.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut val, 0o600);
        write!(
            val.open(&self.fil)?,
            "Kod för att välja ett nytt lösenord i Grundbok:\r\n\r\n    {text}\r\n\r\n\
             Koden gäller i 15 minuter och kan användas en gång.\r\n\
             Användare: {}\r\n\r\n\
             Har du inte bett om koden kan du ta bort filen.\r\n",
            anvandare.join(", ")
        )?;
        if kod.as_ref().is_none_or(|k| k.text != text) {
            *kod = Some(Kod { text, skapad: Instant::now() });
        }
        Ok(())
    }

    fn stammer(&self, angiven: &str) -> bool {
        let ren = |s: &str| hash_token(&s.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_uppercase());
        let kod = self.kod.lock().unwrap();
        kod.as_ref().is_some_and(|k| k.skapad.elapsed() < GILTIGHET && ren(&k.text) == ren(angiven))
    }

    fn forbruka(&self) {
        *self.kod.lock().unwrap() = None;
        if let Err(e) = std::fs::remove_file(&self.fil) {
            tracing::warn!("Filen med den använda koden kunde inte tas bort: {e}");
        }
    }
}

#[derive(Deserialize, ToSchema)]
pub struct BytLosenordReq {
    pub nuvarande: String,
    pub nytt: String,
}

/// Byter den inloggade användarens lösenord. Användarens andra sessioner upphör.
#[utoipa::path(post, path = "/api/v1/auth/password", request_body = BytLosenordReq,
    responses((status = 200, body = SessionSvar), (status = 401), (status = 409), (status = 429)))]
pub(crate) async fn byt_losenord_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<BytLosenordReq>,
) -> ApiResult<Response> {
    let Some(actor) = session_actor(&state, &headers).await? else {
        return Err(Fel::obehorig("Logga in i webbläsaren för att byta lösenord").into());
    };
    if !samma_ursprung(&headers) {
        return Ok(nekat_ursprung());
    }
    let forsok = format!("\0byt{}", actor.user_id);
    if !state.sessioner.far_forsoka(&forsok) {
        return Ok(for_manga_forsok());
    }
    {
        let _en_i_taget = state.sessioner.en_i_taget().await;
        foretag::byt_losenord(&state.db, &actor, &req.nuvarande, &req.nytt).await?;
    }
    state.sessioner.lyckades(&forsok);
    logga_in(&state, &headers, actor.user_id, &losenordshash(&state, actor.user_id).await?).await
}

#[derive(Serialize, ToSchema)]
pub struct AterstallningSvar {
    /// Filen på serverns dator där koden står.
    pub fil: String,
}

fn aterstallning(state: &AppState) -> ApiResult<&Inre> {
    match state.aterstallning.0.as_deref() {
        Some(a) if state.local_mode => Ok(a),
        _ => Err(Fel::obehorig("Lösenord kan inte återställas på den här servern").into()),
    }
}

/// Skriver en engångskod till en fil i datakatalogen. Går bara i lokalt läge.
#[utoipa::path(post, path = "/api/v1/auth/recovery", responses((status = 200, body = AterstallningSvar), (status = 401)))]
pub(crate) async fn begar_kod_ep(State(state): State<Arc<AppState>>, headers: HeaderMap) -> ApiResult<Response> {
    if !samma_ursprung(&headers) {
        return Ok(nekat_ursprung());
    }
    let a = aterstallning(&state)?;
    let anvandare: Vec<String> =
        sqlx::query_scalar("SELECT anvandarnamn FROM anvandare WHERE aktiv = 1 ORDER BY anvandarnamn")
            .fetch_all(state.db.pool())
            .await
            .map_err(Fel::Databas)?;
    a.skriv(&anvandare).map_err(Fel::from)?;
    tracing::info!("En kod för att återställa lösenord har skrivits till datakatalogen");
    Ok(Json(AterstallningSvar { fil: a.fil.display().to_string() }).into_response())
}

#[derive(Deserialize, ToSchema)]
pub struct AterstallLosenordReq {
    pub kod: String,
    pub anvandarnamn: String,
    pub losenord: String,
}

/// Väljer ett nytt lösenord med koden från filen, och loggar in.
#[utoipa::path(post, path = "/api/v1/auth/recovery/password", request_body = AterstallLosenordReq,
    responses((status = 200, body = SessionSvar), (status = 401), (status = 429)))]
pub(crate) async fn aterstall_losenord_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<AterstallLosenordReq>,
) -> ApiResult<Response> {
    if !samma_ursprung(&headers) {
        return Ok(nekat_ursprung());
    }
    let a = aterstallning(&state)?;
    if !state.sessioner.far_forsoka(FORSOK_KOD) {
        return Ok(for_manga_forsok());
    }
    let id = {
        // Låset gör också att koden bara kan användas en gång
        let _en_i_taget = state.sessioner.en_i_taget().await;
        if !a.stammer(&req.kod) {
            return Err(Fel::obehorig("Koden stämmer inte eller har slutat gälla").into());
        }
        let id = foretag::aterstall_losenord(&state.db, &req.anvandarnamn, &req.losenord).await?;
        a.forbruka();
        id
    };
    state.sessioner.lyckades(FORSOK_KOD);
    // Den som har gissat fel för många gånger ska komma in med sitt nya lösenord
    state.sessioner.lyckades(req.anvandarnamn.trim());
    tracing::info!(anvandare = id, "Lösenordet är återställt med kod från datakatalogen");
    logga_in(&state, &headers, id, &losenordshash(&state, id).await?).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn koden_slutar_galla_och_filen_ar_privat() {
        let dir = tempfile::tempdir().unwrap();
        let a = Aterstallning::i_katalog(dir.path());
        let a = a.0.as_deref().unwrap();
        a.skriv(&["anna".into()]).unwrap();
        let kod = a.kod.lock().unwrap().as_ref().unwrap().text.clone();
        assert!(std::fs::read_to_string(&a.fil).unwrap().contains(&kod));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&a.fil).unwrap().permissions().mode() & 0o777, 0o600);
        }
        a.skriv(&[]).unwrap();
        assert!(a.stammer(&kod.to_lowercase().replace('-', " ")), "samma kod gäller, även skriven med små bokstäver");
        assert!(!a.stammer(""));

        let Some(gammal) = Instant::now().checked_sub(GILTIGHET) else { return };
        a.kod.lock().unwrap().as_mut().unwrap().skapad = gammal;
        assert!(!a.stammer(&kod));
        a.skriv(&[]).unwrap();
        assert!(!a.stammer(&kod), "en ny kod ersätter den gamla");
    }
}
