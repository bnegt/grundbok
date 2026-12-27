//! Upptäckt av lokala AI-servrar (Ollama, Strata, LM Studio, llama.cpp, vLLM)
//! samt kopplingar till Claude, OpenAI/Codex, Gemini/Antigravity (AGY) och OpenAI-kompatibla tjänster.

use std::time::Duration;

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
/// och returnerar en lista som kan visas och väljas i UI:t.
pub async fn upptack_lokala_servrar() -> Vec<AiLeverantorInfo> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_millis(800))
        .build()
        .unwrap_or_default();

    let ollama_url = std::env::var("OLLAMA_HOST")
        .unwrap_or_else(|_| "http://127.0.0.1:11434".to_string());
    let strata_url = std::env::var("STRATA_URL")
        .unwrap_or_else(|_| "http://127.0.0.1:8080".to_string());

    let (ollama, strata, lmstudio, vllm) = tokio::join!(
        proba_lokal(&client, "ollama", "Ollama (lokal)", "ollama", &ollama_url),
        proba_lokal(&client, "strata", "Strata / llama.cpp (lokal)", "openai_kompatibel", &strata_url),
        proba_lokal(&client, "lmstudio", "LM Studio (lokal)", "openai_kompatibel", "http://127.0.0.1:1234"),
        proba_lokal(&client, "vllm", "vLLM / OpenAI-kompatibel (lokal)", "openai_kompatibel", "http://127.0.0.1:8000"),
    );

    let mut ut = vec![ollama, strata, lmstudio, vllm];

    // Extra användardefinierade lokala URL:er (kommaseparerade i GRUNDBOK_LOCAL_AI_URLS)
    if let Ok(extra) = std::env::var("GRUNDBOK_LOCAL_AI_URLS") {
        for (i, raw) in extra.split(',').map(str::trim).filter(|s| !s.is_empty()).enumerate() {
            ut.push(
                proba_lokal(
                    &client,
                    &format!("custom_{}", i + 1),
                    &format!("Anpassad lokal AI ({raw})"),
                    "openai_kompatibel",
                    raw,
                )
                .await,
            );
        }
    }
    ut
}

fn har_env(namn: &[&str]) -> bool {
    namn.iter()
        .any(|k| std::env::var(k).is_ok_and(|v| !v.trim().is_empty()))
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
            url: "https://api.anthropic.com".to_string(),
            tillganglig: har_env(&["GRUNDBOK_ANTHROPIC_KEY", "ANTHROPIC_API_KEY"]),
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

/// Komplett AI-översikt (upptäckta lokala servrar + molnleverantörer + agent-MCP-mallar).
pub async fn oversikt(server_url: &str, company_id: i64) -> AiOversikt {
    AiOversikt {
        lokala: upptack_lokala_servrar().await,
        moln: moln_leverantorer(),
        agent_mcp: agent_mcp_konfig(server_url, company_id),
    }
}

/// Sparar företagets val av AI-leverantör och modell (t.ex. `ollama`, `strata`, `claude`, `codex`, `agy`).
pub async fn valj_leverantor(
    db: &Db,
    ctx: &ForetagCtx,
    leverantor: &str,
    modell: &str,
) -> Result<()> {
    let lev = leverantor.trim().to_lowercase();
    if !matches!(
        lev.as_str(),
        "lokal" | "ollama" | "strata" | "lmstudio" | "vllm" | "claude" | "claude_batch" | "codex" | "agy"
    ) {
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
    fn parsa_modeller_och_mcp_mallar() {
        let ol = json!({"models": [{"name": "qwen3-vl:8b"}, {"name": "llama3.2:latest"}]});
        assert_eq!(parsa_ollama_modeller(&ol), vec!["qwen3-vl:8b", "llama3.2:latest"]);

        let oai = json!({"data": [{"id": "strata-vision-7b"}, {"id": "mistral-7b"}]});
        assert_eq!(parsa_openai_modeller(&oai), vec!["strata-vision-7b", "mistral-7b"]);

        let mcp = agent_mcp_konfig("http://127.0.0.1:8100", 1);
        assert!(mcp.claude.pointer("/mcpServers/grundbok/command").is_some());
        assert!(mcp.codex.pointer("/mcp_servers/grundbok/command").is_some());
        assert!(mcp.agy.pointer("/mcpServers/grundbok/command").is_some());
    }
}
