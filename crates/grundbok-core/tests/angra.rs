//! Ångra: vad som nekas, och varför. Att varje kommando kan ångras exakt provas i `andringslogg.rs`.

use chrono::NaiveDate;
use grundbok_core::bank::ImporteradRad;
use grundbok_core::command::{execute, Command};
use grundbok_core::foretag::{self, NyttForetag};
use grundbok_core::modul::ModulRegistry;
use grundbok_core::{angra, bank, Actor, Bolagsform, Db, FileStore, ForetagCtx, Metod, Ore};
use serde_json::{json, Value};

struct Miljo {
    db: Db,
    ctx: ForetagCtx,
}

impl Miljo {
    async fn ny() -> Self {
        let db = Db::connect_memory().await.unwrap();
        let anna = foretag::skapa_anvandare(&db, "anna", "Anna", "", "ett-langt-losenord").await.unwrap();
        let ctx = Self::foretag(&db, anna).await;
        Self { db, ctx }
    }

    async fn foretag(db: &Db, anvandare: i64) -> ForetagCtx {
        let nytt = NyttForetag {
            namn: "Prov".into(),
            orgnr: "000000-0000".into(),
            form: Bolagsform::Enskild,
            metod: Metod::Faktura,
            momsregistrerad: true,
            momsperiod: Some("ar".into()),
            ar_borjar: Some(1),
        };
        let f = foretag::skapa_foretag(db, anvandare, nytt).await.unwrap();
        ForetagCtx::new(f.id, Actor::new(anvandare, "anna", "test"))
    }

    async fn forsok(&self, kommando: &str, uppgifter: Value, prov: bool) -> Result<Value, String> {
        let cmd: Command = serde_json::from_value(json!({ "command": kommando, "payload": uppgifter })).unwrap();
        execute(&self.db, &ModulRegistry::new(), &self.ctx, cmd, prov).await.map(|r| r.result).map_err(|e| e.to_string())
    }

    /// Kör kommandot och ger svaret och händelsens id.
    async fn kor(&self, kommando: &str, uppgifter: Value) -> (Value, i64) {
        let svar = self.forsok(kommando, uppgifter, false).await.unwrap_or_else(|e| panic!("{kommando}: {e}"));
        (svar, self.tal("SELECT MAX(id) FROM handelse WHERE status = 'ok'").await)
    }

    async fn angra(&self, handelse: i64) -> Result<i64, String> {
        self.forsok("angra_handelse", json!({ "handelse_id": handelse }), false).await?;
        Ok(self.tal("SELECT MAX(id) FROM handelse WHERE status = 'ok'").await)
    }

    /// Nekas både vid provkörning och på riktigt, med samma orsak.
    async fn nekas(&self, handelse: i64, orsak: &str) -> Value {
        let handelser = self.tal("SELECT COUNT(*) FROM handelse WHERE status = 'ok'").await;
        let prov = self.forsok("angra_handelse", json!({ "handelse_id": handelse }), true).await.unwrap();
        assert_eq!(prov["mojligt"], json!(false), "{prov}");
        assert!(prov["orsak"].as_str().unwrap().contains(orsak), "{prov}");
        let fel = self.angra(handelse).await.unwrap_err();
        assert!(fel.contains(orsak), "{fel}");
        assert_eq!(self.tal("SELECT COUNT(*) FROM handelse WHERE status = 'ok'").await, handelser);
        prov
    }

    async fn tal(&self, sql: &str) -> i64 {
        let (n,): (i64,) = sqlx::query_as(sql).fetch_one(self.db.pool()).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
        n
    }

    async fn kund(&self) -> (i64, i64) {
        let (k, h) = self.kor("skapa_kund", json!({ "namn": "Kund AB", "adress": "", "ort": "Orten" })).await;
        (k["id"].as_i64().unwrap(), h)
    }

    async fn ort(&self, kund: i64) -> String {
        let (ort,): (String,) =
            sqlx::query_as("SELECT ort FROM kund WHERE id = ?").bind(kund).fetch_one(self.db.pool()).await.unwrap();
        ort
    }
}

fn rader() -> Value {
    json!([{ "beskrivning": "Arbete", "antal_tusendelar": 1000, "enhet": "st", "apris_ore": 100_000, "momssats": 25 }])
}

#[tokio::test]
async fn bara_kommandots_falt_aterstalls_och_senare_andringar_skyddas() {
    let m = Miljo::ny().await;
    let (kund, skapad) = m.kund().await;
    let (_, ett) = m.kor("uppdatera_kund", json!({ "kund_id": kund, "ort": "Ett" })).await;
    let (_, tva) = m.kor("uppdatera_kund", json!({ "kund_id": kund, "ort": "Två" })).await;
    let (_, tre) = m.kor("uppdatera_kund", json!({ "kund_id": kund, "namn": "Nytt namn" })).await;

    m.nekas(ett, &format!("ändrats senare, av händelse {tre}")).await;
    m.nekas(skapad, "ändrats senare").await;
    // Namnet ändrades också senare, men det rör inte orten
    let angrat = m.angra(tva).await.unwrap();
    assert_eq!(m.ort(kund).await, "Ett");
    assert_eq!(m.tal("SELECT COUNT(*) FROM kund WHERE namn = 'Nytt namn'").await, 1);
    m.nekas(tva, &format!("redan ångrad, av händelse {angrat}")).await;
    // Den senare ändringen är borta, så nu går den första
    m.angra(ett).await.unwrap();
    assert_eq!(m.ort(kund).await, "Orten");
}

#[tokio::test]
async fn gor_om_flera_ganger() {
    let m = Miljo::ny().await;
    let (kund, _) = m.kund().await;
    let (_, h) = m.kor("uppdatera_kund", json!({ "kund_id": kund, "ort": "Ny" })).await;
    let angrat = m.angra(h).await.unwrap();
    let gjort_om = m.angra(angrat).await.unwrap();
    assert_eq!(m.ort(kund).await, "Ny");
    m.nekas(h, &format!("Ångra händelse {gjort_om} i stället")).await;
    m.angra(gjort_om).await.unwrap();
    assert_eq!(m.ort(kund).await, "Orten");
}

#[tokio::test]
async fn post_som_anvands_kan_inte_tas_bort() {
    let m = Miljo::ny().await;
    let (kund, skapad) = m.kund().await;
    let (_, utkast) = m.kor("skapa_faktura_utkast", json!({ "kund_id": kund, "rader": rader() })).await;
    m.nekas(skapad, "hör ihop med något annat").await;
    let borttaget = m.angra(utkast).await.unwrap();
    m.angra(skapad).await.unwrap();
    assert_eq!(m.tal("SELECT COUNT(*) FROM kund").await, 0);
    // Utkastet kan inte komma tillbaka utan sin kund
    m.nekas(borttaget, "hör ihop med något annat").await;
}

#[tokio::test]
async fn bokfort_ger_forslag_som_gar_att_kora() {
    let m = Miljo::ny().await;
    let idag = grundbok_core::types::idag().format("%Y-%m-%d").to_string();
    let ver = json!({ "datum": idag, "text": "Papper", "motpart": "Butik", "rader": [{ "konto": 6110, "ore": 100 }, { "konto": 1930, "ore": -100 }] });
    let (svar, h) = m.kor("bokfor_verifikation", ver).await;
    let prov = m.nekas(h, "Rätta den i stället").await;
    assert_eq!(prov["satt"], "rattelse");
    assert_eq!(prov["forslag"], json!([{ "command": "ratta_verifikation", "payload": { "verifikation_id": svar["verifikation"]["id"] } }]));
    let (_, rattat) = m.kor("ratta_verifikation", prov["forslag"][0]["payload"].clone()).await;
    m.nekas(h, "redan rättad").await;
    m.nekas(rattat, "redan en rättelse").await;

    let (kund, _) = m.kund().await;
    let (f, skapat) = m.kor("skapa_faktura_utkast", json!({ "kund_id": kund, "rader": rader() })).await;
    let (_, utfardad) = m.kor("utfarda_faktura", json!({ "faktura_id": f["id"], "datum": idag })).await;
    let prov = m.nekas(utfardad, "bokförd").await;
    assert_eq!(prov["forslag"][0]["command"], "kreditera_faktura");
    // Utkastet blev en faktura och får inte försvinna den vägen. Här är det databasen som nekar.
    m.nekas(skapat, "En utfärdad faktura kan inte ändras").await;
    m.kor("kreditera_faktura", prov["forslag"][0]["payload"].clone()).await;
}

#[tokio::test]
async fn foretagets_regler_provas_pa_nytt() {
    let m = Miljo::ny().await;
    let (_, h) = m.kor("byt_bokforingsmetod", json!({ "metod": "kontant" })).await;
    let ver = json!({ "datum": "2025-03-01", "text": "Papper", "motpart": "Butik", "rader": [{ "konto": 6110, "ore": 100 }, { "konto": 1930, "ore": -100 }] });
    m.kor("bokfor_verifikation", ver).await;
    // Metoden kan inte bytas när året har verifikationer, och då inte heller ångras
    let fel = m.angra(h).await.unwrap_err();
    assert!(fel.contains("verifikationer"), "{fel}");
    assert_eq!(m.tal("SELECT COUNT(*) FROM foretag WHERE metod = 'kontant'").await, 1);
}

#[tokio::test]
async fn ingaende_balans_angras_i_ordning() {
    let m = Miljo::ny().await;
    // Räkenskapsåret skapas när något bokförs i det
    let ver = json!({ "datum": "2025-03-01", "text": "Papper", "motpart": "Butik", "rader": [{ "konto": 6110, "ore": 100 }, { "konto": 1930, "ore": -100 }] });
    m.kor("bokfor_verifikation", ver).await;
    let ar = m.tal("SELECT MIN(id) FROM rakenskapsar").await;
    let ib = |ore: i64| json!({ "ar_id": ar, "rader": [{ "konto": 1930, "ore": ore }, { "konto": 2010, "ore": -ore }] });
    let (_, ett) = m.kor("satt_ingaende_balans", ib(100)).await;
    let (_, tva) = m.kor("satt_ingaende_balans", ib(200)).await;
    m.nekas(ett, &format!("ändrats senare, av händelse {tva}")).await;
    m.angra(tva).await.unwrap();
    assert_eq!(m.tal("SELECT ore FROM ingaendebalans WHERE konto_id = 1930").await, 100);
    m.angra(ett).await.unwrap();
    assert_eq!(m.tal("SELECT COUNT(*) FROM ingaendebalans").await, 0);
}

#[tokio::test]
async fn konto_som_anvants_och_andra_foretag_skyddas() {
    let m = Miljo::ny().await;
    let (_, konto) = m.kor("spara_kontoval", json!({ "konto": 6119, "namn": "Eget konto" })).await;
    let ver = json!({ "datum": "2025-03-01", "text": "Papper", "motpart": "Butik", "rader": [{ "konto": 6119, "ore": 100 }, { "konto": 1930, "ore": -100 }] });
    m.kor("bokfor_verifikation", ver).await;
    m.nekas(konto, "har använts i bokföringen").await;

    let (_, h) = m.kund().await;
    let annat = Miljo { db: m.db.clone(), ctx: Miljo::foretag(&m.db, 1).await };
    assert!(annat.angra(h).await.unwrap_err().contains("finns inte"));
}

#[tokio::test]
async fn bankimport_kan_angras_och_goras_om() {
    let m = Miljo::ny().await;
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::new(dir.path()).unwrap();
    let rad = |dag, text: &str, ore| ImporteradRad {
        datum: NaiveDate::from_ymd_opt(2025, 3, dag).unwrap(),
        transaktionsdatum: None,
        text: text.into(),
        ore: Ore::new(ore),
        saldo_ore: None,
    };
    let rader = [rad(1, "Kaffe", -5_000), rad(2, "Kund", 50_000)];
    bank::spara_bankimport(&m.db, &store, &m.ctx, "prov.csv", 1930, b"prov", &rader, false).await.unwrap();
    let h = m.tal("SELECT MAX(id) FROM handelse WHERE status = 'ok'").await;
    let summa = "SELECT COALESCE(SUM(id * ore), 0) FROM banktransaktion";
    let fore = m.tal(summa).await;
    assert_ne!(fore, 0);
    let angrat = m.angra(h).await.unwrap();
    assert_eq!(m.tal("SELECT COUNT(*) FROM banktransaktion").await + m.tal("SELECT COUNT(*) FROM bankimport").await, 0);
    m.angra(angrat).await.unwrap();
    assert_eq!(m.tal(summa).await, fore);
}

#[tokio::test]
async fn angra_kraver_kommandots_behorighet() {
    let m = Miljo::ny().await;
    let (_, kund) = m.kund().await;
    let (_, telefon) = m.kor("uppdatera_foretag", json!({ "telefon": "000" })).await;
    let angrat = m.angra(telefon).await.unwrap();
    let ratt = async |h| angra::kravd_ratt(&m.db, m.ctx.id(), h).await.unwrap();
    assert_eq!(ratt(kund).await, "skriv");
    assert_eq!(ratt(telefon).await, "admin");
    assert_eq!(ratt(angrat).await, "admin", "även för att göra om");
}
