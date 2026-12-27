# Grundbok

En fristående, typsäker bokföringsmotor för svenska småföretag byggd i **Rust**. Vilket gränssnitt som helst kan byggas ovanpå: en webbsida, en skrivbordsapp (Windows/Linux/macOS), en mobilapp, ett Django-projekt eller Claude (MCP).

## Varför

Bokföringens regler ska finnas på ett ställe – fria från webbramverk och lätta att installera som en enda säker binär. Grundbok skiljer motorn från gränssnittet, så att både slutanvändare (via en enkel Windows-installer) och utvecklare (via HTTP-API / OpenAPI) kan använda samma bokföringsmotor.

## Så hänger det ihop

```
 HTML/JS    Tauri/Windows    Django / Web    Claude (MCP)
    └─────────────┴─────────┬─────────┴──────────────┘
                     grundbok-server
        Axum HTTP-API · OpenAPI 3.1 · Auth · Filer · Workers
                            │
                      grundbok-core
      regler · Ore(i64) · BFL-triggers · rapporter · PDF · SIE 4
                            │
                 SQLite (inbäddad) eller PostgreSQL
```

| Del | Vad den gör |
|---|---|
| `grundbok-core` | Motorn i ren Rust (noll HTTP-beroenden). Regler, databas, BFL-triggers, rapporter, SIE 4, PDF, bank och bokslut. |
| `grundbok-server` | Fristående HTTP-tjänst (Axum + OpenAPI 3.1) med inloggning, API-nycklar, `localhost`-skydd, filhantering och bakgrunds-workers. |
| `grundbok-mcp` | Fristående MCP-server så Claude kan läsa bokföringen och lämna förslag (aldrig bokföra direkt). |
| `grundbok-migrate` | Engångsverktyg för att migrera befintlig bokföring och kvitton från en äldre Django/SQLite-databas (`db.sqlite3`). |

## Vad den klarar

- Enskild firma, handelsbolag och aktiebolag, med kontantmetoden eller faktureringsmetoden
- Verifikationer i obruten nummerserie, och rättelser som egna verifikationer
- Kvitton och andra underlag, med SHA-256-kontrollsumma för varje fil
- Kundfakturor, leverantörsfakturor, offerter, följesedlar och reskontra
- Bankhändelser (CSV och inklistrad text), avstämning, moms och årsavslut
- Resultat- och balansrapport, huvudbok, SIE 4-export och import, samt årsarkiv
- Förenklat årsbokslut (EF), K2-årsredovisning/årsbokslut och INK4 (HB)
- Ändringslogg med vem, vad och när – låst i databasen
- Förslag som provkörs och sedan godkänns av en person
- Företagspaket: flytta ett helt företag mellan två installationer
- Enkel fristående installation på Windows (utan Python eller andra beroenden) samt systemd-tjänst på Linux

## Principer

1. **Alla regler ligger i motorn.** Ett gränssnitt visar och frågar. Det räknar aldrig ut moms och avgör aldrig vad som får ändras.
2. **En väg in.** Allt som bokförs går genom samma funktion och samma kontroller.
3. **Bokfört ändras aldrig.** Fel rättas med en ny verifikation. Databasen har egna triggers som skydd (både SQLite och PostgreSQL).
4. **Allt eller inget.** Ett API-anrop är en hel händelse. Skickas det två gånger med samma `Idempotency-Key` bokförs det ändå bara en gång.
5. **Provkör först.** Ett gränssnitt kan alltid visa hur något bokförs innan det sparas.
6. **Claude föreslår, en person godkänner.**
7. **Ett företag finns i en databas.** Det kan flyttas, men inte synkas mellan två.
8. **Säkerhet som standard.** `127.0.0.1` + Origin-skydd lokalt, Argon2id, OS-nyckelring/DPAPI för hemligheter och BFL-triggers i databasen.
9. **Belopp är heltal i ören (`Ore(i64)`).** Debet är plus och kredit är minus.

## Manual & Dokumentation

Se den fullständiga manualen i [docs/MANUAL.md](docs/MANUAL.md) för installation (Linux systemd & Windows), API-exempel, säkerhetsmodell, Python/Django-klient, MCP, migrering och säkerhetskopiering.

## Utveckling

```bash
# Bygg och testa hela arbetsytan
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings

# Starta lokal tjänst (127.0.0.1:8100, OpenAPI på /docs)
cargo run -p grundbok-server -- --local
```

## Innehåll i repot

Lägg aldrig in riktig bokföring, kvitton, databaser, lösenord eller nycklar. Tester använder påhittade företag.
