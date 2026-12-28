//! Ändringar av företagets inställningar som inte får påverka andra företag eller redan bokförda uppgifter.

mod common;

use common::andra;
use chrono::NaiveDate;
use grundbok_core::dokument;
use grundbok_core::faktura::{self, NyFakturaRad, UppdateraFakturaUtkast};
use grundbok_core::foretag::{self, NyttForetag, UppdateraForetag};
use grundbok_core::tjanst::{self, NyRad, NyVerifikation};
use grundbok_core::underlag::{self, UnderlagUppgifter};
use grundbok_core::{moms, Actor, Bolagsform, Db, FileStore, ForetagCtx, Metod, Ore, Result};

fn dag(manad: u32, dag: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2025, manad, dag).unwrap()
}

async fn foretaget(db: &Db, uid: i64, orgnr: &str) -> ForetagCtx {
    let f = foretag::skapa_foretag(
        db,
        uid,
        NyttForetag {
            namn: "Inställningar".into(),
            orgnr: orgnr.into(),
            form: Bolagsform::Enskild,
            metod: Metod::Kontant,
            momsregistrerad: true,
            momsperiod: Some("kvartal".into()),
            ar_borjar: Some(1),
        },
    )
    .await
    .unwrap();
    ForetagCtx::new(f.id, Actor::new(uid, "eva", "test"))
}

async fn miljo() -> (Db, i64, ForetagCtx) {
    let db = Db::connect_memory().await.unwrap();
    let uid = foretag::skapa_anvandare(&db, "eva", "Eva Test", "eva@example.se", "hemligt123").await.unwrap();
    let ctx = foretaget(&db, uid, "559111-2233").await;
    (db, uid, ctx)
}

async fn boka(db: &Db, ctx: &ForetagCtx, rader: &[(u16, i64)]) -> Result<()> {
    tjanst::bokfor(
        db,
        ctx,
        &NyVerifikation {
            datum: dag(2, 3),
            text: "Test".into(),
            motpart: "Motpart AB".into(),
            hanvisning: String::new(),
            kalla: "manuell".into(),
            rader: rader.iter().map(|&(konto, ore)| NyRad { konto, ore: Ore(ore) }).collect(),
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await
    .map(|_| ())
}

#[tokio::test]
async fn eget_konto_syns_bara_i_det_egna_foretaget() {
    let (db, uid, ctx) = miljo().await;
    let annat = foretaget(&db, uid, "559111-2234").await;
    foretag::spara_kontoval(&db, &ctx, 5999, "Hyra Karin Hemlig", None, None, None).await.unwrap();
    boka(&db, &ctx, &[(5999, 10_000), (1930, -10_000)]).await.unwrap();

    let deras = foretag::alla_konton(&db, annat.id()).await.unwrap();
    assert!(deras.values().all(|k| !k.namn.contains("Hemlig")), "namnet får inte läcka till ett annat företag");
    assert!(boka(&db, &annat, &[(5999, 10_000), (1930, -10_000)]).await.is_err());

    // Det andra företaget kan lägga till samma nummer med sitt eget namn
    let k = foretag::spara_kontoval(&db, &annat, 5999, "Städning", None, None, None).await.unwrap();
    assert!(k.aktiv);
    boka(&db, &annat, &[(5999, 10_000), (1930, -10_000)]).await.unwrap();
    assert_eq!(foretag::alla_konton(&db, ctx.id()).await.unwrap()[&5999].namn, "Hyra Karin Hemlig");
}

#[tokio::test]
async fn namnbyte_behaller_momskod_och_kategori() {
    let (db, _, ctx) = miljo().await;
    foretag::spara_kontoval(&db, &ctx, 5999, "Eget", Some("Hyra"), Some("48"), Some(false)).await.unwrap();
    let k = foretag::spara_kontoval(&db, &ctx, 5999, "Nytt namn", None, None, None).await.unwrap();
    assert_eq!((k.momskod.as_str(), k.kategori.as_str(), k.aktiv), ("48", "Hyra", false));
}

#[tokio::test]
async fn metodbyte_nekas_nar_obokforda_fakturor_finns() {
    let (db, _, ctx) = miljo().await;
    let kund = faktura::skapa_kund(&db, &ctx, "Kund AB", "", "", "").await.unwrap();
    let rad = NyFakturaRad {
        beskrivning: "Konsult".into(),
        antal_tusendelar: 1000,
        enhet: "st".into(),
        apris_ore: 100_000,
        momssats: 25,
        extern_artikel_ref: String::new(),
    };
    let u = faktura::skapa_utkast(&db, &ctx, kund.id, 30, &[rad]).await.unwrap();
    let f = faktura::utfarda(&db, &ctx, u.id, dag(3, 10)).await.unwrap();
    assert!(foretag::byt_bokforingsmetod(&db, &ctx, Metod::Faktura).await.is_err(), "fakturan skulle aldrig bokföras");
    faktura::kreditera(&db, &ctx, f.id, dag(3, 11), None, "").await.unwrap();

    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::new(dir.path()).unwrap();
    let id = underlag::spara(&db, &store, &ctx, "f.pdf", "application/pdf", b"%PDF-1.4 a").await.unwrap().id;
    let mut uppgifter = UnderlagUppgifter {
        leverantor: Some("Lev AB".into()),
        datum: Some(dag(3, 1)),
        total_ore: Some(Ore(10_000)),
        konto: Some(5460),
        obetald: Some(true),
        ..Default::default()
    };
    underlag::spara_uppgifter(&db, &ctx, id, &uppgifter).await.unwrap();
    assert!(foretag::byt_bokforingsmetod(&db, &ctx, Metod::Faktura).await.is_err(), "skulden skulle aldrig bokföras");
    uppgifter.obetald = Some(false);
    underlag::spara_uppgifter(&db, &ctx, id, &uppgifter).await.unwrap();
    let f = foretag::byt_bokforingsmetod(&db, &ctx, Metod::Faktura).await.unwrap();
    assert_eq!(f.metod, "faktura");
}

#[tokio::test]
async fn momsregistrering_avslutas_forst_nar_momsen_ar_redovisad() {
    let (db, _, ctx) = miljo().await;
    boka(&db, &ctx, &[(1930, 12_500), (3001, -10_000), (2611, -2_500)]).await.unwrap();
    let av = UppdateraForetag { momsregistrerad: Some(false), ..Default::default() };
    assert!(foretag::uppdatera_foretag(&db, &ctx, &av).await.is_err(), "oredovisad moms finns");
    moms::bokfor_period(&db, &ctx, dag(1, 1), dag(3, 31)).await.unwrap();
    assert!(!foretag::uppdatera_foretag(&db, &ctx, &av).await.unwrap().momsregistrerad);
}

#[tokio::test]
async fn andringsloggen_visar_gammalt_och_nytt_varde() {
    let (db, _, ctx) = miljo().await;
    let ny = UppdateraForetag { ort: Some("Umeå".into()), namn: Some("Inställningar".into()), ..Default::default() };
    foretag::uppdatera_foretag(&db, &ctx, &ny).await.unwrap();
    let logg = db.lista_andringar(ctx.id(), Some("Foretag"), Some(1), None).await.unwrap();
    assert_eq!(logg[0].falt, r#"{"ort":["","Umeå"]}"#);
}

/// Så ser det ut efter en flytt från Hemnod: kontots namn ligger i den gemensamma kontoplanen.
async fn flyttat_eget_konto(db: &Db, ctx: &ForetagCtx, konto: u16, namn: &str) {
    andra(db, sqlx::query("INSERT INTO konto (nummer, namn, kategori, momskod, aktiv, egen) VALUES (?, ?, 'Hemlig kategori', '48', 1, 1)")
        .bind(i64::from(konto))
        .bind(namn))
        .await
        .unwrap();
    andra(db, sqlx::query("INSERT INTO kontoval (foretag_id, konto_id, namn, kategori, momskod, aktiv) VALUES (?, ?, ?, 'Hemlig kategori', '48', 1)")
        .bind(ctx.id())
        .bind(i64::from(konto))
        .bind(namn))
        .await
        .unwrap();
}

#[tokio::test]
async fn flyttade_egna_konton_syns_bara_i_det_egna_foretaget() {
    let (db, uid, ctx) = miljo().await;
    let annat = foretaget(&db, uid, "559111-2234").await;
    flyttat_eget_konto(&db, &ctx, 1941, "Sparkonto Hemlig").await;
    flyttat_eget_konto(&db, &ctx, 5999, "Hyra Hemlig").await;

    boka(&db, &ctx, &[(5999, 10_000), (1941, -10_000)]).await.unwrap();
    assert_eq!(foretag::alla_konton(&db, ctx.id()).await.unwrap()[&1941].namn, "Sparkonto Hemlig");

    let deras = foretag::alla_konton(&db, annat.id()).await.unwrap();
    assert!(!deras.contains_key(&1941) && !deras.contains_key(&5999));
    assert!(boka(&db, &annat, &[(5999, 10_000), (1930, -10_000)]).await.is_err());
    assert!(foretag::lagg_till_bankkonto(&db, &annat, 1941, "").await.is_err());

    // Konton som följer med kontoplanen finns kvar, även de som bara vissa bolagsformer använder
    for nr in [1930, 2020, 2099, 3973] {
        assert!(deras.contains_key(&nr), "{nr} saknas");
    }

    boka(&db, &annat, &[(5460, 10_000), (1930, -10_000)]).await.unwrap();
    let ar: foretag::Rakenskapsar = sqlx::query_as("SELECT * FROM rakenskapsar WHERE foretag_id = ?")
        .bind(annat.id())
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert!(!grundbok_core::sie::exportera(&db, &annat, &ar).await.unwrap().contains("Hemlig"));

    // Samma nummer kan läggas till utan att det andra företagets uppgifter följer med
    let k = foretag::spara_kontoval(&db, &annat, 5999, "Städning", None, None, None).await.unwrap();
    assert_eq!((k.kategori.as_str(), k.momskod.as_str(), k.aktiv), ("", "", true));
    assert_eq!(foretag::alla_konton(&db, annat.id()).await.unwrap()[&5999].namn, "Städning");
}

#[tokio::test]
async fn eget_konto_som_redan_ar_bokfort_visas_med_neutralt_namn() {
    let (db, uid, ctx) = miljo().await;
    let annat = foretaget(&db, uid, "559111-2234").await;
    flyttat_eget_konto(&db, &ctx, 5999, "Hyra Hemlig").await;
    // Bokfört av det andra företaget medan felet fanns. Raden får inte försvinna ur rapporterna.
    andra(&db, sqlx::query("UPDATE konto SET egen = 0 WHERE nummer = 5999")).await.unwrap();
    boka(&db, &annat, &[(5999, 10_000), (1930, -10_000)]).await.unwrap();
    andra(&db, sqlx::query("UPDATE konto SET egen = 1 WHERE nummer = 5999")).await.unwrap();

    let deras = foretag::alla_konton(&db, annat.id()).await.unwrap();
    assert_eq!((deras[&5999].namn.as_str(), deras[&5999].kategori.as_str()), ("Eget konto 5999", ""));
}

#[tokio::test]
async fn nummerserien_kan_fortsatta_fran_ett_annat_program() {
    let (db, uid, ctx) = miljo().await;
    let annat = foretaget(&db, uid, "559111-4455").await;
    let kund = faktura::skapa_kund(&db, &ctx, "Kund", "", "", "").await.unwrap().id;
    let rad = [NyFakturaRad {
        beskrivning: "Arbete".into(),
        antal_tusendelar: 1000,
        enhet: "st".into(),
        apris_ore: 10_000,
        momssats: 25,
        extern_artikel_ref: String::new(),
    }];

    for (slag, nummer) in [("faktura", 0), ("faktura", -1), ("kvitto", 5)] {
        assert!(foretag::satt_nasta_nummer(&db, &ctx, slag, nummer).await.is_err());
    }
    let utkast = faktura::skapa_utkast(&db, &ctx, kund, 30, &rad).await.unwrap();
    foretag::satt_nasta_nummer(&db, &ctx, "faktura", 700).await.unwrap();
    // Går att ändra igen så länge ingen faktura är utfärdad
    foretag::satt_nasta_nummer(&db, &ctx, "faktura", 501).await.unwrap();
    let (falt,): (String,) =
        sqlx::query_as("SELECT falt FROM andring WHERE namn = 'Nummerserie' ORDER BY id DESC LIMIT 1").fetch_one(db.pool()).await.unwrap();
    assert_eq!(falt, r#"{"nasta_fakturanr":[700,501]}"#);
    assert_eq!(faktura::utfarda(&db, &ctx, utkast.id, dag(2, 3)).await.unwrap().nummer, Some(501));
    let fel = foretag::satt_nasta_nummer(&db, &ctx, "faktura", 900).await.unwrap_err();
    assert!(fel.to_string().contains("luckor"), "{fel}");
    assert_eq!(foretag::hamta_foretag(&db, ctx.id()).await.unwrap().nasta_fakturanr, 502);

    foretag::satt_nasta_nummer(&db, &ctx, "offert", 40).await.unwrap();
    let ny = |slag| dokument::skapa_och_numrera(&db, &ctx, slag, kund, dag(2, 3), 30, &rad);
    assert_eq!(ny("offert").await.unwrap().nummer, Some(40));
    assert_eq!(ny("foljesedel").await.unwrap().nummer, Some(1));
    assert!(foretag::satt_nasta_nummer(&db, &ctx, "offert", 40).await.is_err());
    foretag::satt_nasta_nummer(&db, &ctx, "offert", 50).await.unwrap();
    assert_eq!(ny("offert").await.unwrap().nummer, Some(50));

    assert_eq!(foretag::hamta_foretag(&db, annat.id()).await.unwrap().nasta_fakturanr, 1);
}

#[tokio::test]
async fn leveransdatum_kan_andras_och_tas_bort_pa_ett_utkast() {
    let (db, _, ctx) = miljo().await;
    let kund = faktura::skapa_kund(&db, &ctx, "Kund", "", "", "").await.unwrap().id;
    let rad = [NyFakturaRad {
        beskrivning: "Arbete".into(),
        antal_tusendelar: 1000,
        enhet: "st".into(),
        apris_ore: 10_000,
        momssats: 25,
        extern_artikel_ref: String::new(),
    }];
    let f = faktura::skapa_utkast(&db, &ctx, kund, 30, &rad).await.unwrap();
    assert_eq!(f.leveransdatum, None);
    let andra = |d: Option<&str>| UppdateraFakturaUtkast { leveransdatum: d.map(Into::into), ..Default::default() };
    for (nytt, vantat) in [(Some("2025-01-31"), Some("2025-01-31")), (None, Some("2025-01-31")), (Some(""), None)] {
        let f = faktura::uppdatera_utkast(&db, &ctx, f.id, &andra(nytt)).await.unwrap();
        assert_eq!(f.leveransdatum.as_deref(), vantat);
    }
    assert!(faktura::uppdatera_utkast(&db, &ctx, f.id, &andra(Some("31 januari"))).await.is_err());
    faktura::utfarda(&db, &ctx, f.id, dag(2, 3)).await.unwrap();
    assert!(faktura::uppdatera_utkast(&db, &ctx, f.id, &andra(Some("2025-01-30"))).await.is_err());
}

#[tokio::test]
async fn bolagsform_och_rakenskapsar_kan_andras_tills_nagot_ar_bokfort() {
    let (db, _, ctx) = miljo().await;
    let ar = |start: (i32, u32, u32), slut: (i32, u32, u32)| {
        let d = |(ar, m, dag)| NaiveDate::from_ymd_opt(ar, m, dag).unwrap();
        foretag::satt_forsta_rakenskapsar(&db, &ctx, d(start), d(slut))
    };
    foretag::byt_bolagsform(&db, &ctx, Bolagsform::Enskild).await.unwrap();
    let fel = ar((2025, 7, 1), (2026, 6, 30)).await.unwrap_err();
    assert!(fel.to_string().contains("kalenderår"), "{fel}");
    foretag::byt_bolagsform(&db, &ctx, Bolagsform::Ab).await.unwrap();

    // 18 månader går, även från mitt i en månad, men inte en dag till
    assert!(ar((2025, 3, 15), (2026, 9, 30)).await.is_err());
    assert!(ar((2025, 1, 1), (2026, 7, 31)).await.is_err());
    assert!(ar((2025, 1, 1), (2025, 12, 30)).await.is_err());
    assert!(ar((2025, 5, 1), (2025, 4, 30)).await.is_err());
    assert_eq!(ar((2025, 3, 15), (2026, 8, 31)).await.unwrap().start, "2025-03-15");
    let forsta = ar((2025, 1, 1), (2026, 6, 30)).await.unwrap();
    assert_eq!(foretag::hamta_foretag(&db, ctx.id()).await.unwrap().ar_borjar, 7);
    let fel = foretag::byt_bolagsform(&db, &ctx, Bolagsform::Enskild).await.unwrap_err();
    assert!(fel.to_string().contains("kalenderår"), "{fel}");

    // Den ingående balansen ligger kvar tills användaren själv tar bort den
    let balans = [(1930, Ore(100)), (2081, Ore(-100))];
    foretag::satt_ingaende_balans(&db, &ctx, forsta.id, &balans).await.unwrap();
    assert!(foretag::byt_bolagsform(&db, &ctx, Bolagsform::Hb).await.unwrap_err().to_string().contains("ingående balansen"));
    assert!(ar((2025, 2, 1), (2026, 6, 30)).await.unwrap_err().to_string().contains("ingående balansen"));
    assert_eq!(ar((2025, 1, 1), (2026, 4, 30)).await.unwrap().id, forsta.id);
    let (antal,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM ingaendebalans").fetch_one(db.pool()).await.unwrap();
    assert_eq!(antal, 2);
    foretag::satt_ingaende_balans(&db, &ctx, forsta.id, &[]).await.unwrap();
    ar((2025, 1, 1), (2026, 4, 30)).await.unwrap();

    boka(&db, &ctx, &[(6110, 10_000), (1930, -10_000)]).await.unwrap();
    assert!(ar((2025, 1, 1), (2025, 12, 31)).await.unwrap_err().to_string().contains("innan något är bokfört"));
    assert!(foretag::byt_bolagsform(&db, &ctx, Bolagsform::Hb).await.is_err());
    // Nästa år börjar där det första slutar
    let ny = NyVerifikation {
        datum: NaiveDate::from_ymd_opt(2026, 5, 2).unwrap(),
        text: "Papper".into(),
        motpart: "Butiken".into(),
        hanvisning: String::new(),
        kalla: "manuell".into(),
        rader: vec![NyRad { konto: 6110, ore: Ore(5_000) }, NyRad { konto: 1930, ore: Ore(-5_000) }],
        rattar_id: None,
        i_last_period: false,
    };
    let nasta = tjanst::bokfor(&db, &ctx, &ny).await.unwrap().verifikation.ar_id;
    let ar: foretag::Rakenskapsar =
        sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ?").bind(nasta).fetch_one(db.pool()).await.unwrap();
    assert_eq!((ar.start.as_str(), ar.slut.as_str()), ("2026-05-01", "2027-04-30"));

    // Översikten håller isär samma månad i ett förlängt år
    let forsta: foretag::Rakenskapsar =
        sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ?").bind(forsta.id).fetch_one(db.pool()).await.unwrap();
    let manader = grundbok_core::oversikt::manadsoversikt(&db, &forsta).await.unwrap().manader;
    assert_eq!(manader.len(), 16);
    assert_eq!((manader[12].ar, manader[12].manad), (2026, 1));
    assert_eq!(manader.iter().map(|m| m.ut_ore.raw()).sum::<i64>(), 10_000);
}

#[tokio::test]
async fn rakenskapsar_kan_laggas_om_och_forkortas_vid_avveckling() {
    let dag = |y, m, d| NaiveDate::from_ymd_opt(y, m, d).unwrap();
    // 1. AB lägger om räkenskapsår efter bokföring (förlängt till 16 månader, max 18)
    let (db, _uid, ctx) = miljo().await;
    foretag::byt_bolagsform(&db, &ctx, Bolagsform::Ab).await.unwrap();
    boka(&db, &ctx, &[(6110, 10_000), (1930, -10_000)]).await.unwrap();
    let (ar_id,): (i64,) = sqlx::query_as("SELECT id FROM rakenskapsar WHERE foretag_id = ? LIMIT 1")
        .bind(ctx.id())
        .fetch_one(db.pool())
        .await
        .unwrap();

    // > 18 månader nekas
    assert!(foretag::andra_rakenskapsar_slut(&db, &ctx, ar_id, dag(2026, 7, 31), false).await.is_err());
    // Slut före bokförd verifikation (2025-02-03) nekas
    assert!(foretag::andra_rakenskapsar_slut(&db, &ctx, ar_id, dag(2025, 1, 31), false).await.is_err());

    // Omläggning till 2026-04-30 (16 månader) uppdaterar även ar_borjar = 5
    let uppd = foretag::andra_rakenskapsar_slut(&db, &ctx, ar_id, dag(2026, 4, 30), false).await.unwrap();
    assert_eq!(uppd.slut, "2026-04-30");
    assert_eq!(foretag::hamta_foretag(&db, ctx.id()).await.unwrap().ar_borjar, 5);

    // 2. Enskild firma: omläggning till brutet år nekas, men förkortning vid avveckling tillåts (även mitt i månad)
    let (db_ef, _uid_ef, ctx_ef) = miljo().await;
    boka(&db_ef, &ctx_ef, &[(6110, 5_000), (1930, -5_000)]).await.unwrap();
    let (ar_ef,): (i64,) = sqlx::query_as("SELECT id FROM rakenskapsar WHERE foretag_id = ? LIMIT 1")
        .bind(ctx_ef.id())
        .fetch_one(db_ef.pool())
        .await
        .unwrap();

    assert!(foretag::andra_rakenskapsar_slut(&db_ef, &ctx_ef, ar_ef, dag(2025, 6, 30), false).await.is_err());
    // Vid avveckling får inte året förlängas
    assert!(foretag::andra_rakenskapsar_slut(&db_ef, &ctx_ef, ar_ef, dag(2026, 3, 31), true).await.is_err());
    // Vid avveckling får året förkortas till valfri dag >= sista verifikationen
    let avv = foretag::andra_rakenskapsar_slut(&db_ef, &ctx_ef, ar_ef, dag(2025, 8, 15), true).await.unwrap();
    assert_eq!(avv.slut, "2025-08-15");
    assert_eq!(foretag::hamta_foretag(&db_ef, ctx_ef.id()).await.unwrap().ar_borjar, 1);
}
