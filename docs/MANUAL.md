# Manual för Grundbok

Den här manualen beskriver hur **Grundbok** är uppbyggt, hur du installerar och kör det (lokalt, som Linux-tjänst eller som fristående Windows-program), hur säkerheten och bokföringsreglerna fungerar, samt hur du kopplar in egna gränssnitt, Python/Django-projekt eller Claude (MCP).

---

## 1. Översikt: Så fungerar Grundbok

Grundbok består av fem delar i samma Rust-arbetsyta:

| Komponent | Roll |
|---|---|
| `grundbok-core` | Själva bokföringsmotorn (ren Rust, inga webbberoenden). Hanterar verifikationer, konton, moms, fakturor, offerter, bank, inventarier, K1, K2, INK2, INK4, SIE 4, PDF och BFL-skydd. |
| `grundbok-server` | Fristående HTTP-tjänst (Axum) med OpenAPI 3.1 (`/openapi.json` och `/docs`), inbyggd webbklient, inloggning/API-nycklar, filuppladdning och idempotency. |
| `grundbok-mcp` | Fristående MCP-server (stdio/JSON-RPC) så att AI-assistenter kan läsa bokföring och lämna förslag utan att kunna bokföra själva. |
| `grundbok-migrate` | Engångsverktyg för att flytta befintlig bokföring och kvitton från en äldre Django/SQLite-databas (`db.sqlite3`). |
| `grundbok-mod-lager` | Valbar lagermodul (`--features lager`) med egna `mod_lager_*`-tabeller och automatiskt lageruttag vid utfärdad faktura. |

### Grundprinciper
- **Belopp i ören (`Ore(i64)`):** Inga flyttal används för pengar. Debet är plus (`+`) och kredit är minus (`-`). En verifikation måste alltid balansera (`summa == 0`).
- **En väg in:** All bokföring passerar `tjanst::bokfor()`, som ger obruten nummerserie (`2026-A1`, `2026-A2` …), kräver motpart enligt 5 kap. 7 § BFL, kontrollerar låsta perioder och skriver till ändringsloggen i samma transaktion.
- **Oföränderlig bokföring (BFL):** 23 databastriggers hindrar `UPDATE` och `DELETE` på bokförda verifikationer, verifikationsrader, utfärdade fakturor, händelselogg, ändringslogg, kopplingar, avstämningar, årsbokslut och systemdokumentation. Fel rättas alltid med en ny rättelseverifikation (`POST .../correct`).
- **Provkör först:** Skrivande bokföringsanrop kan alltid testas med `?dry_run=true` innan något sparas.
- **Idempotency:** Skickar en klient samma `Idempotency-Key`-header två gånger bokförs händelsen bara en gång.

---

## 2. Installation & Uppstart

### Installera på den egna datorn

| System | Gör så här |
|---|---|
| Windows | Kör `Grundbok-Setup-0.1.3.exe`. Starta sedan **Grundbok** från startmenyn |
| Ubuntu, Debian och liknande | Öppna `grundbok_0.1.3_amd64.deb` i programhanteraren och installera. Starta sedan **Grundbok** från programmenyn |
| Annan Linux | Se [Installera från källkoden](#installera-från-källkoden) |

Filerna finns på [sidan för den senaste versionen](https://github.com/bnegt/grundbok/releases/latest). Uppgradera genom att avsluta Grundbok och installera den nya versionen ovanpå. Säkerhetskopiera gärna datakatalogen först.

- Grundbok har inget eget fönster. Det öppnas i webbläsaren, på `http://127.0.0.1:8100/`. Första gången skapar du en användare och ett företag.
- Första gången väljer du om du ska arbeta på den här datorn eller mot en [gemensam server](#flera-datorer-mot-en-gemensam-server). Byt senare med **Byt server i Grundbok** i startmenyn på Windows, eller genom att högerklicka på Grundbok i programmenyn på Linux. Svarar inte servern får du också välja igen.
- Stänger du fliken fortsätter programmet i bakgrunden. Starta det igen från menyn för att få tillbaka sidan.
- **Avsluta Grundbok** uppe till höger stänger av programmet. Det som håller på att sparas blir klart först.
- Kan Grundbok inte starta, till exempel för att ett annat program använder porten, visas orsaken i webbläsaren.
- Bokföringen ligger i `%LOCALAPPDATA%\Grundbok` på Windows och `~/.local/share/grundbok` på Linux, och finns kvar om du avinstallerar. Där finns också loggen, `grundbok.log`. Säkerhetskopiera hela mappen när programmet är avslutat.
- Windows kan varna för att utgivaren är okänd, eftersom installeraren inte är signerad.

### Installera från källkoden

```bash
cargo build --release -p grundbok-server
install -Dm755 target/release/grundbok ~/.local/bin/grundbok
install -Dm644 packaging/linux/grundbok.desktop ~/.local/share/applications/grundbok.desktop
install -Dm644 clients/web/ikon.png ~/.local/share/icons/hicolor/256x256/apps/grundbok.png
```

`~/.local/bin` behöver finnas i `PATH`. `grundbok --port` och `grundbok --data-dir` väljer en annan port eller mapp.

### Lokalt / utveckling (Linux, macOS, Windows med Rust)

```bash
# Bygg och kör tester
cargo test --workspace

# Starta tjänsten lokalt på 127.0.0.1:8100
cargo run -p grundbok-server -- --local --data-dir ./data
```

Vid start skriver servern ut:
- Adressen (`http://127.0.0.1:8100`)
- OpenAPI-dokumentationen (`http://127.0.0.1:8100/docs`)
- En kryptografiskt slumpad lokal start-token (`gb_local_...`) om inte miljövariabeln `GRUNDBOK_TOKEN` är satt.

Databasen (`grundbok.sqlite3`) och alla kvitton/underlag (`filer/`) skapas automatiskt i `--data-dir`.

### Använda Grundbok i webbläsaren

Starta Grundbok från menyn, eller öppna `http://127.0.0.1:8100/` på samma dator som servern. Första gången skapar du en användare och ett företag. Sedan loggar du in med användarnamn och lösenord.

- Under **Verifikationer** kan du söka, bokföra och rätta. **Kopiera till ny** fyller i en ny verifikation från en tidigare. Innan något bokförs visas exakt vad som kommer att hända, och först när du trycker på Bokför sparas det.
- Under **Verifikationer → Mallar** sparar du konteringsmallar för sådant som återkommer, till exempel hyra. En mall har fasta belopp, andelar av totalen eller moms. Den fyller i raderna på en ny verifikation, men bokför aldrig själv. En bokförd verifikation går också att spara som mall.
- En bokförd verifikation ändras aldrig. När du rättar den bokförs en ny med omvända belopp, och om du vill en till med rätt uppgifter.
- Under **Kvitton** laddar du upp bilder och PDF, fyller i uppgifterna bredvid förhandsvisningen och bokför. Även här visas verifikationen först. Avtal och annat som inte ska bokföras markerar du med "Ska inte bokföras". Något som laddats upp av misstag kan tas bort innan det är bokfört.
- En leverantörsfaktura som inte är betald väljer du "Inte betald än" för. Vid faktureringsmetoden bokförs den direkt som skuld. Vid kontantmetoden sparas den, och bokförs när du väljer vilket konto den betalades från.
- Under **Rapporter** finns resultaträkning, balansräkning, huvudbok, grundbok och moms. Resultat- och balansräkningen jämförs med förra året om det finns i Grundbok. De och huvudboken går att visa för en månad, ett kvartal eller egna datum, och att spara som PDF. Där laddar du också ner bokföringen som SIE-fil. När en momsperiod är slut bokför du momsen där, och då låses perioden. Den senaste perioden går att återkalla så länge året är öppet. Deklarationen lämnar du själv hos Skatteverket, och kan ladda ner den som en fil att ladda upp där.
- Under **Fakturor** skriver du ett utkast, granskar det och utfärdar det. Då får det ett nummer och kan inte ändras. PDF-filen skickar du själv till kunden. När pengarna kommer registrerar du betalningen på fakturan, och där kan du också kreditera hela eller en del av den.
- Under **Offerter** skriver du offerter och följesedlar, utfärdar dem, laddar ner PDF, registrerar kundens svar, kopierar och gör en följesedel eller faktura av en offert.
- Under **Kunder** lägger du till och ändrar kunder. Där exporterar du dem också till en CSV-fil för Excel eller LibreOffice, och importerar från en fil. Kolumnerna gissas från rubrikerna, och du ser vilka kunder som är nya, vilka som finns och vilka rader som har fel innan något sparas. Tomma celler tar inte bort uppgifter som redan finns, och importen går att ångra. En utfärdad faktura behåller de gamla uppgifterna.
- Under **Inventarier** lägger du in inventarier, ändrar eller tar bort dem, registrerar försäljning eller skrotning och bokför årets avskrivning (för enskild firma med huvudregel, alternativregel, full avskrivning eller utan avskrivning; för HB, KB och AB planenlig med eller utan överavskrivning). En bokförd avskrivning kan ångras och bokföras om.
- Under **Bokslut** ser du vad som återstår innan året kan avslutas, delar upp kostnader och intäkter som gäller flera år (perioden anger du på verifikationen), tar upp obetalda fakturor vid årsskiftet om du har kontantmetoden och avslutar året. För aktiebolag sköter du också periodiseringsfonder, skattemässiga justeringar (INK2S), bolagsskatt, F-skattavräkning, genomgång före årsavslutet samt årsstämma med vinstdisposition och stämmoprotokoll som PDF. Under **Årsredovisning** svarar du på om bolaget får använda K2 och fyller i verksamhet, noter, förslag till utdelning och underskrifter. Det som återstår står överst, och årsredovisningen går inte att spara förrän allt som krävs finns. Under **Inkomstdeklaration 2** ser du hela blanketten ruta för ruta och fyller i det som inte går att räkna ur bokföringen, till exempel fastighetsavgift. Grundbok lämnar inte in deklarationen. När året är avslutat sparar du årsbokslut (K1) eller årsredovisning (K2) som PDF och laddar upp det undertecknade exemplaret. För aktiebolag visas sedan hur årsredovisningen lämnas in till Bolagsverket: digitalt med den fristående tjänsten [Gredor](https://gredor.se), som läser en fil med saldon från Grundbok, eller på papper. Du kan också ladda ner årsredovisningen som färdig iXBRL-fil i Bolagsverkets format. Den måste lämnas in genom en tjänst som är ansluten till Bolagsverket. Grundbok skickar inte in något. För handels- och kommanditbolag visas Inkomstdeklaration 4 (INK4R, INK4S och INK4DU) ruta för ruta, med över- eller underskottet fördelat på delägarna. När året är avslutat laddar du ner NE, Inkomstdeklaration 2 eller 4 som filer till Skatteverket. Sidan listar det som inte följer med och som du fyller i själv.
- Under **Företaget** fyller en administratör i adress, momsregistreringsnummer, bankgiro och annat som skrivs ut på fakturorna. Saknas något visas det innan fakturan utfärdas. Innan något är bokfört kan du även byta företagsform och första räkenskapsår, och innan den första fakturan är utfärdad sätta startnummer. Där finns också **Fakturamall** (logotyp, brevpapper, färg och förhandsvisning som PDF) samt **Delägare** för handels- och kommanditbolag (delägare, kapital och bekräftelse av resultatfördelning).
- Under **Företaget → Ingående balans** för du in tillgångar, skulder och eget kapital från ett tidigare program, för det första räkenskapsåret. Det går att ändra tills året är avslutat.
- Under **Företaget → Importera SIE 4-fil** läser du in verifikationer från ett annat program. Först visas företag, år, konton som saknas och varningar. Importen går inte att ångra.
- Under **Bank** lägger du in en CSV-fil från banken eller klistrar in rader. Kolumnerna i filen gissas, och ditt val sparas till nästa fil med samma rubriker. Innan något läggs in ser du raderna, vilka som redan finns och om saldona inte går ihop, och väljer vilka som ska med. För varje rad visas förslag, till exempel en faktura eller ett kvitto med samma belopp, eller så väljer du konto själv. Där finns även **Avstämning** mot kontoutdraget, **Köp utan kvitto** (för att komplettera bokförda bankköp med kvitto och moms), **Regler** (egna bankregler och förslag på återkommande rader) samt **Importer** (där du kan ångra en import där inget är bokfört).
- Klienten är inbyggd i servern och hämtar inget från internet. Koden ligger i `clients/web`, utan byggsteg.
- Du loggas ut efter 12 timmar utan att ha gjort något, och när servern startas om.
- Under **Företaget → Användare** väljer en administratör vilka som har tillgång till företaget och om de får läsa, lämna förslag, bokföra eller administrera. En ny användare får ett lösenord som bara visas en gång, och byter det sedan själv. Tar du bort någon finns användaren kvar i loggen, men kommer inte åt företaget. Användarens API-nycklar för företaget slutar också gälla.
- Under **Företaget → API-nycklar** skapar en administratör nycklar åt andra program, till exempel MCP-servern, och återkallar dem. En nyckel gäller ett företag, visas bara när den skapas och handlar i ditt namn.
- Klicka på ditt namn uppe till höger för att byta lösenord. Då loggas du ut i andra webbläsare.
- Har du glömt lösenordet väljer du **Glömt lösenordet?** vid inloggningen. Grundbok sparar en engångskod i filen `aterstall-losenord.txt` i datakatalogen, och med den väljer du ett nytt. Koden gäller i 15 minuter.

### Prova med ett demoföretag

```bash
grundbok-server --demo                    # öppnar demon, skapar den första gången
grundbok-server --demo --aterstall-demo   # tar bort demon och skapar den på nytt
```

- Demon har ett avslutat år och innevarande år fram till i dag, med fakturor, kvitton, bankrader, moms, en inventarie och ett årsbokslut. Allt är påhittat.
- Den ligger i `./demo-data`, eller i katalogen du anger med `--demo-dir`, skild från din egen bokföring. `--demo` går inte att kombinera med `--data-dir`.
- Logga in i webbläsaren med `demo` och lösenordet `demo-grundbok`.
- Företaget har id 1. Skicka `X-Actor-Id: 1` när du ändrar något genom API:et.
- Innevarande år fylls inte på av sig självt. Återställ demon för att få den aktuell.
- Återställningen tar bara bort databasen och filerna i en katalog som innehåller `GRUNDBOK-DEMO.txt`. En katalog med annat innehåll nekas.

### Drift som Linux-tjänst (`systemd`)

1. Bygg release-binären:
   ```bash
   cargo build --release -p grundbok-server
   sudo install -m 755 target/release/grundbok-server /usr/local/bin/grundbok-server
   ```
2. Skapa en miljöfil med en fast tjänstetoken (t.ex. 32 slumpade byte):
   ```bash
   sudo mkdir -p /etc/grundbok
   echo "GRUNDBOK_TOKEN=gb_srv_$(openssl rand -hex 24)" | sudo tee /etc/grundbok/grundbok.env > /dev/null
   sudo chmod 600 /etc/grundbok/grundbok.env
   ```
3. Installera och starta tjänsten med [packaging/linux/grundbok.service](../packaging/linux/grundbok.service):
   ```bash
   sudo cp packaging/linux/grundbok.service /etc/systemd/system/
   sudo systemctl daemon-reload
   sudo systemctl enable --now grundbok.service
   ```

Tjänsten körs sandboxad (`DynamicUser=yes`, `ProtectSystem=strict`, `NoNewPrivileges=yes`), binder endast till `127.0.0.1:8100` och lagrar all data i `/var/lib/grundbok`. Krypteringsnyckeln till sparade AI-nycklar ligger för sig i `/var/lib/grundbok-nyckel`.

Uppgraderar du från en tjänstefil utan `GRUNDBOK_NYCKELFIL` kopierar du in den nya och kör `daemon-reload` och `restart`. Med den gamla startar servern, men det går inte att spara någon AI-nyckel.

### Flera datorer mot en gemensam server

Flera personer kan arbeta i samma bokföring från var sin dator. Bokföringen ligger då på en server, och de andra datorerna når den krypterat. Använd det på ett eget nät eller genom VPN. Lägg inte servern öppet på internet, eftersom Grundbok inte har tvåstegsinloggning.

Grundbok lyssnar bara på den egna datorn. En proxy på samma dator sköter HTTPS och certifikatet:

1. Installera servern som [Linux-tjänst](#drift-som-linux-tjänst-systemd), eller kör `grundbok-server` på annat sätt.
2. Skapa den första användaren och företaget **innan** du ställer in namnet, i webbläsaren på serverns dator (`http://127.0.0.1:8100/`) eller med [tjänstetoken](#steg-1-skapa-användare-och-företag).
3. Ställ in namnet som de andra datorerna använder, och starta om. Som tjänst läggs det i `/etc/grundbok/grundbok.env`:
   ```bash
   GRUNDBOK_SERVER_NAME=bokforing.example.se
   ```
   Annars startar du med `--server-name bokforing.example.se`. Flera namn skiljs med komma.
4. Starta en proxy:
   - **Caddy** skaffar och förnyar certifikatet själv. Lägg det här i `/etc/caddy/Caddyfile`. På ett nät som inte nås från internet behövs en [DNS-kontroll](https://caddyserver.com/docs/automatic-https#dns-challenge) för certifikatet, eller `tls internal` och att Caddys rotcertifikat installeras på varje dator.
     ```
     bokforing.example.se {
         reverse_proxy 127.0.0.1:8100
     }
     ```
   - **Tailscale** ger både nätet och certifikatet. Slå på HTTPS för nätet i Tailscale och kör `tailscale serve --bg 8100`. Namnet är datorns fulla namn, till exempel `kontoret.namn.ts.net`.
5. Lägg till de andra användarna i företaget och välj vad de får göra.
6. På varje dator startar du Grundbok, väljer **Mot en server** och skriver `https://bokforing.example.se`. Det går också att öppna adressen direkt i webbläsaren.

- Andra namn än de inställda nekas, liksom anrop som proxyn har tagit emot okrypterat (`X-Forwarded-Proto: http`). Proxyn måste skicka vidare det ursprungliga `Host`-namnet, vilket Caddy gör. För nginx behövs `proxy_set_header Host $host;` och `proxy_set_header X-Forwarded-Proto $scheme;`.
- Ett glömt lösenord återställs på serverns dator: starta tillfälligt utan servernamn och välj **Glömt lösenordet?** där.
- Kryptera serverns disk, till exempel med LUKS eller BitLocker. HTTPS skyddar bara trafiken.

### Driftlogg och felkoder

Servern skriver sin logg till standard ut. Som systemd-tjänst läser du den med `journalctl -u grundbok`.

- Varje anrop ger en rad med metod, sökväg, status och tid. Nekade anrop är `WARN` och interna fel `ERROR`.
- Vid ett internt fel får klienten en felkod i stället för databasens feltext. Sök efter koden i loggen för att se orsaken.
- `RUST_LOG` styr hur mycket som visas: `error`, `warn`, `info` (standard), `debug` eller `trace`.
- Nycklar, frågesträngar, belopp och anropens innehåll loggas inte. Den slumpade start-token skrivs ut vid start om `GRUNDBOK_TOKEN` inte är satt.

### Bygga installationsfilerna

- **Windows:** `cargo build --release -p grundbok-server`, och sedan `packaging/windows/installer.iss` med Inno Setup. `packaging/windows/prov.ps1` installerar, startar, avslutar och avinstallerar.
- **Linux:** `cargo build --release -p grundbok-server`, och sedan `packaging/linux/bygg-deb.sh` på Debian eller Ubuntu. `packaging/linux/prov.sh target/release/grundbok` provar start och avslut utan att röra din egen bokföring.

---

## 3. Säkerhet

- **Lokal isolering:** Servern vägrar starta på annat än `127.0.0.1` / `::1`. Den tar bara emot anrop där `Origin` och `Host` är `127.0.0.1`, `localhost` eller `[::1]`, med valfri port (annars HTTP `403 Forbidden`), vilket skyddar mot DNS-rebinding och cross-origin-attacker. Med `--server-name` godtas också de namnen, men bara över HTTPS, och sessionscookien får `Secure`.
- **Lösenord & API-nycklar:** Användarlösenord hashas med **Argon2id**. API-nycklar lagras bara som SHA-256-hash och kopplas till ett specifikt företag samt granulära behörigheter (`las`, `forslag`, `skriv`, `admin`).
- **Webbinloggning:** Webbläsaren får en sessionscookie (`HttpOnly`, `SameSite=Strict`) som sidans JavaScript inte kan läsa. Tjänstetoken används aldrig i webbläsaren. Användaren har bara sina egna rättigheter i de företag den hör till. Anrop som ändrar något nekas om de inte kommer från Grundboks egen sida, även när den andra sidan ligger på samma dator. Efter fem misslyckade försök måste man vänta en minut. När lösenordet ändras slutar användarens andra sessioner att gälla.
- **Glömt lösenord:** Den som kan läsa filerna i datakatalogen kan välja ett nytt lösenord åt en användare, och kommer ändå åt hela bokföringen där. Koden visas aldrig i svaret eller loggen. Det går bara i lokalt läge.
- **Filsäkerhet:** Uppladdade kvitton och fakturor kontrolleras mot path traversal, maxstorlek (25 MB), bilddimensioner (max 100 MP) och sparas atomiskt med SHA-256-kontrollsumma. Bara bilder och PDF visas i webbläsaren, andra filtyper laddas ner.
- **AI-nycklar:** API-nycklar som sparas i databasen (under *Företaget → AI och kvittoavläsning*) krypteras med autentiserad kryptering (`XChaCha20-Poly1305`) där företaget och leverantören binds till chiffertexten. Huvudnyckeln sparas **utanför datakatalogen** (skyddad med Windows DPAPI i `%APPDATA%\Grundbok\ai.key` på Windows, eller i `~/.config/grundbok/ai.key` med rättigheten `0600` på Linux/macOS; kan styras med miljövariabeln `GRUNDBOK_NYCKELFIL`). Filen skapas första gången en AI-nyckel sparas. Går det inte startar Grundbok ändå, och felet kommer när nyckeln ska sparas. **Säkerhetskopiera nyckelfilen för sig**, helst på en annan plats än databasen. En kopia av enbart databasen eller datakatalogen räcker därför inte för att läsa API-nycklarna. Skyddet gäller databasfilen och säkerhetskopior – den som har full åtkomst till användarkontots filer på samma dator kan fortfarande komma åt nyckelfilen på Linux. Vid återställning på en ny dator startar Grundbok som vanligt och bokföringen påverkas inte; du behöver bara ange API-nyckeln igen (eller använda miljövariablerna `GRUNDBOK_ANTHROPIC_KEY`, `GRUNDBOK_OPENAI_KEY` eller `GRUNDBOK_GEMINI_KEY`). Nycklar hanteras i minnet via `secrecy::SecretString` och loggas aldrig. Betalda AI-anrop körs aldrig om av sig själva.
- **Webhooks:** Alla utgående webhooks signeras med HMAC-SHA256 i headern `X-Grundbok-Signature: sha256=<hex>`.

---

## 4. Kom igång med HTTP-API:et

Alla adresser utom webbklienten (`/` och `/webb/`), inloggningen, `/health`, `/docs`, `/openapi.json` och `GET /api/v1/commands` kräver headern:
```http
Authorization: Bearer <din-token-eller-api-nyckel>
```
Webbklienten använder i stället en sessionscookie: `POST /api/v1/auth/session` loggar in, `GET` visar vem som är inloggad och `DELETE` loggar ut. `POST /api/v1/auth/setup` skapar den första användaren. `POST /api/v1/auth/password` byter lösenord (`nuvarande`, `nytt`).

### Steg 1: Skapa användare och företag
```bash
# Skapa den första användaren med tjänstetoken. Därefter krävs även X-Actor-Id: den användare som utför det.
curl -s -X POST http://127.0.0.1:8100/api/v1/auth/users \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"anvandarnamn":"anna","namn":"Anna Andersson","epost":"anna@example.se","losenord":"ett-starkt-losenord"}'

# Skapa företag (form: enskild | hb | ab, metod: kontant | faktura)
curl -s -X POST http://127.0.0.1:8100/api/v1/companies \
  -H "Authorization: Bearer $TOKEN" \
  -H "X-Actor-Id: 1" \
  -H "Content-Type: application/json" \
  -d '{"user_id":1,"namn":"Exempel AB","orgnr":"559123-4567","form":"enskild","metod":"kontant","momsregistrerad":true,"momsperiod":"ar"}'
```

En API-nyckel med rättigheten `admin` fungerar också. Den kan bara skapa företag åt sin egen användare.

Bakom en omvänd proxy måste proxyn skicka `Host: 127.0.0.1:8100` vidare, annars svarar servern `403`.

### Steg 2: Provkör och bokför en verifikation
```bash
# Provkör först (sparar inget)
curl -s -X POST "http://127.0.0.1:8100/api/v1/companies/1/vouchers?dry_run=true" \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  -d '{
    "datum": "2026-03-10",
    "text": "Kontorsmaterial",
    "motpart": "Kontorsbutiken AB",
    "rader": [
      {"konto": 6110, "ore": 8000},
      {"konto": 2641, "ore": 2000},
      {"konto": 1930, "ore": -10000}
    ]
  }'

# Bokför skarpt med Idempotency-Key
curl -s -X POST "http://127.0.0.1:8100/api/v1/companies/1/vouchers" \
  -H "Authorization: Bearer $TOKEN" \
  -H "Idempotency-Key: order-2026-0001" \
  -H "Content-Type: application/json" \
  -d '{ ... }'
```

### Steg 3: Viktiga endpoints
| Metod & Sökväg | Beskrivning |
|---|---|
| `GET /api/v1/commands` | Katalog över alla kommandon, behörigheter, `dry_run`-stöd och om de kan ångras |
| `POST /api/v1/companies/{id}/commands` | **Gemensam kommandokanal (Single-Lane):** tar `{"command": "...", "payload": {...}}` med `?dry_run=true` och `Idempotency-Key` |
| `GET /api/v1/companies/{id}/events` | **Realtidsström (SSE):** strömmar varje utfört kommando & uppladdning i realtid till andra anslutna appar/UI:n för samma företag |
| `GET /openapi.json` & `GET /docs` | OpenAPI 3.1-specifikation och dokumentation |
| `GET /api/v1/companies/{id}/accounts` | Kontoplan med företagets egna kontoval |
| `GET/POST /api/v1/companies/{id}/vouchers` | Lista, provkör (`?dry_run=true`) och bokför verifikationer |
| `GET /api/v1/companies/{id}/vouchers?q=...&fran=...&tom=...&limit=...&offset=...` | Sök och bläddra bland årets verifikationer. `q` söker i text, motpart, hänvisning, nummer och belopp (`1 250,50`). Varje rad har `nr`, `omslutning` och `antal_underlag` |
| `GET /api/v1/companies/{id}/vouchers/{vid}` | En verifikation med rader, underlag och rättelser |
| `POST /api/v1/companies/{id}/vouchers/{vid}/correct` | Skapa rättelseverifikation (och valfri ny verifikation) |
| `GET /api/v1/companies/{id}/template` | Mallen för fakturor, offerter och följesedlar |
| `POST /api/v1/companies/{id}/template/images?falt=…` | Ladda upp logotyp eller brevpapper till mallen (kräver `admin`) |
| `POST /api/v1/companies/{id}/template/preview/pdf?slag=…` | Visa mallen som PDF med osparade ändringar och påhittade uppgifter |
| `GET/POST /api/v1/companies/{id}/receipts` | Lista och ladda upp kvitton/underlag (sparas av Grundbok med SHA-256) |
| `GET /api/v1/companies/{id}/receipts/{rid}/download` | Ladda ner SHA-256-verifierat underlag direkt från Grundbok |
| `GET /api/v1/companies/{id}/vouchers/{vid}/attachments` | Lista alla kopplade underlag/bilagor för en verifikation |
| `GET /api/v1/companies/{id}/overview` | Nyckeltalskort och månadsöversikt inkl. moms |
| `GET /api/v1/companies/{id}/reports/income-statement` | Resultaträkning. `fran` och `tom` begränsar den till en del av räkenskapsåret. Med `jamfor=true` följer förra räkenskapsåret med i `foregaende`, per konto och för summorna. En del av året jämförs med samma dagar året innan |
| `GET /api/v1/companies/{id}/reports/balance-sheet` | Balansräkning per `tom`, annars per årets slut. `jamfor=true` fungerar som för resultaträkningen |
| `GET /api/v1/companies/{id}/reports/general-ledger?konto=...` | Huvudbok för alla konton eller ett. Med `fran` och `tom` är det ingående saldot det som gällde när `fran` började |
| `GET /api/v1/companies/{id}/reports/income-statement/pdf`, `…/balance-sheet/pdf`, `…/general-ledger/pdf` | Samma rapporter som PDF, med samma val |
| `GET /api/v1/companies/{id}/reports/vat?fran=...&tom=...` | Momsrutor enligt Skatteverket |
| `GET /api/v1/companies/{id}/reports/sie4` | Exportera SIE 4E. Med `bara_saldon=true` blir det en SIE typ 1-fil med årets och förra årets saldon, utan verifikationer |
| `GET /api/v1/companies/{id}/depreciation` | Avskrivningsunderlag (EF 30%/20% eller HB/AB planenlig). `verifikation_id` är årets avskrivning om den är bokförd. `manader` anger hur länge en enskild firma har drivits under det första året, annars används räkenskapsårets längd |
| `GET /api/v1/companies/{id}/closing/checks` | Vad som återstår innan året kan avslutas (tom lista = klart). `arsavslut` nekas av samma hinder |
| `GET /api/v1/companies/{id}/vat-periods/available` | Årets momsperioder enligt företagets inställning, och om de har passerat och redovisats |
| `GET /api/v1/companies/{id}/vat-periods/{pid}/eskd` | En redovisad momsperiod som fil till Skatteverkets e-tjänst |
| `GET /api/v1/companies/{id}/closing/k1` | Förenklat årsbokslut (K1/NE-rutor B1–U4) |
| `GET /api/v1/companies/{id}/closing/k1/pdf` | Utkast till förenklat årsbokslut som PDF |
| `GET /api/v1/companies/{id}/closing/accruals?ar_id=...` | Periodisering: gränsen och dess källa, förslag, bokförda och de som ska återföras |
| `GET /api/v1/companies/{id}/closing/statements` | Sparade årsbokslut. Lägg till `/{sid}` eller `/{sid}/pdf` för ett av dem |
| `GET /api/v1/companies/{id}/closing/k2` | Årsredovisning enligt K2 för AB som JSON: alla rader med jämförelseår, eget kapital, resultatdisposition, noter, frågor om bolaget får använda K2, `fel` som måste åtgärdas och `varningar` |
| `GET /api/v1/companies/{id}/closing/k2/pdf` | Årsredovisningen som PDF med underskrifter och fastställelseintyg. Det står UTKAST på sidorna tills året är avslutat och allt är ifyllt |
| `POST /api/v1/companies/{id}/closing/k2/ixbrl` | Årsredovisningen med fastställelseintyg som iXBRL-fil i Bolagsverkets format. Skicka `{tilltalsnamn, efternamn, roll, utan_revisor, underskriftsdatum}` för den som intygar. För avslutade år som börjar 2024-07-01 till 2025-12-31, när stämmans beslut är registrerat och bolaget inte har revisor. Annars svaret 400 med allt som saknas. Inget sparas eller skickas in |
| `GET /api/v1/companies/{id}/closing/ink2` | INK2R, INK2S och bolagsskatt 20,6 % (AB) |
| `GET /api/v1/companies/{id}/closing/ink4` | INK4R, INK4S och delägarnas uppgifter (HB/KB), med fältkoder och varning för konton utan ruta |
| `GET /api/v1/companies/{id}/closing/sru?ar_id=...` | Vad SRU-filerna till Skatteverket innehåller, vad som saknas (`saknas`) och vad som hindrar nedladdning (`hinder`). Räkenskapsår som slutar 2022-09-01 till 2027-08-31 |
| `GET /api/v1/companies/{id}/closing/sru/INFO.SRU`, `…/BLANKETTER.SRU` | NE, INK2 eller INK4 för ett avslutat år. Skatteverket vill ha båda filerna |
| `GET /api/v1/companies/{id}/ab/owner-debt` | Ägarskuld per person på konto 2893 (AB) |
| `GET/POST /api/v1/companies/{id}/modules` | Lista aktiva moduler (inbyggda + externa) och registrera extern modul |
| `GET /api/v1/companies/{id}/ai/discover` | Skanna lokala AI-servrar (Ollama, Strata, LM Studio, vLLM), visa Claude/Codex/AGY-status och färdig MCP-konfig |
| `GET /api/v1/companies/{id}/ledger/receivables` | Kundreskontra i 4 åldershinkar (`payables` för leverantörer) |
| `GET /api/v1/companies/{id}/ledger/reconcile` | Avstämning av reskontra mot 1510 och 2440 |
| `POST /api/v1/companies/{id}/bank/import/preview` | Visar hur en bankfil (`format: "csv"`) eller inklistrad text (`"klistrad"`) skulle importeras. `delimiter`, `rubrikrad` och `kolumner` gissas om de utelämnas. Varje rad har ett radnummer i `rad` och `finns` om den redan är importerad. Sparar inget |
| `POST /api/v1/companies/{id}/bank/import` | Importerar. Skicka radnumren i `valda` för att bara ta med några rader, och `spara_kolumner: true` för att komma ihåg kolumnerna |
| `GET /api/v1/companies/{id}/bank/imports` | Alla importer. De med `kan_angras` kan ångras med `angra_bankimport` |
| `GET /api/v1/companies/{id}/bank/suggestions` | Förslag för ohanterade bankrader. `forslag` har `slag`, `id`, `konto` och `sakert`, de troligaste först. `slag` är `verifikation`, `kundfaktura`, `leverantorsfaktura`, `kvitto`, `flytt` eller `regel` |
| `GET /api/v1/companies/{id}/bank/missing-receipts` | Köp som är bokförda från banken men saknar kvitto |
| `GET /api/v1/companies/{id}/bank/recurring` | Återkommande bankrader som ingen regel passar |
| `GET /api/v1/companies/{id}/bank/reconciliations?ar_id=...` | Årets avstämningar av bankkonton. `skapa_avstamning` kan provköras och visar då `bokfort_ore`, det bokförda saldot |
| `GET /api/v1/companies/{id}/receipts/{rid}/bank-matches` | Bokförda bankköp som troligen hör till kvittot. Slutför med `komplettera_kvitto` i stället för att bokföra igen |
| `GET /api/v1/companies/{id}/invoices/{iid}/pdf` | Ladda ner faktura som PDF. En faktura som flyttats hit från ett annat program visas som originalet |
| `GET`, `POST /api/v1/companies/{id}/api-keys` | API-nycklar som gäller, och skapa en (`namn`, `roll`: `las`, `forslag`, `skriv` eller `admin`). Nyckeln står bara i svaret. Kräver `admin` |
| `DELETE /api/v1/companies/{id}/api-keys/{nyckel-id}` | Återkalla en nyckel. Kräver `admin` |
| `GET`, `POST /api/v1/companies/{id}/members` | Användare med tillgång till företaget, och lägg till en (`anvandarnamn`, `roll`: `las`, `forslag`, `skriv` eller `admin`, `ny`, `namn`). En ny användares lösenord står bara i svaret. Kräver `admin` |
| `PUT`, `DELETE /api/v1/companies/{id}/members/{användar-id}` | Ändra `roll`, eller ta bort tillgången. Kräver `admin` |
| `GET /api/v1/companies/{id}/customers`, `invoices`, `documents`, `proposals`, `assets`, `partners`, `bank/reconciliations`, `audit-log`, `system-docs` | Lista. Lägg till `/{id}` för en enskild post |
| `GET /api/v1/companies/{id}/customers/export` | Kunderna som CSV (semikolon, UTF-8). En cell som ett kalkylprogram hade tolkat som en formel får en apostrof först |
| `POST /api/v1/companies/{id}/customers/import/preview` | Visar hur en CSV-fil (`innehall`, valfritt `kolumner`) skulle importeras. Importera med kommandot `importera_kunder` |
| `GET /api/v1/companies/{id}/documents/{did}/pdf` | Offert eller följesedel som PDF. Utan `/pdf` ges raderna med `netto_ore` och `summor` |
| `POST /api/v1/companies/{id}/proposals` | Skapa förslag (kräver `forslag`) |
| `POST /api/v1/companies/{id}/proposals/{pid}/approve` | Godkänn och bokför förslag (kräver `skriv`) |
| `POST /api/v1/companies/{id}/webhooks` | Registrera signerad webhook (kräver `admin`) |
| `GET /api/v1/companies/{id}/package` | Exportera komplett företagspaket med alla filer som `.zip`. Nekas om någon fil saknas eller är skadad, se [avsnitt 8](#8-säkerhetskopiering-7-årsregeln-i-bfl) |
| `GET /api/v1/companies/{id}/files/check` | Kontrollera att bokföringens alla filer finns och är oförändrade, utan att exportera |

Du kan också öppna `examples/enkel-ui/index.html` direkt i webbläsaren för att provköra API:et grafiskt.

### Spara och underteckna årsbokslut

1. Avsluta året med `arsavslut`. Det går från dagen efter bokslutsdagen. Är företaget momsregistrerat ska årets sista momsperiod vara bokförd, även om ingen moms finns. Kommandot kan provköras, och svaret är `null` om året inte har något resultat.
2. `uppratta_arsbokslut` sparar bokslutet som PDF med SHA-256. För enskild firma kan `upplysningar` (`u1`–`u4`) anges. Kan göras om tills ett exemplar är undertecknat.
3. Skriv under, ladda upp exemplaret med `POST /receipts` och koppla det med `underteckna_arsbokslut`. Därefter är årets bokslut låst, och filen räknas som bilaga.

`spara_systemdokumentation` sparar en ny låst version av systemdokumentationen.

### Årsavslut i aktiebolag

| Kommando | Gör |
|---|---|
| `ab_spara_skattejusteringar` | Justeringar i hela kronor per punkt i INK2S: `{ "4.5b": 1000, "4.14a": 5000 }`. Beloppen skrivs utan minus. `4.14a` är underskott från tidigare år. `null` går tillbaka till det beräknade beloppet |
| `ab_bokfor_periodiseringsfond` | Avsättning, högst 25 %. Kontot 2120–2129 följer årets sista siffra |
| `ab_aterfor_periodiseringsfond` | Återför från `konto`, eller från de äldsta fonderna först |
| `ab_bokfor_bolagsskatt` | Bokför `skatt`, eller det beräknade beloppet om det utelämnas |
| `ab_ta_bort_bolagsskatt` | Vänder årets bolagsskatt och en gjord avräkning av F-skatten, så att skatten kan bokföras och avräknas igen |
| `ab_spara_ink2_uppgifter` | Det i INK2 som Grundbok inte kan räkna ut, per ruta eller fråga: `{ "1.8": 1500000, "4.21": 20000, "revision": "nej", "uppdragstagare": "ja", "ovriga_upplysningar": true, "varuinkop": "3.5" }`. `null` tar bort uppgiften. Går även när året är avslutat |
| `ab_spara_k2_uppgifter` | Texter, noter, förslag till utdelning och underskrifter till årsredovisningen (K2). Hela `uppgifter` ersätts, så hämta dem först med `closing/k2`. Går även när året är avslutat, tills årsredovisningen är undertecknad |
| `ab_spara_genomgang` | Sparar vem som gick igenom bokslutet och när. `klara` ska innehålla alla punkter i `closing/review` |
| `ab_bokfor_vinstdisposition` | Stämmans beslut. `ordforande` och `justerare` kommer med i protokollet |

| Adress (`/api/v1/companies/{id}/closing/...?ar_id=`) | Visar |
|---|---|
| `ink2` | Räkenskapsschema (INK2R) med blankettens rutor och Skatteverkets fältkoder, `justeringar` med beräknade och sparade belopp, skatt, underskott som är kvar och `varningar` för det som inte säkert kan räknas ut och för konton som saknar ruta |
| `ink2/form` | Hela Inkomstdeklaration 2 ruta för ruta: huvudblanketten, INK2R och INK2S, med fältkod, tryckt tecken, kontona bakom och vad som måste fyllas i för hand |
| `allocation-funds` | Periodiseringsfonder per avsättningsår och när de senast ska återföras |
| `review` | Punkterna att gå igenom, och den sparade genomgången |
| `meeting-minutes/pdf` | Underlag till stämmoprotokoll. Det som inte är registrerat blir linjer att fylla i |

Alla kommandon som bokför något här kan provköras.

En fond som är sex år gammal hindrar `arsavslut` tills den är återförd. Fonder på 2110 visar inte vilket år de är från och måste bevakas för hand.

### Delägare i handels- och kommanditbolag

| Kommando | Gör |
|---|---|
| `lagg_till_delagare` | Högst fyra. `plats` 1–4 styr kontona 2010–2049 och kan inte bytas |
| `uppdatera_delagare` | Ändrar namn, nummer, andel, roll eller insats. `slag` kan inte bytas efter det första årsavslutet |
| `ta_bort_delagare` | Bara en delägare som aldrig har använts |
| `bekrafta_resultatfordelning` | Fördelar årets resultat efter andelarna, eller med `delar`: `[{ "delagare_id": 1, "belopp": 50000 }]`. Vinst är plus, och summan ska bli årets resultat |

`arsavslut` nekas tills bolaget har minst två delägare, andelarna blir en hel och fördelningen är bekräftad. Ändras resultatet efter bekräftelsen ska det bekräftas igen.

`GET /api/v1/companies/{id}/partners/capital?ar_id=...` visar varje delägares kapital: vid årets början, uttag, insättningar, resultat och vid årets slut. `bekraftad: false` betyder att resultatet är fördelat preliminärt.

### Konteringsmallar

`skapa_konteringsmall`, `uppdatera_konteringsmall`, `ta_bort_konteringsmall` och `spara_verifikation_som_mall` sköter mallarna. `GET /api/v1/companies/{id}/voucher-templates` listar egna och färdiga, och `POST .../voucher-templates/preview` räknar ut raderna för ett belopp utan att bokföra.

En rad är `fast` (`ore`), `andel` (`procent` av totalen) eller `moms` (`sats` 25, 12 eller 6, med `netto: true` för beloppet utan moms). Avrundningen hamnar på raden med `avrundningsrad`. Går raderna inte ihop nekas mallen.

### Obetalda fakturor vid årsskiftet (kontantmetoden)

`bokfor_bokslutsfordringar` tar upp obetalda fakturor på 1510 och 2440 per bokslutsdagen. Har fakturan redan betalats på det nya året rättas den betalningen, så att den går mot 1510 eller 2440 och beloppet inte räknas två gånger. Kreditfakturor från det nya året bokförs mot 1510. Har ett kvitto kompletterats efter bankraden vänds även den verifikationen, eftersom hela momsen då ligger på det gamla året. Rättelsen får betalningens datum, eller den första öppna dagen om perioden är låst. Provkörningen (`?dry_run=true`) visar även rättelserna.

### Periodisering över årsskiftet

En kostnad eller intäkt som gäller flera år, till exempel en försäkring, kan delas upp mellan åren. Det är aldrig tvingande.

| Kommando | Gör |
|---|---|
| `satt_periodisering` | Anger perioden (`fran`, `tom`) för en verifikationsrad (`rad_id`) på konto 3000–8799. Inget bokförs |
| `ta_bort_periodisering` | Tar bort perioden |
| `bokfor_periodisering` | Bokför valda `poster`: `[{ "periodisering_id": 1, "interimskonto": 1790 }]` på årets sista dag. Finns nästa räkenskapsår bokförs återföringen direkt. Kan provköras |
| `aterfor_periodisering` | Återför förra årets periodiseringar på årets första dag. Kan provköras |
| `angra_periodisering` | Tar ut en periodisering och dess återföring, så länge året är öppet. Kan provköras |

- **Beloppet** delas lika mellan månaderna. Börjar eller slutar perioden mitt i en månad räknas dagar. Räcker perioden över flera år räknas resten ut vid varje bokslut.
- **Kontot** är 1790 för tillgångar och 2990 för skulder. Använder företaget ett särskilt konto, till exempel 1730 för försäkringar, föreslås det. Du kan byta konto inom 17xx eller 29xx.
- **Det omvända** fungerar också: en kostnad som bokförs i januari men gäller december tas upp det gamla året.
- **Momsen** påverkas inte. Därför går det att periodisera även när momsperioden är redovisad och låst.
- **Rättas** verifikationen följer perioden med till den nya, om samma konto finns kvar. Är den periodiserad i ett öppet bokslut ångras periodiseringen först.
- `arsavslut` nekas om förra årets periodiseringar inte är återförda.

När det behövs beror på företagsformen:

| Form | Regel |
|---|---|
| Aktiebolag (K2) | Under 7 000 kr behövs det inte, för år som börjar efter 2025-12-31. Tidigare år: 5 000 kr (BFNAR 2016:10 punkt 2.4) |
| Handels- och kommanditbolag | Under 5 000 kr behövs det inte. 7 000 kr för år som börjar efter 2026-12-31, och frivilligt för år som slutar 2026-12-31 eller senare (BFNAR 2017:3 punkt 2.4) |
| Enskild firma med förenklat årsbokslut | Bara förskott på mer än 5 000 kr där leveransen eller arbetet inte har börjat (BFNAR 2006:1 punkt 6.59 och 6.72) |

### Sälja, skrota och skriva av inventarier

| Kommando | Gör |
|---|---|
| `skapa_inventarie` | Lägger till ett inventarie. För ett äldre inventarie i HB, KB eller AB anges det som redan är avskrivet i `avskrivet_ore` |
| `uppdatera_inventarie` | Ändrar `namn`, `anteckning` eller `anvandningstid` (år). Bokförda avskrivningar ändras inte |
| `ta_bort_inventarie` | Tar bort ett inventarie som lagts in av misstag. Nekas om det ingår i en bokförd avskrivning |
| `valj_utan_avskrivning` | Med `utan: true` avstår en enskild firma från årets avskrivning, och årsavslutet kräver den inte |
| `bokfor_avskrivning_ef` | Årets avskrivning i en enskild firma. `metod` är `huvud`, `alternativ` eller `full`. `manader` gäller bara det första året. Kan provköras |
| `bokfor_avskrivning_planenlig` | Årets avskrivning i HB, KB och AB, med eller utan `med_overavskrivning`. Kan provköras |
| `angra_avskrivning` | Vänder årets avskrivning på årets sista dag, så att den kan bokföras om med en annan metod. Kan provköras |
| `avyttra_inventarie` | `slag` är `sald` (med `ersattning_ore` utan moms och `moms_ore`) eller `utrangerad`. `betalkonto` är 1930 om inget anges. Kan provköras |
| `angra_avyttring` | Vänder verifikationen, om det finns någon, och tar tillbaka inventariet |

- **Enskild firma** skriver av inventarierna gemensamt. Ersättningen minskar det gemensamma värdet och resten dras av genom årets avskrivning. En utrangering ger därför ingen egen verifikation.
- **HB, KB och AB** bokför bort anskaffningsvärdet och avskrivningarna. Skillnaden mot ersättningen blir vinst (3973) eller förlust (7973). Förra årets avskrivning måste vara bokförd först.
- Är försäljningen redan bokförd, till exempel från en faktura, ange `betalkonto: 3970` och ingen moms.
- Registrera avyttringen före årets avskrivning. Är avskrivningen bokförd måste den ångras först, med `angra_avskrivning`.

### Fakturor och kunder

- `utfarda_faktura` och `kreditera_faktura` kan provköras. Svaret är då `faktura` med numret den skulle få, `rader`, `summor` och `verifikation` (`null` när inget bokförs). `betala_kundfaktura`, `bokfor_kundforlust` och `betala_leverantorsfaktura` ger verifikationen.
- `skapa_faktura_utkast` tar även `er_referens`, `meddelande` och `momstext` (varför fakturan är utan moms) och `leveransdatum`, som ska anges när leveransen inte skedde på fakturadagen. I `uppdatera_faktura_utkast` tar en tom sträng bort datumet.
- `uppdatera_kund` ändrar en kund. `uppdatera_faktura_utkast` och `ta_bort_faktura_utkast` gäller bara fakturor som inte är utfärdade.
- Företagets och kundens uppgifter sparas när en faktura, offert eller följesedel får sitt nummer. PDF-filen ändras därför inte om någon av dem senare byter adress eller bankgiro. För äldre fakturor utan sparat postnummer används dagens adress.

### Offerter och följesedlar

| Kommando | Gör |
|---|---|
| `skapa_dokument_utkast` | Utkast till `offert` eller `foljesedel`. Kan ha `datum`, `giltig_till`, `er_referens`, `markning`, `leveransadress`, `fraktsatt`, `kolli`, `vikt` och `meddelande` |
| `uppdatera_dokument_utkast`, `ta_bort_dokument_utkast` | Gäller bara tills dokumentet har fått sitt nummer |
| `utfarda_dokument` | Ger utkastet nästa nummer. En offert utan `giltig_till` gäller så många dagar som mallens `offert_dagar`, 30 om inget är valt |
| `skapa_dokument` | Skapar och numrerar i ett steg |
| `svara_pa_offert` | `ja`, `nej` eller `oppen` |
| `kopiera_dokument` | Nytt utkast med samma innehåll |
| `gor_foljesedel` | Utkast till följesedel av en offert (`dokument_id`) eller faktura (`faktura_id`) |
| `gor_faktura_av_dokument` | Fakturautkast av en offert eller följesedel. Följesedelns datum blir leveransdatum. Utan `betalningsvillkor` gäller kundens eller företagets. Nekas om dokumentet redan hör till en faktura |

### Händelseloggen
Allt som händer blir en händelse: vem, när, vilket kommando och hur det gick.

| Anrop | Ger |
|---|---|
| `GET /api/v1/companies/{id}/event-log` | Företagets händelser, senaste först. Filter: `fran` och `till` (dagar i UTC), `anvandare_id`, `kommando`, `status`, `slag` och `objekt`, `limit` (högst 1000, förval 100) och `offset` |
| `GET /api/v1/companies/{id}/event-log/{händelse}` | En händelse med det den ändrade (högst 1000 ändringar), och i `angra` om den kan ångras |
| `GET /api/v1/event-log` | Händelser utan företag, till exempel anrop med okänd nyckel. Kräver tjänstetoken |

- **En posts historik:** `?slag=Kund&objekt=7` visar allt som hänt kund 7.
- **`status`** är `ok`, `nekad` eller `fel` (tekniskt fel). `orsak` säger varför.
- **Svaret från ett kommando** innehåller `handelse_id`.
- **Nekade anrop** sparas med adress och sökväg, men aldrig med nyckeln, lösenordet eller frågedelen av adressen. Högst 20 per minut och 500 per dygn sparas för varje företag, och lika många för okända tillsammans. När taket nås står det i loggen.
- **Rensning:** gamla värden utanför bokföringen (`klass` `fritt`) töms efter 12 månader. Vem, vad och när står kvar. Ändra tiden med `{"command": "uppdatera_foretag", "payload": {"logg_manader": 24}}`, där 0 är för alltid. Bokföringens historik (`bokfort` och `regler`) rensas aldrig. Anrop från okända tas bort efter 12 månader. Rensningen körs vid start och en gång per dygn.
- Det som har rensats kan inte ångras.

### Ändringsloggen
`GET /api/v1/companies/{id}/audit-log` visar vem som ändrade vad, när och på vilket sätt (`via`). Raden sparas i samma transaktion som ändringen och går inte att ändra eller ta bort.

- **Allt loggas av databasen själv.** Varje tabell har triggers som sparar en rad när något läggs till, ändras eller tas bort. En ändring som inte hör till ett kommando eller en annan händelse stoppas.
- **`slag`** och **`objekt`** visar vilken post det gäller, till exempel `Kund` och kundens id. Varje rad i en faktura, bankimport eller ingående balans får en egen loggrad.
- **`handling`** är `ny`, `andrad` eller `bort`. Vid en ändring visar `falt` bara det som ändrats, `[före, efter]`. När något tas bort sparas hela raden.
- **`handelse_id`** visar vilka ändringar som hör till samma kommando. Rader från tiden före händelseloggen saknar det.
- **`klass`** är `bokfort` (låsta poster), `regler` (styr hur poster bokförs) eller `fritt` (övrigt). Äldre rader saknar den.
- **Hemligheter loggas aldrig.** Lösenord, API-nycklar och webhookhemligheter visas som `{"dolt": true}`. För en webhook eller extern modul sparas bara servern i adressen, eftersom resten kan innehålla en nyckel.
- **Långa texter**, som systemdokumentationen och AI-svar, loggas med sin längd. Texten finns kvar i posten. Nya verifikationer och bankrader loggas utan innehåll av samma skäl.
- **Löpnummer**, som nästa fakturanummer, loggas inte.
- **Loggas inte:** provkörningar och läsningar. Det som nekas eller misslyckas står i händelseloggen.

### Ångra
`angra_handelse` ångrar allt ett kommando ändrade. `handelse_id` står i ändringsloggen.

```json
{"command": "angra_handelse", "payload": {"handelse_id": 42}}
```

Skicka den till `POST …/commands?dry_run=true` först. Då får du veta om det går, utan att något ändras: `mojligt`, `satt`, `orsak` och `forslag`.

| `satt` | Betyder |
|---|---|
| `aterstall` | Posterna läggs tillbaka som de var |
| `kommando` | Företagets inställningar och ingående balans ändras tillbaka med samma kommando. Dess regler prövas först när du ångrar på riktigt, så det kan nekas även om `mojligt` är `true` |
| `rattelse` | Händelsen är bokförd och kan inte ångras. `forslag` innehåller färdiga kommandon som rättar den. Inget körs av sig självt |
| `nej` | Går inte. `orsak` säger varför |

- Har samma uppgift ändrats senare måste den ändringen ångras först. Felet säger vilken händelse det är.
- Ångrat blir en ny händelse. Ångra den för att göra om.
- Det krävs samma behörighet som för kommandot som ångras. Provkörningen kräver bara `las`.
- En borttagen webhook eller extern modul kan inte läggas tillbaka, eftersom loggen inte har hela adressen eller hemligheten.
- `GET /api/v1/commands` visar i `angra` vad som gäller för varje kommando.

### Händelser (SSE)

`GET /api/v1/companies/{id}/events` skickar varje lyckad händelse. `id` är händelsens nummer i händelseloggen. Skicka det senaste i `Last-Event-ID` när du ansluter igen, så kommer det du missat, även efter en omstart av servern. För det du missat är `data` tomt (`null`); hämta detaljerna med `GET …/event-log/{id}`. Svarar servern med händelsen `resync` är numret okänt eller fler än 512 händelser har missats, och då ska klienten läsa om sina uppgifter.

### Ändra företagets inställningar

Alla kräver `admin` och loggas med gammalt och nytt värde.

| Kommando | Gör |
|---|---|
| `satt_nasta_nummer` | Fortsätter en nummerserie från ett annat program. `slag` är `faktura`, `offert` eller `foljesedel`. Fakturor: bara innan den första är utfärdad. Övriga: ett högre nummer än det högsta använda |
| `uppdatera_foretag` | Namn, adress, betalningsuppgifter med mera. Momsregistreringen kan avslutas först när all moms är redovisad |
| `byt_bokforingsmetod` | `kontant` eller `faktura`. Går bara innan något bokförts i ett öppet år och när inga obokförda, obetalda fakturor finns |
| `byt_bolagsform` | `enskild`, `hb`, `kb` eller `ab`. Bara innan något är bokfört. Nekas om det finns ingående balans eller delägare |
| `satt_forsta_rakenskapsar` | `start` och `slut` för det första räkenskapsåret, högst 18 månader. Bara innan något är bokfört. Följande år börjar dagen efter `slut`. En enskild firma måste sluta den 31 december |
| `byt_momsperiod` | `ar`, `kvartal` eller `manad`. Går inte när ett öppet år har låsta momsperioder |
| `spara_kontoval` | Lägger till ett eget konto eller ändrar namn, momskod, kategori och om det är aktivt. Gäller bara det egna företaget |
| `lagg_till_bankkonto`, `ta_bort_bankkonto` | Företagets bankkonton. Listas med `GET …/bank/accounts` |
| `uppdatera_mall` | Mall för faktura, offert och följesedel. Se [Mallen för fakturor](#mallen-för-fakturor) |

### Mallen för fakturor

Mallen styr hur fakturor, offerter och följesedlar ser ut. Den läses med `GET …/template` och ändras med `uppdatera_mall` (kräver `admin`).

1. Ladda upp en bild med `POST …/template/images?falt=logotyp`. `falt` är `logotyp`, `faktura_logotyp`, `offert_logotyp`, `foljesedel_logotyp` eller `brevpapper`. Svaret innehåller `fil`. Bilden används inte än.
2. Se hur det blir med `POST …/template/preview/pdf?slag=faktura` (eller `offert`, `foljesedel`). Skicka samma fält som till `uppdatera_mall`, till exempel `{"logotyp": "<fil>", "farg": "#1a5fb4"}`. Inget sparas, och kunden och raderna är påhittade.
3. Spara: `{"command": "uppdatera_mall", "payload": {"logotyp": "<fil>", "farg": "#1a5fb4"}}`. Ett tomt namn tar bort bilden ur mallen.

- Bilder ska vara PNG, JPEG eller WebP, högst 25 MB. Ett brevpapper ska vara stående A4 och får inte vara en PDF.
- `logotyp_bredd` är 10–95 mm. `topp` är 10–120 mm och anger var texten börjar på ett brevpapper.
- Med `visa_fot: false` på ett brevpapper skrivs företagets uppgifter på några små rader längst ner i stället för i sidfoten.
- En faktura, offert eller följesedel behåller mallen den hade när den fick sitt nummer. Utbytta bilder ligger därför kvar på disken.
- `typsnitt` sparas men används inte. PDF-filerna skrivs alltid med Helvetica.

### Läsa av kvitton med AI

1. Välj leverantör och modell en gång (kräver `admin`): `{"command": "valj_ai_leverantor", "payload": {"leverantor": "ollama", "modell": "qwen3-vl:8b"}}`
2. Ladda upp filen med `POST /receipts`.
3. Läs av den (kräver `skriv`): `{"command": "las_av_underlag", "payload": {"underlag_id": 1}}`
4. Granska förslaget och bokför med `bokfor_underlag`. Avläsningen bokför aldrig något själv.

### Kvitton utan att bokföra direkt

| Kommando | Gör |
|---|---|
| `spara_underlag_uppgifter` | Sparar `leverantor`, `datum`, `forfallodatum`, `total_ore`, `moms_ore`, `konto`, `beskrivning`, `omvand` och `rader`. Utelämnade fält ändras inte. `omvand` är `eu_tjanst`, `utanfor_eu_tjanst`, `eu_vara` eller `bygg` och kräver att momsen är 0. Då bokförs utgående och ingående moms automatiskt. `rader` är en egen kontering inklusive moms, och en tom lista tar bort den. `obetald: true` godkänner underlaget som obetald leverantörsfaktura (kontantmetoden). `omvand` och `rader` kan inte användas ihop |
| `bokfor_underlag` | Bokför kvittot med `kostnadskonto` eller `rader`, annars med det som sparats. Minus på `total_ore` och `moms_ore` är en retur. `bankrad_id` bokför köpet från en bankrad. `betalt_med: "privat"` väljer motkonto: 2018 i en enskild firma, 2893 i ett aktiebolag (kräver `person_id`) och delägarens konto i ett handels- eller kommanditbolag (kräver `delagare_id`). Kan provköras |
| `foresla_bokforing` | Lämnar ett annat kommando som förslag: `{"motivering": "…", "kommando": {"command": "bokfor_underlag", "payload": {…}}}`. Kräver bara `forslag`. Kommandot provkörs, och `resultat` visar verifikationerna och kvittots uppgifter före och efter. Det gäller vanlig bokföring, inte bokslut eller inställningar |
| `godkann_forslag` | Kör förslaget. Blir utfallet något annat än `resultat`, eller har kvittot ändrats, bokförs inget |
| `ta_tillbaka_forslag` | Tar tillbaka ett eget väntande förslag |
| `koppla_bankrad` | Kopplar en bankrad till en verifikation som redan är bokförd, till exempel den andra sidan av en överföring mellan egna konton |
| `betala_leverantorsfaktura` | Betalar hela eller en del av en obetald leverantörsfaktura från `bankkonto` eller en bankrad. `betalt_med: "privat"` väljer konto på samma sätt som i `bokfor_underlag` och kräver samma `person_id` eller `delagare_id` |
| `ta_bort_underlag` | Tar bort ett underlag som laddats upp av misstag, och dess fil. Nekas om det är bilaga, godkänt som obetald faktura eller någon gång har varit kopplat till bokföringen. Går inte att ångra |
| `markera_bilaga` | För avtal och annat som inte ska bokföras. Hindrar inte årsavslut. Spara uppgifter på nytt för att ångra |
| `komplettera_kvitto` | När köpet redan bokförts från banken: kopplar kvittot till `verifikation_id` och bokför momsen med en ny verifikation. Kan provköras |

`komplettera_kvitto` kräver att kvittots belopp är detsamma som gick från banken. Det går även när kvittot redan kopplats med `koppla_underlag`. Är momsperioden låst bokförs momsen i dag, om du inte anger `datum`.

| Leverantör | Läser | Inställning |
|---|---|---|
| `ollama` | Bilder | `OLLAMA_HOST` (förval `http://127.0.0.1:11434`) |
| `strata` | Bilder | `STRATA_URL` (förval `http://127.0.0.1:8080`) |
| `lmstudio`, `vllm` | Bilder | Port 1234 respektive 8000 på samma dator |
| `claude` | Bilder och PDF | `GRUNDBOK_ANTHROPIC_KEY`. Tom modell ger `claude-opus-5-6` |

- **Claude skickar filen till Anthropic och kostar pengar per avläsning.** De lokala leverantörerna skickar filen bara till den server du har angett.
- Svaret kan dröja flera minuter med en lokal modell. Kopplar klienten ner sparas svaret ändå på underlaget.
- Ett misslyckat anrop görs aldrig om av sig självt. Felet sparas i tabellen `avlasning`.
- `varningar` på underlaget visar vad som behöver kontrolleras. Belopp i utländsk valuta fylls inte i, eftersom underlaget räknas i kronor.
- `codex`, `agy` och `claude_batch` går att välja men kan inte läsa av kvitton ännu.

---

## 5. Använda från Python / Django

Vill du ha färdiga sidor i ett Django-projekt, använd appen i [`clients/django`](../clients/django/README.md). Den visar verifikationer med underlag, resultaträkning, balansräkning och huvudbok.

Annars, eller för att bokföra, använd den beroendefria klienten i `clients/python/grundbok_client.py`:

Med tjänstetoken måste varje skrivande anrop ange en aktiv användare i `X-Actor-Id` (`actor_id` i klienten), annars svarar servern `400`. En API-nyckel hör redan till en användare.

```python
from grundbok_client import GrundbokClient

client = GrundbokClient(
    base_url="http://127.0.0.1:8100",
    token="gb_srv_...",
    company_id=1,
)

# Skicka med inloggad användare (X-Actor-Id / X-Actor-Name) så rätt person hamnar i ändringsloggen
ver = client.book_voucher(
    datum="2026-03-10",
    text="Försäljning",
    motpart="Kund AB",
    rader=[
        {"konto": 1930, "ore": 12500},
        {"konto": 3001, "ore": -10000},
        {"konto": 2611, "ore": -2500},
    ],
    actor_id=request.user.id,
    actor_name=request.user.username,
    idempotency_key=f"sale-{order.id}",
)
```

---

## 6. Koppla in Claude (MCP)

`grundbok-mcp` ger en AI-assistent tillgång att läsa bokföringen (`visa_foretag`, `lista_verifikationer`, `visa_resultatrapport`, `lista_kvitton`, `visa_bankforslag`, `visa_forslag`), lämna förslag (`foresla_verifikation`, `foresla_bokforing`) och ta tillbaka dem (`ta_tillbaka_forslag`), men aldrig bokföra direkt:

```bash
GRUNDBOK_URL=http://127.0.0.1:8100 \
GRUNDBOK_TOKEN=gb_... \
GRUNDBOK_COMPANY_ID=1 \
cargo run -p grundbok-mcp
```

Är token en tjänstetoken krävs även `GRUNDBOK_ACTOR_ID=<användar-id>` för att kunna lämna förslag.

`GET …/ai/discover` ger en färdig MCP-konfiguration och listar AI-leverantörernas modeller:

- Adressen i konfigurationen är den som anropet kom till. Står servern bakom en proxy, sätt `GRUNDBOK_PUBLIC_URL=https://bokforing.example.se`.
- Finns en API-nyckel hämtas modellistan från leverantören, men ingen bokföring skickas. Sätt `GRUNDBOK_CLAUDE_MODELS`, `GRUNDBOK_OPENAI_MODELS` eller `GRUNDBOK_GEMINI_MODELS` (kommaseparerat) för att välja listan själv.

---

## 7. Migrera från en äldre Django/SQLite-databas

`grundbok-migrate` öppnar alltid källdatabasen skrivskyddat (`read_only(true)`), flyttar alla bokföringstabeller med oförändrade ID:n och verifikationsnummer, kopierar alla filer (med SHA-256-kontroll där summan är känd) och har samtliga BFL-triggers aktiva efteråt.

- Målet måste vara en ny, tom katalog. Avbryts körningen sparas inget i databasen, och den kan köras om.
- Migreringen stoppar om en fil saknas, om en hänvisning är trasig eller om källan har en tabell eller kolumn som Grundbok inte känner till.
- `verify` jämför varje fält i varje tabell. Kör den direkt efter migreringen, innan något nytt bokförs.
- Lösenord och lagerartiklar (`lager_*`) flyttas inte. Fakturornas artikelnummer följer med.
- Efter flytten väljer varje användare ett lösenord med **Glömt lösenordet?** vid inloggningen, på datorn där Grundbok körs. Kör `verify` först.

```bash
# 1. Kör migreringen
cargo run -p grundbok-migrate -- run \
  --source-db /sökväg/till/db.sqlite3 \
  --source-media /sökväg/till/media \
  --target /sökväg/till/ny-datakatalog

# 2. Verifiera 0 öres avvikelse och aktiva BFL-triggers
cargo run -p grundbok-migrate -- verify \
  --source-db /sökväg/till/db.sqlite3 \
  --target /sökväg/till/ny-datakatalog
```

---

## 8. Säkerhetskopiering (7-årsregeln i BFL)

Räkenskapsinformation ska enligt 7 kap. 2 § bokföringslagen sparas till och med det sjunde året efter utgången av det kalenderår då räkenskapsåret avslutades.

Säkerhetskopiera regelbundet:
1. Hela `--data-dir` (databasen `grundbok.sqlite3`, mappen `filer/` och eventuell plugin-data under `plugins/<namn>/data/`), **eller**
2. Ladda ner allt under **Företaget → Exportera bokföringen**, eller med `GET /api/v1/companies/{id}/package`. Zip-filen innehåller `manifest.json` med SHA-256-summor, SIE 4 för alla räkenskapsår, kvitton, sparade fakturor och dokument, bankfiler, undertecknade årsbokslut och fakturamallens bilder.

Nyckelfilen till sparade AI-nycklar följer inte med i någon av dem. Spara en egen kopia av `ai.key` (var den ligger står under [AI-nycklar](#3-säkerhet), på Linux-tjänsten i `/var/lib/grundbok-nyckel`), eller ange AI-nycklarna igen efter en återställning. På Windows går filen bara att läsa av samma användare på samma dator, så där behöver nycklarna anges igen på en ny dator.

Zip-filen är till för arkivet, revisorn eller ett annat program, och går inte att läsa in i Grundbok igen. För att kunna återställa Grundbok behövs `--data-dir`.

Saknas en fil eller stämmer den inte med sin kontrollsumma nekas exporten med `409` och en lista på filerna. Leta då upp filen i en äldre säkerhetskopia. Behöver du paketet ändå lägger du till `?tillat_trasiga=true`. Filerna som fattas står då under `trasiga_filer` i manifestet, och antalet i svarshuvudet `X-Grundbok-Trasiga-Filer`.

Kontrollera filerna då och då med `GET /api/v1/companies/{id}/files/check`. Svaret har antalet kontrollerade filer och en lista på dem som saknas eller är skadade. Bankfiler, sparade dokument och fakturamallens bilder har ingen kontrollsumma, så för dem märks bara om filen saknas.

### Nya versioner av Grundbok och att gå tillbaka

När en ny version av Grundbok startar på en befintlig databas uppgraderas schemat automatiskt i tre steg:

1. **Säkerhetskopia före uppgradering:** Innan första migreringen körs skapar Grundbok en fristående kopia av databasen i `--data-dir` (med `VACUUM INTO`, så att även data i WAL-filen kommer med), t.ex. `grundbok-fore-uppgradering-v8-till-v13-20261229-094500.sqlite3`. Eventuella äldre AI-nycklar i klartext rensas ur kopian och kopian kontrolleras med `PRAGMA integrity_check`. Går kopian inte att skapa (t.ex. full disk eller bristande skrivrättigheter) startar inte uppgraderingen och databasen förblir orörd. En helt ny databas eller demokatalog skapar ingen kopia.
2. **Bokföringskontroll före och efter:** Alla migreringar körs i en och samma transaktion. Före och efter kontrolleras antal verifikationer och rader, summor per konto och räkenskapsår, nummerserier, stängda år samt `PRAGMA foreign_key_check` och `PRAGMA integrity_check`. Skiljer något rullas allt tillbaka.
3. **Meddelande i webbklienten:** När uppgraderingen är klar visar webbklienten en gång vilka versioner som uppgraderades och sökvägen till säkerhetskopian.

Gamla uppgraderingskopior tas aldrig bort automatiskt av Grundbok, eftersom de innehåller räkenskapsinformation. Du bestämmer själv när du vill arkivera eller radera dem. Kvitton och andra filer ligger utanför databasen (i `filer/`) och påverkas inte av databasuppgraderingar; gör ändå en egen säkerhetskopia av hela `--data-dir` vid behov.

#### Gå tillbaka till föregående version

> **Varning:** Om du återställer säkerhetskopian försvinner allt som har bokförts **efter** uppgraderingen.

1. **Avsluta Grundbok** helt (både skrivbordsprogrammet och eventuell `grundbok-server`-tjänst).
2. **Öppna datakatalogen** (`--data-dir`) och leta upp filen `grundbok-fore-uppgradering-v…sqlite3`.
3. **Byt ut databasen:**
   - Flytta eller byt namn på `grundbok.sqlite3` (t.ex. till `grundbok-uppgraderad.sqlite3`).
   - Ta bort eventuella `grundbok.sqlite3-wal` och `grundbok.sqlite3-shm` om de finns kvar.
   - Kopiera säkerhetskopian till `grundbok.sqlite3`.
4. **Installera den tidigare versionen** av Grundbok (en äldre version vägrar annars öppna en nyare databas).
5. **Starta Grundbok** och kontrollera att bokföringen ser rätt ut.

---

## 9. Moduler och plugin

Grundbok kan byggas ut på tre olika sätt. Välj det som passar behovet bäst:

| Sätt | När passar det? | Eget UI i Grundbok? | Körs av Grundbok? |
|---|---|---|---|
| **Plugin (protokoll 1)** | Fristående tillägg i valfritt språk med egna sidor i webbklienten (t.ex. `bnegt/grundbok_lon` för löner till flera anställda) | Ja, i isolerad ram (`iframe`) | Ja, laddas ner från GitHub-release och startas av Grundbok |
| **Extern modul + webhooks** | En redan befintlig tjänst (t.ex. en webbshop eller ett tidsystem) som reagerar på händelser och anropar API:et med API-nyckel | Nej (egen webbadress) | Nej, du driver tjänsten själv |
| **Inbyggd Rust-modul** | Tät integration som kompileras in i `grundbok-server` (t.ex. `grundbok-mod-lager` med `--features lager`) | Nej (egna API-vägar) | Ja, i samma binär |

### Inbyggd modul (`--features lager`)
`crates/grundbok-mod-lager` implementerar traitet `grundbok_core::modul::Modul`, skapar sina egna `mod_lager_*`-tabeller, rör aldrig bokföringstabellerna direkt (skyddade av BFL-triggers) och reagerar automatiskt på `faktura.utfardad` för att dra eller återföra lagersaldo. Starta servern med:
```bash
cargo run -p grundbok-server --features lager -- --local --data-dir ./data
```

### Extern modul med webhooks
Registrera modulen via `POST /api/v1/companies/{id}/modules` och prenumerera på HMAC-signerade webhooks via `POST /api/v1/companies/{id}/webhooks`. UI:t kan anropa `GET /api/v1/companies/{id}/modules` för att upptäcka vilka moduler som är aktiva.

---

### Plugin (protokoll 1)

> **Status för protokoll 1:** Protokoll 1 låses först när det första officiella pluginet (`bnegt/grundbok_lon`) fungerar från början till slut på både Linux och Windows och `/checks` är grönt.

Ett plugin är ett eget program i valfritt språk (Rust, Go, Python, Node m.m.). Grundbok hämtar det från en publik GitHub-release, startar det som en lokal barnprocess, visar dess sidor i en isolerad ram i webbklienten och låter det bokföra genom det vanliga HTTP-API:et. Pluginet rör aldrig Grundboks databas.

#### Installera, aktivera, uppdatera och ta bort

- **I skrivbordsprogrammet (`grundbok`):** Öppna **Företaget → Plugin**. Administratören (som måste vara admin i alla företag i databasen) kan granska en GitHub-release (t.ex. `bnegt/grundbok_lon`), läsa varningen och installera, uppdatera eller ta bort pluginet. Officiella plugin (`bnegt/*`) märks som officiella; tredjepartsplugin kräver extra bekräftelse.
- **På en server (`grundbok-server`):** Av säkerhetsskäl installeras, uppdateras och tas plugin bara bort i terminalen av serverns administratör:
  ```bash
  grundbok-server --data-dir /var/lib/grundbok plugin list
  grundbok-server --data-dir /var/lib/grundbok plugin install bnegt/grundbok_lon
  grundbok-server --data-dir /var/lib/grundbok plugin update lon
  grundbok-server --data-dir /var/lib/grundbok plugin remove lon
  # Lägg till --ta-bort-data om även pluginets sparade filer i data/ ska raderas
  ```
  Tredjepartsplugin kräver `--bekrafta-tredjepart`.
- **Aktivera per företag:** En företagsadministratör aktiverar eller stänger av ett installerat plugin under **Företaget → Plugin** (eller via kommandona `aktivera_plugin` och `stang_av_plugin`). Aktiveringen loggas i ändringsloggen.
- **Uppdateringar sker bara på begäran:** Grundbok uppdaterar aldrig plugin automatiskt. Om en uppdatering begär fler rättigheter än företaget tidigare godkänt blockeras pluginet för det företaget tills en administratör godkänner de nya rättigheterna.
- **Återgång vid trasig uppdatering:** Före varje uppdatering kopieras `<data-dir>/plugins/<namn>/data/` till `data-backup-<version>/`. Om den nya versionen kraschar eller inte svarar med en port inom uppstartstiden återgår Grundbok automatiskt till föregående version och dess kopierade data. Ett trasigt plugin hindrar aldrig Grundbok från att starta.

#### Säkerhet och vad isoleringen skyddar

- **Vad isoleringen skyddar:** Pluginets webbsidor visas i en `iframe` med `Content-Security-Policy: sandbox allow-scripts allow-forms allow-downloads; frame-ancestors 'self'` **utan** `allow-same-origin`. `Cookie` och `Authorization` tas bort innan anrop skickas till pluginet, och pluginet kan inte självt lätta på CSP eller sätta cookies. Ett plugin kan därför aldrig komma åt användarens inloggning i Grundbok, och det kan **aldrig** få rättigheten `admin`.
- **Vad isoleringen *inte* skyddar mot:** Ett plugin är fortfarande ett vanligt program som körs som din användare på din dator (eller under systemd-tjänstens användare på en server) och kan läsa filer som användaren har tillgång till. Installera bara plugin du litar på.

#### Var pluginets data ligger och säkerhetskopiering

Varje plugin installeras under `<data-dir>/plugins/<namn>/`:
- `<version>/` – uppackat program och resurser för respektive version.
- `data/` – pluginets egna filer (t.ex. egen SQLite-databas eller mallar). Sökvägen skickas i miljövariabeln `GRUNDBOK_PLUGIN_DATA` och i fältet `data_dir` vid uppstart.
- `installerat.json` – metadata om installerad version, GitHub-projektets numeriska id (skydd mot övertaget projektnamn) och godkända metadata.

Eftersom `data/` ligger inuti `--data-dir` följer all plugindata automatiskt med när du säkerhetskopierar `--data-dir`. När ett plugin tas bort behålls `data/` om man inte uttryckligen anger `--ta-bort-data` (eller `?ta_bort_data=true`).

#### Protokoll 1: skriva ett eget plugin

##### 1. Manifest (`grundbok-plugin.json`)
Varje GitHub-release måste innehålla filen `grundbok-plugin.json` samt en `.zip`-fil per operativsystem/arkitektur (`linux-x86_64`, `linux-aarch64`, `windows-x86_64`, `macos-aarch64`, `macos-x86_64`). Exempel baserat på `bnegt/grundbok_lon`:

```json
{
  "namn": "lon",
  "titel": "Lön",
  "version": "0.1.0",
  "protokoll": 1,
  "minst_grundbok": "0.1.3",
  "ratter": ["las", "skriv"],
  "former": ["ab", "enskild", "hb", "kb"],
  "system": {
    "linux-x86_64": {
      "fil": "grundbok-lon-linux-x86_64.zip",
      "startprogram": "grundbok-lon",
      "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
    },
    "windows-x86_64": {
      "fil": "grundbok-lon-windows-x86_64.zip",
      "startprogram": "grundbok-lon.exe",
      "sha256": "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210"
    }
  }
}
```

- `namn`: små bokstäver `a–z`, siffror, `-` eller `_` (börjar med `a–z`, max 40 tecken).
- `ratter`: delmängd av `["las", "forslag", "skriv"]`. `"admin"` nekas alltid.
- `former`: valfri lista med bolagsformer som stöds (`"enskild"`, `"ab"`, `"hb"`, `"kb"`). Tom lista betyder alla.
- Zip-filen kontrolleras mot `sha256` och får inte innehålla symboliska länkar eller sökvägar utanför katalogen.

##### 2. Uppstart och nedstängning
Grundbok startar `<startprogram>` med arbetskatalog `<data-dir>/plugins/<namn>/<version>/` och miljövariablerna:
- `GRUNDBOK_URL` – lokal adress till Grundboks HTTP-API (t.ex. `http://127.0.0.1:8100`).
- `GRUNDBOK_PLUGIN_DATA` – absolut sökväg till `<data-dir>/plugins/<namn>/data`.
- `GRUNDBOK_PLUGIN_NAMN` – pluginets namn (t.ex. `lon`).
- `GRUNDBOK_PROTOKOLL` – `"1"`.

Direkt efter start skriver Grundbok **en JSON-rad** på pluginets `stdin` och håller `stdin` öppet:
```json
{"protokoll":1,"token":"gb_plg_...","hemlighet":"...","grundbok_url":"http://127.0.0.1:8100","data_dir":"/var/lib/grundbok/plugins/lon/data"}
```

1. Pluginet läser raden från `stdin`, öppnar en HTTP-server på en ledig lokal port på `127.0.0.1` (`127.0.0.1:0`) och skriver portnumret som **första raden på `stdout`** (t.ex. `49123` eller `{"port":49123}`), och spolar (`flush`) `stdout`.
2. Pluginet ska fortsätta övervaka `stdin` i bakgrunden: **när `stdin` stängs (EOF) ska pluginet avsluta sig självt snyggt.** (Grundbok kopplar även barnprocessen med `PR_SET_PDEATHSIG` på Linux och ett Job Object med `KILL_ON_JOB_CLOSE` på Windows så att inget blir kvar om Grundbok dödas.)
3. Om pluginet kraschar startar Grundbok om det högst tre gånger; därefter markeras det med fel och resten av Grundbok fortsätter fungera som vanligt.

##### 3. HTTP-headers från Grundbok-proxyn
Webbläsaren öppnar pluginet på `/plugin/<namn>/<biljett>/…`. Grundbok tar bort `Cookie` och `Authorization` och lägger till dessa headers på varje anrop till pluginets lokala HTTP-server:

| Header | Betydelse |
|---|---|
| `X-Grundbok-Secret` | Den delade `hemlighet` som skickades på `stdin`. Kontrollera alltid att den stämmer! |
| `X-Grundbok-Company-Id` | Företagets numeriska id |
| `X-Grundbok-User-Id` | Inloggad användares numeriska id |
| `X-Grundbok-User-Name` | Användarens användarnamn |
| `X-Grundbok-User-Rights` | Kommaseparerade effektiva rättigheter (snittet av pluginets och användarens rättigheter, t.ex. `las,skriv`) |
| `X-Grundbok-Ticket` | Användarens tillfälliga biljett (används i `X-Plugin-Ticket` vid anrop till Grundboks API) |
| `X-Grundbok-Base-Path` | `/plugin/<namn>/<biljett>` – prefixa länkar, formulär och statiska filer med denna sökväg |

Relativa `Location`-omdirigeringar från pluginet (`/sida`) skrivs automatiskt om till `/plugin/<namn>/<biljett>/sida`. Biljetten maskas automatiskt i Grundboks loggar (`/plugin/<namn>/***/…`).

##### 4. Bokföra genom Grundboks API (`dry_run` och `Idempotency-Key`)
Pluginet anropar `GRUNDBOK_URL` med sin egen `token` från `stdin` i `Authorization: Bearer <token>`. Token gäller bara företag där pluginet är aktiverat.

- **Läsning** (`GET /api/v1/companies/{id}/…`) kräver att pluginet har `"las"`.
- **Skrivning** (`POST /api/v1/companies/{id}/commands`) kräver dessutom användarens biljett i headern `X-Plugin-Ticket`. Rättigheten som gäller är snittet av vad både pluginet och användaren har. Biljetten slutar gälla så fort användaren loggar ut, byter lösenord eller tas bort som medlem.
- I ändringsloggen syns den faktiska användaren med kanalen `plugin:<namn>` (t.ex. `plugin:lon`).

Provkör alltid en bokföring med `?dry_run=true` och skicka en stabil `Idempotency-Key` (t.ex. lönekörningens id) vid den riktiga bokföringen så att en omstart eller ett dubbelklick aldrig skapar dubbletter:

```bash
# 1. Provkör (sparar inget, visar konton och belopp)
curl -s -X POST "$GRUNDBOK_URL/api/v1/companies/$COMPANY_ID/commands?dry_run=true" \
  -H "Authorization: Bearer $PLUGIN_TOKEN" \
  -H "X-Plugin-Ticket: $TICKET" \
  -H "Content-Type: application/json" \
  -d '{
    "command": "bokfor_verifikation",
    "payload": {
      "datum": "2026-01-25",
      "text": "Lön januari 2026",
      "motpart": "Anställda",
      "rader": [
        { "konto": 7210, "ore": 6500000 },
        { "konto": 2710, "ore": -1950000 },
        { "konto": 1930, "ore": -4550000 }
      ]
    }
  }'

# 2. Bokför på riktigt med Idempotency-Key
curl -s -X POST "$GRUNDBOK_URL/api/v1/companies/$COMPANY_ID/commands" \
  -H "Authorization: Bearer $PLUGIN_TOKEN" \
  -H "X-Plugin-Ticket: $TICKET" \
  -H "Idempotency-Key: lon-2026-01-korning-1" \
  -H "Content-Type: application/json" \
  -d '{ ... }'
```
