//! Upptäckt av lokala AI-servrar (Ollama, Strata, LM Studio, llama.cpp, vLLM)
//! samt kopplingar till Claude, OpenAI/Codex, Gemini/Antigravity (AGY) och OpenAI-kompatibla tjänster.

use std::time::Duration;

use secrecy::SecretString;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::ctx::ForetagCtx;
use crate::db::Db;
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiOversikt {
    pub lokala: Vec<AiLeverantorInfo>,
    pub moln: Vec<AiLeverantorInfo>,
    pub agent_mcp: AgentKopplingar,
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
    let client = reqwest::Client::builder()
        .timeout(Duration::from_millis(800))
        .build()
        .unwrap_or_default();

    let [ollama_url, strata_url, lmstudio_url, vllm_url] =
        ["ollama", "strata", "lmstudio", "vllm"].map(lokal_url);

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

    let (ollama, strata, lmstudio, vllm) = tokio::join!(
        proba_lokal(&client, "ollama", "Ollama (lokal)", "ollama", &ollama_url),
        proba_lokal(&client, "strata", "Strata / llama.cpp (lokal)", "openai_kompatibel", &strata_url),
        proba_lokal(&client, "lmstudio", "LM Studio (lokal)", "openai_kompatibel", &lmstudio_url),
        proba_lokal(&client, "vllm", "vLLM / OpenAI-kompatibel (lokal)", "openai_kompatibel", &vllm_url),
    );

    let mut ut = vec![ollama, strata, lmstudio, vllm];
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
    let url = url.trim_end_matches('/');
    if url.contains("://") {
        url.to_string()
    } else {
        format!("http://{url}")
    }
}

const CLAUDE_URL: &str = "https://api.anthropic.com";
const CLAUDE_NYCKLAR: &[&str] = &["GRUNDBOK_ANTHROPIC_KEY", "ANTHROPIC_API_KEY"];
const CLAUDE_FORVAL: &str = "claude-opus-5-6";

/// Hur en AI-server anropas vid avläsning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protokoll {
    Ollama,
    OpenAiKompatibel,
    Claude,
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

/// Översätter företagets val av leverantör och modell till en anslutning för avläsning.
pub fn anslutning(leverantor: &str, lokal_modell: &str, claude_modell: &str) -> Result<Anslutning> {
    let protokoll = match leverantor {
        "lokal" | "ollama" => Protokoll::Ollama,
        "strata" | "lmstudio" | "vllm" => Protokoll::OpenAiKompatibel,
        id if ar_giltigt_custom_id(id) => Protokoll::OpenAiKompatibel,
        "claude" => Protokoll::Claude,
        "claude_batch" => {
            return Err(Fel::regel("Claude i omgångar (batch) stöds inte för avläsning ännu. Välj claude"))
        }
        annan => return Err(Fel::regel(format!("Avläsning med {annan} stöds inte ännu. Välj en annan AI-leverantör"))),
    };
    let motor = if leverantor == "lokal" { "ollama" } else { leverantor }.to_string();
    if protokoll == Protokoll::Claude {
        let nyckel = env_varde(CLAUDE_NYCKLAR)
            .ok_or_else(|| Fel::regel("Det finns ingen API-nyckel till Claude (GRUNDBOK_ANTHROPIC_KEY)"))?;
        let modell = if claude_modell.is_empty() { CLAUDE_FORVAL } else { claude_modell };
        return Ok(Anslutning {
            motor,
            modell: modell.to_string(),
            url: CLAUDE_URL.to_string(),
            protokoll,
            nyckel: Some(SecretString::from(nyckel)),
        });
    }
    if lokal_modell.is_empty() {
        return Err(Fel::regel("Välj först en AI-leverantör och modell med valj_ai_leverantor"));
    }
    let url = if ar_giltigt_custom_id(&motor) {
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
        modell: lokal_modell.to_string(),
        protokoll,
        nyckel: None,
    })
}

fn env_varde(namn: &[&str]) -> Option<String> {
    namn.iter()
        .filter_map(|k| std::env::var(k).ok())
        .map(|v| v.trim().to_string())
        .find(|v| !v.is_empty())
}

fn har_env(namn: &[&str]) -> bool {
    env_varde(namn).is_some()
}

/// Listar molnleverantörer (Claude, OpenAI/Codex, Gemini/AGY) och om API-nyckel finns konfigurerad.
/// Exponerar aldrig några nycklar.
pub fn moln_leverantorer() -> Vec<AiLeverantorInfo> {
    vec![
        AiLeverantorInfo {
            id: "claude".to_string(),
            namn: "Claude (Anthropic)".to_string(),
            plats: "moln".to_string(),
            protokoll: "anthropic".to_string(),
            url: CLAUDE_URL.to_string(),
            tillganglig: har_env(CLAUDE_NYCKLAR),
            modeller: vec![
                "claude-sonnet-4-6".to_string(),
                "claude-opus-4-6".to_string(),
                "claude-haiku-4-5".to_string(),
            ],
        },
        AiLeverantorInfo {
            id: "codex".to_string(),
            namn: "OpenAI / Codex".to_string(),
            plats: "moln".to_string(),
            protokoll: "openai".to_string(),
            url: "https://api.openai.com/v1".to_string(),
            tillganglig: har_env(&["GRUNDBOK_OPENAI_KEY", "OPENAI_API_KEY"]),
            modeller: vec![
                "gpt-4.1".to_string(),
                "gpt-4.1-mini".to_string(),
                "o4-mini".to_string(),
            ],
        },
        AiLeverantorInfo {
            id: "agy".to_string(),
            namn: "Gemini / Antigravity (AGY)".to_string(),
            plats: "moln".to_string(),
            protokoll: "gemini".to_string(),
            url: "https://generativelanguage.googleapis.com".to_string(),
            tillganglig: har_env(&["GRUNDBOK_GEMINI_KEY", "GEMINI_API_KEY", "GOOGLE_API_KEY"]),
            modeller: vec![
                "gemini-2.5-pro".to_string(),
                "gemini-2.5-flash".to_string(),
            ],
        },
    ]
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
    nyckel: Option<&str>,
    env_override: &str,
    fallback: &[&str],
) -> Vec<String> {
    if let Some(egna) = env_modeller(env_override) {
        return egna;
    }
    if let Some(key) = nyckel {
        let req = match protokoll {
            "anthropic" => Some(
                client
                    .get(format!("{CLAUDE_URL}/v1/models"))
                    .header("x-api-key", key)
                    .header("anthropic-version", "2023-06-01"),
            ),
            "openai" => Some(
                client
                    .get("https://api.openai.com/v1/models")
                    .bearer_auth(key),
            ),
            "gemini" => Some(
                client
                    .get("https://generativelanguage.googleapis.com/v1beta/models")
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
    let client = reqwest::Client::builder()
        .timeout(Duration::from_millis(1500))
        .build()
        .unwrap_or_default();

    let claude_key = env_varde(CLAUDE_NYCKLAR);
    let openai_key = env_varde(&["GRUNDBOK_OPENAI_KEY", "OPENAI_API_KEY"]);
    let gemini_key = env_varde(&["GRUNDBOK_GEMINI_KEY", "GEMINI_API_KEY", "GOOGLE_API_KEY"]);

    let (claude_m, openai_m, gemini_m) = tokio::join!(
        hamta_moln_modeller(
            &client,
            "anthropic",
            claude_key.as_deref(),
            "GRUNDBOK_CLAUDE_MODELS",
            &["claude-sonnet-4-6", "claude-opus-4-6", "claude-haiku-4-5"],
        ),
        hamta_moln_modeller(
            &client,
            "openai",
            openai_key.as_deref(),
            "GRUNDBOK_OPENAI_MODELS",
            &["gpt-4.1", "gpt-4.1-mini", "o4-mini"],
        ),
        hamta_moln_modeller(
            &client,
            "gemini",
            gemini_key.as_deref(),
            "GRUNDBOK_GEMINI_MODELS",
            &["gemini-2.5-pro", "gemini-2.5-flash"],
        ),
    );

    vec![
        AiLeverantorInfo {
            id: "claude".to_string(),
            namn: "Claude (Anthropic)".to_string(),
            plats: "moln".to_string(),
            protokoll: "anthropic".to_string(),
            url: CLAUDE_URL.to_string(),
            tillganglig: claude_key.is_some(),
            modeller: claude_m,
        },
        AiLeverantorInfo {
            id: "codex".to_string(),
            namn: "OpenAI / Codex".to_string(),
            plats: "moln".to_string(),
            protokoll: "openai".to_string(),
            url: "https://api.openai.com/v1".to_string(),
            tillganglig: openai_key.is_some(),
            modeller: openai_m,
        },
        AiLeverantorInfo {
            id: "agy".to_string(),
            namn: "Gemini / Antigravity (AGY)".to_string(),
            plats: "moln".to_string(),
            protokoll: "gemini".to_string(),
            url: "https://generativelanguage.googleapis.com".to_string(),
            tillganglig: gemini_key.is_some(),
            modeller: gemini_m,
        },
    ]
}

/// Komplett AI-översikt (upptäckta lokala servrar + molnleverantörer + agent-MCP-mallar).
pub async fn oversikt(server_url: &str, company_id: i64) -> AiOversikt {
    let (lokala, moln) = tokio::join!(upptack_lokala_servrar(), upptack_moln_leverantorer());
    AiOversikt {
        lokala,
        moln,
        agent_mcp: agent_mcp_konfig(server_url, company_id),
    }
}

/// Sparar företagets val av AI-leverantör och modell (t.ex. `ollama`, `strata`, `custom_1`, `claude`, `codex`, `agy`).
pub async fn valj_leverantor(
    db: &Db,
    ctx: &ForetagCtx,
    leverantor: &str,
    modell: &str,
) -> Result<()> {
    let lev = leverantor.trim().to_lowercase();
    let giltig = matches!(
        lev.as_str(),
        "lokal" | "ollama" | "strata" | "lmstudio" | "vllm" | "claude" | "claude_batch" | "codex" | "agy"
    ) || custom_url(&lev).is_some();
    if !giltig {
        return Err(Fel::regel(format!("Okänd AI-leverantör: {leverantor}")));
    }
    let is_cloud = matches!(lev.as_str(), "claude" | "claude_batch" | "codex" | "agy");
    if is_cloud {
        sqlx::query("UPDATE foretag SET avlasare = ?, claude_modell = ? WHERE id = ?")
            .bind(&lev)
            .bind(modell.trim())
            .bind(ctx.id())
            .execute(db.pool())
            .await?;
    } else {
        sqlx::query("UPDATE foretag SET avlasare = ?, lokal_modell = ? WHERE id = ?")
            .bind(&lev)
            .bind(modell.trim())
            .bind(ctx.id())
            .execute(db.pool())
            .await?;
    }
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
        for lev in ["codex", "agy", "claude_batch"] {
            assert!(anslutning(lev, "m", "m").is_err(), "{lev}");
        }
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
