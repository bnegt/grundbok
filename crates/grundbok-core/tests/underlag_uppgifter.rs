//! Spara kvittouppgifter, bilagor och kvitton som kommer efter att köpet bokförts från banken.

use std::collections::BTreeMap;

use chrono::{Datelike, NaiveDate};
use grundbok_core::betalning::{betala_leverantorsfaktura, betala_leverantorsfaktura_fran, Betalkalla};
use grundbok_core::reskontra;
use grundbok_core::foretag::{self, NyttForetag};
use grundbok_core::tjanst::{self, NyRad, NyVerifikation, VerifikationMedRader};
use grundbok_core::underlag::{self, KvittoBokforing, Underlag, UnderlagUppgifter};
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
    miljo_for(Bolagsform::Enskild, metod, momsregistrerad).await
}

async fn miljo_for(form: Bolagsform, metod: Metod, momsregistrerad: bool) -> Miljo {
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
            form,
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
    let forra = types::idag().year() - 1;
    let df = |manad, dag| NaiveDate::from_ymd_opt(forra, manad, dag).unwrap();
    let v = m.boka(df(2, 3), &[(6990, 125_000), (1930, -125_000)]).await;
    let id = m.ladda_upp(b"%PDF-1.4 a").await;
    m.spara(id, UnderlagUppgifter { konto: Some(5460), ..kop() }).await.unwrap();
    // Redan kopplat för hand, men momsen saknas
    underlag::koppla_till_verifikation(&m.db, &m.ctx, v.verifikation.id, id).await.unwrap();
    moms::bokfor_period(&m.db, &m.ctx, df(1, 1), df(3, 31)).await.unwrap();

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

fn rader(r: &[(u16, i64)]) -> Vec<NyRad> {
    r.iter().map(|&(konto, ore)| NyRad { konto, ore: Ore(ore) }).collect()
}

fn kvitto(total: i64, moms: i64) -> KvittoBokforing {
    KvittoBokforing {
        datum: d(2, 3),
        leverantor: "Järnia".into(),
        text: "Köp".into(),
        total_ore: Ore(total),
        moms_ore: Ore(moms),
        ..Default::default()
    }
}

async fn hamta(m: &Miljo, id: i64) -> Underlag {
    sqlx::query_as("SELECT * FROM underlag WHERE id = ?").bind(id).fetch_one(m.db.pool()).await.unwrap()
}

/// Provkör, kontrollerar att inget sparades, och bokför sedan.
async fn boka_kvitto(m: &Miljo, id: i64, k: &KvittoBokforing) -> grundbok_core::Result<VerifikationMedRader> {
    let fore = m.antal_ver().await;
    underlag::provkor_bokfor_kvitto(&m.db, &m.ctx, id, k).await?;
    assert_eq!(m.antal_ver().await, fore);
    underlag::bokfor_kvitto(&m.db, &m.ctx, id, k).await
}

#[tokio::test]
async fn egen_kontering_med_flera_konton_och_momssatser() {
    let m = miljo(Metod::Kontant, true).await;
    let id = m.ladda_upp(b"%PDF-1.4 egen").await;
    let egna = [(5410, 10_000), (6110, 5_000), (2641, 3_100)];
    boka_kvitto(&m, id, &KvittoBokforing { rader: Some(rader(&egna)), ..kvitto(18_100, 3_100) }).await.unwrap();
    assert_eq!(saldon(&m).await, BTreeMap::from([(5410, 10_000), (6110, 5_000), (2641, 3_100), (1930, -18_100)]));
    let u = hamta(&m, id).await;
    assert_eq!((u.status.as_str(), u.egna_rader.as_deref()), ("bokford", Some("[[5410,10000],[6110,5000],[2641,3100]]")));
}

#[tokio::test]
async fn sparad_egen_kontering_anvands_och_ersatts_av_nytt_konto() {
    let m = miljo(Metod::Kontant, true).await;
    let egna = UnderlagUppgifter { rader: Some(rader(&[(5410, 100_000), (2641, 25_000)])), ..kop() };
    let id = m.ladda_upp(b"%PDF-1.4 sparad").await;
    m.spara(id, egna.clone()).await.unwrap();
    boka_kvitto(&m, id, &kvitto(125_000, 25_000)).await.unwrap();
    assert_eq!(saldon(&m).await, BTreeMap::from([(5410, 100_000), (2641, 25_000), (1930, -125_000)]));

    let id = m.ladda_upp(b"%PDF-1.4 bytt").await;
    m.spara(id, egna.clone()).await.unwrap();
    assert!(m.spara(id, UnderlagUppgifter { total_ore: Some(Ore(90_000)), ..Default::default() }).await.is_err());
    let u = m.spara(id, UnderlagUppgifter { konto: Some(5460), ..Default::default() }).await.unwrap();
    assert_eq!((u.konto_id, u.egna_rader), (Some(5460), None));
    m.spara(id, egna).await.unwrap();
    assert!(m.spara(id, UnderlagUppgifter { rader: Some(vec![]), ..Default::default() }).await.unwrap().egna_rader.is_none());
}

#[tokio::test]
async fn felaktig_egen_kontering_nekas() {
    let m = miljo(Metod::Kontant, true).await;
    let id = m.ladda_upp(b"%PDF-1.4 fel").await;
    for (fel, r) in [
        ("fel summa", vec![(5410, 9_000)]),
        ("bankkonto", vec![(5410, 9_000), (1930, 1_000)]),
        ("skuld", vec![(5410, 9_000), (2440, 1_000)]),
        ("privat konto", vec![(5410, 9_000), (2018, 1_000)]),
        ("okänt konto", vec![(9999, 10_000)]),
        ("nollrad", vec![(5410, 10_000), (6110, 0)]),
        ("inga rader", vec![]),
    ] {
        let k = KvittoBokforing { rader: Some(rader(&r)), ..kvitto(10_000, 0) };
        assert!(boka_kvitto(&m, id, &k).await.is_err(), "{fel}");
    }
    let bada = KvittoBokforing { rader: Some(rader(&[(5410, 10_000)])), kostnadskonto: Some(5410), ..kvitto(10_000, 0) };
    assert!(boka_kvitto(&m, id, &bada).await.is_err());
    assert!(boka_kvitto(&m, id, &kvitto(10_000, 0)).await.is_err(), "varken konto eller rader");
    assert_eq!((m.antal_ver().await, m.status(id).await.as_str()), (0, "ny"));
}

#[tokio::test]
async fn egen_kontering_delbetalas_ratt_pa_oret() {
    for bokslut in [false, true] {
        let m = miljo(Metod::Kontant, true).await;
        let id = m.ladda_upp(b"%PDF-1.4 delbetald").await;
        let egna = Some(rader(&[(5410, 3_333), (6110, 3_334), (2641, 3_334)]));
        m.spara(id, UnderlagUppgifter { total_ore: Some(Ore(10_001)), moms_ore: Some(Ore(2_000)), rader: egna, obetald: Some(true), ..kop() })
            .await
            .unwrap();
        let betalningar: &[i64] = if bokslut { &[3_333] } else { &[3_333, 3_333, 3_335] };
        for &ore in betalningar {
            betala_leverantorsfaktura(&m.db, &m.ctx, id, d(3, 1), Ore(ore), None, None, false, None).await.unwrap();
        }
        let mut vantat = BTreeMap::from([(5410, 3_333), (6110, 3_334), (2641, 3_334), (1930, -10_001)]);
        if bokslut {
            let (ar_id,): (i64,) = sqlx::query_as("SELECT id FROM rakenskapsar").fetch_one(m.db.pool()).await.unwrap();
            bokslut::bokfor_bokslutsfordringar(&m.db, &m.ctx, ar_id).await.unwrap();
            vantat.extend([(1930, -3_333), (2440, -6_668)]);
        }
        assert_eq!(saldon(&m).await, vantat);
    }
}

#[tokio::test]
async fn egen_kontering_kompletterar_bankkop() {
    let m = miljo(Metod::Kontant, true).await;
    let ver = m.boka(d(2, 3), &[(5410, 12_500), (1930, -12_500)]).await;
    let id = m.ladda_upp(b"%PDF-1.4 bankkop").await;
    let egna = Some(rader(&[(5410, 6_000), (6110, 4_000), (2641, 2_500)]));
    m.spara(id, UnderlagUppgifter { total_ore: Some(Ore(12_500)), moms_ore: Some(Ore(2_500)), rader: egna, ..kop() }).await.unwrap();
    underlag::komplettera(&m.db, &m.ctx, id, ver.verifikation.id, None).await.unwrap();
    assert_eq!(saldon(&m).await, BTreeMap::from([(5410, 6_000), (6110, 4_000), (2641, 2_500), (1930, -12_500)]));
}

#[tokio::test]
async fn retur_bokfors_med_omvanda_tecken() {
    let m = miljo(Metod::Kontant, true).await;
    let id = m.ladda_upp(b"%PDF-1.4 retur").await;
    let k = KvittoBokforing { kostnadskonto: Some(5410), ..kvitto(-12_500, -2_500) };
    assert!(boka_kvitto(&m, id, &KvittoBokforing { moms_ore: Ore(2_500), ..k.clone() }).await.is_err(), "momsen har fel tecken");
    assert!(boka_kvitto(&m, id, &KvittoBokforing { motkonto: Some(2440), ..k.clone() }).await.is_err());
    boka_kvitto(&m, id, &k).await.unwrap();
    assert_eq!(saldon(&m).await, BTreeMap::from([(5410, -10_000), (2641, -2_500), (1930, 12_500)]));
    assert_eq!((m.status(id).await.as_str(), ruta(&m, "48").await), ("bokford", -25));

    let id = m.ladda_upp(b"%PDF-1.4 retur 2").await;
    let retur = UnderlagUppgifter { total_ore: Some(Ore(-12_500)), moms_ore: Some(Ore(-2_500)), konto: Some(5410), ..kop() };
    m.spara(id, retur).await.unwrap();
    assert!(m.spara(id, UnderlagUppgifter { obetald: Some(true), ..Default::default() }).await.is_err());
}

#[tokio::test]
async fn privat_kop_i_enskild_firma() {
    let m = miljo(Metod::Kontant, true).await;
    let k = KvittoBokforing { kostnadskonto: Some(5410), ..kvitto(12_500, 2_500) };
    // Att bara ange 2018 som motkonto betyder samma sak
    for (i, k) in [KvittoBokforing { betalt_med: Some("privat".into()), ..k.clone() }, KvittoBokforing { motkonto: Some(2018), ..k.clone() }]
        .into_iter()
        .enumerate()
    {
        let id = m.ladda_upp(format!("%PDF-1.4 privat {i}").as_bytes()).await;
        boka_kvitto(&m, id, &k).await.unwrap();
        let u = hamta(&m, id).await;
        assert_eq!((u.status.as_str(), u.betalt_med.as_str()), ("bokford", "privat"));
    }
    assert_eq!(m.saldo(2018).await, -25_000);
    let id = m.ladda_upp(b"%PDF-1.4 privat fel").await;
    for fel in [
        KvittoBokforing { betalt_med: Some("swish".into()), ..k.clone() },
        KvittoBokforing { betalt_med: Some("privat".into()), motkonto: Some(1930), ..k.clone() },
        KvittoBokforing { betalt_med: Some("privat".into()), person_id: Some(m.ctx.actor.user_id), ..k.clone() },
    ] {
        assert!(boka_kvitto(&m, id, &fel).await.is_err());
    }
}

#[tokio::test]
async fn utlagg_i_aktiebolag_foljs_per_person() {
    let m = miljo_for(Bolagsform::Ab, Metod::Faktura, true).await;
    let utomstaende = foretag::skapa_anvandare(&m.db, "olle", "Olle", "o@example.se", "hemligt123").await.unwrap();
    let id = m.ladda_upp(b"%PDF-1.4 utlagg").await;
    let k = KvittoBokforing { kostnadskonto: Some(5410), betalt_med: Some("privat".into()), ..kvitto(12_500, 2_500) };
    assert!(boka_kvitto(&m, id, &k).await.is_err(), "personen saknas");
    assert!(boka_kvitto(&m, id, &KvittoBokforing { person_id: Some(utomstaende), ..k.clone() }).await.is_err(), "inte med i bolaget");
    let karin = m.ctx.actor.user_id;
    let ver = boka_kvitto(&m, id, &KvittoBokforing { person_id: Some(karin), ..k }).await.unwrap();
    assert_eq!(m.saldo(2893).await, -12_500);
    let skuld = grundbok_core::ab::agarskuld_saldon(&m.db, m.ctx.id()).await.unwrap();
    assert_eq!(skuld, vec![("Karin".to_string(), Ore(12_500))]);
    assert_eq!(hamta(&m, id).await.utlagg_av_id, Some(karin));
    tjanst::ratta(&m.db, &m.ctx, ver.verifikation.id, Some(d(2, 4)), None, None).await.unwrap();
    assert!(grundbok_core::ab::agarskuld_saldon(&m.db, m.ctx.id()).await.unwrap().is_empty());
}

#[tokio::test]
async fn privat_kop_i_handelsbolag_hamnar_hos_delagaren() {
    let m = miljo_for(Bolagsform::Hb, Metod::Faktura, true).await;
    let mut tx = m.db.begin_handelse(&m.ctx, "test").await.unwrap();
    let (id2,): (i64,) = sqlx::query_as("INSERT INTO delagare (foretag_id, plats, namn) VALUES (?, 2, 'Olle') RETURNING id")
        .bind(m.ctx.id())
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let id = m.ladda_upp(b"%PDF-1.4 delagare").await;
    let k = KvittoBokforing { kostnadskonto: Some(5410), betalt_med: Some("privat".into()), ..kvitto(12_500, 2_500) };
    assert!(boka_kvitto(&m, id, &k).await.is_err(), "delägaren saknas");
    boka_kvitto(&m, id, &KvittoBokforing { delagare_id: Some(id2), ..k }).await.unwrap();
    assert_eq!((m.saldo(2028).await, hamta(&m, id).await.delagare_id), (-12_500, Some(id2)));
}

/// En obetald faktura på 125,00 kr daterad 3 februari 2025.
async fn obetald(m: &Miljo) -> i64 {
    let id = m.ladda_upp(b"%PDF-1.4 lev").await;
    let nya = UnderlagUppgifter { total_ore: Some(Ore(12_500)), moms_ore: Some(Ore(2_500)), konto: Some(5410), obetald: Some(true), ..kop() };
    m.spara(id, nya).await.unwrap();
    id
}

async fn betala_privat(m: &Miljo, id: i64, datum: NaiveDate, ore: i64) -> grundbok_core::Result<VerifikationMedRader> {
    let kalla = Betalkalla::Privat { person_id: None, delagare_id: None };
    betala_leverantorsfaktura_fran(&m.db, &m.ctx, id, datum, Ore(ore), kalla, false, None).await
}

async fn skuld(m: &Miljo, dag: NaiveDate) -> i64 {
    reskontra::poster(&m.db, m.ctx.id(), "leverantor", dag).await.unwrap().iter().map(|p| p.ore.raw()).sum()
}

#[tokio::test]
async fn leverantorsfaktura_delbetalas_med_privata_pengar() {
    let m = miljo(Metod::Kontant, true).await;
    let id = obetald(&m).await;
    betala_privat(&m, id, d(3, 1), 5_000).await.unwrap();
    assert_eq!((m.status(id).await.as_str(), skuld(&m, d(3, 1)).await), ("obetald", 7_500));
    assert!(betala_privat(&m, id, d(3, 2), 7_501).await.is_err(), "mer än det som är kvar");
    betala_leverantorsfaktura(&m.db, &m.ctx, id, d(3, 2), Ore(7_500), None, None, false, None).await.unwrap();
    assert_eq!(m.status(id).await, "bokford");
    assert!(betala_privat(&m, id, d(3, 3), 1).await.is_err(), "redan betald");
    assert_eq!(saldon(&m).await, BTreeMap::from([(5410, 10_000), (2641, 2_500), (2018, -5_000), (1930, -7_500)]));
    assert_eq!([skuld(&m, d(2, 28)).await, skuld(&m, d(3, 1)).await, skuld(&m, d(3, 2)).await], [12_500, 7_500, 0]);
}

#[tokio::test]
async fn faktura_betald_privat_efter_arsskiftet_ar_en_skuld_i_bokslutet() {
    let m = miljo(Metod::Kontant, true).await;
    let id = obetald(&m).await;
    betala_privat(&m, id, d(6, 1), 5_000).await.unwrap();
    betala_privat(&m, id, NaiveDate::from_ymd_opt(2026, 1, 10).unwrap(), 7_500).await.unwrap();
    let (ar_id,): (i64,) =
        sqlx::query_as("SELECT id FROM rakenskapsar WHERE start = '2025-01-01'").fetch_one(m.db.pool()).await.unwrap();
    bokslut::bokfor_bokslutsfordringar(&m.db, &m.ctx, ar_id).await.unwrap();
    let (skuld_2440, kostnad): (i64, i64) = sqlx::query_as(
        "SELECT SUM(CASE WHEN r.konto_id = 2440 THEN r.ore ELSE 0 END), SUM(CASE WHEN r.konto_id = 5410 THEN r.ore ELSE 0 END) \
         FROM verifikationrad r JOIN verifikation v ON v.id = r.verifikation_id WHERE v.datum <= '2025-12-31'",
    )
    .fetch_one(m.db.pool())
    .await
    .unwrap();
    assert_eq!((skuld_2440, kostnad), (-7_500, 10_000));
    // Hela kostnaden och momsen är bokförd en gång, och skulden är borta efter betalningen
    assert_eq!(saldon(&m).await, BTreeMap::from([(5410, 10_000), (2641, 2_500), (2018, -12_500)]));
}

#[tokio::test]
async fn faktura_betald_av_person_i_aktiebolag() {
    let m = miljo_for(Bolagsform::Ab, Metod::Faktura, true).await;
    let id = m.ladda_upp(b"%PDF-1.4 ab").await;
    let k = KvittoBokforing { kostnadskonto: Some(5410), motkonto: Some(2440), ..kvitto(12_500, 2_500) };
    boka_kvitto(&m, id, &k).await.unwrap();
    assert!(betala_privat(&m, id, d(3, 1), 12_500).await.is_err(), "personen saknas");
    let kalla = Betalkalla::Privat { person_id: Some(m.ctx.actor.user_id), delagare_id: None };
    betala_leverantorsfaktura_fran(&m.db, &m.ctx, id, d(3, 1), Ore(12_500), kalla, false, None).await.unwrap();
    assert_eq!((m.saldo(2440).await, m.saldo(2893).await, m.status(id).await.as_str()), (0, -12_500, "bokford"));
    let skuld = grundbok_core::ab::agarskuld_saldon(&m.db, m.ctx.id()).await.unwrap();
    assert_eq!(skuld, vec![("Karin".to_string(), Ore(12_500))]);
}

#[tokio::test]
async fn rattat_privat_kop_blir_ingen_skuld() {
    let m = miljo(Metod::Kontant, true).await;
    let id = m.ladda_upp(b"%PDF-1.4 rattat").await;
    let k = KvittoBokforing { kostnadskonto: Some(5410), betalt_med: Some("privat".into()), ..kvitto(12_500, 2_500) };
    let ver = boka_kvitto(&m, id, &k).await.unwrap();
    let nya = rader(&[(5460, 10_000), (2641, 2_500), (2018, -12_500)]);
    tjanst::ratta(&m.db, &m.ctx, ver.verifikation.id, Some(d(6, 1)), Some(nya), None).await.unwrap();
    assert_eq!([skuld(&m, d(2, 28)).await, skuld(&m, d(6, 1)).await], [0, 0]);
}

/// Bokför bokslutsposterna för 2025 och ger saldona per den 31 december.
async fn bokslut_2025(m: &Miljo) -> BTreeMap<u16, i64> {
    let (ar_id,): (i64,) =
        sqlx::query_as("SELECT id FROM rakenskapsar WHERE start = '2025-01-01'").fetch_one(m.db.pool()).await.unwrap();
    bokslut::bokfor_bokslutsfordringar(&m.db, &m.ctx, ar_id).await.unwrap();
    let rader: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT r.konto_id, SUM(r.ore) FROM verifikationrad r JOIN verifikation v ON v.id = r.verifikation_id \
         WHERE v.datum <= '2025-12-31' GROUP BY 1 HAVING SUM(r.ore) <> 0",
    )
    .fetch_all(m.db.pool())
    .await
    .unwrap();
    rader.into_iter().map(|(k, o)| (k as u16, o)).collect()
}

#[tokio::test]
async fn kop_som_rattas_efter_arsskiftet_bokfors_inte_igen_i_bokslutet() {
    let m = miljo(Metod::Kontant, true).await;
    let id = m.ladda_upp(b"%PDF-1.4 rattat bank").await;
    let k = KvittoBokforing { kostnadskonto: Some(5410), ..kvitto(12_500, 2_500) };
    let ver = boka_kvitto(&m, id, &k).await.unwrap();
    let nya = rader(&[(5460, 10_000), (2641, 2_500), (1930, -12_500)]);
    let januari = NaiveDate::from_ymd_opt(2026, 1, 5).unwrap();
    tjanst::ratta(&m.db, &m.ctx, ver.verifikation.id, Some(januari), Some(nya), None).await.unwrap();
    assert_eq!([skuld(&m, d(2, 2)).await, skuld(&m, d(12, 31)).await, skuld(&m, januari).await], [0, 0, 0]);
    assert_eq!(bokslut_2025(&m).await, BTreeMap::from([(5410, 10_000), (2641, 2_500), (1930, -12_500)]));
}

#[tokio::test]
async fn kundbetalning_som_rattas_efter_arsskiftet_bokfors_inte_igen_i_bokslutet() {
    use grundbok_core::{betalning::betala_kundfaktura, faktura};
    let m = miljo(Metod::Kontant, true).await;
    let kund = faktura::skapa_kund(&m.db, &m.ctx, "Kund AB", "", "", "").await.unwrap();
    let rad = faktura::NyFakturaRad {
        beskrivning: "Konsult".into(),
        antal_tusendelar: 1000,
        enhet: "st".into(),
        apris_ore: 10_000,
        momssats: 25,
        extern_artikel_ref: String::new(),
    };
    let f = faktura::skapa_utkast(&m.db, &m.ctx, kund.id, 30, &[rad]).await.unwrap();
    faktura::utfarda(&m.db, &m.ctx, f.id, d(11, 1)).await.unwrap();
    let ver = betala_kundfaktura(&m.db, &m.ctx, f.id, d(12, 1), Ore(12_500), None, None, false).await.unwrap();
    let nya: Vec<NyRad> = ver
        .rader
        .iter()
        .map(|r| NyRad { konto: if r.konto_id == 1930 { 1940 } else { r.konto_id as u16 }, ore: Ore(r.ore) })
        .collect();
    let januari = NaiveDate::from_ymd_opt(2026, 1, 5).unwrap();
    tjanst::ratta(&m.db, &m.ctx, ver.verifikation.id, Some(januari), Some(nya), None).await.unwrap();
    let fordran = |dag| {
        let (db, id) = (m.db.clone(), m.ctx.id());
        async move { reskontra::poster(&db, id, "kund", dag).await.unwrap().iter().map(|p| p.ore.raw()).sum::<i64>() }
    };
    assert_eq!([fordran(d(11, 30)).await, fordran(d(12, 31)).await, fordran(januari).await], [12_500, 0, 0]);
    let saldon = bokslut_2025(&m).await;
    assert_eq!((saldon.get(&1510), saldon.get(&1930), saldon.values().filter(|o| **o == -10_000).count()), (None, Some(&12_500), 1));
}

#[tokio::test]
async fn omvand_moms_faller_inte_bort_med_egna_rader() {
    let m = miljo(Metod::Faktura, true).await;
    let id = m.ladda_upp(b"%PDF-1.4 omvand").await;
    let egna = Some(rader(&[(5420, 6_000), (6110, 4_000)]));
    let omvand = UnderlagUppgifter { total_ore: Some(Ore(10_000)), moms_ore: Some(Ore(0)), omvand: Some("eu_tjanst".into()), ..kop() };
    assert!(m.spara(id, UnderlagUppgifter { rader: egna.clone(), ..omvand.clone() }).await.is_err());
    m.spara(id, omvand).await.unwrap();
    assert!(boka_kvitto(&m, id, &KvittoBokforing { rader: egna.clone(), ..kvitto(10_000, 0) }).await.is_err());
    assert_eq!(m.antal_ver().await, 0);

    // Utan valet konterar användaren momsen själv
    m.spara(id, UnderlagUppgifter { omvand: Some(String::new()), ..Default::default() }).await.unwrap();
    boka_kvitto(&m, id, &KvittoBokforing { rader: egna, ..kvitto(10_000, 0) }).await.unwrap();
}

#[tokio::test]
async fn bara_ett_underlag_som_aldrig_anvants_kan_tas_bort() {
    let m = miljo(Metod::Kontant, true).await;
    let ta_bort = |id| underlag::ta_bort(&m.db, &m.store, &m.ctx, id);
    let fil = |id: i64| {
        let db = &m.db;
        async move {
            let (fil,): (String,) =
                sqlx::query_as("SELECT fil FROM underlag WHERE id = ?").bind(id).fetch_one(db.pool()).await.unwrap();
            fil
        }
    };
    let filer = |rel: &str| {
        let mapp = m.store.root().join(rel);
        std::fs::read_dir(mapp.parent().unwrap()).unwrap().count()
    };

    let id = m.ladda_upp(b"%PDF-1.4 misstag").await;
    let rel = fil(id).await;
    assert_eq!(filer(&rel), 1);
    ta_bort(id).await.unwrap();
    assert_eq!(filer(&rel), 0, "varken filen eller en undanlagd kopia ska vara kvar");
    assert!(matches!(ta_bort(id).await, Err(grundbok_core::Fel::Saknas(_))));
    // Samma fil kan laddas upp igen
    let id = m.ladda_upp(b"%PDF-1.4 misstag").await;
    std::fs::remove_file(m.store.root().join(fil(id).await)).unwrap();
    ta_bort(id).await.expect("en fil som redan saknas hindrar inte");

    let annat = foretag::skapa_foretag(
        &m.db,
        1,
        NyttForetag {
            namn: "Annat".into(),
            orgnr: "559000-0002".into(),
            form: Bolagsform::Enskild,
            metod: Metod::Kontant,
            momsregistrerad: false,
            momsperiod: None,
            ar_borjar: Some(1),
        },
    )
    .await
    .unwrap();
    let id = m.ladda_upp(b"%PDF-1.4 bilaga").await;
    let annan = ForetagCtx::new(annat.id, Actor::new(1, "karin", "test"));
    assert!(underlag::ta_bort(&m.db, &m.store, &annan, id).await.is_err(), "ett annat företag når inte underlaget");
    underlag::markera_bilaga(&m.db, &m.ctx, id, None).await.unwrap();
    assert!(ta_bort(id).await.is_err(), "bilagor sparas");
    assert!(m.store.root().join(fil(id).await).exists());

    // Kopplat, och sedan makulerat när verifikationen rättas
    let ver = m.boka(d(3, 1), &[(6110, 1000), (1930, -1000)]).await.verifikation.id;
    let id = m.ladda_upp(b"%PDF-1.4 kopplat").await;
    underlag::koppla_till_verifikation(&m.db, &m.ctx, ver, id).await.unwrap();
    assert!(ta_bort(id).await.is_err());
    tjanst::ratta(&m.db, &m.ctx, ver, Some(d(3, 2)), None, None).await.unwrap();
    let (kvar,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM koppling WHERE underlag_id = ? AND makulerad = 0")
        .bind(id)
        .fetch_one(m.db.pool())
        .await
        .unwrap();
    assert_eq!(kvar, 0, "rättelsen ska ha makulerat kopplingen");
    let fel = ta_bort(id).await.unwrap_err().to_string();
    assert!(fel.contains("måste sparas"), "{fel}");
    assert!(m.store.root().join(fil(id).await).exists());
}

#[tokio::test]
async fn felaktig_koppling_kan_makuleras_med_orsak_och_sparbarhet() {
    let m = miljo(Metod::Faktura, true).await;

    // 1. Koppla ett kvitto till en vanlig bank-/manuell verifikation
    let ver = m.boka(d(2, 10), &[(5460, 10_000), (1930, -10_000)]).await;
    let uid = m.ladda_upp(b"%PDF-1.4 felkvitto").await;
    let kid = underlag::koppla_till_verifikation(&m.db, &m.ctx, ver.verifikation.id, uid).await.unwrap();
    assert_eq!(m.status(uid).await, "bokford");

    // Orsak krävs
    assert!(underlag::makulera_koppling(&m.db, &m.ctx, kid, "   ").await.is_err());

    // Annat företag nekas
    let annat = foretag::skapa_foretag(
        &m.db,
        1,
        NyttForetag {
            namn: "Annat Företag".into(),
            orgnr: "559111-9988".into(),
            form: Bolagsform::Ab,
            metod: Metod::Faktura,
            momsregistrerad: true,
            momsperiod: Some("kvartal".into()),
            ar_borjar: Some(1),
        },
    )
    .await
    .unwrap();
    let annan_ctx = ForetagCtx::new(annat.id, Actor::new(1, "karin", "test"));
    assert!(matches!(
        underlag::makulera_koppling(&m.db, &annan_ctx, kid, "Fel").await,
        Err(grundbok_core::Fel::Saknas(_))
    ));

    // Makulera kopplingen med orsak
    let info = underlag::makulera_koppling(&m.db, &m.ctx, kid, "Fel kvitto kopplat").await.unwrap();
    assert!(info.makulerad);
    assert_eq!(info.makulerad_orsak, "Fel kvitto kopplat");
    assert!(info.makulerad_av.is_some());
    assert!(info.makulerad_tid.is_some());

    // Verifikationen visar det felkopplade underlaget i kopplingar, rader oförändrade, och underlag listan är tom
    let detalj = tjanst::hamta_verifikation(&m.db, m.ctx.id(), ver.verifikation.id).await.unwrap();
    assert!(detalj.underlag.is_empty());
    assert_eq!(detalj.kopplingar.len(), 1);
    assert!(detalj.kopplingar[0].makulerad);
    assert_eq!(detalj.kopplingar[0].makulerad_orsak, "Fel kvitto kopplat");
    assert_eq!(detalj.rader.len(), 2);

    // Underlaget går tillbaka till obokförda men kan fortfarande inte raderas
    assert_eq!(m.status(uid).await, "ny");
    assert!(underlag::ta_bort(&m.db, &m.store, &m.ctx, uid).await.is_err());

    // Markeringen kan inte tas tillbaka, och inte makuleras igen
    assert!(underlag::makulera_koppling(&m.db, &m.ctx, kid, "Igen").await.is_err());
    assert!(sqlx::query("UPDATE koppling SET makulerad = 0 WHERE id = ?")
        .bind(kid)
        .execute(m.db.pool())
        .await
        .is_err());

    // Ändringsloggen har sparat händelsen
    let andringar = m.db.lista_andringar(m.ctx.id(), Some("Koppling"), Some(20), None).await.unwrap();
    assert!(andringar.iter().any(|a| a.falt.contains("makulerad_orsak")));

    // Samma underlag kan kopplas igen (t.ex. till rätt verifikation)
    let ratt_ver = m.boka(d(2, 11), &[(5460, 10_000), (1930, -10_000)]).await;
    let kid2 = underlag::koppla_till_verifikation(&m.db, &m.ctx, ratt_ver.verifikation.id, uid).await.unwrap();
    assert_eq!(m.status(uid).await, "bokford");

    // 2. Låst momsperiod tillåter fortfarande makulering av tilläggskoppling (bokföringen ändras inte)
    moms::bokfor_period(&m.db, &m.ctx, d(1, 1), d(3, 31)).await.unwrap();
    underlag::makulera_koppling(&m.db, &m.ctx, kid2, "Fel igen i låst momsperiod").await.unwrap();
    assert_eq!(m.status(uid).await, "ny");

    // 3. Verifikation skapad från kvittot nekas med hänvisning till Rätta
    let uid_bok = m.ladda_upp(b"%PDF-1.4 bokfort").await;
    underlag::bokfor_underlag(&m.db, &m.ctx, uid_bok, d(4, 5), "Järnia", "Skruv", 5460, Ore(12_500), Ore(2_500), None)
        .await
        .unwrap();
    let (kid_bok,): (i64,) = sqlx::query_as("SELECT id FROM koppling WHERE underlag_id = ?")
        .bind(uid_bok)
        .fetch_one(m.db.pool())
        .await
        .unwrap();
    let fel_bok = underlag::makulera_koppling(&m.db, &m.ctx, kid_bok, "Vill ta bort")
        .await
        .unwrap_err()
        .to_string();
    assert!(fel_bok.contains("Rätta"), "ska hänvisa till Rätta: {fel_bok}");

    // 4. Stängt räkenskapsår nekar makulering
    let ver_stang = m.boka(d(4, 10), &[(5460, 5_000), (1930, -5_000)]).await;
    let kid_stang = underlag::koppla_till_verifikation(&m.db, &m.ctx, ver_stang.verifikation.id, uid).await.unwrap();
    let mut tx = m.db.begin_handelse(&m.ctx, "stang_ar_test").await.unwrap();
    sqlx::query("UPDATE rakenskapsar SET stangt = 1 WHERE id = ?")
        .bind(ver_stang.verifikation.ar_id)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let fel_stang = underlag::makulera_koppling(&m.db, &m.ctx, kid_stang, "För sent")
        .await
        .unwrap_err()
        .to_string();
    assert!(fel_stang.contains("stängt"), "stängt år ska neka: {fel_stang}");
}
