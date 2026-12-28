//! Varje kommando som ändrar något ska ge en rad i ändringsloggen, och hemligheter får aldrig hamna där.

use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;
use grundbok_core::angra::Angra;
use grundbok_core::command::{execute_med_filer, Command};
use grundbok_core::foretag::{self, NyttForetag};
use grundbok_core::modul::ModulRegistry;
use grundbok_core::{bank, demo, dokument, underlag, Actor, Bolagsform, Db, Fel, FileStore, ForetagCtx, Metod, Result};
use serde_json::{json, Value};

/// Kommandon som inte provas här, och varför.
const UNDANTAG: &[(&str, &str)] =
    &[
        ("las_av_underlag", "kräver en AI-tjänst. Avläsningen loggas i `avlasning::las_av`"),
        ("angra_handelse", "provas efter varje annat kommando"),
    ];

/// Kommandon som går att ångra men inte att göra om, eftersom loggen inte har deras hemligheter.
const EJ_GORA_OM: &[&str] = &["registrera_webhook", "registrera_extern_modul", "aktivera_plugin"];

struct Miljo {
    db: Db,
    store: FileStore,
    _dir: tempfile::TempDir,
    moduler: ModulRegistry,
    demo: ForetagCtx,
    provade: BTreeSet<&'static str>,
}

fn dag(ar: i32, manad: u32, dag: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(ar, manad, dag).unwrap()
}

impl Miljo {
    /// Demoföretaget den 15 juni 2025: 2024 är avslutat och 2025 pågår.
    async fn ny() -> Self {
        let db = Db::connect_memory().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let store = FileStore::new(dir.path()).unwrap();
        let id = demo::skapa(&db, &store, dag(2025, 6, 15)).await.unwrap();
        let demo = ForetagCtx::new(id, Actor::new(1, "demo", "test"));
        Self { db, store, _dir: dir, moduler: ModulRegistry::new(), demo, provade: BTreeSet::new() }
    }

    async fn foretag(&self, form: Bolagsform, metod: Metod, momsregistrerad: bool) -> ForetagCtx {
        let nytt = NyttForetag {
            namn: format!("Prov {form:?}"),
            orgnr: "000000-0000".into(),
            form,
            metod,
            momsregistrerad,
            momsperiod: Some("ar".into()),
            ar_borjar: Some(1),
        };
        let f = foretag::skapa_foretag(&self.db, 1, nytt).await.unwrap();
        ForetagCtx::new(f.id, Actor::new(1, "demo", "test"))
    }

    async fn tal(&self, sql: &str) -> i64 {
        let (n,): (i64,) = sqlx::query_as(sql).fetch_one(self.db.pool()).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
        n
    }

    async fn loggrader(&self) -> i64 {
        self.tal("SELECT COUNT(*) FROM andring").await
    }

    /// Kör kommandot och kräver en ny rad i loggen och exakt en händelse. En provkörning får inte lämna någon.
    async fn kor(&mut self, ctx: &ForetagCtx, kommando: &'static str, uppgifter: Value) -> Value {
        let cmd = || -> Command {
            serde_json::from_value(json!({ "command": kommando, "payload": uppgifter }))
                .unwrap_or_else(|e| panic!("{kommando}: {e}"))
        };
        let innan = self.innehall().await;
        let fore = self.loggrader().await;
        let handelser = self.tal("SELECT COUNT(*) FROM handelse WHERE status = 'ok'").await;
        if Command::katalog().iter().any(|k| k.command == kommando && k.stoder_dry_run) {
            execute_med_filer(&self.db, Some(&self.store), &self.moduler, ctx, cmd(), true)
                .await
                .unwrap_or_else(|e| panic!("provkörning av {kommando}: {e}"));
            assert_eq!(self.loggrader().await, fore, "provkörning av {kommando} loggade");
            assert_eq!(self.tal("SELECT COUNT(*) FROM handelse WHERE status = 'ok'").await, handelser, "provkörning av {kommando} gav en händelse");
            assert_eq!(innan, self.innehall().await, "provkörning av {kommando} ändrade något");
        }
        let svar = execute_med_filer(&self.db, Some(&self.store), &self.moduler, ctx, cmd(), false)
            .await
            .unwrap_or_else(|e| panic!("{kommando}: {e}"));
        assert!(self.loggrader().await > fore, "{kommando} gav ingen rad i ändringsloggen");
        assert_eq!(self.tal("SELECT COUNT(*) FROM handelse WHERE status = 'ok'").await, handelser + 1, "{kommando} ska ge en händelse");
        let (id, namn, foretag): (i64, String, i64) =
            sqlx::query_as("SELECT id, kommando, foretag_id FROM handelse WHERE status = 'ok' ORDER BY id DESC LIMIT 1")
                .fetch_one(self.db.pool())
                .await
                .unwrap();
        assert_eq!((namn.as_str(), foretag), (kommando, ctx.id()));
        let andringar = self.tal(&format!("SELECT COUNT(*) FROM andring WHERE handelse_id = {id}")).await;
        assert_eq!(fore + andringar, self.loggrader().await, "alla ändringar i {kommando} ska höra till händelsen");
        self.provade.insert(kommando);
        self.angra_och_gor_om(ctx, kommando, id, innan).await;
        svar.result
    }

    async fn angra(&self, ctx: &ForetagCtx, handelse: i64, prov: bool) -> Result<Value> {
        let cmd = Command::AngraHandelse { handelse_id: handelse };
        Ok(execute_med_filer(&self.db, Some(&self.store), &self.moduler, ctx, cmd, prov).await?.result)
    }

    /// Ångra ska ge exakt samma databas som före kommandot, och gör om samma som efter.
    /// Det som är bokfört ska nekas utan att något ändras.
    async fn angra_och_gor_om(&self, ctx: &ForetagCtx, kommando: &str, id: i64, innan: BTreeMap<String, Vec<String>>) {
        let efter = self.innehall().await;
        let prov = self.angra(ctx, id, true).await.unwrap_or_else(|e| panic!("prova att ångra {kommando}: {e}"));
        assert_eq!(efter, self.innehall().await, "en provkörning ändrade något: {kommando}");
        let satt = Command::katalog().iter().find(|k| k.command == kommando).unwrap().angra;
        if matches!(satt, Angra::Rattelse | Angra::Nej(_)) {
            assert_eq!(prov["mojligt"], json!(false), "{kommando}: {prov}");
            assert!(prov["orsak"].as_str().is_some_and(|o| !o.is_empty()), "{kommando}: {prov}");
            for f in prov["forslag"].as_array().unwrap() {
                serde_json::from_value::<Command>(f.clone()).unwrap_or_else(|e| panic!("förslaget {f} går inte att köra: {e}"));
            }
            assert!(matches!(self.angra(ctx, id, false).await, Err(Fel::Konflikt(_))), "{kommando}");
            assert_eq!(efter, self.innehall().await, "ett nekat ångra ändrade något: {kommando}");
            return;
        }
        assert_eq!(prov["mojligt"], json!(true), "{kommando}: {prov}");
        self.angra(ctx, id, false).await.unwrap_or_else(|e| panic!("ångra {kommando}: {e}"));
        jamfor(&innan, &self.innehall().await, &format!("ångra {kommando}"));
        let angrat = self.tal("SELECT MAX(id) FROM handelse WHERE status = 'ok'").await;
        assert_eq!(self.tal(&format!("SELECT angrar_id FROM handelse WHERE id = {angrat}")).await, id);
        assert!(self.angra(ctx, id, false).await.is_err(), "{kommando} ångrades två gånger");

        let gor_om = self.angra(ctx, angrat, false).await;
        if EJ_GORA_OM.contains(&kommando) {
            assert!(gor_om.unwrap_err().to_string().contains("inte finns kvar i loggen"), "{kommando}");
        } else {
            gor_om.unwrap_or_else(|e| panic!("gör om {kommando}: {e}"));
            jamfor(&efter, &self.innehall().await, &format!("gör om {kommando}"));
        }
    }

    /// Allt i databasen utom loggen, löpnumren och den gemensamma kontoplanen.
    async fn innehall(&self) -> BTreeMap<String, Vec<String>> {
        let kolumner: Vec<(String, String)> = sqlx::query_as(
            "SELECT m.name, GROUP_CONCAT('quote(\"' || c.name || '\")', ' || '' '' || ') FROM sqlite_master m \
             JOIN pragma_table_info(m.name) c WHERE m.type = 'table' AND m.name NOT LIKE 'sqlite%' \
             AND m.name NOT IN ('handelse', 'andring', 'pagaende_handelse', 'konto') AND c.name NOT LIKE 'nasta_%' \
             AND NOT (m.name = 'ingaendebalans' AND c.name = 'id') GROUP BY m.name",
        )
        .fetch_all(self.db.pool())
        .await
        .unwrap();
        let mut ut = BTreeMap::new();
        for (tabell, uttryck) in kolumner {
            let rader: Vec<(String,)> = sqlx::query_as(&format!("SELECT {uttryck} FROM {tabell} ORDER BY 1"))
                .fetch_all(self.db.pool())
                .await
                .unwrap();
            ut.insert(tabell, rader.into_iter().map(|(r,)| r).collect());
        }
        ut
    }

    async fn ladda_upp(&self, ctx: &ForetagCtx, namn: &str) -> i64 {
        let data = format!("%PDF-1.4 {namn}");
        underlag::spara(&self.db, &self.store, ctx, namn, "application/pdf", data.as_bytes()).await.unwrap().id
    }

    async fn bokfor(&mut self, ctx: &ForetagCtx, datum: &str, rader: &[(u16, i64)]) -> Value {
        let rader: Vec<Value> = rader.iter().map(|(konto, ore)| json!({ "konto": konto, "ore": ore })).collect();
        let uppgifter = json!({ "datum": datum, "text": "Prov", "motpart": "Prov AB", "rader": rader });
        self.kor(ctx, "bokfor_verifikation", uppgifter).await
    }

    async fn ar(&self, ctx: &ForetagCtx, ar: i32) -> i64 {
        self.tal(&format!("SELECT id FROM rakenskapsar WHERE foretag_id = {} AND start = '{ar}-01-01'", ctx.id())).await
    }

    async fn fakturor_och_underlag(&mut self) {
        let c = self.demo.clone();
        let rad = json!([{ "beskrivning": "Arbete", "antal_tusendelar": 1000, "enhet": "st", "apris_ore": 100_000, "momssats": 25 }]);
        let kund = self.kor(&c, "skapa_kund", json!({ "namn": "Ny kund", "adress": "Vägen 1", "ort": "Orten" })).await["id"].clone();
        self.kor(&c, "uppdatera_kund", json!({ "kund_id": kund, "ort": "Annan ort" })).await;
        self.kor(&c, "importera_kunder", json!({ "kunder": [{ "namn": "Importerad" }, { "kund_id": kund, "epost": "k@example.se" }] })).await;
        let mut fakturor = Vec::new();
        for _ in 0..4 {
            let f = self.kor(&c, "skapa_faktura_utkast", json!({ "kund_id": kund, "rader": rad })).await["id"].clone();
            fakturor.push(f);
        }
        self.kor(&c, "uppdatera_faktura_utkast", json!({ "faktura_id": fakturor[3], "betalningsvillkor": 10 })).await;
        self.kor(&c, "ta_bort_faktura_utkast", json!({ "faktura_id": fakturor[3] })).await;
        for f in &fakturor[..3] {
            self.kor(&c, "utfarda_faktura", json!({ "faktura_id": f, "datum": "2025-06-10" })).await;
        }
        self.kor(&c, "betala_kundfaktura", json!({ "faktura_id": fakturor[0], "datum": "2025-06-11", "belopp": 125_000 })).await;
        self.kor(&c, "kreditera_faktura", json!({ "faktura_id": fakturor[1], "datum": "2025-06-11" })).await;
        self.kor(&c, "bokfor_kundforlust", json!({ "faktura_id": fakturor[2], "datum": "2025-06-11" })).await;
        self.kor(&c, "skapa_dokument", json!({ "slag": "offert", "kund_id": kund, "datum": "2025-06-10", "rader": rad })).await;
        let utkast = json!({ "slag": "offert", "kund_id": kund, "rader": rad, "markning": "Port 3" });
        let offert = self.kor(&c, "skapa_dokument_utkast", utkast).await["id"].clone();
        self.kor(&c, "uppdatera_dokument_utkast", json!({ "dokument_id": offert, "vikt": "3 kg", "rader": rad })).await;
        self.kor(&c, "utfarda_dokument", json!({ "dokument_id": offert, "datum": "2025-06-10" })).await;
        self.kor(&c, "svara_pa_offert", json!({ "dokument_id": offert, "svar": "ja" })).await;
        let kopia = self.kor(&c, "kopiera_dokument", json!({ "dokument_id": offert })).await["id"].clone();
        self.kor(&c, "ta_bort_dokument_utkast", json!({ "dokument_id": kopia })).await;
        self.kor(&c, "gor_foljesedel", json!({ "dokument_id": offert })).await;
        self.kor(&c, "gor_faktura_av_dokument", json!({ "dokument_id": offert })).await;

        let skuld = self.tal("SELECT id FROM underlag WHERE status = 'obetald'").await;
        self.kor(&c, "betala_leverantorsfaktura", json!({ "underlag_id": skuld, "datum": "2025-06-12", "belopp": 312_500 })).await;
        let ver = self.bokfor(&c, "2025-06-10", &[(6110, 1_000), (1930, -1_000)]).await["verifikation"]["id"].clone();
        let u = self.ladda_upp(&c, "a.pdf").await;
        let kid = self.kor(&c, "koppla_underlag", json!({ "verifikation_id": ver, "underlag_id": u })).await["koppling_id"].clone();
        self.kor(&c, "makulera_koppling", json!({ "koppling_id": kid, "orsak": "Fel fil" })).await;
        self.kor(&c, "ratta_verifikation", json!({ "verifikation_id": ver, "datum": "2025-06-11" })).await;
        let u = self.ladda_upp(&c, "b.pdf").await;
        self.kor(&c, "markera_bilaga", json!({ "underlag_id": u })).await;
        let u = self.ladda_upp(&c, "misstag.pdf").await;
        self.kor(&c, "ta_bort_underlag", json!({ "underlag_id": u })).await;
        let u = self.ladda_upp(&c, "c.pdf").await;
        self.kor(
            &c,
            "bokfor_underlag",
            json!({ "underlag_id": u, "datum": "2025-06-10", "leverantor": "Butiken", "text": "Köp", "kostnadskonto": 6110, "total_ore": 12_500, "moms_ore": 2_500 }),
        )
        .await;
        let ver = self.bokfor(&c, "2025-06-10", &[(6110, 12_500), (1930, -12_500)]).await["verifikation"]["id"].clone();
        let u = self.ladda_upp(&c, "d.pdf").await;
        self.kor(&c, "spara_underlag_uppgifter", json!({ "underlag_id": u, "leverantor": "Butiken", "datum": "2025-06-10", "total_ore": 12_500, "moms_ore": 2_500, "konto": 6110 })).await;
        self.kor(&c, "komplettera_kvitto", json!({ "underlag_id": u, "verifikation_id": ver, "datum": "2025-06-10" })).await;
    }

    async fn bank_och_inventarier(&mut self) {
        let c = self.demo.clone();
        let rad = self.tal("SELECT MIN(id) FROM banktransaktion WHERE status = 'ny'").await;
        self.kor(&c, "ignorera_bankrad", json!({ "bankrad_id": rad })).await;
        self.kor(&c, "aterstall_bankrad", json!({ "bankrad_id": rad })).await;
        let andra = self.tal("SELECT MAX(id) FROM banktransaktion WHERE status = 'ny'").await;
        assert_ne!(rad, andra);
        let ore = self.tal(&format!("SELECT ore FROM banktransaktion WHERE id = {andra}")).await;
        let konto = "SELECT i.konto_id FROM bankimport i JOIN banktransaktion t ON t.imp_id = i.id WHERE t.id =";
        let konto = self.tal(&format!("{konto} {andra}")).await as u16;
        let ver = self.bokfor(&c, "2025-06-10", &[(konto, ore), (6110, -ore)]).await["verifikation"]["id"].clone();
        self.kor(&c, "koppla_bankrad", json!({ "bankrad_id": andra, "verifikation_id": ver })).await;
        self.kor(&c, "bokfor_bankrad", json!({ "bankrad_id": rad, "motkonto": 6110, "motpart": "Butiken" })).await;
        self.kor(&c, "markera_privat_uttag", json!({ "bankrad_id": rad, "privat": true })).await;
        let fore = self.loggrader().await;
        let csv = "Datum;Text;Belopp\n2025-06-01;PROV;-5,00\n";
        let rader = bank::tolka_csv(csv.as_bytes(), b';', 0, 1, 2, None).unwrap();
        let (import, ..) =
            bank::spara_bankimport(&self.db, &self.store, &c, "x.csv", 1930, csv.as_bytes(), &rader, false).await.unwrap();
        assert!(self.loggrader().await > fore, "bankimporten gav ingen rad");
        self.kor(&c, "angra_bankimport", json!({ "import_id": import })).await;

        let regel = json!({ "innehaller": "GAMMAL TEXT", "riktning": "ut", "konto": 6570 });
        let regel = self.kor(&c, "skapa_bankregel", regel).await["id"].clone();
        self.kor(&c, "andra_bankregel", json!({ "regel_id": regel, "innehaller": "NY TEXT", "riktning": "ut", "konto": 6570 })).await;
        assert!(self.senaste().await.contains("GAMMAL TEXT"), "det gamla värdet ska finnas kvar");
        self.kor(&c, "ta_bort_bankregel", json!({ "regel_id": regel })).await;
        assert!(self.senaste().await.contains("NY TEXT"), "den borttagna regeln ska finnas kvar i loggen");
        let ar = self.ar(&c, 2025).await;
        self.kor(&c, "skapa_avstamning", json!({ "ar_id": ar, "konto": 1930, "datum": "2025-05-31", "bank_ore": 1, "forklaring": "Prov" })).await;

        let inv = json!({ "namn": "Skärm", "konto": 1250, "anskaffad": "2025-06-01", "anskaffning_ore": 500_000, "anvandningstid": 5 });
        let inv = self.kor(&c, "skapa_inventarie", inv).await["id"].clone();
        self.kor(&c, "avyttra_inventarie", json!({ "inventarie_id": inv, "slag": "sald", "datum": "2025-06-12", "ersattning_ore": 100_000 })).await;
        self.kor(&c, "angra_avyttring", json!({ "inventarie_id": inv })).await;
        self.kor(&c, "bokfor_momsperiod", json!({ "start": "2025-04-01", "slut": "2025-06-30" })).await;
        let period = self.tal("SELECT MAX(id) FROM momsperiod").await;
        self.kor(&c, "aterkalla_momsperiod", json!({ "momsperiod_id": period })).await;
    }

    async fn forslag_och_installningar(&mut self) {
        let c = self.demo.clone();
        for avgor in ["godkann_forslag", "avsla_forslag"] {
            let f = json!({
                "motivering": "Prov", "datum": "2025-06-10", "text": "Förslag", "motpart": "Prov AB",
                "rader": [{ "konto": 6110, "ore": 100 }, { "konto": 1930, "ore": -100 }],
            });
            let f = self.kor(&c, "foresla_verifikation", f).await["id"].clone();
            self.kor(&c, avgor, json!({ "forslag_id": f })).await;
        }
        let u = self.ladda_upp(&c, "forslag.pdf").await;
        let kop = json!({ "underlag_id": u, "datum": "2025-06-10", "leverantor": "Butiken", "text": "Köp", "kostnadskonto": 6110, "total_ore": 100 });
        let f = json!({ "motivering": "Prov", "kommando": { "command": "bokfor_underlag", "payload": kop } });
        let f = self.kor(&c, "foresla_bokforing", f).await["id"].clone();
        self.kor(&c, "ta_tillbaka_forslag", json!({ "forslag_id": f })).await;
        self.kor(&c, "registrera_webhook", json!({ "url": "https://namn:HEMLIG1@prov.example.se/HEMLIG2?nyckel=HEMLIG3", "handelser": ["faktura.utfardad"], "hemlighet": "HEMLIG4" })).await;
        for version in ["1", "2"] {
            let modul = json!({ "namn": "prov", "version": version, "bas_url": "https://modul.example.se/HEMLIG5" });
            self.kor(&c, "registrera_extern_modul", modul).await;
        }
        self.kor(&c, "aktivera_plugin", json!({ "namn": "lon", "version": "0.1.0", "titel": "Lön", "ratter": ["las", "skriv"] })).await;
        grundbok_core::modul::aktivera_plugin(&self.db, &c, "lon", "0.1.0", "Lön", &["las".into(), "skriv".into()]).await.unwrap();
        self.kor(&c, "stang_av_plugin", json!({ "namn": "lon" })).await;
        let mall_id = self.kor(&c, "skapa_konteringsmall", json!({
            "namn": "Hyra",
            "text": "Lokalhyra",
            "motpart": "Hyresvärd",
            "rader": [
                { "slag": "moms", "konto": 5010, "sats": 25, "netto": true, "avrundningsrad": true },
                { "slag": "moms", "konto": 2641, "sats": 25 },
                { "slag": "andel", "konto": 1930, "procent": 100.0, "kredit": true }
            ]
        })).await["id"].clone();
        self.kor(&c, "uppdatera_konteringsmall", json!({
            "mall_id": mall_id,
            "namn": "Hyra 2",
            "text": "Lokalhyra",
            "motpart": "Hyresvärd",
            "rader": [
                { "slag": "andel", "konto": 5010, "procent": 100.0, "avrundningsrad": true },
                { "slag": "andel", "konto": 1930, "procent": 100.0, "kredit": true }
            ]
        })).await;
        self.kor(&c, "ta_bort_konteringsmall", json!({ "mall_id": mall_id })).await;
        let v_mall = self.bokfor(&c, "2025-06-11", &[(6110, 10000), (1930, -10000)]).await;
        self.kor(&c, "spara_verifikation_som_mall", json!({ "verifikation_id": v_mall["verifikation"]["id"], "namn": "Från ver" })).await;
        self.kor(&c, "valj_ai_leverantor", json!({ "leverantor": "ollama", "modell": "prov" })).await;
        self.kor(&c, "uppdatera_foretag", json!({ "telefon": "000" })).await;
        self.kor(&c, "spara_kontoval", json!({ "konto": 6110, "namn": "Papper" })).await;
        self.kor(&c, "lagg_till_bankkonto", json!({ "konto": 1940 })).await;
        self.kor(&c, "ta_bort_bankkonto", json!({ "konto": 1940 })).await;
        self.kor(&c, "uppdatera_mall", json!({ "fot_text": "Hej" })).await;
        self.kor(&c, "spara_systemdokumentation", json!({ "text": "Så här bokför vi" })).await;
    }

    async fn bokslut_enskild(&mut self) {
        let c = self.foretag(Bolagsform::Enskild, Metod::Kontant, false).await;
        self.kor(&c, "byt_momsperiod", json!({ "momsperiod": "kvartal" })).await;
        self.kor(&c, "byt_bolagsform", json!({ "form": "ab" })).await;
        self.kor(&c, "byt_bolagsform", json!({ "form": "enskild" })).await;
        self.kor(&c, "satt_forsta_rakenskapsar", json!({ "start": "2024-01-01", "slut": "2024-12-31" })).await;
        self.kor(&c, "satt_nasta_nummer", json!({ "slag": "offert", "nummer": 500 })).await;
        self.kor(&c, "byt_bokforingsmetod", json!({ "metod": "faktura" })).await;
        self.kor(&c, "byt_bokforingsmetod", json!({ "metod": "kontant" })).await;
        self.bokfor(&c, "2024-01-02", &[(1910, 3_000_000), (2018, -3_000_000)]).await;
        let ar = self.ar(&c, 2024).await;
        self.kor(&c, "satt_ingaende_balans", json!({ "ar_id": ar, "rader": [{ "konto": 1910, "ore": 100 }, { "konto": 2010, "ore": -100 }] })).await;
        self.kor(&c, "importera_sie4", json!({ "innehall": SIE })).await;
        self.bokfor(&c, "2024-01-03", &[(1250, 2_000_000), (1910, -2_000_000)]).await;
        let inv = json!({ "namn": "Dator", "konto": 1250, "anskaffad": "2024-01-03", "anskaffning_ore": 2_000_000 });
        self.kor(&c, "skapa_inventarie", inv.clone()).await;
        let misstag = self.kor(&c, "skapa_inventarie", inv).await["id"].clone();
        self.kor(&c, "uppdatera_inventarie", json!({ "inventarie_id": misstag, "namn": "Dubblett", "anvandningstid": 3 })).await;
        self.kor(&c, "ta_bort_inventarie", json!({ "inventarie_id": misstag })).await;
        self.kor(&c, "valj_utan_avskrivning", json!({ "ar_id": ar, "utan": true })).await;
        self.kor(&c, "valj_utan_avskrivning", json!({ "ar_id": ar, "utan": false })).await;
        self.kor(&c, "bokfor_avskrivning_ef", json!({ "ar_id": ar, "metod": "huvud" })).await;
        self.kor(&c, "angra_avskrivning", json!({ "ar_id": ar })).await;
        self.kor(&c, "bokfor_avskrivning_ef", json!({ "ar_id": ar, "metod": "alternativ" })).await;

        // En faktura vid kontantmetoden ger ingen verifikation, men ska synas i loggen
        let kund = self.kor(&c, "skapa_kund", json!({ "namn": "Kund", "adress": "", "ort": "" })).await["id"].clone();
        let rad = json!([{ "beskrivning": "Arbete", "antal_tusendelar": 1000, "enhet": "st", "apris_ore": 100_000, "momssats": 0 }]);
        let mut fakturor = Vec::new();
        for _ in 0..2 {
            let f = self.kor(&c, "skapa_faktura_utkast", json!({ "kund_id": kund, "rader": rad })).await["id"].clone();
            self.kor(&c, "utfarda_faktura", json!({ "faktura_id": f, "datum": "2024-12-01" })).await;
            fakturor.push(f);
        }
        self.kor(&c, "kreditera_faktura", json!({ "faktura_id": fakturor[0], "datum": "2024-12-02" })).await;
        self.kor(&c, "bokfor_bokslutsfordringar", json!({ "ar_id": ar })).await;
        self.kor(&c, "arsavslut", json!({ "ar_id": ar })).await;
        assert!(self.senaste().await.contains("stangt"), "att året stängs ska synas");
        let bokslut = self.kor(&c, "uppratta_arsbokslut", json!({ "ar_id": ar })).await["id"].clone();
        let u = self.ladda_upp(&c, "undertecknat.pdf").await;
        self.kor(&c, "underteckna_arsbokslut", json!({ "arsbokslut_id": bokslut, "underlag_id": u })).await;
    }

    async fn bolag(&mut self) {
        let c = self.foretag(Bolagsform::Ab, Metod::Faktura, false).await;
        // Ett eget bolag, så att periodiseringen inte rör det andra bolagets skatt
        let p = self.foretag(Bolagsform::Ab, Metod::Faktura, false).await;
        let ver = self
            .kor(&p, "bokfor_verifikation", json!({ "datum": "2024-10-01", "text": "Försäkring", "motpart": "Bolaget",
                "rader": [{ "konto": 6310, "ore": 1_200_000 }, { "konto": 1910, "ore": -1_200_000 }] }))
            .await;
        let (rad, ar) = (ver["rader"][0]["id"].clone(), ver["verifikation"]["ar_id"].clone());
        let satt = self.kor(&p, "satt_periodisering", json!({ "rad_id": rad, "fran": "2024-10-01", "tom": "2025-09-30" })).await;
        self.kor(&p, "ta_bort_periodisering", json!({ "periodisering_id": satt["id"] })).await;
        let satt = self.kor(&p, "satt_periodisering", json!({ "rad_id": rad, "fran": "2024-10-01", "tom": "2025-09-30" })).await;
        let post = json!({ "ar_id": ar, "poster": [{ "periodisering_id": satt["id"] }] });
        self.kor(&p, "bokfor_periodisering", post.clone()).await;
        let bokning = self.tal("SELECT MAX(id) FROM periodiseringsbokning").await;
        self.kor(&p, "angra_periodisering", json!({ "bokning_id": bokning })).await;
        self.kor(&p, "bokfor_periodisering", post).await;
        let nasta = self
            .kor(&p, "bokfor_verifikation", json!({ "datum": "2025-02-01", "text": "Porto", "motpart": "Posten",
                "rader": [{ "konto": 6250, "ore": 1_000 }, { "konto": 1910, "ore": -1_000 }] }))
            .await["verifikation"]["ar_id"]
            .clone();
        self.kor(&p, "aterfor_periodisering", json!({ "ar_id": nasta })).await;

        self.bokfor(&c, "2024-01-02", &[(1910, 20_000_000), (3004, -20_000_000)]).await;
        self.bokfor(&c, "2024-01-03", &[(1250, 2_000_000), (1910, -2_000_000)]).await;
        let ar = self.ar(&c, 2024).await;
        let inv = json!({ "namn": "Dator", "konto": 1250, "anskaffad": "2024-01-03", "anskaffning_ore": 2_000_000, "anvandningstid": 5 });
        self.kor(&c, "skapa_inventarie", inv).await;
        self.kor(&c, "bokfor_avskrivning_planenlig", json!({ "ar_id": ar })).await;
        self.kor(&c, "ab_bokfor_periodiseringsfond", json!({ "ar_id": ar, "belopp": 1_000_000 })).await;
        self.kor(&c, "ab_bokfor_bolagsskatt", json!({ "ar_id": ar, "skatt": 1_000_000 })).await;
        self.kor(&c, "ab_ta_bort_bolagsskatt", json!({ "ar_id": ar })).await;
        self.kor(&c, "ab_spara_skattejusteringar", json!({ "ar_id": ar, "justeringar": { "4.5b": 1_000, "4.14a": 500 } })).await;
        let klara: Vec<&str> = grundbok_core::ab_bokslut::GENOMGANG.iter().map(|(id, _)| *id).collect();
        self.kor(&c, "ab_spara_genomgang", json!({ "ar_id": ar, "klara": klara })).await;
        self.kor(&c, "ab_spara_ink2_uppgifter", json!({ "ar_id": ar, "uppgifter": { "1.8": 100, "revision": "nej" } })).await;
        self.kor(&c, "ab_spara_k2_uppgifter", json!({ "ar_id": ar, "uppgifter": { "verksamhet": "Prov", "utdelning_kr": 5 } })).await;
        self.kor(&c, "ab_bokfor_bolagsskatt", json!({ "ar_id": ar })).await;
        self.kor(&c, "ab_avrakna_fskatt", json!({ "ar_id": ar })).await;
        self.kor(&c, "ab_bokfor_agarskuld", json!({ "datum": "2024-05-01", "namn": "Ägaren", "slag": "lan", "motkonto": 1910, "belopp": 1_000, "text": "Lån" })).await;
        self.kor(&c, "arsavslut", json!({ "ar_id": ar })).await;
        self.kor(&c, "ab_bokfor_vinstdisposition", json!({ "stamma_datum": "2025-05-01", "utdelning": 0 })).await;
        let nasta = self.ar(&c, 2025).await;
        self.kor(&c, "ab_aterfor_periodiseringsfond", json!({ "ar_id": nasta, "belopp": 500_000 })).await;
        self.kor(&c, "andra_rakenskapsar_slut", json!({ "ar_id": nasta, "slut": "2026-04-30" })).await;
        self.kor(&c, "spara_egen_anstalld", json!({ "namn": "Eva", "fodelsedatum": "1985-06-15", "manadslon_ore": 4_000_000, "skatteavdrag_ore": 1_000_000 })).await;
        let utb_id = self.kor(&c, "bokfor_egen_lon", json!({ "ar": 2026, "manad": 2, "utbetalningsdag": "2026-02-25" })).await["utbetalning"]["id"].clone();
        self.kor(&c, "bokfor_loneskatt", json!({ "loneutbetalning_id": utb_id, "datum": "2026-03-12" })).await;

        let hb = self.foretag(Bolagsform::Hb, Metod::Faktura, false).await;
        self.kor(&hb, "lagg_till_delagare", json!({ "plats": 1, "namn": "Delägaren", "slag": "person", "andel_t": 1, "andel_n": 2 })).await;
        let andra = json!({ "plats": 2, "namn": "Den andra", "slag": "person", "andel_t": 1, "andel_n": 3 });
        let andra = self.kor(&hb, "lagg_till_delagare", andra).await["id"].clone();
        self.kor(&hb, "uppdatera_delagare", json!({ "delagare_id": andra, "andel_n": 2 })).await;
        let fel = json!({ "plats": 3, "namn": "Fel", "slag": "person", "andel_t": 1, "andel_n": 2 });
        let fel = self.kor(&hb, "lagg_till_delagare", fel).await["id"].clone();
        self.kor(&hb, "ta_bort_delagare", json!({ "delagare_id": fel })).await;
        self.bokfor(&hb, "2024-01-02", &[(1910, 10_000), (3004, -10_000)]).await;
        self.kor(&hb, "bokfor_eget_uttag", json!({ "datum": "2024-01-05", "belopp_ore": 5_000, "bankkonto": 1910, "delagare_id": andra })).await;
        let ar = self.ar(&hb, 2024).await;
        self.kor(&hb, "bekrafta_resultatfordelning", json!({ "ar_id": ar })).await;
    }

    /// Den senaste loggraden som text.
    async fn senaste(&self) -> String {
        let (rad,): (String,) =
            sqlx::query_as("SELECT slag || ' ' || namn || ' ' || falt FROM andring ORDER BY id DESC LIMIT 1")
                .fetch_one(self.db.pool())
                .await
                .unwrap();
        rad
    }
}

const SIE: &str = "#FLAGGA 0\n#SIETYP 4\n#FNAMN \"Prov\"\n#RAR 0 20240101 20241231\n#KONTO 1910 \"Kassa\"\n\
#KONTO 6110 \"Kontorsmateriel\"\n#VER A 1 20240201 \"Papper\"\n{\n#TRANS 6110 {} 10.00\n#TRANS 1910 {} -10.00\n}\n";

fn jamfor(vantat: &BTreeMap<String, Vec<String>>, nu: &BTreeMap<String, Vec<String>>, vad: &str) {
    for (tabell, rader) in vantat {
        assert_eq!(rader, &nu[tabell], "{vad}: {tabell}");
    }
}

#[tokio::test]
async fn alla_kommandon_loggas_och_kan_angras_eller_nekas() {
    let mut m = Miljo::ny().await;
    m.fakturor_och_underlag().await;
    m.bank_och_inventarier().await;
    m.forslag_och_installningar().await;
    m.bokslut_enskild().await;
    m.bolag().await;

    let katalog: BTreeSet<&str> = Command::katalog().iter().map(|k| k.command).collect();
    // Namnen i `Command::namn`, så att ett kommando som saknas i katalogen märks
    let kod = include_str!("../src/command.rs");
    let namn: BTreeSet<&str> = kod
        .lines()
        .filter(|r| r.trim_start().starts_with("Self::") && r.ends_with("\","))
        .filter_map(|r| r.split("=> \"").nth(1)?.strip_suffix("\","))
        .filter(|n| !["las", "forslag", "skriv", "admin"].contains(n))
        .collect();
    assert_eq!(namn, katalog, "alla kommandon ska finnas i katalogen");
    let undantag: BTreeSet<&str> = UNDANTAG.iter().map(|(kommando, _)| *kommando).collect();
    let saknas: Vec<_> = katalog.iter().filter(|k| !m.provade.contains(*k) && !undantag.contains(*k)).collect();
    assert!(saknas.is_empty(), "Lägg till ett prov för nya kommandon, eller ett undantag med orsak: {saknas:?}");
    assert!(undantag.iter().all(|k| katalog.contains(k) && !m.provade.contains(k)), "onödigt undantag");

    let (logg,): (String,) = sqlx::query_as("SELECT GROUP_CONCAT(namn || falt) FROM andring").fetch_one(m.db.pool()).await.unwrap();
    assert!(logg.contains("https://prov.example.se") && logg.contains("https://modul.example.se"));
    assert!(!logg.contains("HEMLIG"), "en hemlighet hamnade i loggen");
}

#[tokio::test]
async fn api_nyckel_loggas_utan_nyckeln() {
    let m = Miljo::ny().await;
    let (id, nyckel) = foretag::skapa_api_nyckel(&m.db, &m.demo, "Kassan", &["las".into()]).await.unwrap();
    let rad = m.senaste().await;
    assert!(rad.starts_with("ApiNyckel Kassan") && rad.contains("las"), "{rad}");
    let (hash, prefix): (String, String) = sqlx::query_as("SELECT nyckel_hash, prefix FROM api_nyckel WHERE id = ?")
        .bind(id)
        .fetch_one(m.db.pool())
        .await
        .unwrap();
    assert!(rad.contains(&prefix) && !rad.contains(&nyckel) && !rad.contains(&hash), "{rad}");
    assert!(prefix.len() < nyckel.len() / 2, "prefixet får inte avslöja nyckeln");
}

#[tokio::test]
async fn offert_till_faktura_loggas_pa_bada() {
    let mut m = Miljo::ny().await;
    let c = m.demo.clone();
    let rad = json!([{ "beskrivning": "Arbete", "antal_tusendelar": 1000, "enhet": "st", "apris_ore": 100_000, "momssats": 25 }]);
    let offert = m.kor(&c, "skapa_dokument", json!({ "slag": "offert", "kund_id": 1, "datum": "2025-06-10", "rader": rad })).await;
    let fore = m.loggrader().await;
    let f = dokument::till_faktura(&m.db, &c, offert["id"].as_i64().unwrap(), Some(30)).await.unwrap();
    // Utkastet, dess rad och offerten
    assert_eq!(m.loggrader().await, fore + 3);
    assert!(m.senaste().await.contains(&format!("[null,{}]", f.id)), "{}", m.senaste().await);
}
