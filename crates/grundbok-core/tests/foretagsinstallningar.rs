//! Ändringar av företagets inställningar som inte får påverka andra företag eller redan bokförda uppgifter.

use chrono::NaiveDate;
use grundbok_core::faktura::{self, NyFakturaRad};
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
    sqlx::query("INSERT INTO konto (nummer, namn, kategori, momskod, aktiv, egen) VALUES (?, ?, 'Hemlig kategori', '48', 1, 1)")
        .bind(i64::from(konto))
        .bind(namn)
        .execute(db.pool())
        .await
        .unwrap();
    sqlx::query("INSERT INTO kontoval (foretag_id, konto_id, namn, kategori, momskod, aktiv) VALUES (?, ?, ?, 'Hemlig kategori', '48', 1)")
        .bind(ctx.id())
        .bind(i64::from(konto))
        .bind(namn)
        .execute(db.pool())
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
    let ar: grundbok_core::foretag::Rakenskapsar = sqlx::query_as("SELECT * FROM rakenskapsar WHERE foretag_id = ?")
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
    sqlx::query("UPDATE konto SET egen = 0 WHERE nummer = 5999").execute(db.pool()).await.unwrap();
    boka(&db, &annat, &[(5999, 10_000), (1930, -10_000)]).await.unwrap();
    sqlx::query("UPDATE konto SET egen = 1 WHERE nummer = 5999").execute(db.pool()).await.unwrap();

    let deras = foretag::alla_konton(&db, annat.id()).await.unwrap();
    assert_eq!((deras[&5999].namn.as_str(), deras[&5999].kategori.as_str()), ("Eget konto 5999", ""));
}
