//! Demoföretag med påhittade uppgifter, i en egen datakatalog.
//!
//! Bokförda verifikationer går inte att radera, så demon får aldrig hamna i den vanliga databasen. Katalogen märks med
//! [`MARKFIL`], och bara en märkt katalog kan återställas. Allt skapas genom samma kommandon som API:et använder.

use std::path::Path;

use chrono::{Datelike, Duration, NaiveDate};
use serde_json::{json, Value};

use crate::bank;
use crate::command::{execute_med_filer, Command};
use crate::ctx::{Actor, ForetagCtx};
use crate::db::Db;
use crate::filstore::FileStore;
use crate::foretag::{self, NyttForetag};
use crate::modul::ModulRegistry;
use crate::types::{Bolagsform, Fel, Metod, Ore, Result};
use crate::{pdf, underlag};

/// Filen som visar att en katalog är en demokatalog.
pub const MARKFIL: &str = "GRUNDBOK-DEMO.txt";
pub const DATABASFIL: &str = "grundbok.sqlite3";
pub const FILKATALOG: &str = "filer";
pub const ANVANDARNAMN: &str = "demo";
pub const LOSENORD: &str = "demo-grundbok";

const PABORJAD: &str = "Demodata för Grundbok. Skapas just nu.\n";
const KLAR: &str = "Demodata för Grundbok. Allt i katalogen är påhittat och tas bort när demon återställs.\n";

pub fn ar_demokatalog(katalog: &Path) -> bool {
    katalog.join(MARKFIL).is_file()
}

/// Öppnar demon och skapar den om den saknas, inte blev klar förra gången eller ska återställas.
/// Nekar en katalog som innehåller något annat än en demo.
pub async fn oppna(katalog: &Path, aterstall: bool) -> Result<(Db, FileStore)> {
    let markfil = katalog.join(MARKFIL);
    if !ar_demokatalog(katalog) && katalog.exists() && std::fs::read_dir(katalog)?.next().is_some() {
        return Err(Fel::regel(format!(
            "Katalogen {} innehåller annat än en demo. Välj en tom katalog.",
            katalog.display()
        )));
    }
    let klar = std::fs::read_to_string(&markfil).is_ok_and(|s| s == KLAR);
    let skapas = aterstall || !klar;
    if skapas {
        std::fs::create_dir_all(katalog)?;
        std::fs::write(&markfil, PABORJAD)?;
        tom(katalog)?;
    }
    let db = Db::connect_sqlite(katalog.join(DATABASFIL)).await?;
    let store = FileStore::new(katalog.join(FILKATALOG))?;
    if skapas {
        skapa(&db, &store, crate::types::idag()).await?;
        std::fs::write(&markfil, KLAR)?;
    }
    Ok((db, store))
}

/// Tar bort databasen och filerna i en märkt demokatalog, inget annat.
fn tom(katalog: &Path) -> Result<()> {
    if !ar_demokatalog(katalog) {
        return Err(Fel::regel("Katalogen är inte en demokatalog"));
    }
    for andelse in ["", "-wal", "-shm", "-journal"] {
        let fil = katalog.join(format!("{DATABASFIL}{andelse}"));
        if fil.exists() {
            std::fs::remove_file(fil)?;
        }
    }
    let filer = katalog.join(FILKATALOG);
    if filer.exists() {
        std::fs::remove_dir_all(filer)?;
    }
    Ok(())
}

struct Demo<'a> {
    db: &'a Db,
    store: &'a FileStore,
    moduler: ModulRegistry,
    ctx: ForetagCtx,
    idag: NaiveDate,
    kunder: Vec<i64>,
    /// Utfärdade fakturor som ska betalas: id, dag och belopp.
    vantar: Vec<(i64, NaiveDate, i64)>,
}

fn dag(ar: i32, manad: u32, dag: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(ar, manad, dag).unwrap_or_default()
}

fn id(v: &Value) -> Result<i64> {
    v["id"].as_i64().ok_or_else(|| Fel::regel("Kommandot gav inget id"))
}

/// Skapar demoföretaget i en tom databas: förra året avslutat, och innevarande år fram till och med `idag`.
/// Samma dag ger alltid samma bokföring.
pub async fn skapa(db: &Db, store: &FileStore, idag: NaiveDate) -> Result<i64> {
    let anvandare =
        foretag::skapa_anvandare(db, ANVANDARNAMN, "Demo Demosson", "demo@example.se", LOSENORD).await?;
    let nytt = NyttForetag {
        namn: "Demoföretaget (påhittat)".into(),
        // Månad 00 finns inte, så numret kan inte tillhöra någon
        orgnr: "000000-0000".into(),
        form: Bolagsform::Enskild,
        metod: Metod::Faktura,
        momsregistrerad: true,
        momsperiod: Some("kvartal".into()),
        ar_borjar: Some(1),
    };
    let foretag = foretag::skapa_foretag(db, anvandare, nytt).await?;
    let mut demo = Demo {
        db,
        store,
        moduler: ModulRegistry::new(),
        ctx: ForetagCtx::new(foretag.id, Actor::new(anvandare, ANVANDARNAMN, "demo")),
        idag,
        kunder: Vec::new(),
        vantar: Vec::new(),
    };
    demo.grunduppgifter().await?;
    demo.forra_aret(idag.year() - 1).await?;
    demo.innevarande_ar(idag.year()).await?;
    Ok(foretag.id)
}

impl Demo<'_> {
    async fn kor(&self, kommando: &str, uppgifter: Value) -> Result<Value> {
        let cmd: Command = serde_json::from_value(json!({ "command": kommando, "payload": uppgifter }))?;
        let svar = execute_med_filer(self.db, Some(self.store), &self.moduler, &self.ctx, cmd, false).await?;
        Ok(svar.result)
    }

    async fn grunduppgifter(&mut self) -> Result<()> {
        self.kor(
            "uppdatera_foretag",
            json!({
                "adress": "Exempelgatan 1", "postnr": "000 00", "ort": "Exempelstad", "sate": "Exempelstad",
                "epost": "demo@example.se", "bankgiro": "000-0000", "f_skatt": true,
                "verksamhet": "Påhittad konsultverksamhet med försäljning av böcker och fika",
            }),
        )
        .await?;
        for (namn, adress) in [
            ("Exempelkunden AB", "Provvägen 1"),
            ("Påhittade Kaféet HB", "Provvägen 2"),
            ("Låtsasbolaget AB", "Provvägen 3"),
        ] {
            let kund = self
                .kor(
                    "skapa_kund",
                    json!({
                        "namn": namn, "adress": adress, "postnr": "000 00", "ort": "Exempelstad",
                        "epost": "kund@example.se", "orgnr": "000000-0000",
                    }),
                )
                .await?;
            self.kunder.push(id(&kund)?);
        }
        Ok(())
    }

    async fn verifikation(&self, datum: NaiveDate, text: &str, motpart: &str, rader: &[(u16, i64)]) -> Result<Value> {
        let rader: Vec<Value> = rader.iter().map(|(konto, ore)| json!({ "konto": konto, "ore": ore })).collect();
        self.kor("bokfor_verifikation", json!({ "datum": datum, "text": text, "motpart": motpart, "rader": rader })).await
    }

    async fn ladda_upp(&self, datum: NaiveDate, leverantor: &str, text: &str, total: i64, moms: i64) -> Result<i64> {
        let innehall = pdf::text_pdf(
            leverantor,
            &[
                "PÅHITTAT UNDERLAG FÖR DEMO".into(),
                String::new(),
                format!("Datum: {datum}"),
                text.into(),
                format!("Totalt: {} kr", Ore(total).kr()),
                format!("Varav moms: {} kr", Ore(moms).kr()),
            ],
        );
        let filnamn = format!("{datum}-{}.pdf", text.to_lowercase().replace(' ', "-"));
        Ok(underlag::spara(self.db, self.store, &self.ctx, &filnamn, "application/pdf", &innehall).await?.id)
    }

    #[allow(clippy::too_many_arguments)]
    async fn kvitto(
        &self,
        datum: NaiveDate,
        leverantor: &str,
        text: &str,
        konto: u16,
        total: i64,
        moms: i64,
        motkonto: u16,
    ) -> Result<i64> {
        let underlag = self.ladda_upp(datum, leverantor, text, total, moms).await?;
        self.kor(
            "bokfor_underlag",
            json!({
                "underlag_id": underlag, "datum": datum, "leverantor": leverantor, "text": text,
                "kostnadskonto": konto, "total_ore": total, "moms_ore": moms, "motkonto": motkonto,
            }),
        )
        .await?;
        Ok(underlag)
    }

    /// Utfärdar en faktura. Raderna är beskrivning, pris i ören utan moms och momssats.
    async fn faktura(&self, kund: usize, datum: NaiveDate, villkor: i64, rader: &[(&str, i64, i64)]) -> Result<(i64, i64)> {
        let total = rader.iter().map(|(_, pris, moms)| pris + pris * moms / 100).sum();
        let rader: Vec<Value> = rader
            .iter()
            .map(|(text, pris, moms)| {
                json!({ "beskrivning": text, "antal_tusendelar": 1000, "enhet": "st", "apris_ore": pris, "momssats": moms })
            })
            .collect();
        let utkast = self
            .kor(
                "skapa_faktura_utkast",
                json!({ "kund_id": self.kunder[kund], "betalningsvillkor": villkor, "rader": rader }),
            )
            .await?;
        let faktura = id(&utkast)?;
        self.kor("utfarda_faktura", json!({ "faktura_id": faktura, "datum": datum })).await?;
        Ok((faktura, total))
    }

    /// Det som händer varje månad: inbetalningar, faktura, hyra, telefon och eget uttag.
    async fn manad(&mut self, ar: i32, manad: u32) -> Result<()> {
        let (nu, kvar): (Vec<_>, Vec<_>) =
            std::mem::take(&mut self.vantar).into_iter().partition(|(_, d, _)| *d <= dag(ar, manad, 28).min(self.idag));
        self.vantar = kvar;

        let datum = dag(ar, manad, 2);
        if datum <= self.idag {
            let timmar = 1_800_000 + 100_000 * i64::from(manad);
            let mut rader = vec![("Konsultarbete", timmar, 25)];
            if manad.is_multiple_of(3) {
                rader.extend([("Kursböcker", 200_000, 6), ("Lunch till kursen", 150_000, 12)]);
            }
            let (faktura, total) = self.faktura(manad as usize % 3, datum, 35, &rader).await?;
            // Nästa månads tredje dag, så att det alltid finns en faktura som är obetald men inte förfallen
            let nasta = if manad == 12 { dag(ar + 1, 1, 3) } else { dag(ar, manad + 1, 3) };
            self.vantar.push((faktura, nasta, total));
        }
        for (faktura, datum, total) in nu {
            self.kor("betala_kundfaktura", json!({ "faktura_id": faktura, "datum": datum, "belopp": total })).await?;
        }
        if dag(ar, manad, 4) <= self.idag {
            self.verifikation(
                dag(ar, manad, 4),
                "Lokalhyra",
                "Exempelhyror AB",
                &[(5010, 400_000), (2641, 100_000), (1930, -500_000)],
            )
            .await?;
        }
        if dag(ar, manad, 20) <= self.idag {
            self.kvitto(dag(ar, manad, 20), "Påhittad Telefoni AB", "Telefon", 6212, 39_900, 7_980, 1930).await?;
        }
        if dag(ar, manad, 25) <= self.idag {
            self.verifikation(dag(ar, manad, 25), "Eget uttag", "Demo Demosson", &[(2013, 800_000), (1930, -800_000)])
                .await?;
        }
        Ok(())
    }

    async fn moms(&self, ar: i32, kvartal: u32) -> Result<()> {
        let start = dag(ar, kvartal * 3 - 2, 1);
        let slut = if kvartal == 4 { dag(ar, 12, 31) } else { dag(ar, kvartal * 3 + 1, 1) - Duration::days(1) };
        self.kor("bokfor_momsperiod", json!({ "start": start, "slut": slut })).await?;
        Ok(())
    }

    /// Bankfil med datum, text och belopp i ören. Raderna läses in som obokförda, i samma ordning.
    async fn bankfil(&self, filnamn: &str, rader: &[(NaiveDate, &str, i64)]) -> Result<Vec<i64>> {
        let mut csv = String::from("Datum;Text;Belopp\n");
        for (datum, text, ore) in rader {
            csv.push_str(&format!("{datum};{text};{}\n", Ore(*ore).decimal_str()));
        }
        let tolkade = bank::tolka_csv(csv.as_bytes(), b';', 0, 1, 2, None)?;
        let (import, _, _) =
            bank::spara_bankimport(self.db, self.store, &self.ctx, filnamn, 1930, csv.as_bytes(), &tolkade, false).await?;
        let mut rader: Vec<i64> = bank::lista_bankrader(self.db, self.ctx.id(), None)
            .await?
            .into_iter()
            .filter(|r| r.imp_id == import)
            .map(|r| r.id)
            .collect();
        rader.sort_unstable();
        Ok(rader)
    }

    async fn forra_aret(&mut self, ar: i32) -> Result<()> {
        self.verifikation(dag(ar, 1, 1), "Egen insättning", "Demo Demosson", &[(1930, 10_000_000), (2018, -10_000_000)])
            .await?;
        self.kvitto(dag(ar, 1, 1), "Låtsaselektronik AB", "Dator", 1250, 2_500_000, 500_000, 1930).await?;
        self.kor(
            "skapa_inventarie",
            json!({
                "namn": "Dator", "konto": 1250, "anskaffad": dag(ar, 1, 1), "anskaffning_ore": 2_000_000,
                "anvandningstid": 5,
            }),
        )
        .await?;

        for manad in 1..=12 {
            self.manad(ar, manad).await?;
            match manad {
                2 => {
                    // Bokförd på fel konto och rättad
                    let fel = self
                        .verifikation(
                            dag(ar, 2, 10),
                            "Skrivarpapper",
                            "Påhittat Papper AB",
                            &[(5410, 40_000), (2641, 10_000), (1930, -50_000)],
                        )
                        .await?;
                    self.kor(
                        "ratta_verifikation",
                        json!({
                            "verifikation_id": id(&fel["verifikation"])?, "datum": dag(ar, 2, 11),
                            "text": "Skrivarpapper, rätt konto",
                            "nya_rader": [
                                { "konto": 6110, "ore": 40_000 }, { "konto": 2641, "ore": 10_000 }, { "konto": 1930, "ore": -50_000 },
                            ],
                        }),
                    )
                    .await?;
                }
                3 => {
                    let datum = dag(ar, 3, 12);
                    let faktura =
                        self.kvitto(datum, "Exempelreklam AB", "Annonsering", 5910, 625_000, 125_000, 2440).await?;
                    self.kor(
                        "betala_leverantorsfaktura",
                        json!({ "underlag_id": faktura, "datum": dag(ar, 3, 30), "belopp": 625_000 }),
                    )
                    .await?;
                }
                6 => {
                    let (faktura, _) = self.faktura(1, dag(ar, 6, 10), 30, &[("Dubblerad kursdag", 500_000, 25)]).await?;
                    self.kor(
                        "kreditera_faktura",
                        json!({ "faktura_id": faktura, "datum": dag(ar, 6, 17), "meddelande": "Fakturerad två gånger" }),
                    )
                    .await?;
                }
                10 => {
                    let datum = dag(ar, 10, 15);
                    let rader = self
                        .bankfil("bank-oktober.csv", &[(datum, "BANKAVGIFT", -9_900), (datum, "FÖRSÄKRING", -240_000)])
                        .await?;
                    for (rad, konto, motpart) in
                        [(rader[0], 6570, "Exempelbanken"), (rader[1], 6310, "Låtsasförsäkringar AB")]
                    {
                        self.kor("bokfor_bankrad", json!({ "bankrad_id": rad, "motkonto": konto, "motpart": motpart }))
                            .await?;
                    }
                }
                // Betalas aldrig, så den är förfallen när det nya året börjar
                11 => {
                    self.faktura(2, dag(ar, 11, 3), 30, &[("Rådgivning", 640_000, 25)]).await?;
                }
                _ => {}
            }
            if manad.is_multiple_of(3) {
                self.moms(ar, manad / 3).await?;
            }
        }

        let (ar_id,): (i64,) = sqlx::query_as("SELECT id FROM rakenskapsar WHERE foretag_id = ? AND start = ?")
            .bind(self.ctx.id())
            .bind(dag(ar, 1, 1).to_string())
            .fetch_one(self.db.pool())
            .await?;
        let (saldo,): (i64,) = sqlx::query_as(
            "SELECT COALESCE(SUM(r.ore), 0) FROM verifikationrad r \
             JOIN verifikation v ON v.id = r.verifikation_id WHERE v.ar_id = ? AND r.konto_id = 1930",
        )
        .bind(ar_id)
        .fetch_one(self.db.pool())
        .await?;
        self.kor(
            "skapa_avstamning",
            json!({ "ar_id": ar_id, "konto": 1930, "datum": dag(ar, 12, 31), "bank_ore": saldo }),
        )
        .await?;
        self.kor("bokfor_avskrivning_ef", json!({ "ar_id": ar_id, "metod": "huvud" })).await?;
        self.kor("arsavslut", json!({ "ar_id": ar_id })).await?;
        self.kor("uppratta_arsbokslut", json!({ "ar_id": ar_id })).await?;
        Ok(())
    }

    async fn innevarande_ar(&mut self, ar: i32) -> Result<()> {
        for manad in 1..=self.idag.month() {
            self.manad(ar, manad).await?;
            // Momsen för ett kvartal bokförs i andra månaden efter
            if manad % 3 == 2 && manad > 3 && dag(ar, manad, 12) <= self.idag {
                self.moms(ar, manad / 3).await?;
            }
        }

        // Det som väntar på att göras: en leverantörsfaktura, ett kvitto och två bankrader
        let nyligen = |dagar| (self.idag - Duration::days(dagar)).max(dag(ar, 1, 1));
        let datum = nyligen(7);
        let faktura = self.ladda_upp(datum, "Exempelreklam AB", "Trycksaker", 312_500, 62_500).await?;
        self.kor(
            "spara_underlag_uppgifter",
            json!({ "underlag_id": faktura, "forfallodatum": datum + Duration::days(30) }),
        )
        .await?;
        self.kor(
            "bokfor_underlag",
            json!({
                "underlag_id": faktura, "datum": datum, "leverantor": "Exempelreklam AB", "text": "Trycksaker",
                "kostnadskonto": 5910, "total_ore": 312_500, "moms_ore": 62_500, "motkonto": 2440,
            }),
        )
        .await?;

        let kvitto = self.ladda_upp(nyligen(2), "Påhittat Papper AB", "Kontorsmaterial", 34_900, 6_980).await?;
        self.kor(
            "spara_underlag_uppgifter",
            json!({
                "underlag_id": kvitto, "leverantor": "Påhittat Papper AB", "datum": nyligen(2),
                "total_ore": 34_900, "moms_ore": 6_980, "konto": 6110, "beskrivning": "Kontorsmaterial",
            }),
        )
        .await?;

        let rader = self
            .bankfil(
                "bank-senaste.csv",
                &[
                    (nyligen(3), "BANKAVGIFT", -9_900),
                    (nyligen(1), "KORTKÖP PÅHITTAT PAPPER", -34_900),
                    (self.idag, "INSÄTTNING", 125_000),
                ],
            )
            .await?;
        self.kor("bokfor_bankrad", json!({ "bankrad_id": rader[0], "motkonto": 6570, "motpart": "Exempelbanken" })).await?;
        Ok(())
    }
}
