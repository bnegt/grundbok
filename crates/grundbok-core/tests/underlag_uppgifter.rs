//! Spara kvittouppgifter, bilagor och kvitton som kommer efter att köpet bokförts från banken.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use grundbok_core::betalning::betala_leverantorsfaktura;
use grundbok_core::foretag::{self, NyttForetag};
use grundbok_core::tjanst::{self, NyRad, NyVerifikation, VerifikationMedRader};
use grundbok_core::underlag::{self, Underlag, UnderlagUppgifter};
use grundbok_core::{bokslut, moms, types};
use grundbok_core::{Actor, Bolagsform, Db, FileStore, ForetagCtx, Metod, Ore};

struct Miljo {
    db: Db,
    store: FileStore,
    ctx: ForetagCtx,
    _dir: tempfile::TempDir,
}

fn d(m: u32, dag: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2025, m, dag).unwrap()
}

async fn miljo(metod: Metod, momsregistrerad: bool) -> Miljo {
    let db = Db::connect_memory().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::new(dir.path()).unwrap();
    let uid = foretag::skapa_anvandare(&db, "karin", "Karin", "k@example.se", "hemligt123").await.unwrap();
    let f = foretag::skapa_foretag(
        &db,
        uid,
        NyttForetag {
            namn: "Snickeri Test".into(),
            orgnr: "559000-0001".into(),
            form: Bolagsform::Enskild,
            metod,
            momsregistrerad,
            momsperiod: momsregistrerad.then(|| "kvartal".into()),
            ar_borjar: Some(1),
        },
    )
    .await
    .unwrap();
    let ctx = ForetagCtx::new(f.id, Actor::new(uid, "karin", "test"));
    Miljo { db, store, ctx, _dir: dir }
}

impl Miljo {
    async fn ladda_upp(&self, data: &[u8]) -> i64 {
        underlag::spara(&self.db, &self.store, &self.ctx, "kvitto.pdf", "application/pdf", data).await.unwrap().id
    }
    async fn spara(&self, id: i64, u: UnderlagUppgifter) -> grundbok_core::Result<Underlag> {
        underlag::spara_uppgifter(&self.db, &self.ctx, id, &u).await
    }
    async fn status(&self, id: i64) -> String {
        let (s,): (String,) = sqlx::query_as("SELECT status FROM underlag WHERE id = ?")
            .bind(id)
            .fetch_one(self.db.pool())
            .await
            .unwrap();
        s
    }
    async fn boka(&self, datum: NaiveDate, rader: &[(u16, i64)]) -> VerifikationMedRader {
        tjanst::bokfor(
            &self.db,
            &self.ctx,
            &NyVerifikation {
                datum,
                text: "Kortköp".into(),
                motpart: "Järnia".into(),
                hanvisning: String::new(),
                kalla: "bank".into(),
                rader: rader.iter().map(|&(konto, ore)| NyRad { konto, ore: Ore(ore) }).collect(),
                rattar_id: None,
                i_last_period: false,
            },
        )
        .await
        .unwrap()
    }
    async fn saldo(&self, konto: i64) -> i64 {
        let (s,): (i64,) = sqlx::query_as("SELECT COALESCE(SUM(ore), 0) FROM verifikationrad WHERE konto_id = ?")
            .bind(konto)
            .fetch_one(self.db.pool())
            .await
            .unwrap();
        s
    }
    async fn antal_ver(&self) -> i64 {
        let (n,): (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM verifikation").fetch_one(self.db.pool()).await.unwrap();
        n
    }
}

fn kop() -> UnderlagUppgifter {
    UnderlagUppgifter {
        leverantor: Some(" Järnia ".into()),
        datum: Some(d(2, 3)),
        total_ore: Some(Ore(125_000)),
        moms_ore: Some(Ore(25_000)),
        ..Default::default()
    }
}

#[tokio::test]
async fn uppgifter_sparas_utan_att_bokforas_och_loggas() {
    let m = miljo(Metod::Kontant, true).await;
    let id = m.ladda_upp(b"%PDF-1.4 a").await;
    let u = m.spara(id, kop()).await.unwrap();
    assert_eq!((u.status.as_str(), u.leverantor.as_str(), u.total_ore), ("klar", "Järnia", Some(125_000)));
    // Bara det som anges ändras
    let u = m.spara(id, UnderlagUppgifter { konto: Some(5460), ..Default::default() }).await.unwrap();
    assert_eq!((u.konto_id, u.moms_ore, u.datum.as_deref()), (Some(5460), 25_000, Some("2025-02-03")));
    assert_eq!(m.antal_ver().await, 0);
    let (logg,): (String,) =
        sqlx::query_as("SELECT falt FROM andring WHERE slag = 'Underlag' AND handling = 'andrad' ORDER BY id DESC LIMIT 1")
            .fetch_one(m.db.pool())
            .await
            .unwrap();
    assert_eq!(logg, r#"{"konto_id":[null,5460]}"#);

    let fel = [
        UnderlagUppgifter { total_ore: Some(Ore(0)), ..Default::default() },
        UnderlagUppgifter { moms_ore: Some(Ore(125_000)), ..Default::default() },
        UnderlagUppgifter { konto: Some(9999), ..Default::default() },
    ];
    for f in fel {
        assert!(m.spara(id, f.clone()).await.is_err(), "{f:?}");
    }

    let utan_moms = miljo(Metod::Kontant, false).await;
    let id = utan_moms.ladda_upp(b"%PDF-1.4 a").await;
    assert!(utan_moms.spara(id, kop()).await.is_err(), "ej momsregistrerad får inte dra av moms");
}

#[tokio::test]
async fn obetald_faktura_godkanns_och_kan_betalas() {
    let m = miljo(Metod::Kontant, true).await;
    let id = m.ladda_upp(b"%PDF-1.4 a").await;
    let obetald = UnderlagUppgifter { obetald: Some(true), ..kop() };
    assert!(m.spara(id, obetald.clone()).await.is_err(), "kontot saknas");
    m.spara(id, UnderlagUppgifter { konto: Some(5460), ..obetald.clone() }).await.unwrap();
    assert_eq!(m.status(id).await, "obetald");
    // Godkännandet ligger kvar tills någon tar tillbaka det
    let u = m.spara(id, UnderlagUppgifter { forfallodatum: Some(d(3, 5)), ..Default::default() }).await.unwrap();
    assert_eq!(u.status, "obetald");
    betala_leverantorsfaktura(&m.db, &m.ctx, id, d(3, 5), Ore(125_000), None, None, false, None).await.unwrap();
    assert_eq!((m.status(id).await.as_str(), m.saldo(2641).await), ("bokford", 25_000));
    assert!(m.spara(id, kop()).await.is_err(), "ett bokfört underlag är låst");

    let f = miljo(Metod::Faktura, true).await;
    let id = f.ladda_upp(b"%PDF-1.4 a").await;
    let fel = f.spara(id, UnderlagUppgifter { konto: Some(5460), ..obetald }).await.unwrap_err();
    assert!(fel.to_string().contains("2440"), "{fel}");
}

#[tokio::test]
async fn bilaga_hindrar_inte_arsavslut_och_forblir_bilaga() {
    let m = miljo(Metod::Kontant, true).await;
    let v = m.boka(d(2, 3), &[(5460, 10_000), (1930, -10_000)]).await;
    let id = m.ladda_upp(b"%PDF-1.4 avtal").await;
    let hindrar = || async {
        let h = bokslut::arsavslut_hinder(&m.db, m.ctx.id(), v.verifikation.ar_id).await.unwrap();
        h.iter().any(|h| h.contains("underlag"))
    };
    assert!(hindrar().await);
    let u = underlag::markera_bilaga(&m.db, &m.ctx, id, Some("Hyresavtal")).await.unwrap();
    assert_eq!((u.status.as_str(), u.beskrivning.as_str()), ("bilaga", "Hyresavtal"));
    assert!(!hindrar().await);
    assert!(betala_leverantorsfaktura(&m.db, &m.ctx, id, d(3, 1), Ore(100), None, None, false, Some(5460)).await.is_err());

    // En bilaga till en verifikation är fortfarande en bilaga när verifikationen rättas
    underlag::koppla_till_verifikation(&m.db, &m.ctx, v.verifikation.id, id).await.unwrap();
    let rader = vec![NyRad { konto: 5410, ore: Ore(10_000) }, NyRad { konto: 1930, ore: Ore(-10_000) }];
    let (_, ny) = tjanst::ratta(&m.db, &m.ctx, v.verifikation.id, Some(d(2, 3)), Some(rader), None).await.unwrap();
    assert_eq!(m.status(id).await, "bilaga");
    tjanst::ratta(&m.db, &m.ctx, ny.unwrap().verifikation.id, Some(d(2, 3)), None, None).await.unwrap();
    assert_eq!(m.status(id).await, "bilaga");
}

#[tokio::test]
async fn kvitto_efter_bankkopet_ger_moms() {
    let m = miljo(Metod::Kontant, true).await;
    let v = m.boka(d(2, 3), &[(5410, 125_000), (1930, -125_000)]).await;
    let id = m.ladda_upp(b"%PDF-1.4 a").await;
    let kor = |ver: i64, datum| underlag::komplettera(&m.db, &m.ctx, id, ver, datum);
    assert!(kor(v.verifikation.id, None).await.is_err(), "beloppet saknas");
    m.spara(id, UnderlagUppgifter { total_ore: Some(Ore(120_000)), ..kop() }).await.unwrap();
    assert!(kor(v.verifikation.id, None).await.is_err(), "fel belopp");
    m.spara(id, kop()).await.unwrap();

    let prov = underlag::provkor_komplettera(&m.db, &m.ctx, id, v.verifikation.id, None).await.unwrap().unwrap();
    assert_eq!((prov.datum, prov.rader.len()), (d(2, 3), 2));
    assert_eq!((m.antal_ver().await, m.status(id).await.as_str()), (1, "klar"));

    let k = kor(v.verifikation.id, None).await.unwrap();
    assert_eq!(k.ny.unwrap().verifikation.datum, "2025-02-03");
    assert_eq!((m.saldo(5410).await, m.saldo(2641).await, m.saldo(1930).await), (100_000, 25_000, -125_000));
    assert_eq!(m.status(id).await, "bokford");
    assert!(kor(v.verifikation.id, None).await.is_err(), "momsen får inte dras två gånger");

    // Ett annat kvitto kan inte ta samma köp
    let annat = m.ladda_upp(b"%PDF-1.4 b").await;
    m.spara(annat, kop()).await.unwrap();
    assert!(underlag::komplettera(&m.db, &m.ctx, annat, v.verifikation.id, None).await.is_err());
}

#[tokio::test]
async fn kvitto_byter_konto_och_last_period_bokfors_i_dag() {
    let m = miljo(Metod::Kontant, true).await;
    let v = m.boka(d(2, 3), &[(6990, 125_000), (1930, -125_000)]).await;
    let id = m.ladda_upp(b"%PDF-1.4 a").await;
    m.spara(id, UnderlagUppgifter { konto: Some(5460), ..kop() }).await.unwrap();
    // Redan kopplat för hand, men momsen saknas
    underlag::koppla_till_verifikation(&m.db, &m.ctx, v.verifikation.id, id).await.unwrap();
    moms::bokfor_period(&m.db, &m.ctx, d(1, 1), d(3, 31)).await.unwrap();

    let ny = underlag::komplettera(&m.db, &m.ctx, id, v.verifikation.id, None).await.unwrap().ny.unwrap();
    assert_eq!(ny.verifikation.datum, types::idag().format("%Y-%m-%d").to_string());
    assert_eq!((m.saldo(6990).await, m.saldo(5460).await, m.saldo(2641).await), (0, 100_000, 25_000));
}

#[tokio::test]
async fn bara_kop_kan_kompletteras() {
    let m = miljo(Metod::Faktura, true).await;
    let id = m.ladda_upp(b"%PDF-1.4 a").await;
    m.spara(id, kop()).await.unwrap();
    let skuld = m.boka(d(2, 3), &[(2440, 125_000), (1930, -125_000)]).await;
    let delat = m.boka(d(2, 3), &[(5410, 100_000), (6110, 25_000), (1930, -125_000)]).await;
    let rattad = m.boka(d(2, 3), &[(5410, 125_000), (1930, -125_000)]).await;
    tjanst::ratta(&m.db, &m.ctx, rattad.verifikation.id, Some(d(2, 3)), None, None).await.unwrap();
    for v in [&skuld, &delat, &rattad] {
        assert!(underlag::komplettera(&m.db, &m.ctx, id, v.verifikation.id, None).await.is_err(), "{}", v.nr);
    }
    // Momsen fanns redan: bara kopplingen läggs till
    let klart = m.boka(d(2, 4), &[(5410, 100_000), (2641, 25_000), (1930, -125_000)]).await;
    let k = underlag::komplettera(&m.db, &m.ctx, id, klart.verifikation.id, None).await.unwrap();
    assert!(k.ny.is_none());
    assert_eq!(m.status(id).await, "bokford");
}

/// Saldot på alla konton som inte är noll.
async fn saldon(m: &Miljo) -> BTreeMap<i64, i64> {
    let rader: Vec<(i64, i64)> =
        sqlx::query_as("SELECT konto_id, SUM(ore) FROM verifikationrad GROUP BY konto_id HAVING SUM(ore) <> 0")
            .fetch_all(m.db.pool())
            .await
            .unwrap();
    rader.into_iter().collect()
}

async fn ruta(m: &Miljo, nr: &str) -> i64 {
    *tjanst::momsrutor(&m.db, m.ctx.id(), d(1, 1), d(12, 31)).await.unwrap().get(nr).unwrap_or(&0)
}

async fn boka_omvand(m: &Miljo, slag: &str, konto: u16, total: i64, mot: Option<u16>) -> grundbok_core::Result<i64> {
    let id = m.ladda_upp(format!("%PDF-1.4 {slag} {konto} {total}").as_bytes()).await;
    m.spara(id, UnderlagUppgifter { omvand: Some(slag.into()), ..Default::default() }).await?;
    underlag::provkor_bokfor_underlag(&m.db, &m.ctx, id, d(2, 3), "Example", "Köp", konto, Ore(total), Ore(0), mot).await?;
    assert!(saldon(m).await.is_empty(), "provkörningen får inte spara något");
    underlag::bokfor_underlag(&m.db, &m.ctx, id, d(2, 3), "Example", "Köp", konto, Ore(total), Ore(0), mot).await?;
    Ok(id)
}

#[tokio::test]
async fn omvand_moms_ger_ratt_konton_och_rutor() {
    for (slag, inkop, ingaende, nr) in
        [("eu_tjanst", 4535, 2645, "21"), ("utanfor_eu_tjanst", 4531, 2645, "22"), ("eu_vara", 4515, 2645, "20"), ("bygg", 4425, 2647, "24")]
    {
        let m = miljo(Metod::Kontant, true).await;
        boka_omvand(&m, slag, 5420, 10_000, None).await.unwrap();
        let vantat = BTreeMap::from([(5420, 10_000), (inkop, 10_000), (4598, -10_000), (2614, -2_500), (ingaende, 2_500), (1930, -10_000)]);
        assert_eq!(saldon(&m).await, vantat, "{slag}");
        for (r, kr) in [(nr, 100), ("30", 25), ("48", 25), ("49", 0)] {
            assert_eq!(ruta(&m, r).await, kr, "{slag} ruta {r}");
        }
    }
}

#[tokio::test]
async fn omvand_moms_direkt_pa_inkopskontot_raknas_en_gang_i_rutan() {
    let m = miljo(Metod::Kontant, true).await;
    boka_omvand(&m, "eu_tjanst", 4535, 10_000, None).await.unwrap();
    assert_eq!(saldon(&m).await, BTreeMap::from([(4535, 10_000), (2614, -2_500), (2645, 2_500), (1930, -10_000)]));
    assert_eq!(ruta(&m, "21").await, 100);
}

#[tokio::test]
async fn omvand_moms_mot_leverantorsskuld_bokfors_bara_en_gang() {
    let m = miljo(Metod::Faktura, true).await;
    let id = boka_omvand(&m, "eu_tjanst", 5420, 10_000, Some(2440)).await.unwrap();
    betala_leverantorsfaktura(&m.db, &m.ctx, id, d(3, 1), Ore(10_000), None, None, false, None).await.unwrap();
    assert_eq!((m.saldo(2440).await, m.saldo(1930).await), (0, -10_000));
    assert_eq!((m.saldo(2614).await, m.saldo(2645).await, ruta(&m, "21").await), (-2_500, 2_500, 100));
}

async fn obetald_omvand(m: &Miljo) -> i64 {
    let id = m.ladda_upp(b"%PDF-1.4 obetald").await;
    let nya = UnderlagUppgifter {
        total_ore: Some(Ore(10_001)),
        moms_ore: Some(Ore(0)),
        konto: Some(5420),
        omvand: Some("eu_tjanst".into()),
        obetald: Some(true),
        ..kop()
    };
    m.spara(id, nya).await.unwrap();
    id
}

#[tokio::test]
async fn omvand_moms_vid_delbetalning_blir_ratt_pa_oret() {
    let m = miljo(Metod::Kontant, true).await;
    let id = obetald_omvand(&m).await;
    for (dag, ore) in [(1, 3_333), (2, 3_333), (3, 3_335)] {
        betala_leverantorsfaktura(&m.db, &m.ctx, id, d(3, dag), Ore(ore), None, None, false, None).await.unwrap();
    }
    let vantat = BTreeMap::from([(5420, 10_001), (4535, 10_001), (4598, -10_001), (2614, -2_500), (2645, 2_500), (1930, -10_001)]);
    assert_eq!(saldon(&m).await, vantat);
    assert_eq!(m.status(id).await, "bokford");
}

#[tokio::test]
async fn omvand_moms_i_bokslutsposterna() {
    let m = miljo(Metod::Kontant, true).await;
    let id = obetald_omvand(&m).await;
    betala_leverantorsfaktura(&m.db, &m.ctx, id, d(3, 1), Ore(3_333), None, None, false, None).await.unwrap();
    let (ar_id,): (i64,) = sqlx::query_as("SELECT id FROM rakenskapsar").fetch_one(m.db.pool()).await.unwrap();
    bokslut::bokfor_bokslutsfordringar(&m.db, &m.ctx, ar_id).await.unwrap();
    let vantat =
        BTreeMap::from([(5420, 10_001), (4535, 10_001), (4598, -10_001), (2614, -2_500), (2645, 2_500), (1930, -3_333), (2440, -6_668)]);
    assert_eq!(saldon(&m).await, vantat);
}

#[tokio::test]
async fn omvand_moms_nekar_fel_uppgifter() {
    let m = miljo(Metod::Kontant, true).await;
    let id = m.ladda_upp(b"%PDF-1.4 fel").await;
    m.spara(id, kop()).await.unwrap();
    let omvand = |s: &str| UnderlagUppgifter { omvand: Some(s.into()), ..Default::default() };
    assert!(m.spara(id, omvand("eu_tjanst")).await.is_err(), "avläst moms och omvänd moms samtidigt");
    assert!(m.spara(id, omvand("hittepa")).await.is_err());
    m.spara(id, UnderlagUppgifter { moms_ore: Some(Ore(0)), ..omvand("eu_tjanst") }).await.unwrap();
    let boka = |konto, moms| underlag::bokfor_underlag(&m.db, &m.ctx, id, d(2, 3), "Example", "Köp", konto, Ore(10_000), Ore(moms), None);
    assert!(boka(5420, 2_000).await.is_err(), "moms på fakturan");
    assert!(boka(4531, 0).await.is_err(), "kontot hör till en annan ruta");
    assert_eq!(m.antal_ver().await, 0);
    assert_eq!(m.spara(id, omvand("")).await.unwrap().omvand, "");
}

#[tokio::test]
async fn utan_momsregistrering_bokfors_bara_kostnaden() {
    let m = miljo(Metod::Kontant, false).await;
    boka_omvand(&m, "eu_tjanst", 5420, 10_000, None).await.unwrap();
    assert_eq!(saldon(&m).await, BTreeMap::from([(5420, 10_000), (1930, -10_000)]));
}
