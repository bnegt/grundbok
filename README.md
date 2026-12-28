<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/logo-dark.png">
    <img src="docs/logo.png" alt="Grundbok" width="220">
  </picture>
</p>

# Grundbok

[![Build & Test Grundbok](https://github.com/bnegt/grundbok/actions/workflows/release.yml/badge.svg)](https://github.com/bnegt/grundbok/actions/workflows/release.yml)

En fristående, typsäker bokföringsmotor för svenska småföretag byggd i **Rust**. Vilket gränssnitt som helst kan byggas ovanpå: en webbsida, en skrivbordsapp (Windows/Linux/macOS), en mobilapp, ett Django- eller annat webbprojekt, eller Claude (MCP).

> **Fullständig manual:** Se [docs/MANUAL.md](docs/MANUAL.md) för installation (Windows & Linux `systemd`), API-exempel, säkerhetsmodell, Python-klient, MCP, migrering och säkerhetskopiering.

## Varför

Bokföringens regler ska finnas på ett ställe – helt fria från webbramverk och enkla att distribuera som en enda säker binär. Grundbok skiljer motorn från gränssnittet, så att både slutanvändare (via en fristående installerare för Windows eller Linux utan Python-krav) och utvecklare (via OpenAPI 3.1) använder exakt samma bokföringsregler.

## Så hänger det ihop

```
 HTML/JS    Windows / Desktop    Django / Web    Claude (MCP)
    └──────────────┴───────────┬───────────┴────────────┘
                        grundbok-server
        Axum HTTP-API · OpenAPI 3.1 · Auth · Idempotency · Filer
                               │
                         grundbok-core
   regler · Ore(i64) · BFL-triggers · rapporter · PDF/QR · SIE 4 · AI
                               │
                   SQLite (inbäddad) eller PostgreSQL
```

| Del | Sökväg | Vad den gör |
|---|---|---|
| `grundbok-core` | `crates/grundbok-core` | Kärnmotorn i ren Rust (noll HTTP-beroenden). Regler, databas, 23 BFL-triggers, rapporter, K1/K2, INK2/INK4, inventarier, SIE 4, PDF med vektor-QR, AI-avläsning och webhooks. |
| `grundbok-server` | `crates/grundbok-server` | Fristående HTTP-tjänst (Axum + OpenAPI 3.1 på `/docs` & `/openapi.json`) med Argon2id/API-nycklar, `127.0.0.1` + `Origin`-skydd och `Idempotency-Key`. |
| `grundbok-mcp` | `crates/grundbok-mcp` | Fristående MCP-server (stdio/JSON-RPC) så att Claude kan läsa bokföringen och lämna förslag (men aldrig bokföra direkt). |
| `grundbok-migrate` | `crates/grundbok-migrate` | Engångsverktyg som skrivskyddat migrerar bokföring och kvitton från en äldre Django/SQLite-databas (`db.sqlite3`) med 0 öres paritetskontroll. |
| `grundbok-mod-lager` | `crates/grundbok-mod-lager` | Valbar lagermodul (`--features lager`) med egna `mod_lager_*`-tabeller och automatiskt lageruttag vid utfärdad faktura. |
| Python-klient | `clients/python/grundbok_client.py` | Tunn, beroendefri HTTP-klient för Django eller andra Python-projekt. |
| Django-app | [`clients/django`](clients/django/README.md) | Färdiga sidor för Django-projekt, med mallar som går att ersätta. Läser bara, än så länge. |
| Webbklient | `clients/web` | Inbyggd i servern på `http://127.0.0.1:8100/`. Ren HTML och JavaScript. Från kvitto, bank och faktura till moms, inventarier och årsavslut. |
| Bevis-UI | `examples/enkel-ui/index.html` | Enkel fristående HTML/JS-klient byggd enbart mot OpenAPI-specifikationen. |
| Paketering | `packaging/` | Härdad Linux `systemd`-tjänst (`packaging/linux/grundbok.service`), Debian/Ubuntu `.deb`-paket med skrivbordsstartare (`packaging/linux/bygg-deb.sh`) och Windows Inno Setup-installerare (`packaging/windows/installer.iss`). |

## Vad den klarar

- **Bolagsformer & metoder:** Enskild firma (EF), handelsbolag (HB), kommanditbolag (KB med komplementär/kommanditdelägare & insatsbelopp) och aktiebolag (AB), med kontantmetoden eller faktureringsmetoden.
- **Löpande bokföring:** Verifikationer i obruten nummerserie (`2026-A1, A2 …`), rättelser som egna verifikationer, 23 BFL-skyddstriggers i databasen och låst ändringslogg.
- **Underlag & AI-avläsning:** Kvitton och leverantörsfakturor med atomisk fillagring, SHA-256-kontrollsumma och bildvalidering, samt kvittotolkning med kommandot `las_av_underlag` via lokal **Ollama**, OpenAI-kompatibla lokala servrar eller **Anthropic Claude API** (skyddad med `secrecy`).
- **Fakturor, offerter & PDF:** Kundfakturor, kreditfakturor, offerter, följesedlar, anpassningsbar fakturamall (logotyp, brevpapper och färg), reskontra i 4 åldershinkar (med avstämning mot 1510/2440) samt inbäddad ren-Rust PDF-generering med vektor-QR (Swish/UsingQR).
- **Bank & moms:** Bankimport via CSV eller inklistrad text, dubblettskydd, standardregler, bankavstämning och momsdeklarationens rutor.
- **Rapporter, bokslut & deklaration:** Resultat- och balansräkning, huvudbok, månadsöversikt, inventarier & avskrivning (EF 30 % / 20 % / 0,5 PBB samt HB/KB/AB planenlig + överavskrivning 8850/2150), förenklat årsbokslut (K1/NE B1–U4), INK4 (HB/KB), K2-årsredovisning (PDF) + INK2 + bolagsskatt (20,6 %) + periodiseringsfond + vinstdisposition & stämmoprotokoll + 2893-ägarskuld (AB) samt SIE 4-export och import.
- **Modulstöd & flyttbarhet:** Inbyggt modulramverk (`Modul`-trait med egna `mod_<namn>_*`-tabeller + valbar `grundbok-mod-lager`), registrering av externa moduler (`/modules`), HMAC-SHA256-signerade webhooks (`faktura.utfardad`, `ny_faktura`), förslag som provkörs och godkänns av en person, samt komplett företagspaket (`.zip`).

## Kommandoarkitektur (en enda väg in)

Grundbok är byggt som en **kommandostyrd applikation (CQRS)** där API, fristående UI, Python-klienter, moduler och MCP delar exakt samma kommandostruktur och går in genom **en enda kanal**:

```
  UI (HTML/Desktop) ──┐
  REST / Python     ──┼──► POST /api/v1/companies/{id}/commands
  Claude (MCP)      ──┘                 │
                                        ▼
                           dispatch_command() (en kanal)
                    Auth · Idempotency-Key · Provkörning (dry_run)
                                        │
                                        ▼
                         grundbok_core::command::execute()
                    BFL-regler · Databas · Ändringslogg · Moduler/Webhooks
```

- **Delat format mellan API och UI:** Varje skrivande åtgärd skickas som `{"command": "<namn>", "payload": { ... }}` – exempelvis:
  ```json
  {
    "command": "bokfor_verifikation",
    "payload": {
      "datum": "2026-03-10",
      "text": "Kontorsmaterial",
      "motpart": "Kontorsbutiken AB",
      "rader": [
        { "konto": 6110, "ore": 8000 },
        { "konto": 2641, "ore": 2000 },
        { "konto": 1930, "ore": -10000 }
      ]
    }
  }
  ```
- **Självbeskrivande kommandokatalog:** `GET /api/v1/commands` listar samtliga kommandon, vilken behörighet de kräver (`las`, `forslag`, `skriv`, `admin`) och om de stöder provkörning (`?dry_run=true`).
- **Inga genvägar:** Även de klassiska REST-endpointsen (`/vouchers`, `/correct`, `/proposals`, `/webhooks`, `/modules`) översätter bara sin begäran till motsvarande `Command` och kör genom exakt samma kanal. Därmed får alla anrop automatiskt samma behörighetskontroll, `Idempotency-Key`-skydd, ändringslogg och domänhändelser till aktiva moduler (som `grundbok-mod-lager`), webhooks och realtidsströmmen.
- **Realtidskommunikation mellan appar (SSE):** Varje utfört kommando och uppladdat underlag sänds omedelbart ut på `GET /api/v1/companies/{id}/events` (`text/event-stream`, strikt isolerat per företag). Om APP1 bokför en verifikation tar APP2 (t.ex. ett öppet UI, en mobilapp eller en Python/Django-tjänst) emot uppdateringen i realtid.

## Principer

1. **Alla regler ligger i motorn.** Ett gränssnitt visar och frågar – det räknar aldrig ut moms eller avgör vad som får ändras.
2. **En väg in (Single-Lane Command Architecture).** Alla skrivande åtgärder från API, UI, Python-klient och moduler passerar samma typade `Command`-enum (`POST /api/v1/companies/{id}/commands` + `GET /api/v1/commands`) och samma kontroller.
3. **Bokfört ändras aldrig.** Fel rättas med en ny verifikation. Databasen har egna triggers som skydd.
4. **Allt eller inget.** Skickas samma anrop två gånger med samma `Idempotency-Key` bokförs det ändå bara en gång.
5. **Provkör först.** Skrivande bokföringsanrop kan alltid testas med `?dry_run=true` innan något sparas.
6. **Claude föreslår, en person godkänner.**
7. **Säkerhet som standard.** `127.0.0.1` + `Origin`-skydd i lokalt läge, Argon2id, SHA-256-verifierade filer och HMAC-signerade webhooks.
8. **Belopp är heltal i ören (`Ore(i64)`).** Debet är plus och kredit är minus.

## Snabbstart

```bash
# Bygg, lint och kör alla tester
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# Starta lokal tjänst på 127.0.0.1:8100 (OpenAPI på /docs)
cargo run -p grundbok-server -- --local --data-dir ./data
```

Driftloggen skrivs till standard ut, med en rad per anrop. Sätt `RUST_LOG` till `warn` för att se mindre eller `debug` för att se mer. Nycklar, belopp och anropens innehåll loggas inte.

## Ingår inte & ansvar

Inget skickas in automatiskt till Skatteverket eller Bolagsverket. Grundbok är ett verktyg – den som är bokföringsskyldig ansvarar själv för att bokföringen är riktig.

Lägg aldrig in riktig bokföring, kvitton, databaser, lösenord eller nycklar i repot. Tester använder påhittade företag.

## Licens

Grundbok har [MIT-licens](LICENSE). Du får använda, ändra och sprida programmet fritt. Det lämnas utan garantier.
