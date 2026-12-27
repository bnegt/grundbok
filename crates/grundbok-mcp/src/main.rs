//! Fristående MCP-server (JSON-RPC över stdio) för Grundbok.
//!
//! Princip #6: Claude kan läsa bokföringen och lämna förslag, men aldrig bokföra eller godkänna direkt.

use std::io::{self, BufRead, Write};

use anyhow::Result;
use clap::Parser;
use serde_json::{json, Value};

#[derive(Parser)]
#[command(name = "grundbok-mcp", about = "MCP-server för Grundbok (läsa + lämna förslag)")]
struct Cli {
    #[arg(long, env = "GRUNDBOK_URL", default_value = "http://127.0.0.1:8100")]
    url: String,
    #[arg(long, env = "GRUNDBOK_TOKEN")]
    token: String,
    #[arg(long, env = "GRUNDBOK_COMPANY_ID", default_value_t = 1)]
    company_id: i64,
    /// Användare som förslagen lämnas av. Krävs med tjänstetoken; en API-nyckel har redan en användare.
    #[arg(long, env = "GRUNDBOK_ACTOR_ID")]
    actor_id: Option<i64>,
}

async fn call_tool(cli: &Cli, client: &reqwest::Client, name: &str, args: &Value) -> Result<Value> {
    let base = cli.url.trim_end_matches('/');
    let cid = cli.company_id;
    let resp = match name {
        "visa_foretag" => {
            client
                .get(format!("{base}/api/v1/companies/{cid}"))
                .bearer_auth(&cli.token)
                .send()
                .await?
                .json::<Value>()
                .await?
        }
        "lista_verifikationer" => {
            client
                .get(format!("{base}/api/v1/companies/{cid}/vouchers"))
                .bearer_auth(&cli.token)
                .send()
                .await?
                .json::<Value>()
                .await?
        }
        "visa_resultatrapport" => {
            client
                .get(format!("{base}/api/v1/companies/{cid}/reports/income-statement"))
                .bearer_auth(&cli.token)
                .send()
                .await?
                .json::<Value>()
                .await?
        }
        "foresla_verifikation" => {
            let mut anrop = client
                .post(format!("{base}/api/v1/companies/{cid}/proposals"))
                .bearer_auth(&cli.token);
            if let Some(id) = cli.actor_id {
                anrop = anrop.header("X-Actor-Id", id);
            }
            anrop
                .json(args)
                .send()
                .await?
                .json::<Value>()
                .await?
        }
        other => json!({ "fel": format!("Okänt verktyg: {other}") }),
    };
    Ok(resp)
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt().with_writer(io::stderr).init();
    let cli = Cli::parse();
    let client = reqwest::Client::new();

    let stdin = io::stdin();
    let mut stdout = io::stdout();

    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let id = req.get("id").cloned().unwrap_or(Value::Null);
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");

        let result = match method {
            "initialize" => json!({
                "protocolVersion": "2024-11-05",
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "grundbok-mcp", "version": "0.1.0" }
            }),
            "tools/list" => json!({
                "tools": [
                    { "name": "visa_foretag", "description": "Visa företagsuppgifter", "inputSchema": { "type": "object", "properties": {} } },
                    { "name": "lista_verifikationer", "description": "Lista verifikationer", "inputSchema": { "type": "object", "properties": {} } },
                    { "name": "visa_resultatrapport", "description": "Visa resultaträkning", "inputSchema": { "type": "object", "properties": {} } },
                    {
                        "name": "foresla_verifikation",
                        "description": "Lämna ett bokföringsförslag som en person kan granska och godkänna",
                        "inputSchema": {
                            "type": "object",
                            "required": ["motivering", "verifikation"],
                            "properties": {
                                "motivering": { "type": "string" },
                                "verifikation": { "type": "object" }
                            }
                        }
                    }
                ]
            }),
            "tools/call" => {
                let params = req.get("params").cloned().unwrap_or(Value::Null);
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                match call_tool(&cli, &client, name, &args).await {
                    Ok(v) => json!({ "content": [{ "type": "text", "text": serde_json::to_string_pretty(&v)? }] }),
                    Err(e) => json!({ "isError": true, "content": [{ "type": "text", "text": e.to_string() }] }),
                }
            }
            _ => continue,
        };

        let response = json!({ "jsonrpc": "2.0", "id": id, "result": result });
        writeln!(stdout, "{}", serde_json::to_string(&response)?)?;
        stdout.flush()?;
    }
    Ok(())
}
