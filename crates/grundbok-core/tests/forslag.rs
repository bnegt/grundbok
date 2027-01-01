//! Förslag för kvitton, bankrader och rättelser: provkörs, jämförs vid godkännandet och kan tas tillbaka.

mod common;

use chrono::NaiveDate;
use common::andra;
use grundbok_core::command::{execute, Command};
use grundbok_core::ctx::{Actor, ForetagCtx};
use grundbok_core::filstore::FileStore;
use grundbok_core::foretag::{self, NyttForetag};
use grundbok_core::forslag::{self, Forslag, Utfall};
use grundbok_core::modul::ModulRegistry;
use grundbok_core::types::{Bolagsform, Metod};
use grundbok_core::{bank, underlag, Db, Fel, Result};
use serde_json::{json, Value};

struct Miljo {
    db: Db,
    store: FileStore,
    ctx: ForetagCtx,
    _dir: tempfile::TempDir,
}

async fn miljo() -> Miljo {
    let db = Db::connect_memory().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::new(dir.path()).unwrap();
    let uid = foretag::skapa_anvandare(&db, "karin", "Karin", "k@example.se", "hemligt123").await.unwrap();
    let nytt = NyttForetag {
        namn: "Snickeri Test".into(),
        orgnr: "559000-0001".into(),
        form: Bolagsform::Enskild,
        metod: Metod::Kontant,
        momsregistrerad: true,
        momsperiod: Some("kvartal".into()),
        ar_borjar: Some(1),
    };
    let f = foretag::skapa_foretag(&db, uid, nytt).await.unwrap();
    let ctx = ForetagCtx::new(f.id, Actor::new(uid, "karin", "api"));
    Miljo { db, store, ctx, _dir: dir }
}

fn kommando(namn: &str, uppgifter: Value) -> Command {
    serde_json::from_value(json!({ "command": namn, "payload": uppgifter })).unwrap()
}

impl Miljo {
    async fn foresla(&self, namn: &str, uppgifter: Value) -> Result<Forslag> {
        forslag::foresla(&self.db, &self.ctx, kommando(namn, uppgifter), "Prov").await
    }

    async fn kor(&self, namn: &str, uppgifter: Value) -> Value {
        execute(&self.db, &ModulRegistry::new(), &self.ctx, kommando(namn, uppgifter), false).await.unwrap().result
    }

    async fn tal(&self, sql: &str) -> i64 {
        let (n,): (i64,) = sqlx::query_as(sql).fetch_one(self.db.pool()).await.unwrap();
        n
    }

    async fn vers(&self) -> i64 {
        self.tal("SELECT COUNT(*) FROM verifikation").await
    }

    async fn kvitto(&self, namn: &str) -> i64 {
        let data = format!("%PDF-1.4 {namn}");
        underlag::spara(&self.db, &self.store, &self.ctx, namn, "application/pdf", data.as_bytes()).await.unwrap().id
    }

    async fn bankrad(&self, text: &str, belopp: &str) -> i64 {
        let rad = format!("2025-03-10\t{text}\t{belopp}");
        let rader = bank::tolka_klistrad(&rad).unwrap();
        bank::spara_bankimport(&self.db, &self.store, &self.ctx, "b.txt", 1930, rad.as_bytes(), &rader, true).await.unwrap();
        self.tal("SELECT MAX(id) FROM banktransaktion").await
    }
}

fn kop(underlag_id: i64) -> Value {
    json!({ "underlag_id": underlag_id, "datum": "2025-03-10", "leverantor": "Järnia", "text": "Skruv",
            "kostnadskonto": 5410, "total_ore": 12_500, "moms_ore": 2_500 })
}

fn utfall(f: &Forslag) -> Utfall {
    serde_json::from_str(&f.resultat).unwrap()
}

#[tokio::test]
async fn kvitto_visas_och_bokfors_forst_vid_godkannandet() {
    let m = miljo().await;
    let id = m.kvitto("a.pdf").await;
    let f = m.foresla("bokfor_underlag", kop(id)).await.unwrap();
    assert_eq!((f.slag.as_str(), f.objekt, f.status.as_str()), ("kvitto", Some(id), "vantar"));
    let u = utfall(&f);
    let rader: Vec<_> = u.verifikationer[0].rader.iter().map(|r| (r.konto, r.ore.raw())).collect();
    assert_eq!(rader, [(5410, 10_000), (2641, 2_500), (1930, -12_500)]);
    let andrat = u.underlag.unwrap();
    assert_eq!((&andrat.fore["status"], &andrat.efter["status"]), (&json!("ny"), &json!("bokford")));
    assert_eq!((m.vers().await, m.tal("SELECT COUNT(*) FROM koppling").await), (0, 0));
    assert!(matches!(m.foresla("bokfor_underlag", kop(id)).await, Err(Fel::Konflikt(_))), "ett förslag per kvitto");

    let g = forslag::godkann(&m.db, &m.ctx, f.id, "Bra").await.unwrap();
    assert_eq!((g.verifikationer.len(), g.forslag.status.as_str(), g.forslag.svar.as_str()), (1, "godkant", "Bra"));
    assert_eq!(g.forslag.verifikation_id, g.ver.map(|v| v.verifikation.id));
    assert!(forslag::godkann(&m.db, &m.ctx, f.id, "").await.is_err());
    assert_eq!(m.vers().await, 1);
}

#[tokio::test]
async fn andrat_kvitto_eller_annat_utfall_bokfors_inte() {
    let m = miljo().await;
    // Kvittot ändras efter förslaget
    let id = m.kvitto("a.pdf").await;
    let f = m.foresla("bokfor_underlag", kop(id)).await.unwrap();
    m.kor("spara_underlag_uppgifter", json!({ "underlag_id": id, "beskrivning": "Till verkstaden" })).await;
    assert!(matches!(forslag::godkann(&m.db, &m.ctx, f.id, "").await, Err(Fel::Konflikt(_))));

    // Företaget slutar vara momsregistrerat, så att omvänd moms bokförs på ett annat sätt
    let id = m.kvitto("b.pdf").await;
    let uppgifter = json!({ "underlag_id": id, "leverantor": "Moln", "datum": "2025-03-10", "total_ore": 10_000,
                            "moms_ore": 0, "konto": 5420, "omvand": "eu_tjanst" });
    m.kor("spara_underlag_uppgifter", uppgifter).await;
    let mut k = kop(id);
    (k["total_ore"], k["moms_ore"], k["kostnadskonto"]) = (json!(10_000), json!(0), json!(5420));
    let f2 = m.foresla("bokfor_underlag", k).await.unwrap();
    andra(&m.db, sqlx::query("UPDATE foretag SET momsregistrerad = 0")).await.unwrap();
    assert!(forslag::godkann(&m.db, &m.ctx, f2.id, "").await.is_err());

    assert_eq!((m.vers().await, m.tal("SELECT COUNT(*) FROM forslag WHERE status = 'vantar'").await), (0, 2));
    forslag::avsla(&m.db, &m.ctx, f.id, "Fel").await.unwrap();
    m.foresla("bokfor_underlag", kop(f.objekt.unwrap())).await.unwrap();
}

#[tokio::test]
async fn namnbyte_pa_ett_konto_hindrar_inte_godkannandet() {
    let m = miljo().await;
    let f = m.foresla("bokfor_underlag", kop(m.kvitto("a.pdf").await)).await.unwrap();
    m.kor("spara_kontoval", json!({ "konto": 5410, "namn": "Skruv och spik" })).await;
    forslag::godkann(&m.db, &m.ctx, f.id, "").await.unwrap();
}

#[tokio::test]
async fn bankrad_betalning_och_koppling() {
    let m = miljo().await;
    let avgift = m.bankrad("Bankavgift", "-50,00").await;
    let f = m.foresla("bokfor_bankrad", json!({ "bankrad_id": avgift, "motkonto": 6570, "motpart": "Banken" })).await.unwrap();
    assert_eq!((f.slag.as_str(), f.objekt), ("bank", Some(avgift)));
    // Någon hinner bokföra raden på vanligt sätt
    let ver = m.kor("bokfor_bankrad", json!({ "bankrad_id": avgift, "motkonto": 6570, "motpart": "Banken" })).await;
    assert!(forslag::godkann(&m.db, &m.ctx, f.id, "").await.is_err());
    assert_eq!(m.vers().await, 1);

    // En bankrad med samma belopp hör inte till verifikationen, som redan har en rad
    let annan = m.bankrad("Avgift igen", "-50,00").await;
    let koppla = json!({ "bankrad_id": annan, "verifikation_id": ver["verifikation"]["id"] });
    assert!(m.foresla("koppla_bankrad", koppla).await.is_err());

    // En faktura läggs bland de obetalda, och betalas sedan från banken
    let id = m.kvitto("lev.pdf").await;
    let uppgifter = json!({ "underlag_id": id, "leverantor": "Elbolaget", "datum": "2025-03-01", "total_ore": 12_500,
                            "moms_ore": 2_500, "konto": 5020, "obetald": true });
    let f = m.foresla("spara_underlag_uppgifter", uppgifter).await.unwrap();
    assert!(utfall(&f).verifikationer.is_empty());
    let g = forslag::godkann(&m.db, &m.ctx, f.id, "").await.unwrap();
    assert!(g.ver.is_none() && g.forslag.verifikation_id.is_none());
    let rad = m.bankrad("Bg 123", "-125,00").await;
    let betala = json!({ "underlag_id": id, "datum": "2025-03-10", "belopp": 12_500, "bankrad_id": rad });
    let f = m.foresla("betala_leverantorsfaktura", betala).await.unwrap();
    assert_eq!((f.slag.as_str(), f.objekt), ("bank", Some(rad)));
    forslag::godkann(&m.db, &m.ctx, f.id, "").await.unwrap();
    assert_eq!(m.tal("SELECT COUNT(*) FROM banktransaktion WHERE status = 'bokford'").await, 2);
    assert_eq!(m.tal("SELECT COUNT(*) FROM underlag WHERE status = 'bokford'").await, 1);
}

#[tokio::test]
async fn rattelse_behaller_datumet_fran_forslaget() {
    let m = miljo().await;
    let idag = grundbok_core::types::idag().format("%Y-%m-%d").to_string();
    let ver = json!({ "datum": idag, "text": "Köp", "motpart": "Järnia",
                      "rader": [{ "konto": 5410, "ore": 100 }, { "konto": 1930, "ore": -100 }] });
    let ver = m.kor("bokfor_verifikation", ver).await["verifikation"]["id"].clone();
    let nya = json!([{ "konto": 5460, "ore": 100 }, { "konto": 1930, "ore": -100 }]);
    let f = m.foresla("ratta_verifikation", json!({ "verifikation_id": ver, "nya_rader": nya })).await.unwrap();
    assert_eq!((f.slag.as_str(), utfall(&f).verifikationer.len()), ("rattelse", 2));
    let data: Value = serde_json::from_str(&f.data).unwrap();
    assert_eq!(data["payload"]["datum"], json!(grundbok_core::types::idag()));
    let g = forslag::godkann(&m.db, &m.ctx, f.id, "").await.unwrap();
    assert_eq!((g.verifikationer.len(), m.vers().await), (2, 3));
    assert_eq!(g.verifikationer[0].verifikation.rattar_id, ver.as_i64());
}

#[tokio::test]
async fn bara_den_som_lamnat_kan_ta_tillbaka() {
    let m = miljo().await;
    let id = m.kvitto("a.pdf").await;
    let f = m.foresla("bokfor_underlag", kop(id)).await.unwrap();
    let mut webb = m.ctx.clone();
    webb.actor.via = "webb".into();
    let mut annan = m.ctx.clone();
    annan.actor.user_id += 1;
    for ctx in [&webb, &annan, &ForetagCtx::new(m.ctx.id() + 1, m.ctx.actor.clone())] {
        assert!(forslag::ta_tillbaka(&m.db, ctx, f.id).await.is_err());
    }
    assert_eq!(forslag::ta_tillbaka(&m.db, &m.ctx, f.id).await.unwrap().status, "tillbaka");
    assert!(forslag::ta_tillbaka(&m.db, &m.ctx, f.id).await.is_err());
    assert!(forslag::godkann(&m.db, &m.ctx, f.id, "").await.is_err());
    m.foresla("bokfor_underlag", kop(id)).await.unwrap();
}

#[tokio::test]
async fn bara_vanlig_bokforing_kan_foreslas() {
    let m = miljo().await;
    for (namn, uppgifter) in [
        ("arsavslut", json!({ "ar_id": 1 })),
        ("uppdatera_foretag", json!({ "telefon": "000" })),
        ("godkann_forslag", json!({ "forslag_id": 1 })),
        ("foresla_bokforing", json!({ "motivering": "x", "kommando": { "command": "arsavslut", "payload": { "ar_id": 1 } } })),
    ] {
        assert!(m.foresla(namn, uppgifter).await.is_err(), "{namn}");
    }
    let id = m.kvitto("a.pdf").await;
    assert!(forslag::foresla(&m.db, &m.ctx, kommando("bokfor_underlag", kop(id)), "  ").await.is_err());
    let mut fel = kop(id);
    fel["kostnadskonto"] = json!(9999);
    assert!(m.foresla("bokfor_underlag", fel).await.is_err());
    assert_eq!(m.tal("SELECT COUNT(*) FROM forslag").await, 0);
}

#[tokio::test]
async fn aldre_forslag_gar_att_godkanna() {
    let m = miljo().await;
    let datum = NaiveDate::from_ymd_opt(2025, 3, 10).unwrap();
    let ver = json!({ "datum": datum, "text": "Köp", "motpart": "Järnia", "hanvisning": "", "kalla": "manuell",
                      "rader": [{ "konto": 5410, "ore": 100 }, { "konto": 1930, "ore": -100 }] });
    let f = m.foresla("bokfor_verifikation", ver.clone()).await.unwrap();
    let mut data = ver;
    (data["rattar_id"], data["i_last_period"]) = (Value::Null, json!(false));
    let resultat = serde_json::to_string(&utfall(&f).verifikationer[0]).unwrap();
    let sql = "UPDATE forslag SET data = ?, resultat = ? WHERE id = ?";
    andra(&m.db, sqlx::query(sql).bind(data.to_string()).bind(resultat).bind(f.id)).await.unwrap();
    forslag::godkann(&m.db, &m.ctx, f.id, "").await.unwrap();
    assert_eq!(m.vers().await, 1);
}
