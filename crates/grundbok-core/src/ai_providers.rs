//! Upptäckt av lokala AI-servrar (Ollama, Strata, LM Studio, llama.cpp, vLLM, egen server)
//! samt kopplingar och inställningar för Claude (Anthropic), ChatGPT (OpenAI) och Antigravity (Gemini).

use std::collections::HashMap;
use std::time::Duration;

use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::FromRow;

use crate::ctx::ForetagCtx;
use crate::db::Db;
use crate::foretag;
use crate::nyckelskydd::Dekryptering;
use crate::types::{Fel, Result};

/// Information om en upptäckt eller konfigurerad AI-server / leverantör.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiLeverantorInfo {
    pub id: String,
    pub namn: String,
    /// `"lokal"` eller `"moln"`
    pub plats: String,
    /// `"ollama"`, `"openai_kompatibel"`, `"anthropic"`, `"openai"`, `"gemini"`
    pub protokoll: String,
    pub url: String,
    pub tillganglig: bool,
    pub modeller: Vec<String>,
}

/// Färdiga MCP-kopplingsmallar för Claude, Codex och Antigravity (AGY).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentKopplingar {
    pub claude: Value,
    pub codex: Value,
    pub agy: Value,
}

/// Sparad inställning per leverantör för ett företag. Exponerar aldrig API-nyckeln i klartext.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiInstallningInfo {
    pub leverantor: String,
    pub bas_url: String,
    pub modell: String,
    pub har_nyckel: bool,
    pub har_env_nyckel: bool,
    #[serde(default)]
    pub nyckel_olaslig: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiOversikt {
    pub lokala: Vec<AiLeverantorInfo>,
    pub moln: Vec<AiLeverantorInfo>,
    pub agent_mcp: AgentKopplingar,
    #[serde(default)]
    pub aktiv_leverantor: String,
    #[serde(default)]
    pub aktiv_modell: String,
    #[serde(default)]
    pub installningar: Vec<AiInstallningInfo>,
}

/// Resultat från anslutningstest (`POST /ai/probe`). Exponerar aldrig någon API-nyckel.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeSvar {
    pub ok: bool,
    pub leverantor: String,
    pub protokoll: String,
    pub url: String,
    pub modeller: Vec<String>,
    pub fel: Option<String>,
}

#[derive(Debug, Clone, FromRow)]
struct SparadInstallningRad {
    leverantor: String,
    bas_url: String,
    modell: String,
    api_nyckel: String,
}

#[derive(Clone)]
struct SparadInstallning {
    leverantor: String,
    bas_url: String,
    modell: String,
    api_nyckel: Option<SecretString>,
    nyckel_olaslig: bool,
}

fn dekryptera_rad(db: &Db, foretag_id: i64, rad: SparadInstallningRad) -> SparadInstallning {
    let (api_nyckel, nyckel_olaslig) = match db
        .nyckelskydd()
        .dekryptera(foretag_id, &rad.leverantor, &rad.api_nyckel)
    {
        Dekryptering::Tom => (None, false),
        Dekryptering::Klartext(s) => (Some(s), false),
        Dekryptering::Olaslig => {
            tracing::warn!(
                foretag_id,
                leverantor = %rad.leverantor,
                "Sparad AI-nyckel kunde inte dekrypteras (t.ex. efter flytt eller återställning)"
            );
            (None, true)
        }
    };
    SparadInstallning {
        leverantor: rad.leverantor,
        bas_url: rad.bas_url,
        modell: rad.modell,
        api_nyckel,
        nyckel_olaslig,
    }
}

const CLAUDE_URL: &str = "https://api.anthropic.com";
const CLAUDE_NYCKLAR: &[&str] = &["GRUNDBOK_ANTHROPIC_KEY", "ANTHROPIC_API_KEY"];
const CLAUDE_FORVAL: &str = "claude-opus-5-6";

const OPENAI_URL: &str = "https://api.openai.com/v1";
const OPENAI_NYCKLAR: &[&str] = &["GRUNDBOK_OPENAI_KEY", "OPENAI_API_KEY"];
const OPENAI_FORVAL: &str = "gpt-4.1";

const GEMINI_URL: &str = "https://generativelanguage.googleapis.com";
const GEMINI_NYCKLAR: &[&str] = &["GRUNDBOK_GEMINI_KEY", "GEMINI_API_KEY", "GOOGLE_API_KEY"];
const GEMINI_FORVAL: &str = "gemini-2.5-pro";

/// Normaliserar leverantörsnamn och alias (`openai`/`chatgpt` -> `codex`, `gemini`/`antigravity` -> `agy`).
pub fn normalisera_leverantor(leverantor: &str) -> String {
    match leverantor.trim().to_lowercase().as_str() {
        "openai" | "chatgpt" => "codex".to_string(),
        "gemini" | "antigravity" => "agy".to_string(),
        annan => annan.to_string(),
    }
}

fn ar_moln(lev: &str) -> bool {
    matches!(lev, "claude" | "claude_batch" | "codex" | "agy")
}

/// Parsar modellnamn ur Ollama `/api/tags`-svar.
pub fn parsa_ollama_modeller(v: &Value) -> Vec<String> {
    v.get("models")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|m| m.get("name").and_then(Value::as_str).map(ToString::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// Parsar modellnamn ur OpenAI-kompatibelt `/v1/models`-svar (Strata, LM Studio, llama.cpp, vLLM m.fl.).
pub fn parsa_openai_modeller(v: &Value) -> Vec<String> {
    v.get("data")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|m| m.get("id").and_then(Value::as_str).map(ToString::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// Parsar modellnamn ur Gemini `/v1beta/models`-svar (tar bort prefixet `"models/"`).
pub fn parsa_gemini_modeller(v: &Value) -> Vec<String> {
    v.get("models")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|m| m.get("name").and_then(Value::as_str))
                .map(|s| s.strip_prefix("models/").unwrap_or(s).to_string())
                .collect()
        })
        .unwrap_or_default()
}

async fn proba_lokal(
    client: &reqwest::Client,
    id: &str,
    namn: &str,
    protokoll: &str,
    base_url: &str,
) -> AiLeverantorInfo {
    let base = base_url.trim_end_matches('/');
    let endpoint = if protokoll == "ollama" {
        format!("{base}/api/tags")
    } else if base.ends_with("/v1") {
        format!("{base}/models")
    } else {
        format!("{base}/v1/models")
    };
    let (tillganglig, modeller) = match client.get(&endpoint).send().await {
        Ok(resp) if resp.status().is_success() => match resp.json::<Value>().await {
            Ok(val) => {
                let m = if protokoll == "ollama" {
                    parsa_ollama_modeller(&val)
                } else {
                    parsa_openai_modeller(&val)
                };
                (true, m)
            }
            Err(_) => (true, Vec::new()),
        },
        _ => (false, Vec::new()),
    };
    AiLeverantorInfo {
        id: id.to_string(),
        namn: namn.to_string(),
        plats: "lokal".to_string(),
        protokoll: protokoll.to_string(),
        url: base.to_string(),
        tillganglig,
        modeller,
    }
}

/// Skannar kända lokala AI-portar (Ollama, Strata, LM Studio, llama.cpp, vLLM + ev. `GRUNDBOK_LOCAL_AI_URLS`)
/// parallellt och returnerar en lista som kan visas och väljas i UI:t.
pub async fn upptack_lokala_servrar() -> Vec<AiLeverantorInfo> {
    upptack_lokala_servrar_med(&HashMap::new()).await
}

async fn upptack_lokala_servrar_med(
    sparade: &HashMap<String, SparadInstallning>,
) -> Vec<AiLeverantorInfo> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_millis(800))
        .build()
        .unwrap_or_default();

    let url_for = |id: &str| {
        sparade
            .get(id)
            .map(|s| s.bas_url.trim())
            .filter(|u| !u.is_empty())
            .map(med_http)
            .unwrap_or_else(|| lokal_url(id))
    };

    let ollama_url = url_for("ollama");
    let strata_url = url_for("strata");
    let lmstudio_url = url_for("lmstudio");
    let vllm_url = url_for("vllm");

    let extra_urls = anpassade_lokala_urls();
    let mut extra_set = tokio::task::JoinSet::new();
    for (i, url) in extra_urls.into_iter().enumerate() {
        let c = client.clone();
        extra_set.spawn(async move {
            let id = format!("custom_{}", i + 1);
            let namn = format!("Anpassad lokal AI ({url})");
            (i, proba_lokal(&c, &id, &namn, "openai_kompatibel", &url).await)
        });
    }

    let custom_sparad = sparade
        .get("custom")
        .map(|s| s.bas_url.trim())
        .filter(|u| !u.is_empty())
        .map(med_http);

    let (ollama, strata, lmstudio, vllm) = tokio::join!(
        proba_lokal(&client, "ollama", "Ollama (lokal)", "ollama", &ollama_url),
        proba_lokal(&client, "strata", "Strata / llama.cpp (lokal)", "openai_kompatibel", &strata_url),
        proba_lokal(&client, "lmstudio", "LM Studio (lokal)", "openai_kompatibel", &lmstudio_url),
        proba_lokal(&client, "vllm", "vLLM / OpenAI-kompatibel (lokal)", "openai_kompatibel", &vllm_url),
    );

    let mut ut = vec![ollama, strata, lmstudio, vllm];
    if let Some(url) = custom_sparad {
        let mut info = proba_lokal(&client, "custom", "Egen lokal AI-server", "openai_kompatibel", &url).await;
        if !info.tillganglig {
            let alt = proba_lokal(&client, "custom", "Egen lokal AI-server", "ollama", &url).await;
            if alt.tillganglig {
                info = alt;
            }
        }
        ut.push(info);
    }

    let mut extra_res = Vec::new();
    while let Some(res) = extra_set.join_next().await {
        if let Ok(item) = res {
            extra_res.push(item);
        }
    }
    extra_res.sort_by_key(|(i, _)| *i);
    ut.extend(extra_res.into_iter().map(|(_, info)| info));
    ut
}

fn anpassade_lokala_urls() -> Vec<String> {
    std::env::var("GRUNDBOK_LOCAL_AI_URLS")
        .ok()
        .map(|extra| {
            extra
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(med_http)
                .collect()
        })
        .unwrap_or_default()
}

fn custom_url(id: &str) -> Option<String> {
    let idx = id.strip_prefix("custom_")?.parse::<usize>().ok()?;
    if idx == 0 {
        return None;
    }
    anpassade_lokala_urls().into_iter().nth(idx - 1)
}

fn ar_giltigt_custom_id(id: &str) -> bool {
    id.strip_prefix("custom_")
        .and_then(|s| s.parse::<usize>().ok())
        .is_some_and(|n| n >= 1)
}

/// Adressen till en lokal AI-server. `OLLAMA_HOST` skrivs ofta utan `http://`.
fn lokal_url(id: &str) -> String {
    let (variabel, forval) = match id {
        "strata" => ("STRATA_URL", "http://127.0.0.1:8080"),
        "lmstudio" => ("", "http://127.0.0.1:1234"),
        "vllm" => ("", "http://127.0.0.1:8000"),
        _ => ("OLLAMA_HOST", "http://127.0.0.1:11434"),
    };
    let vald = if variabel.is_empty() { None } else { std::env::var(variabel).ok() };
    med_http(vald.as_deref().map(str::trim).filter(|v| !v.is_empty()).unwrap_or(forval))
}

fn med_http(url: &str) -> String {
    let url = url.trim().trim_end_matches('/');
    if url.contains("://") {
        url.to_string()
    } else {
        format!("http://{url}")
    }
}

fn validera_bas_url(url: &str) -> Result<String> {
    let norm = med_http(url);
    if !norm.starts_with("http://") && !norm.starts_with("https://") {
        return Err(Fel::regel("Serveradressen måste börja med http:// eller https://"));
    }
    Ok(norm)
}

/// Hur en AI-server anropas vid avläsning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protokoll {
    Ollama,
    OpenAiKompatibel,
    Claude,
    OpenAi,
    Gemini,
}

/// Allt som behövs för att läsa av ett underlag med en viss leverantör och modell.
#[derive(Debug, Clone)]
pub struct Anslutning {
    pub motor: String,
    pub modell: String,
    pub url: String,
    pub protokoll: Protokoll,
    pub nyckel: Option<SecretString>,
}

/// Översätter företagets val av leverantör och modell till en anslutning för avläsning (utan databaskonfiguration).
pub fn anslutning(leverantor: &str, lokal_modell: &str, claude_modell: &str) -> Result<Anslutning> {
    bygg_anslutning(leverantor, lokal_modell, claude_modell, None)
}

/// Bygger en anslutning för företagets valda AI-leverantör, inklusive sparad serveradress och API-nyckel.
pub async fn anslutning_for_foretag(db: &Db, foretag_id: i64) -> Result<Anslutning> {
    let f = foretag::hamta_foretag(db, foretag_id).await?;
    let lev = normalisera_leverantor(&f.avlasare);
    let sok_id = if lev == "lokal" { "ollama" } else { lev.as_str() };
    let sparad: Option<SparadInstallning> = sqlx::query_as::<_, SparadInstallningRad>(
        "SELECT leverantor, bas_url, modell, api_nyckel FROM ai_installning \
         WHERE foretag_id = ? AND leverantor IN (?, ?) LIMIT 1",
    )
    .bind(foretag_id)
    .bind(&lev)
    .bind(sok_id)
    .fetch_optional(db.pool())
    .await?
    .map(|r| dekryptera_rad(db, foretag_id, r));
    bygg_anslutning(&f.avlasare, &f.lokal_modell, &f.claude_modell, sparad.as_ref())
}

fn bygg_anslutning(
    leverantor: &str,
    lokal_modell: &str,
    claude_modell: &str,
    sparad: Option<&SparadInstallning>,
) -> Result<Anslutning> {
    let lev = normalisera_leverantor(leverantor);
    let protokoll = match lev.as_str() {
        "lokal" | "ollama" => Protokoll::Ollama,
        "strata" | "lmstudio" | "vllm" | "custom" => Protokoll::OpenAiKompatibel,
        id if ar_giltigt_custom_id(id) => Protokoll::OpenAiKompatibel,
        "claude" => Protokoll::Claude,
        "codex" => Protokoll::OpenAi,
        "agy" => Protokoll::Gemini,
        "claude_batch" => {
            return Err(Fel::regel("Claude i omgångar (batch) stöds inte för avläsning ännu. Välj claude"))
        }
        annan => return Err(Fel::regel(format!("Avläsning med {annan} stöds inte ännu. Välj en annan AI-leverantör"))),
    };
    let motor = if lev == "lokal" { "ollama".to_string() } else { lev.clone() };
    let sparad_url = sparad
        .map(|s| s.bas_url.trim())
        .filter(|u| !u.is_empty())
        .map(med_http);
    let sparad_modell = sparad
        .map(|s| s.modell.trim())
        .filter(|m| !m.is_empty());
    let sparad_nyckel = sparad.and_then(|s| s.api_nyckel.clone());
    let nyckel_olaslig = sparad.is_some_and(|s| s.nyckel_olaslig);

    match protokoll {
        Protokoll::Claude => {
            let nyckel = sparad_nyckel
                .or_else(|| env_varde(CLAUDE_NYCKLAR).map(SecretString::from))
                .ok_or_else(|| {
                    if nyckel_olaslig {
                        Fel::regel("Den sparade API-nyckeln till Claude kunde inte läsas (t.ex. efter flytt eller återställning). Ange API-nyckeln igen under Företaget → AI.")
                    } else {
                        Fel::regel("Det finns ingen API-nyckel till Claude (spara nyckel i AI-inställningarna eller sätt GRUNDBOK_ANTHROPIC_KEY)")
                    }
                })?;
            let modell = sparad_modell
                .or_else(|| (!claude_modell.is_empty()).then_some(claude_modell))
                .unwrap_or(CLAUDE_FORVAL);
            Ok(Anslutning {
                motor,
                modell: modell.to_string(),
                url: sparad_url.unwrap_or_else(|| CLAUDE_URL.to_string()),
                protokoll,
                nyckel: Some(nyckel),
            })
        }
        Protokoll::OpenAi => {
            let nyckel = sparad_nyckel
                .or_else(|| env_varde(OPENAI_NYCKLAR).map(SecretString::from))
                .ok_or_else(|| {
                    if nyckel_olaslig {
                        Fel::regel("Den sparade API-nyckeln till ChatGPT / OpenAI kunde inte läsas (t.ex. efter flytt eller återställning). Ange API-nyckeln igen under Företaget → AI.")
                    } else {
                        Fel::regel("Det finns ingen API-nyckel till ChatGPT / OpenAI (spara nyckel i AI-inställningarna eller sätt GRUNDBOK_OPENAI_KEY)")
                    }
                })?;
            let modell = sparad_modell
                .or_else(|| (!claude_modell.is_empty()).then_some(claude_modell))
                .unwrap_or(OPENAI_FORVAL);
            Ok(Anslutning {
                motor,
                modell: modell.to_string(),
                url: sparad_url.unwrap_or_else(|| OPENAI_URL.to_string()),
                protokoll,
                nyckel: Some(nyckel),
            })
        }
        Protokoll::Gemini => {
            let nyckel = sparad_nyckel
                .or_else(|| env_varde(GEMINI_NYCKLAR).map(SecretString::from))
                .ok_or_else(|| {
                    if nyckel_olaslig {
                        Fel::regel("Den sparade API-nyckeln till Antigravity / Gemini kunde inte läsas (t.ex. efter flytt eller återställning). Ange API-nyckeln igen under Företaget → AI.")
                    } else {
                        Fel::regel("Det finns ingen API-nyckel till Antigravity / Gemini (spara nyckel i AI-inställningarna eller sätt GRUNDBOK_GEMINI_KEY)")
                    }
                })?;
            let modell = sparad_modell
                .or_else(|| (!claude_modell.is_empty()).then_some(claude_modell))
                .unwrap_or(GEMINI_FORVAL);
            Ok(Anslutning {
                motor,
                modell: modell.to_string(),
                url: sparad_url.unwrap_or_else(|| GEMINI_URL.to_string()),
                protokoll,
                nyckel: Some(nyckel),
            })
        }
        Protokoll::Ollama | Protokoll::OpenAiKompatibel => {
            let modell = sparad_modell
                .or_else(|| (!lokal_modell.is_empty()).then_some(lokal_modell))
                .ok_or_else(|| Fel::regel("Välj först en AI-leverantör och modell med valj_ai_leverantor"))?;
            let url = if let Some(u) = sparad_url {
                u
            } else if motor == "custom" {
                return Err(Fel::regel("Ange serveradress för egen lokal AI-server i AI-inställningarna"));
            } else if ar_giltigt_custom_id(&motor) {
                custom_url(&motor).ok_or_else(|| {
                    Fel::regel(format!(
                        "Anpassad lokal AI '{motor}' finns inte i GRUNDBOK_LOCAL_AI_URLS"
                    ))
                })?
            } else {
                lokal_url(&motor)
            };
            Ok(Anslutning {
                url,
                motor,
                modell: modell.to_string(),
                protokoll,
                nyckel: sparad_nyckel,
            })
        }
    }
}

fn env_varde(namn: &[&str]) -> Option<String> {
    namn.iter()
        .filter_map(|k| std::env::var(k).ok())
        .map(|v| v.trim().to_string())
        .find(|v| !v.is_empty())
}

/// Bygger färdiga MCP-konfigurationsblock för Claude, Codex och Antigravity (AGY).
pub fn agent_mcp_konfig(server_url: &str, company_id: i64) -> AgentKopplingar {
    let mcp_entry = json!({
        "command": "grundbok-mcp",
        "args": ["--url", server_url, "--company-id", company_id.to_string()],
        "env": {
            "GRUNDBOK_TOKEN": "<din-api-nyckel-med-las-och-forslag>"
        }
    });
    AgentKopplingar {
        claude: json!({ "mcpServers": { "grundbok": mcp_entry } }),
        codex: json!({ "mcp_servers": { "grundbok": mcp_entry } }),
        agy: json!({ "mcpServers": { "grundbok": mcp_entry } }),
    }
}

fn env_modeller(variabel: &str) -> Option<Vec<String>> {
    let raw = std::env::var(variabel).ok()?;
    let lista: Vec<String> = raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect();
    if lista.is_empty() { None } else { Some(lista) }
}

async fn hamta_moln_modeller(
    client: &reqwest::Client,
    protokoll: &str,
    base_url: &str,
    nyckel: Option<&str>,
    env_override: &str,
    fallback: &[&str],
) -> Vec<String> {
    if let Some(egna) = env_modeller(env_override) {
        return egna;
    }
    if let Some(key) = nyckel {
        let base = base_url.trim_end_matches('/');
        let req = match protokoll {
            "anthropic" => Some(
                client
                    .get(format!("{base}/v1/models"))
                    .header("x-api-key", key)
                    .header("anthropic-version", "2023-06-01"),
            ),
            "openai" => {
                let endpoint = if base.ends_with("/v1") {
                    format!("{base}/models")
                } else {
                    format!("{base}/v1/models")
                };
                Some(client.get(endpoint).bearer_auth(key))
            }
            "gemini" => Some(
                client
                    .get(format!("{base}/v1beta/models"))
                    .header("x-goog-api-key", key),
            ),
            _ => None,
        };
        if let Some(rb) = req {
            if let Ok(resp) = rb.send().await {
                if resp.status().is_success() {
                    if let Ok(val) = resp.json::<Value>().await {
                        let modeller = if protokoll == "gemini" {
                            parsa_gemini_modeller(&val)
                        } else {
                            parsa_openai_modeller(&val)
                        };
                        if !modeller.is_empty() {
                            return modeller;
                        }
                    }
                }
            }
        }
    }
    fallback.iter().map(|s| (*s).to_string()).collect()
}

/// Hämtar molnleverantörer med aktuell modellista från leverantörernas API:er (när nyckel finns)
/// eller via `GRUNDBOK_*_MODELS`, med aktuella standardlistor som reserv.
pub async fn upptack_moln_leverantorer() -> Vec<AiLeverantorInfo> {
    upptack_moln_leverantorer_med(&HashMap::new()).await
}

async fn upptack_moln_leverantorer_med(
    sparade: &HashMap<String, SparadInstallning>,
) -> Vec<AiLeverantorInfo> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_millis(1500))
        .build()
        .unwrap_or_default();

    let nyckel_for = |id: &str, env_namn: &[&str]| -> Option<SecretString> {
        sparade
            .get(id)
            .and_then(|s| s.api_nyckel.clone())
            .or_else(|| env_varde(env_namn).map(SecretString::from))
    };
    let url_for = |id: &str, forval: &str| -> String {
        sparade
            .get(id)
            .map(|s| s.bas_url.trim())
            .filter(|u| !u.is_empty())
            .map(med_http)
            .unwrap_or_else(|| forval.to_string())
    };

    let claude_key = nyckel_for("claude", CLAUDE_NYCKLAR);
    let openai_key = nyckel_for("codex", OPENAI_NYCKLAR);
    let gemini_key = nyckel_for("agy", GEMINI_NYCKLAR);

    let claude_url = url_for("claude", CLAUDE_URL);
    let openai_url = url_for("codex", OPENAI_URL);
    let gemini_url = url_for("agy", GEMINI_URL);

    let (claude_m, openai_m, gemini_m) = tokio::join!(
        hamta_moln_modeller(
            &client,
            "anthropic",
            &claude_url,
            claude_key.as_ref().map(ExposeSecret::expose_secret),
            "GRUNDBOK_CLAUDE_MODELS",
            &[CLAUDE_FORVAL, "claude-sonnet-5-6", "claude-haiku-5-5"],
        ),
        hamta_moln_modeller(
            &client,
            "openai",
            &openai_url,
            openai_key.as_ref().map(ExposeSecret::expose_secret),
            "GRUNDBOK_OPENAI_MODELS",
            &[OPENAI_FORVAL, "gpt-4.1-mini", "o4-mini"],
        ),
        hamta_moln_modeller(
            &client,
            "gemini",
            &gemini_url,
            gemini_key.as_ref().map(ExposeSecret::expose_secret),
            "GRUNDBOK_GEMINI_MODELS",
            &[GEMINI_FORVAL, "gemini-2.5-flash"],
        ),
    );

    vec![
        AiLeverantorInfo {
            id: "claude".to_string(),
            namn: "Claude (Anthropic)".to_string(),
            plats: "moln".to_string(),
            protokoll: "anthropic".to_string(),
            url: claude_url,
            tillganglig: claude_key.is_some(),
            modeller: claude_m,
        },
        AiLeverantorInfo {
            id: "codex".to_string(),
            namn: "ChatGPT / OpenAI".to_string(),
            plats: "moln".to_string(),
            protokoll: "openai".to_string(),
            url: openai_url,
            tillganglig: openai_key.is_some(),
            modeller: openai_m,
        },
        AiLeverantorInfo {
            id: "agy".to_string(),
            namn: "Antigravity / Gemini API".to_string(),
            plats: "moln".to_string(),
            protokoll: "gemini".to_string(),
            url: gemini_url,
            tillganglig: gemini_key.is_some(),
            modeller: gemini_m,
        },
    ]
}

async fn ladda_sparade(db: &Db, foretag_id: i64) -> Result<HashMap<String, SparadInstallning>> {
    let rader: Vec<SparadInstallningRad> = sqlx::query_as(
        "SELECT leverantor, bas_url, modell, api_nyckel FROM ai_installning WHERE foretag_id = ? ORDER BY leverantor",
    )
    .bind(foretag_id)
    .fetch_all(db.pool())
    .await?;
    Ok(rader
        .into_iter()
        .map(|r| {
            let s = dekryptera_rad(db, foretag_id, r);
            (s.leverantor.clone(), s)
        })
        .collect())
}

fn har_env_nyckel_for(lev: &str) -> bool {
    match lev {
        "claude" => env_varde(CLAUDE_NYCKLAR).is_some(),
        "codex" => env_varde(OPENAI_NYCKLAR).is_some(),
        "agy" => env_varde(GEMINI_NYCKLAR).is_some(),
        _ => false,
    }
}

/// Komplett AI-översikt utan företagets databasinställningar.
pub async fn oversikt(server_url: &str, company_id: i64) -> AiOversikt {
    let (lokala, moln) = tokio::join!(upptack_lokala_servrar(), upptack_moln_leverantorer());
    AiOversikt {
        lokala,
        moln,
        agent_mcp: agent_mcp_konfig(server_url, company_id),
        aktiv_leverantor: String::new(),
        aktiv_modell: String::new(),
        installningar: Vec::new(),
    }
}

/// Komplett AI-översikt för ett företag (upptäckta lokala servrar + molnleverantörer + sparade inställningar).
pub async fn oversikt_for_foretag(db: &Db, server_url: &str, foretag_id: i64) -> Result<AiOversikt> {
    let f = foretag::hamta_foretag(db, foretag_id).await?;
    let sparade = ladda_sparade(db, foretag_id).await?;
    let (lokala, moln) = tokio::join!(
        upptack_lokala_servrar_med(&sparade),
        upptack_moln_leverantorer_med(&sparade),
    );
    let aktiv_lev = normalisera_leverantor(&f.avlasare);
    let aktiv_lev = if aktiv_lev == "lokal" { "ollama".to_string() } else { aktiv_lev };
    let aktiv_modell = sparade
        .get(&aktiv_lev)
        .map(|s| s.modell.trim().to_string())
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| {
            if ar_moln(&aktiv_lev) {
                f.claude_modell.clone()
            } else {
                f.lokal_modell.clone()
            }
        });
    let mut installningar: Vec<AiInstallningInfo> = sparade
        .values()
        .map(|s| AiInstallningInfo {
            leverantor: s.leverantor.clone(),
            bas_url: s.bas_url.clone(),
            modell: s.modell.clone(),
            har_nyckel: s.api_nyckel.is_some(),
            har_env_nyckel: har_env_nyckel_for(&s.leverantor),
            nyckel_olaslig: s.nyckel_olaslig,
        })
        .collect();
    for lev in ["claude", "codex", "agy"] {
        if !sparade.contains_key(lev) && har_env_nyckel_for(lev) {
            installningar.push(AiInstallningInfo {
                leverantor: lev.to_string(),
                bas_url: String::new(),
                modell: String::new(),
                har_nyckel: false,
                har_env_nyckel: true,
                nyckel_olaslig: false,
            });
        }
    }
    installningar.sort_by(|a, b| a.leverantor.cmp(&b.leverantor));
    Ok(AiOversikt {
        lokala,
        moln,
        agent_mcp: agent_mcp_konfig(server_url, foretag_id),
        aktiv_leverantor: aktiv_lev,
        aktiv_modell,
        installningar,
    })
}

/// Provar anslutningen till en lokal eller molnbaserad AI-leverantör och listar tillgängliga modeller.
pub async fn proba_leverantor(
    db: &Db,
    foretag_id: i64,
    leverantor: &str,
    bas_url: Option<&str>,
    api_nyckel: Option<&str>,
) -> Result<ProbeSvar> {
    let lev = normalisera_leverantor(leverantor);
    let giltig = matches!(
        lev.as_str(),
        "lokal" | "ollama" | "strata" | "lmstudio" | "vllm" | "custom" | "claude" | "codex" | "agy"
    ) || custom_url(&lev).is_some();
    if !giltig {
        return Err(Fel::regel(format!("Okänd AI-leverantör: {leverantor}")));
    }
    let lev = if lev == "lokal" { "ollama".to_string() } else { lev };
    let sparade = ladda_sparade(db, foretag_id).await?;
    let sparad = sparade.get(&lev);

    let url = if let Some(u) = bas_url.map(str::trim).filter(|u| !u.is_empty()) {
        validera_bas_url(u)?
    } else if let Some(u) = sparad.map(|s| s.bas_url.trim()).filter(|u| !u.is_empty()) {
        med_http(u)
    } else {
        match lev.as_str() {
            "claude" => CLAUDE_URL.to_string(),
            "codex" => OPENAI_URL.to_string(),
            "agy" => GEMINI_URL.to_string(),
            "custom" => return Err(Fel::regel("Ange en serveradress att prova")),
            id if ar_giltigt_custom_id(id) => custom_url(id).ok_or_else(|| {
                Fel::regel(format!("Anpassad lokal AI '{id}' finns inte i GRUNDBOK_LOCAL_AI_URLS"))
            })?,
            id => lokal_url(id),
        }
    };

    let nyckel: Option<SecretString> = api_nyckel
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .map(|k| SecretString::from(k.to_string()))
        .or_else(|| sparad.and_then(|s| s.api_nyckel.clone()))
        .or_else(|| match lev.as_str() {
            "claude" => env_varde(CLAUDE_NYCKLAR).map(SecretString::from),
            "codex" => env_varde(OPENAI_NYCKLAR).map(SecretString::from),
            "agy" => env_varde(GEMINI_NYCKLAR).map(SecretString::from),
            _ => None,
        });

    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(5))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap_or_default();

    let base = url.trim_end_matches('/');
    match lev.as_str() {
        "claude" | "codex" | "agy" => {
            let Some(key) = nyckel else {
                let fel = if sparad.is_some_and(|s| s.nyckel_olaslig) {
                    "Den sparade API-nyckeln kunde inte läsas (t.ex. efter flytt eller återställning). Ange den igen."
                } else {
                    "Ingen API-nyckel angiven eller sparad"
                };
                return Ok(ProbeSvar {
                    ok: false,
                    leverantor: lev.clone(),
                    protokoll: match lev.as_str() {
                        "claude" => "anthropic",
                        "codex" => "openai",
                        _ => "gemini",
                    }
                    .to_string(),
                    url: base.to_string(),
                    modeller: Vec::new(),
                    fel: Some(fel.to_string()),
                });
            };
            let (protokoll, req) = match lev.as_str() {
                "claude" => (
                    "anthropic",
                    client
                        .get(format!("{base}/v1/models"))
                        .header("x-api-key", key.expose_secret())
                        .header("anthropic-version", "2023-06-01"),
                ),
                "codex" => {
                    let ep = if base.ends_with("/v1") {
                        format!("{base}/models")
                    } else {
                        format!("{base}/v1/models")
                    };
                    ("openai", client.get(ep).bearer_auth(key.expose_secret()))
                }
                _ => (
                    "gemini",
                    client
                        .get(format!("{base}/v1beta/models"))
                        .header("x-goog-api-key", key.expose_secret()),
                ),
            };
            match req.send().await {
                Ok(resp) if resp.status().is_success() => {
                    let modeller = resp
                        .json::<Value>()
                        .await
                        .ok()
                        .map(|v| {
                            if protokoll == "gemini" {
                                parsa_gemini_modeller(&v)
                            } else {
                                parsa_openai_modeller(&v)
                            }
                        })
                        .unwrap_or_default();
                    Ok(ProbeSvar {
                        ok: true,
                        leverantor: lev,
                        protokoll: protokoll.to_string(),
                        url: base.to_string(),
                        modeller,
                        fel: None,
                    })
                }
                Ok(resp) => Ok(ProbeSvar {
                    ok: false,
                    leverantor: lev,
                    protokoll: protokoll.to_string(),
                    url: base.to_string(),
                    modeller: Vec::new(),
                    fel: Some(match resp.status().as_u16() {
                        401 | 403 => "API-nyckeln godtogs inte".to_string(),
                        kod => format!("Servern svarade med HTTP {kod}"),
                    }),
                }),
                Err(_) => Ok(ProbeSvar {
                    ok: false,
                    leverantor: lev,
                    protokoll: protokoll.to_string(),
                    url: base.to_string(),
                    modeller: Vec::new(),
                    fel: Some("Ingen kontakt med servern".to_string()),
                }),
            }
        }
        "ollama" => {
            let info = proba_lokal(&client, "ollama", "Ollama", "ollama", base).await;
            Ok(ProbeSvar {
                ok: info.tillganglig,
                leverantor: lev,
                protokoll: "ollama".to_string(),
                url: info.url,
                modeller: info.modeller,
                fel: (!info.tillganglig).then(|| "Ingen kontakt med Ollama på adressen".to_string()),
            })
        }
        _ => {
            let mut info = proba_lokal(&client, &lev, "Lokal AI", "openai_kompatibel", base).await;
            if !info.tillganglig && lev == "custom" {
                let alt = proba_lokal(&client, &lev, "Lokal AI", "ollama", base).await;
                if alt.tillganglig {
                    info = alt;
                }
            }
            Ok(ProbeSvar {
                ok: info.tillganglig,
                leverantor: lev,
                protokoll: info.protokoll,
                url: info.url,
                modeller: info.modeller,
                fel: (!info.tillganglig).then(|| "Ingen kontakt med servern på adressen".to_string()),
            })
        }
    }
}

/// Sparar företagets val av AI-leverantör och modell (utan att ändra sparad URL eller API-nyckel).
pub async fn valj_leverantor(
    db: &Db,
    ctx: &ForetagCtx,
    leverantor: &str,
    modell: &str,
) -> Result<()> {
    spara_installning(db, ctx, leverantor, modell, None, None, false).await
}

/// Sparar företagets val av AI-leverantör, modell samt valfri egen bas-URL och API-nyckel.
///
/// Om `api_nyckel` är `None` och `rensa_nyckel` är `false` behålls eventuell tidigare sparad nyckel.
pub async fn spara_installning(
    db: &Db,
    ctx: &ForetagCtx,
    leverantor: &str,
    modell: &str,
    bas_url: Option<&str>,
    api_nyckel: Option<&str>,
    rensa_nyckel: bool,
) -> Result<()> {
    let lev = normalisera_leverantor(leverantor);
    let giltig = matches!(
        lev.as_str(),
        "lokal" | "ollama" | "strata" | "lmstudio" | "vllm" | "custom" | "claude" | "claude_batch" | "codex" | "agy"
    ) || custom_url(&lev).is_some();
    if !giltig {
        return Err(Fel::regel(format!("Okänd AI-leverantör: {leverantor}")));
    }
    let sparad_lev = if lev == "lokal" { "ollama".to_string() } else { lev.clone() };
    let modell_ren = modell.trim();

    let ny_url = match bas_url {
        Some(u) if !u.trim().is_empty() => Some(validera_bas_url(u)?),
        Some(_) => Some(String::new()),
        None => None,
    };

    let befintlig: Option<SparadInstallningRad> = sqlx::query_as(
        "SELECT leverantor, bas_url, modell, api_nyckel FROM ai_installning WHERE foretag_id = ? AND leverantor = ?",
    )
    .bind(ctx.id())
    .bind(&sparad_lev)
    .fetch_optional(db.pool())
    .await?;

    let slutlig_url = match ny_url {
        Some(u) => u,
        None => befintlig.as_ref().map(|b| b.bas_url.clone()).unwrap_or_default(),
    };
    if sparad_lev == "custom" && slutlig_url.is_empty() {
        return Err(Fel::regel("Ange serveradress för egen lokal AI-server"));
    }

    let slutlig_nyckel = if rensa_nyckel {
        String::new()
    } else if let Some(k) = api_nyckel.map(str::trim).filter(|k| !k.is_empty()) {
        db.nyckelskydd().kryptera(ctx.id(), &sparad_lev, k)?
    } else {
        befintlig.as_ref().map(|b| b.api_nyckel.clone()).unwrap_or_default()
    };

    let mut tx = db.begin_handelse(ctx, "valj_ai_leverantor").await?;
    if ar_moln(&lev) {
        sqlx::query("UPDATE foretag SET avlasare = ?, claude_modell = ? WHERE id = ?")
            .bind(&lev)
            .bind(modell_ren)
            .bind(ctx.id())
            .execute(&mut *tx)
            .await?;
    } else {
        sqlx::query("UPDATE foretag SET avlasare = ?, lokal_modell = ? WHERE id = ?")
            .bind(&lev)
            .bind(modell_ren)
            .bind(ctx.id())
            .execute(&mut *tx)
            .await?;
    }

    // Uppdatera bara ai_installning när URL, nyckel eller tidigare rad finns, eller för custom/moln.
    let behoever_rad = befintlig.is_some()
        || !slutlig_url.is_empty()
        || !slutlig_nyckel.is_empty()
        || rensa_nyckel
        || sparad_lev == "custom";
    if behoever_rad {
        sqlx::query(
            "INSERT INTO ai_installning (foretag_id, leverantor, bas_url, modell, api_nyckel) \
             VALUES (?, ?, ?, ?, ?) \
             ON CONFLICT(foretag_id, leverantor) DO UPDATE SET \
               bas_url = excluded.bas_url, \
               modell = excluded.modell, \
               api_nyckel = excluded.api_nyckel",
        )
        .bind(ctx.id())
        .bind(&sparad_lev)
        .bind(&slutlig_url)
        .bind(modell_ren)
        .bind(&slutlig_nyckel)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adress_utan_http_kompletteras() {
        assert_eq!(med_http("127.0.0.1:11434"), "http://127.0.0.1:11434");
        assert_eq!(med_http("https://ai.example.com/"), "https://ai.example.com");
    }

    #[test]
    fn alias_normaliseras() {
        assert_eq!(normalisera_leverantor("ChatGPT"), "codex");
        assert_eq!(normalisera_leverantor("openai"), "codex");
        assert_eq!(normalisera_leverantor("Antigravity"), "agy");
        assert_eq!(normalisera_leverantor("GEMINI"), "agy");
        assert_eq!(normalisera_leverantor("claude"), "claude");
    }

    #[test]
    fn custom_id_valideras() {
        assert!(ar_giltigt_custom_id("custom_1"));
        assert!(ar_giltigt_custom_id("custom_12"));
        assert!(!ar_giltigt_custom_id("custom_0"));
        assert!(!ar_giltigt_custom_id("custom_abc"));
        assert!(!ar_giltigt_custom_id("annat"));
    }

    #[test]
    fn bara_leverantorer_med_avlasning_gar_att_anvanda() {
        assert_eq!(anslutning("strata", "m", "").unwrap().protokoll, Protokoll::OpenAiKompatibel);
        assert_eq!(anslutning("lokal", "m", "").unwrap().motor, "ollama");
        assert!(anslutning("lokal", "", "").is_err(), "modell måste vara vald");
        assert!(anslutning("claude_batch", "m", "m").is_err());
        assert!(anslutning("okand", "m", "m").is_err());
    }

    #[test]
    fn parsa_modeller_och_mcp_mallar() {
        let ol = json!({"models": [{"name": "qwen3-vl:8b"}, {"name": "llama3.2:latest"}]});
        assert_eq!(parsa_ollama_modeller(&ol), vec!["qwen3-vl:8b", "llama3.2:latest"]);

        let oai = json!({"data": [{"id": "strata-vision-7b"}, {"id": "mistral-7b"}]});
        assert_eq!(parsa_openai_modeller(&oai), vec!["strata-vision-7b", "mistral-7b"]);

        let gem = json!({"models": [{"name": "models/gemini-2.5-pro"}, {"name": "models/gemini-2.5-flash"}]});
        assert_eq!(parsa_gemini_modeller(&gem), vec!["gemini-2.5-pro", "gemini-2.5-flash"]);

        let mcp = agent_mcp_konfig("http://127.0.0.1:8100", 1);
        assert!(mcp.claude.pointer("/mcpServers/grundbok/command").is_some());
        assert!(mcp.codex.pointer("/mcp_servers/grundbok/command").is_some());
        assert!(mcp.agy.pointer("/mcpServers/grundbok/command").is_some());
    }
}
