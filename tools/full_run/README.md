# Fullskaligt prov

Kör en hel bokföring genom Grundboks API: företag, bankfiler, kvitton som läses av med en **lokal** modell, bokföring och jämförelse med facit. Till skillnad från `grundbok-server --demo` används verkliga filer, så det hittar fel som påhittade uppgifter missar.

**Datan får aldrig ligga i repot.** Skriptet nekar kataloger här inne. Skriv inga uppgifter ur den i issues.

```bash
cargo build --release -p grundbok-server
python3 tools/full_run/run.py --dataset ~/demotest/dataset --out ~/demotest/runs/2026-12-28
```

Kräver Python 3.10 och Ollama med modellen. `--pdf-as-image` kräver också `pdftoppm` och `magick`.

- Kör samma kommando igen om det avbryts, så fortsätter det med nästa kvitto. Ett nytt prov ska ha en ny `--out`.
- `--limit 5` tar bara med de första kvittona, `--until read` stannar efter ett steg.
- `--pdf-as-image` gör om PDF till bild före avläsningen, för att jämföra med Grundboks egen läsning. Originalet kopplas då till verifikationen efteråt.

Resultatet ligger i `--out`: `report.md` att läsa, `result.json` att jämföra mellan körningar, `login.txt` och `data/` med bokföringen. Öppna den med:

```bash
GRUNDBOK_TOKEN=$(cat <out>/token) target/release/grundbok-server --local --bind 127.0.0.1:8102 --data-dir <out>/data
```

## Så bokförs det

1. Överföringar mellan egna konton, en gång med båda bankraderna kopplade
2. Kvitton där en bankrad har samma belopp
3. Bankrader som passar en sparad regel
4. Bankrader utan kvitto enligt `bank_decisions`, alltså det en person valde
5. Övriga kvitton som privat betalda

Kvitton med varningar, saknade uppgifter eller samma datum och belopp som ett annat bokförs inte. De väntar under Kvitton.
Facit används bara i steg 4 och i jämförelsen, aldrig för att rätta avläsningen.

## `dataset.json`

| Fält | Innehåll |
|---|---|
| `company`, `year` | Namn, orgnr, form, metod och momsperiod. Räkenskapsårets `start` och `end` |
| `bank_accounts`, `accounts`, `opening`, `rules` | Bankkonton, egna konton, ingående balans och bankregler |
| `bank_files` | `file` i `bank/`, `account`, `format` (`csv` eller `klistrad`) och `import` (`false` granskas bara) |
| `bank_checks` | Filer med rader som redan är inlästa: `file`, `account` och `wrong_account`. Granskas men läggs inte in |
| `bank_decisions` | `account`, `date`, `ore`, `text`, `counterparty` och `lines` utan bankraden |
| `receipts` | `file` i `receipts/` och `expected`: `supplier`, `date`, `total_ore`, `vat_ore`, `account`, `lines`, `attachment_only` och `share` (företagets andel av fakturan, till exempel `0.5`) |
| `expected_balances` | Kontonas saldo i facit |
