# AGENTS.md

Instruktioner för AI-agenter som arbetar i Grundbok. Arkitektur och principer står i [README.md](README.md), drift och API i [docs/MANUAL.md](docs/MANUAL.md).

## Issues: märkning

Etiketterna på GitHub är facit för vad som är påbörjat och hur viktigt det är. Läs dem innan du börjar, och håll dem sanna medan du arbetar.

Varje öppen issue ska ha **en typ**, **en prioritet** och **minst ett område**. Status sätts bara när den gäller. Hitta inte på nya etiketter; fråga användaren om någon saknas.

### Typ: vad är det?

| Etikett | Betyder |
|---|---|
| `bug` | Något fungerar fel, även när bokföringen följer koden men inte lagen eller BAS |
| `enhancement` | Ny funktion eller förbättring |
| `documentation` | Bara dokumentation |
| `question` | Behöver svar eller beslut innan det går att säga vad som ska göras |

### Prioritet: hur viktigt är det?

Välj efter följden för användaren, inte efter hur svårt det är att lösa. Tveka mellan två: ta den högre och skriv varför i issuen.

| Etikett | Betyder | Exempel |
|---|---|---|
| `P1` | Fel i bokföringen, dataförlust eller säkerhetshål. Går före allt annat | Obalanserad verifikation, lucka i nummerserien, BFL-trigger som går att kringgå, fel moms- eller skattebelopp, data som läcker mellan företag |
| `P2` | Trasigt utan rimlig väg runt, eller `main` är röd | Servern startar inte, SIE-import kraschar, faktura-PDF går inte att skapa |
| `P3` | Fel med väg runt, eller en beslutad förbättring | Missvisande felmeddelande, saknat filter i en lista |
| `P4` | Bra att ha, ingen brådska | Putsning, idéer, städning |

Saknas prioritet är issuen inte bedömd ännu. Bedöm den först.

### Status: har någon påbörjat den?

| Etikett | Betyder |
|---|---|
| *(ingen)* | Ledig att ta |
| `claimed` | Någon arbetar med den. Vem och på vilken gren står i en kommentar |
| `in-review` | Det finns en öppen PR. Ersätter `claimed` |
| `blocked` | Väntar på en annan issue eller ett beslut. Vad den väntar på står i en kommentar |

### Område: var i koden?

| Etikett | Gäller |
|---|---|
| `area:core` | `crates/grundbok-core`: regler, databas, rapporter, bokslut, SIE, PDF |
| `area:server` | `crates/grundbok-server`: HTTP-API, inloggning, SSE |
| `area:mcp` | `crates/grundbok-mcp` |
| `area:migrate` | `crates/grundbok-migrate` |
| `area:lager` | `crates/grundbok-mod-lager` |
| `area:klient` | `clients/` och `examples/` |
| `area:bygge` | `packaging/` och `.github/` |

## Issues: arbetsgång

1. **Hitta en ledig issue.** Ta högsta prioritet först:
   ```bash
   gh issue list --search 'is:open label:P1 -label:claimed -label:in-review -label:blocked'
   ```
   Tomt svar: fortsätt med `P2`, `P3` och `P4`. Obedömda issues: `--search 'is:open -label:P1 -label:P2 -label:P3 -label:P4'`.
2. **Ta den** innan du ändrar någon kod. Kommentaren behövs eftersom alla agenter kan köra under samma GitHub-konto:
   ```bash
   gh issue view <nr> --comments
   gh issue edit <nr> --add-label claimed
   gh issue comment <nr> --body 'Påbörjad av <agent> på grenen <gren>'
   ```
   Är den redan `claimed`, välj en annan. Har två tagit den samtidigt gäller den äldsta kommentaren. Verkar arbetet övergivet: fråga användaren, ta inte över.
3. **När PR:en är öppen** (skriv `Fixes #<nr>` i den, så stängs issuen vid merge):
   ```bash
   gh issue edit <nr> --remove-label claimed --add-label in-review
   ```
4. **Avbryter du**, ta bort `claimed` och skriv i en kommentar hur långt du kom.

### Ny issue

Sök efter dubbletter först (`gh issue list --state all --search '<ord>'`), och märk den direkt:

```bash
gh issue create --title '<kort beskrivning>' --body '<vad som händer, vad som borde hända, hur man återskapar det>' \
  --label bug --label P2 --label area:core
```

- Repot är **publikt**. Skriv aldrig in riktig bokföring, kvitton, personuppgifter eller nycklar, använd påhittade företag.
- Säkerhetshål som går att utnyttja beskrivs inte i en publik issue. Berätta för användaren i stället.
