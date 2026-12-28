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
    let las = match name {
        "visa_foretag" => Some(""),
        "lista_verifikationer" => Some("/vouchers"),
        "visa_resultatrapport" => Some("/reports/income-statement"),
        "lista_kvitton" => Some("/receipts"),
        "visa_bankforslag" => Some("/bank/suggestions"),
        "visa_forslag" => Some("/proposals?status=vantar"),
        _ => None,
    };
    if let Some(del) = las {
        let anrop = client.get(format!("{base}/api/v1/companies/{cid}{del}")).bearer_auth(&cli.token);
        return Ok(anrop.send().await?.json().await?);
    }
    let (del, kropp) = match name {
        "foresla_verifikation" => ("proposals", args.clone()),
        "foresla_bokforing" | "ta_tillbaka_forslag" => ("commands", json!({ "command": name, "payload": args })),
        other => return Ok(json!({ "fel": format!("Okänt verktyg: {other}") })),
    };
    let mut anrop = client.post(format!("{base}/api/v1/companies/{cid}/{del}")).bearer_auth(&cli.token);
    if let Some(id) = cli.actor_id {
        anrop = anrop.header("X-Actor-Id", id);
    }
    Ok(anrop.json(&kropp).send().await?.json().await?)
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
                    { "name": "lista_kvitton", "description": "Lista kvitton och leverantörsfakturor", "inputSchema": { "type": "object", "properties": {} } },
                    { "name": "visa_bankforslag", "description": "Obokförda bankrader med förslag på vad de är", "inputSchema": { "type": "object", "properties": {} } },
                    { "name": "visa_forslag", "description": "Förslag som väntar på en person", "inputSchema": { "type": "object", "properties": {} } },
                    {
                        "name": "foresla_bokforing",
                        "description": "Föreslå hur ett kvitto, en bankrad eller en rättelse ska bokföras. Inget bokförs förrän en person godkänner. \
kommando är {command, payload}, där command är bokfor_underlag, spara_underlag_uppgifter, komplettera_kvitto, bokfor_bankrad, koppla_bankrad, \
betala_kundfaktura, betala_leverantorsfaktura, ratta_verifikation eller bokfor_verifikation. Belopp anges i ören.",
                        "inputSchema": {
                            "type": "object",
                            "required": ["motivering", "kommando"],
                            "properties": {
                                "motivering": { "type": "string" },
                                "kommando": {
                                    "type": "object",
                                    "required": ["command", "payload"],
                                    "properties": { "command": { "type": "string" }, "payload": { "type": "object" } }
                                }
                            }
                        }
                    },
                    {
                        "name": "ta_tillbaka_forslag",
                        "description": "Ta tillbaka ett eget förslag som väntar",
                        "inputSchema": { "type": "object", "required": ["forslag_id"], "properties": { "forslag_id": { "type": "integer" } } }
                    },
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
