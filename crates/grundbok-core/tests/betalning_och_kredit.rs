//! Betalningar, kreditfakturor, momsperioder och bankimport: sådant som inte får bokföras fel eller två gånger.

mod common;

use common::andra;
use chrono::NaiveDate;
use grundbok_core::bank;
use grundbok_core::command::{execute, Command};
use grundbok_core::betalning::{betala_kundfaktura, betala_leverantorsfaktura};
use grundbok_core::faktura::{self, Faktura, NyFakturaRad};
use grundbok_core::foretag::{self, NyttForetag};
use grundbok_core::modul::ModulRegistry;
use grundbok_core::moms;
use grundbok_core::reskontra;
use grundbok_core::tjanst::{self, NyRad, NyVerifikation};
use grundbok_core::underlag;
use grundbok_core::{Actor, Bolagsform, Db, FileStore, ForetagCtx, Metod, Ore};
use serde_json::{json, Value};

struct Miljo {
    db: Db,
    store: FileStore,
    _dir: tempfile::TempDir,
    ctx: ForetagCtx,
}

fn d(m: u32, dag: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2025, m, dag).unwrap()
}

async fn miljo(metod: Metod) -> Miljo {
    let db = Db::connect_memory().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::new(dir.path()).unwrap();
    let uid = foretag::skapa_anvandare(&db, "anna", "Anna Test", "anna@example.se", "hemligt123")
        .await
        .unwrap();
    let f = foretag::skapa_foretag(
        &db,
        uid,
        NyttForetag {
            namn: "Testfirma AB".to_string(),
            orgnr: "559123-4567".to_string(),
            form: Bolagsform::Ab,
            metod,
            momsregistrerad: true,
            momsperiod: Some("kvartal".to_string()),
            ar_borjar: Some(1),
        },
    )
    .await
    .unwrap();
    let ctx = ForetagCtx::new(f.id, Actor::new(uid, "anna", "test"));
    Miljo { db, store, _dir: dir, ctx }
}

fn rad(apris_ore: i64, momssats: u8) -> NyFakturaRad {
    NyFakturaRad {
        beskrivning: "Konsult".into(),
        antal_tusendelar: 1000,
        enhet: "st".into(),
        apris_ore,
        momssats,
        extern_artikel_ref: String::new(),
    }
}

async fn utfardad(m: &Miljo, rader: &[NyFakturaRad]) -> Faktura {
    let kund = faktura::skapa_kund(&m.db, &m.ctx, "Kund AB", "", "", "").await.unwrap();
    let u = faktura::skapa_utkast(&m.db, &m.ctx, kund.id, 30, rader).await.unwrap();
    faktura::utfarda(&m.db, &m.ctx, u.id, d(4, 1)).await.unwrap()
}

async fn saldo(m: &Miljo, konto: i64) -> i64 {
    let (s,): (i64,) =
        sqlx::query_as("SELECT COALESCE(SUM(ore), 0) FROM verifikationrad WHERE konto_id = ?")
            .bind(konto)
            .fetch_one(m.db.pool())
            .await
            .unwrap();
    s
}

async fn oppet(m: &Miljo, slag: &str) -> Vec<i64> {
    reskontra::poster(&m.db, m.ctx.id(), slag, d(12, 31))
        .await
        .unwrap()
        .iter()
        .map(|p| p.ore.raw())
        .collect()
}

async fn bankrad(m: &Miljo, text: &str) -> i64 {
    let rader = bank::tolka_klistrad(text).unwrap();
    let (imp, _, _) =
        bank::spara_bankimport(&m.db, &m.store, &m.ctx, "b.txt", 1930, text.as_bytes(), &rader, true)
            .await
            .unwrap();
    let (id,): (i64,) = sqlx::query_as("SELECT id FROM banktransaktion WHERE imp_id = ?")
        .bind(imp)
        .fetch_one(m.db.pool())
        .await
        .unwrap();
    id
}

async fn manuell(m: &Miljo, datum: NaiveDate, rader: &[(u16, i64)]) {
    tjanst::bokfor(
        &m.db,
        &m.ctx,
        &NyVerifikation {
            datum,
            text: "Test".into(),
            motpart: "Motpart".into(),
            hanvisning: String::new(),
            kalla: "manuell".into(),
            rader: rader.iter().map(|&(konto, ore)| NyRad { konto, ore: Ore(ore) }).collect(),
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await
    .unwrap();
}

// ── Kreditfakturor ───────────────────────────────────────────────────────────

#[tokio::test]
async fn faktura_kan_inte_krediteras_med_mer_an_sitt_belopp() {
    let m = miljo(Metod::Faktura).await;
    let f = utfardad(&m, &[rad(100_000, 25)]).await;
    faktura::kreditera(&m.db, &m.ctx, f.id, d(4, 5), Some(&[rad(60_000, 25)]), "").await.unwrap();
    // 60 % är krediterat, så varken resten + mer eller hela beloppet går
    assert!(faktura::kreditera(&m.db, &m.ctx, f.id, d(4, 6), None, "").await.is_err());
    assert!(faktura::kreditera(&m.db, &m.ctx, f.id, d(4, 6), Some(&[rad(40_001, 25)]), "").await.is_err());
    // Fel momssats får inte krediteras även om totalbeloppet ryms
    assert!(faktura::kreditera(&m.db, &m.ctx, f.id, d(4, 6), Some(&[rad(10_000, 12)]), "").await.is_err());
    faktura::kreditera(&m.db, &m.ctx, f.id, d(4, 7), Some(&[rad(40_000, 25)]), "").await.unwrap();
    assert_eq!(saldo(&m, 1510).await, 0);
    assert_eq!(saldo(&m, 2611).await, 0);
    assert!(oppet(&m, "kund").await.is_empty());
}

#[tokio::test]
async fn hel_kredit_av_faktura_med_rabattrad_nollar_fordran() {
    let m = miljo(Metod::Faktura).await;
    let f = utfardad(&m, &[rad(100_000, 25), rad(-10_000, 25)]).await;
    assert_eq!(saldo(&m, 1510).await, 112_500);
    faktura::kreditera(&m.db, &m.ctx, f.id, d(4, 5), None, "").await.unwrap();
    assert_eq!(saldo(&m, 1510).await, 0);
    assert_eq!(saldo(&m, 3001).await, 0);
}

#[tokio::test]
async fn kreditfaktura_kan_inte_dateras_fore_originalet() {
    let m = miljo(Metod::Faktura).await;
    let f = utfardad(&m, &[rad(100_000, 25)]).await;
    assert!(faktura::kreditera(&m.db, &m.ctx, f.id, d(3, 31), None, "").await.is_err());
}

#[tokio::test]
async fn kredit_minskar_fordran_vid_kontantmetoden() {
    let m = miljo(Metod::Kontant).await;
    let f = utfardad(&m, &[rad(100_000, 25), rad(100_000, 12)]).await;
    faktura::kreditera(&m.db, &m.ctx, f.id, d(4, 5), Some(&[rad(100_000, 12)]), "").await.unwrap();
    assert_eq!(oppet(&m, "kund").await, vec![125_000]);
    assert!(
        betala_kundfaktura(&m.db, &m.ctx, f.id, d(4, 10), Ore(237_000), None, None, false).await.is_err(),
        "det krediterade beloppet ska inte gå att betala"
    );
    betala_kundfaktura(&m.db, &m.ctx, f.id, d(4, 10), Ore(125_000), None, None, false).await.unwrap();
    assert_eq!(saldo(&m, 3001).await, -100_000);
    assert_eq!(saldo(&m, 3002).await, 0, "den krediterade raden ska inte bli intäkt");
    assert!(oppet(&m, "kund").await.is_empty());
}

// ── Betalningar ──────────────────────────────────────────────────────────────

#[tokio::test]
async fn slutbetalning_med_kursforlust_stanger_fakturan_vid_kontantmetoden() {
    let m = miljo(Metod::Kontant).await;
    let f = utfardad(&m, &[rad(100_000, 25)]).await;
    andra(&m.db, sqlx::query("UPDATE kund SET land = 'DE' WHERE id = ?")
        .bind(f.kund_id))
        .await
        .unwrap();
    betala_kundfaktura(&m.db, &m.ctx, f.id, d(4, 10), Ore(124_000), None, None, true).await.unwrap();
    assert!(oppet(&m, "kund").await.is_empty(), "slutbetald faktura ska inte vara öppen");
    assert!(
        betala_kundfaktura(&m.db, &m.ctx, f.id, d(4, 11), Ore(1_000), None, None, true).await.is_err(),
        "samma intäkt får inte bokföras två gånger"
    );
    assert_eq!(saldo(&m, 3001).await, -100_000);
}

#[tokio::test]
async fn kursskillnad_nekas_for_svensk_kund_och_over_3_procent() {
    let m = miljo(Metod::Faktura).await;
    let f = utfardad(&m, &[rad(100_000, 25)]).await;

    // Svensk kund (land = ""): 1 kr slutbetalning på 1 250 kr nekas
    assert!(
        betala_kundfaktura(&m.db, &m.ctx, f.id, d(4, 10), Ore(100), None, None, true)
            .await
            .is_err(),
        "svensk kund får inte boka kursskillnad"
    );
    // Även liten skillnad (10 kr) nekas för svensk kund
    assert!(
        betala_kundfaktura(&m.db, &m.ctx, f.id, d(4, 10), Ore(124_000), None, None, true)
            .await
            .is_err(),
        "svensk kund får inte boka kursskillnad ens inom 3 %"
    );

    // Utländsk kund (DE): > 3 % (1 kr på 1 250 kr) nekas
    andra(&m.db, sqlx::query("UPDATE kund SET land = 'DE' WHERE id = ?")
        .bind(f.kund_id))
        .await
        .unwrap();
    assert!(
        betala_kundfaktura(&m.db, &m.ctx, f.id, d(4, 10), Ore(100), None, None, true)
            .await
            .is_err(),
        "skillnad över 3 % nekas även för utländsk kund"
    );

    // Utländsk kund (DE): 1 240 kr på 1 250 kr (0,8 % <= 3 %) godkänns
    betala_kundfaktura(&m.db, &m.ctx, f.id, d(4, 10), Ore(124_000), None, None, true)
        .await
        .unwrap();
    assert_eq!(saldo(&m, 7960).await, 1_000);
    assert_eq!(saldo(&m, 1510).await, 0);

    // Leverantörsfaktura i SEK: skillnad nekas
    let lev_id = leverantorsfaktura(&m, "lev_sek.pdf", Some(2440)).await;
    assert!(
        betala_leverantorsfaktura(&m.db, &m.ctx, lev_id, d(5, 20), Ore(101_000), None, None, true, None)
            .await
            .is_err(),
        "leverantörsfaktura i SEK får inte boka kursskillnad"
    );
    // I EUR men > 3 %: nekas
    andra(&m.db, sqlx::query("UPDATE underlag SET valuta = 'EUR' WHERE id = ?")
        .bind(lev_id))
        .await
        .unwrap();
    assert!(
        betala_leverantorsfaktura(&m.db, &m.ctx, lev_id, d(5, 20), Ore(110_000), None, None, true, None)
            .await
            .is_err(),
        "leverantörsfaktura i EUR med 10 % skillnad nekas"
    );
}

#[tokio::test]
async fn betalning_fran_bankrad_maste_stamma_med_raden() {
    let m = miljo(Metod::Faktura).await;
    let f = utfardad(&m, &[rad(100_000, 25)]).await;
    let ut = bankrad(&m, "2025-04-20\tBankavgift\t-50,00\t950,00").await;
    let inn = bankrad(&m, "2025-04-21\tInbetalning\t500,00\t1450,00").await;
    let bet = |id, datum, ore, konto| betala_kundfaktura(&m.db, &m.ctx, f.id, datum, Ore(ore), konto, Some(id), false);
    assert!(bet(ut, d(4, 20), 5_000, None).await.is_err(), "ett uttag är ingen inbetalning");
    assert!(bet(inn, d(4, 21), 125_000, None).await.is_err(), "beloppet skiljer sig från bankraden");
    assert!(bet(inn, d(4, 21), 50_000, Some(1940)).await.is_err(), "kontot skiljer sig från bankraden");
    assert!(bet(inn, d(4, 22), 50_000, None).await.is_err(), "datumet skiljer sig från bankraden");
    bet(inn, d(4, 21), 50_000, None).await.unwrap();
    assert_eq!(saldo(&m, 1930).await, 50_000);
}

#[tokio::test]
async fn betalning_maste_ga_mot_ett_bankkonto() {
    let m = miljo(Metod::Kontant).await;
    let f = utfardad(&m, &[rad(100_000, 25)]).await;
    assert!(
        betala_kundfaktura(&m.db, &m.ctx, f.id, d(4, 10), Ore(125_000), Some(2893), None, false).await.is_err()
    );
}

async fn leverantorsfaktura(m: &Miljo, namn: &str, motkonto: Option<u16>) -> i64 {
    let data = format!("%PDF-1.4 {namn}");
    let u = underlag::spara(&m.db, &m.store, &m.ctx, namn, "application/pdf", data.as_bytes()).await.unwrap();
    if motkonto.is_some() {
        underlag::bokfor_underlag(
            &m.db, &m.ctx, u.id, d(5, 5), "Lev AB", "Tjänst", 6540, Ore(125_000), Ore(25_000), motkonto,
        )
        .await
        .unwrap();
    }
    u.id
}

#[tokio::test]
async fn bokford_leverantorsskuld_ar_oppen_tills_den_betalas() {
    let m = miljo(Metod::Faktura).await;
    let id = leverantorsfaktura(&m, "lev.pdf", Some(2440)).await;
    assert_eq!(oppet(&m, "lev").await, vec![125_000], "skulden ska synas i reskontran");
    assert!(
        underlag::bokfor_underlag(
            &m.db, &m.ctx, id, d(5, 6), "Lev AB", "Tjänst", 6540, Ore(125_000), Ore(25_000), Some(2440),
        )
        .await
        .is_err(),
        "samma faktura får inte bokföras två gånger"
    );
    let v = betala_leverantorsfaktura(&m.db, &m.ctx, id, d(5, 20), Ore(125_000), None, None, false, None)
        .await
        .unwrap();
    assert!(oppet(&m, "lev").await.is_empty());
    // Rättas betalningen bort är skulden öppen igen
    tjanst::ratta(&m.db, &m.ctx, v.verifikation.id, Some(d(5, 21)), None, None).await.unwrap();
    assert_eq!(oppet(&m, "lev").await, vec![125_000]);
}

#[tokio::test]
async fn delbetald_leverantorsfaktura_vid_kontantmetoden_visar_resten() {
    let m = miljo(Metod::Kontant).await;
    let id = leverantorsfaktura(&m, "lev.pdf", None).await;
    andra(&m.db, sqlx::query("UPDATE underlag SET status = 'obetald', total_ore = 125000, moms_ore = 25000 WHERE id = ?")
        .bind(id))
        .await
        .unwrap();
    let bet = |datum, ore| {
        betala_leverantorsfaktura(&m.db, &m.ctx, id, datum, Ore(ore), None, None, false, Some(6540))
    };
    bet(d(5, 10), 25_000).await.unwrap();
    assert_eq!(oppet(&m, "lev").await, vec![100_000]);
    assert!(bet(d(5, 11), 100_100).await.is_err(), "överbetalning får inte bli kursförlust av misstag");
    bet(d(5, 11), 100_000).await.unwrap();
    assert!(oppet(&m, "lev").await.is_empty());
    assert_eq!(saldo(&m, 2641).await, 25_000);
    assert!(bet(d(5, 12), 100).await.is_err());
}

// ── Momsperioder ─────────────────────────────────────────────────────────────

#[tokio::test]
async fn momskonto_utan_ruta_stoppar_momsredovisningen() {
    let m = miljo(Metod::Faktura).await;
    manuell(&m, d(2, 1), &[(1930, 125_000), (3001, -100_000), (2611, -25_000)]).await;
    andra(&m.db, sqlx::query("INSERT INTO konto (nummer, namn, momskod) VALUES (2618, 'Eget momskonto', '')"))
        .await
        .unwrap();
    let synligt = foretag::alla_konton(&m.db, m.ctx.id()).await.unwrap().contains_key(&2618);
    assert!(synligt, "testet förutsätter att kontot går att bokföra på");
    manuell(&m, d(2, 2), &[(1930, 50_000), (2618, -50_000)]).await;
    let r = moms::bokfor_period(&m.db, &m.ctx, d(1, 1), d(3, 31)).await;
    assert!(r.is_err(), "500 kr moms får inte försvinna som öresutjämning");
}

#[tokio::test]
async fn oresutjamning_i_momsredovisningen_fungerar() {
    let m = miljo(Metod::Faktura).await;
    manuell(&m, d(2, 1), &[(1930, 125_040), (3001, -100_010), (2611, -25_030)]).await;
    let r = moms::bokfor_period(&m.db, &m.ctx, d(1, 1), d(3, 31)).await.unwrap();
    assert_eq!(r.rutor["49"], 250);
    assert_eq!(saldo(&m, 2611).await, 0);
    assert_eq!(saldo(&m, 2650).await, -25_000);
    assert_eq!(saldo(&m, 3740).await, -30);
}

#[tokio::test]
async fn provkorning_av_momsperiod_nekar_som_bokforingen_och_lamnar_inget_spar() {
    let m = miljo(Metod::Faktura).await;
    manuell(&m, d(2, 1), &[(1930, 125_000), (3001, -100_000), (2611, -25_000)]).await;
    let prov = moms::provkor_bokfor(&m.db, &m.ctx, d(1, 1), d(3, 31)).await.unwrap();
    let las = "SELECT COUNT(*) FROM rakenskapsar WHERE last_till IS NOT NULL";
    let (n,): (i64,) = sqlx::query_as(las).fetch_one(m.db.pool()).await.unwrap();
    assert_eq!(n, 0);
    let r = moms::bokfor_period(&m.db, &m.ctx, d(1, 1), d(3, 31)).await.unwrap();
    assert_eq!(prov.rutor, r.rutor);
    assert_eq!(prov.verifikation.unwrap().omslutning, r.verifikation.unwrap().omslutning);
    // Återkallande till ett datum som inte finns nekas lika i båda
    let langt_bort = Some(NaiveDate::from_ymd_opt(2035, 1, 1).unwrap());
    let a = moms::provkor_aterkalla(&m.db, &m.ctx, r.momsperiod.id, langt_bort).await.unwrap_err();
    let b = moms::aterkalla_period(&m.db, &m.ctx, r.momsperiod.id, langt_bort).await.unwrap_err();
    assert_eq!(a.to_string(), b.to_string());
    moms::provkor_aterkalla(&m.db, &m.ctx, r.momsperiod.id, None).await.unwrap();
    let (n,): (i64,) = sqlx::query_as(las).fetch_one(m.db.pool()).await.unwrap();
    assert_eq!(n, 1, "provkört återkallande får inte låsa upp perioden");
}

// ── Bankimport ───────────────────────────────────────────────────────────────

#[tokio::test]
async fn overlappande_bankfiler_ger_inga_dubbletter() {
    let m = miljo(Metod::Faktura).await;
    let importera = async |text: &str| {
        let r = bank::tolka_klistrad(text).unwrap();
        let (_, nya, dubb) =
            bank::spara_bankimport(&m.db, &m.store, &m.ctx, "b.txt", 1930, text.as_bytes(), &r, true)
                .await
                .unwrap();
        (nya, dubb)
    };
    let kaffe = "2025-04-11\tKaffe\t-30,00\n";
    let a = format!("2025-04-10\tHyra\t-500,00\n{kaffe}{kaffe}");
    assert_eq!(importera(&a).await, (3, 0), "två lika köp samma dag är två rader");
    // Nästa fil börjar en dag senare, så samma rader ligger på andra platser
    let b = format!("{kaffe}{kaffe}2025-04-12\tLön\t-900,00\n");
    assert_eq!(importera(&b).await, (1, 2));
}

#[tokio::test]
async fn momsperiod_over_ett_arsskifte_laser_och_oppnar_bada_aren() {
    let m = miljo(Metod::Faktura).await;
    // Brutet år maj–april: kvartalet april–juni berör två räkenskapsår
    andra(&m.db, sqlx::query("UPDATE foretag SET ar_borjar = 5 WHERE id = ?")
        .bind(m.ctx.id()))
        .await
        .unwrap();
    manuell(&m, d(4, 10), &[(1930, 125_000), (3001, -100_000), (2611, -25_000)]).await;
    manuell(&m, d(5, 10), &[(1930, 125_000), (3001, -100_000), (2611, -25_000)]).await;
    let las = async || -> Vec<(Option<String>,)> {
        sqlx::query_as("SELECT last_till FROM rakenskapsar ORDER BY start")
            .fetch_all(m.db.pool())
            .await
            .unwrap()
    };
    let r = moms::bokfor_period(&m.db, &m.ctx, d(4, 1), d(6, 30)).await.unwrap();
    assert_eq!(r.rutor["49"], 500);
    assert_eq!(las().await, vec![(Some("2025-04-30".into()),), (Some("2025-06-30".into()),)]);
    moms::aterkalla_period(&m.db, &m.ctx, r.momsperiod.id, None).await.unwrap();
    assert_eq!(las().await, vec![(None,), (None,)]);
}

#[tokio::test]
async fn momsperiod_kraver_giltiga_datum_ordning_och_passerat_slutdatum() {
    let m = miljo(Metod::Faktura).await; // kvartalsmoms

    // 1. Kvartal 2 före kvartal 1 måste nekas
    assert!(
        moms::bokfor_period(&m.db, &m.ctx, d(4, 1), d(6, 30)).await.is_err(),
        "Q2 får inte låsas före Q1"
    );

    // 2. Fria datum (5–20 mars) måste nekas
    assert!(
        moms::bokfor_period(&m.db, &m.ctx, d(3, 5), d(3, 20)).await.is_err(),
        "fria datum får inte låsas"
    );

    // 3. Q1 sedan Q2 lyckas
    moms::bokfor_period(&m.db, &m.ctx, d(1, 1), d(3, 31)).await.unwrap();
    moms::bokfor_period(&m.db, &m.ctx, d(4, 1), d(6, 30)).await.unwrap();

    // 4. Helårsmoms: Q1 nekas, hela året lyckas
    let m_ar = miljo(Metod::Faktura).await;
    andra(&m_ar.db, sqlx::query("UPDATE foretag SET momsperiod = 'ar' WHERE id = ?")
        .bind(m_ar.ctx.id()))
        .await
        .unwrap();
    assert!(moms::bokfor_period(&m_ar.db, &m_ar.ctx, d(3, 5), d(3, 20)).await.is_err());
    assert!(moms::bokfor_period(&m_ar.db, &m_ar.ctx, d(1, 1), d(3, 31)).await.is_err());
    moms::bokfor_period(&m_ar.db, &m_ar.ctx, d(1, 1), d(12, 31)).await.unwrap();

    // 5. En period som slutar i dag får inte låsas ännu
    let idag = grundbok_core::types::idag();
    assert!(
        moms::bokfor_period(&m.db, &m.ctx, idag, idag).await.is_err(),
        "period som slutar i dag får inte låsas"
    );
}

#[tokio::test]
async fn betalning_och_kundforlust_nekas_fore_fakturadatum() {
    let m = miljo(Metod::Faktura).await;
    let f = utfardad(&m, &[rad(100_000, 25)]).await; // utfärdad 2025-04-01

    assert!(
        betala_kundfaktura(&m.db, &m.ctx, f.id, d(3, 31), Ore(125_000), None, None, false)
            .await
            .is_err(),
        "betalning före fakturadatum måste nekas"
    );
    assert!(
        grundbok_core::betalning::bokfor_kundforlust(&m.db, &m.ctx, f.id, d(3, 31), None, "Konkurs")
            .await
            .is_err(),
        "kundförlust före fakturadatum måste nekas"
    );

    // Samma dag som fakturadatum fungerar
    betala_kundfaktura(&m.db, &m.ctx, f.id, d(4, 1), Ore(125_000), None, None, false)
        .await
        .unwrap();
    assert_eq!(saldo(&m, 1510).await, 0);
}

#[tokio::test]
async fn leverantorsreskontra_historiskt_datum_efter_betalning() {
    let m = miljo(Metod::Faktura).await;
    let u = underlag::spara(&m.db, &m.store, &m.ctx, "lev_hist.pdf", "application/pdf", b"%PDF-1.4 h")
        .await
        .unwrap();
    underlag::bokfor_underlag(
        &m.db,
        &m.ctx,
        u.id,
        d(3, 1),
        "Lev AB",
        "Konsult",
        6540,
        Ore(125_000),
        Ore(25_000),
        Some(2440),
    )
    .await
    .unwrap();

    // Betala fakturan 15 april (status blir 'bokford')
    betala_leverantorsfaktura(&m.db, &m.ctx, u.id, d(4, 15), Ore(125_000), None, None, true, None)
        .await
        .unwrap();

    // Per 31 mars ska fakturan fortfarande synas som öppen (1 250 kr) och stämma mot 2440
    let per_mars = reskontra::poster(&m.db, m.ctx.id(), "lev", d(3, 31)).await.unwrap();
    assert_eq!(per_mars.len(), 1);
    assert_eq!(per_mars[0].ore, Ore(125_000));
    let avst_mars = reskontra::avstamning(&m.db, m.ctx.id(), d(3, 31)).await.unwrap();
    let lev_avst = avst_mars.iter().find(|a| a.konto == 2440).unwrap();
    assert_eq!(lev_avst.skillnad, Ore::ZERO);

    // Per 30 april är fakturan betald och reskontran tom
    let per_april = reskontra::poster(&m.db, m.ctx.id(), "lev", d(4, 30)).await.unwrap();
    assert!(per_april.is_empty());
}

/// Leverantörsfaktura på 1 000 kr + 250 kr moms som väntar på betalning.
async fn obetald_levfaktura(m: &Miljo, datum: NaiveDate) -> i64 {
    let innehall = format!("%PDF-1.4 {datum}");
    let u = underlag::spara(&m.db, &m.store, &m.ctx, "lev.pdf", "application/pdf", innehall.as_bytes()).await.unwrap();
    let uppgifter = underlag::UnderlagUppgifter {
        datum: Some(datum),
        leverantor: Some("Leverantören AB".into()),
        total_ore: Some(Ore(125_000)),
        moms_ore: Some(Ore(25_000)),
        konto: Some(6540),
        obetald: Some(true),
        ..Default::default()
    };
    underlag::spara_uppgifter(&m.db, &m.ctx, u.id, &uppgifter).await.unwrap();
    u.id
}

async fn betala_lev(m: &Miljo, id: i64, datum: NaiveDate, ore: i64) {
    betala_leverantorsfaktura(&m.db, &m.ctx, id, datum, Ore(ore), None, None, false, Some(6540)).await.unwrap();
}

/// Beloppen i leverantörsreskontran per en viss dag.
async fn lev_per(m: &Miljo, dag: NaiveDate) -> Vec<i64> {
    reskontra::poster(&m.db, m.ctx.id(), "lev", dag).await.unwrap().iter().map(|p| p.ore.raw()).collect()
}

#[tokio::test]
async fn leverantorsreskontra_historiskt_datum_vid_kontantmetoden() {
    let m = miljo(Metod::Kontant).await;
    let id = obetald_levfaktura(&m, d(3, 1)).await;
    assert_eq!(lev_per(&m, d(3, 31)).await, [125_000]);
    betala_lev(&m, id, d(4, 15), 125_000).await;
    assert_eq!(lev_per(&m, d(2, 28)).await, [0; 0], "fakturan fanns inte än");
    assert_eq!(lev_per(&m, d(3, 31)).await, [125_000], "var obetald då");
    assert_eq!(lev_per(&m, d(4, 14)).await, [125_000]);
    assert_eq!(lev_per(&m, d(4, 15)).await, [0; 0], "betald");
    let avstamning = reskontra::avstamning(&m.db, m.ctx.id(), d(3, 31)).await.unwrap();
    assert!(avstamning.iter().all(|a| a.skillnad.is_zero()), "skulden är inte bokförd på 2440");
}

#[tokio::test]
async fn leverantorsreskontra_bakat_med_delbetalningar_vid_kontantmetoden() {
    let m = miljo(Metod::Kontant).await;
    let id = obetald_levfaktura(&m, d(3, 1)).await;
    betala_lev(&m, id, d(3, 20), 50_000).await;
    betala_lev(&m, id, d(4, 15), 75_000).await;
    assert_eq!(lev_per(&m, d(3, 10)).await, [125_000]);
    assert_eq!(lev_per(&m, d(3, 31)).await, [75_000]);
    assert_eq!(lev_per(&m, d(4, 30)).await, [0; 0]);

    // Betald samma dag som den är daterad: aldrig en skuld
    let direkt = obetald_levfaktura(&m, d(5, 2)).await;
    betala_lev(&m, direkt, d(5, 2), 125_000).await;
    assert_eq!(lev_per(&m, d(5, 2)).await, [0; 0]);
}

#[tokio::test]
async fn leverantorsreskontra_per_bokslutsdagen_ar_samma_fore_och_efter_bokslutsposterna() {
    let m = miljo(Metod::Kontant).await;
    let id = obetald_levfaktura(&m, d(12, 1)).await;
    let januari = |dag| NaiveDate::from_ymd_opt(2026, 1, dag).unwrap();
    // Året skapas av första verifikationen
    tjanst::bokfor(
        &m.db,
        &m.ctx,
        &NyVerifikation {
            datum: d(12, 5),
            text: "Insättning".into(),
            motpart: "Ägaren".into(),
            hanvisning: String::new(),
            kalla: "manuell".into(),
            rader: vec![NyRad { konto: 1930, ore: Ore(100) }, NyRad { konto: 2893, ore: Ore(-100) }],
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await
    .unwrap();
    betala_lev(&m, id, januari(15), 125_000).await;
    assert_eq!(lev_per(&m, d(12, 31)).await, [125_000]);

    let (ar,): (i64,) = sqlx::query_as("SELECT id FROM rakenskapsar WHERE slut = '2025-12-31'")
        .fetch_one(m.db.pool())
        .await
        .unwrap();
    grundbok_core::bokslut::bokfor_bokslutsfordringar(&m.db, &m.ctx, ar).await.unwrap();
    assert_eq!(lev_per(&m, d(12, 31)).await, [125_000]);
    assert_eq!(lev_per(&m, januari(14)).await, [125_000]);
    assert_eq!(lev_per(&m, januari(31)).await, [0; 0]);
    for dag in [d(12, 31), januari(31)] {
        let avstamning = reskontra::avstamning(&m.db, m.ctx.id(), dag).await.unwrap();
        assert!(avstamning.iter().all(|a| a.skillnad.is_zero()), "{dag}");
    }
}

/// Provkör, kör på riktigt och kräver samma kontorader. Ger svaren från båda.
async fn prova_och_kor(m: &Miljo, kommando: &str, uppgifter: Value) -> (Value, Value) {
    let kor = async |prov| {
        let cmd: Command =
            serde_json::from_value(json!({ "command": kommando, "payload": uppgifter.clone() })).unwrap();
        execute(&m.db, &ModulRegistry::new(), &m.ctx, cmd, prov).await.unwrap_or_else(|e| panic!("{kommando}: {e}"))
    };
    let handelser = "SELECT (SELECT COUNT(*) FROM handelse) + (SELECT COUNT(*) FROM verifikation)";
    let antal = async || -> i64 { sqlx::query_scalar(handelser).fetch_one(m.db.pool()).await.unwrap() };
    let fore = antal().await;
    let prov = kor(true).await;
    assert_eq!(prov.handelse_id, None);
    assert_eq!(antal().await, fore, "provkörningen av {kommando} sparade något");
    let riktigt = kor(false).await.result;
    let (rader,): (String,) = sqlx::query_as(
        "SELECT GROUP_CONCAT(konto_id || ':' || ore) FROM (SELECT * FROM verifikationrad \
         WHERE verifikation_id = (SELECT MAX(id) FROM verifikation) ORDER BY id)",
    )
    .fetch_one(m.db.pool())
    .await
    .unwrap();
    let ver = if prov.result.get("faktura").is_some() { &prov.result["verifikation"] } else { &prov.result };
    if !ver.is_null() {
        let provade: Vec<String> =
            ver["rader"].as_array().unwrap().iter().map(|r| format!("{}:{}", r["konto"], r["ore"])).collect();
        assert_eq!(provade.join(","), rader, "{kommando}");
        assert!(ver["rader"][0]["kontonamn"].as_str().is_some_and(|n| !n.is_empty()));
    }
    (prov.result, riktigt)
}

#[tokio::test]
async fn provkorning_av_fakturor_visar_det_som_sedan_bokfors() {
    for metod in [Metod::Faktura, Metod::Kontant] {
        let m = miljo(metod).await;
        let kund = faktura::skapa_kund(&m.db, &m.ctx, "Kund AB", "", "", "").await.unwrap();
        let u = faktura::skapa_utkast(&m.db, &m.ctx, kund.id, 30, &[rad(100_000, 25), rad(10_000, 6)]).await.unwrap();

        let (prov, f) = prova_och_kor(&m, "utfarda_faktura", json!({ "faktura_id": u.id, "datum": "2025-04-01" })).await;
        assert_eq!(prov["faktura"]["nummer"], f["nummer"], "provkörningen får inte förbruka numret");
        assert_eq!(prov["faktura"]["forfallodatum"], json!("2025-05-01"));
        assert_eq!(prov["summor"]["total"], json!(135_600));
        assert_eq!(prov["verifikation"].is_null(), metod == Metod::Kontant);

        let betalning = json!({ "faktura_id": u.id, "datum": "2025-04-10", "belopp": 35_600, "bankkonto": 1930 });
        prova_och_kor(&m, "betala_kundfaktura", betalning).await;
        let kredit = [rad(20_000, 25)];
        let kredit = json!({ "faktura_id": u.id, "datum": "2025-04-11", "rader": kredit });
        let (prov, k) = prova_och_kor(&m, "kreditera_faktura", kredit).await;
        assert_eq!(prov["faktura"]["nummer"], k["nummer"]);
        assert_eq!(prov["summor"]["total"], json!(-25_000));
    }
}
