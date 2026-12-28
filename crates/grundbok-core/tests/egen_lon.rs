//! Tester för egen lön i aktiebolag med en anställd (#311).

use chrono::NaiveDate;
use grundbok_core::egen_lon::{
    self, agi_sista_dag, berakna_arbetsgivaravgift, BokforLon, SparaAnstalld,
};
use grundbok_core::foretag::{self, NyttForetag};
use grundbok_core::{modul, pdf, tjanst, Actor, Bolagsform, Db, ForetagCtx, Metod, Ore};

fn dag(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap()
}

async fn miljo(form: Bolagsform) -> (Db, ForetagCtx) {
    let db = Db::connect_memory().await.unwrap();
    let uid = foretag::skapa_anvandare(&db, "eva", "Eva Test", "eva@example.se", "hemligt123")
        .await
        .unwrap();
    let f = foretag::skapa_foretag(
        &db,
        uid,
        NyttForetag {
            namn: "Solo AB".into(),
            orgnr: "559111-3110".into(),
            form,
            metod: Metod::Faktura,
            momsregistrerad: true,
            momsperiod: Some("kvartal".into()),
            ar_borjar: Some(1),
        },
    )
    .await
    .unwrap();
    (db, ForetagCtx::new(f.id, Actor::new(uid, "eva", "test")))
}

#[test]
fn arbetsgivaravgift_alla_grupper_och_avrundning_enligt_skatteverket() {
    // 2026 ordinarie (31,42 %): 40 000 kr -> 12 568 kr; 33 333 kr -> floor(10 473,2286) = 10 473 kr
    assert_eq!(berakna_arbetsgivaravgift(2026, 5, 1985, Ore(4_000_000)).unwrap().0, Ore(1_256_800));
    assert_eq!(berakna_arbetsgivaravgift(2026, 5, 1985, Ore(3_333_300)).unwrap().0, Ore(1_047_300));

    // 2026 äldre (född 1938–1958 -> 10,21 %): 30 000 kr -> 3 063 kr
    assert_eq!(berakna_arbetsgivaravgift(2026, 5, 1958, Ore(3_000_000)).unwrap().0, Ore(306_300));
    // Född 1959 i 2026 har full avgift 31,42 %, men i 2027 ålderspensionsavgift 10,21 %
    assert_eq!(berakna_arbetsgivaravgift(2026, 5, 1959, Ore(3_000_000)).unwrap().0, Ore(942_600));
    assert_eq!(berakna_arbetsgivaravgift(2027, 5, 1959, Ore(3_000_000)).unwrap().0, Ore(306_300));

    // Född 1937 eller tidigare -> 0 %
    assert_eq!(berakna_arbetsgivaravgift(2026, 5, 1937, Ore(3_000_000)).unwrap().0, Ore::ZERO);
    assert_eq!(berakna_arbetsgivaravgift(2027, 5, 1935, Ore(3_000_000)).unwrap().0, Ore::ZERO);

    // 2026 unga (född 2003–2007, april–december): 20,81 % upp till 25 000 kr, 31,42 % över
    // Mars 2026: ännu ingen nedsättning -> full 31,42 % (25 000 kr -> 7 855 kr)
    assert_eq!(berakna_arbetsgivaravgift(2026, 3, 2005, Ore(2_500_000)).unwrap().0, Ore(785_500));
    // April 2026 vid exakt 25 000 kr: floor(25 000 * 0.2081) = floor(5202.50) = 5 202 kr
    assert_eq!(berakna_arbetsgivaravgift(2026, 4, 2005, Ore(2_500_000)).unwrap().0, Ore(520_200));
    // April 2026 vid 35 000 kr: floor(25 000 * 0.2081) + floor(10 000 * 0.3142) = 5 202 + 3 142 = 8 344 kr
    assert_eq!(berakna_arbetsgivaravgift(2026, 4, 2005, Ore(3_500_000)).unwrap().0, Ore(834_400));

    // 2027 unga (född 2004–2008, januari–september): 20,81 % t.o.m. september, full från oktober
    assert_eq!(berakna_arbetsgivaravgift(2027, 9, 2008, Ore(2_500_000)).unwrap().0, Ore(520_200));
    assert_eq!(berakna_arbetsgivaravgift(2027, 10, 2008, Ore(2_500_000)).unwrap().0, Ore(785_500));

    // År utan satser nekas (gissar aldrig)
    assert!(berakna_arbetsgivaravgift(2025, 6, 1985, Ore(3_000_000)).is_err());
    assert!(berakna_arbetsgivaravgift(2028, 1, 1985, Ore(3_000_000)).is_err());

    // AGI sista dag: normalt den 12:e månaden efter (17:e för jan/aug, flyttad från helg)
    assert_eq!(agi_sista_dag(2026, 4), dag(2026, 5, 12)); // tisdag
    assert_eq!(agi_sista_dag(2026, 7), dag(2026, 8, 17)); // måndag (augusti = 17:e)
    assert_eq!(agi_sista_dag(2026, 12), dag(2027, 1, 18)); // 17 jan 2027 är söndag -> måndag 18:e
}

#[tokio::test]
async fn egen_lon_bokforing_skatt_agi_pdf_rattelse_och_begransningar() {
    let (db, ctx) = miljo(Bolagsform::Ab).await;

    // 1. Spara enda anställd
    let a = egen_lon::spara_anstalld(
        &db,
        &ctx,
        &SparaAnstalld {
            namn: "Eva Ägare".into(),
            fodelsedatum: dag(1985, 6, 15),
            manadslon_ore: Ore(4_000_000),
            skatteavdrag_ore: Ore(1_000_000),
            ny_person: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(a.namn, "Eva Ägare");

    // En andra person nekas med hänvisning till grundbok_lon
    let fel_ny = egen_lon::spara_anstalld(
        &db,
        &ctx,
        &SparaAnstalld {
            namn: "Kalle Två".into(),
            fodelsedatum: dag(1990, 1, 1),
            manadslon_ore: Ore(3_000_000),
            skatteavdrag_ore: Ore(700_000),
            ny_person: true,
        },
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(fel_ny.contains("grundbok_lon"), "{fel_ny}");

    // 2. Provkör och bokför maj 2026
    let lon_maj = BokforLon {
        ar: 2026,
        manad: 5,
        utbetalningsdag: dag(2026, 5, 25),
        brutto_ore: None,
        skatt_ore: None,
        bankkonto: None,
    };
    let prov = egen_lon::provkor_egen_lon(&db, &ctx, &lon_maj).await.unwrap();
    assert_eq!(prov.rader.len(), 5);
    let (post, ver) = egen_lon::bokfor_egen_lon(&db, &ctx, &lon_maj).await.unwrap();
    assert_eq!(post.brutto_ore, 4_000_000);
    assert_eq!(post.skatt_ore, 1_000_000);
    assert_eq!(post.netto_ore, 3_000_000);
    assert_eq!(post.arbetsgivaravgift_ore, 1_256_800);
    assert!(ver.rader.iter().any(|r| r.konto_id == 7220 && r.ore == 4_000_000));
    assert!(ver.rader.iter().any(|r| r.konto_id == 2710 && r.ore == -1_000_000));
    assert!(ver.rader.iter().any(|r| r.konto_id == 1930 && r.ore == -3_000_000));
    assert!(ver.rader.iter().any(|r| r.konto_id == 7510 && r.ore == 1_256_800));
    assert!(ver.rader.iter().any(|r| r.konto_id == 2731 && r.ore == -1_256_800));

    // Lön och födelsedatum döljs i ändringsloggen
    let andringar: Vec<(String,)> = sqlx::query_as("SELECT falt FROM andring WHERE slag IN ('Anställd', 'Löneutbetalning')")
        .fetch_all(db.pool())
        .await
        .unwrap();
    for (falt,) in &andringar {
        assert!(!falt.contains("1985-06-15"), "födelsedatum får inte stå i ändringsloggen: {falt}");
        assert!(!falt.contains("4000000"), "bruttolön får inte stå i ändringsloggen: {falt}");
    }

    // Samma månad två gånger nekas
    assert!(egen_lon::bokfor_egen_lon(&db, &ctx, &lon_maj).await.is_err());

    // AGI-underlag och PDF-lönebesked
    let ov = egen_lon::oversikt(&db, ctx.id()).await.unwrap();
    assert_eq!(ov.agi.len(), 1);
    assert_eq!(ov.agi[0].ruta_011_kr, 40_000);
    assert_eq!(ov.agi[0].ruta_001_kr, 10_000);
    assert_eq!(ov.agi[0].ruta_487_kr, 12_568);
    assert_eq!(ov.agi[0].ruta_497_kr, 10_000);
    assert_eq!(ov.agi[0].summa_att_betala_kr, 22_568);

    let besked = egen_lon::hamta_lonebesked(&db, ctx.id(), post.id).await.unwrap();
    let pdf_bytes = pdf::lonebesked_pdf(&besked);
    assert!(pdf_bytes.starts_with(b"%PDF-1.4"));

    // 3. För över 2710 och 2731 till skattekontot 1630
    let skatt_ver = egen_lon::bokfor_loneskatt(&db, &ctx, post.id, dag(2026, 6, 12)).await.unwrap();
    assert!(skatt_ver.rader.iter().any(|r| r.konto_id == 2710 && r.ore == 1_000_000));
    assert!(skatt_ver.rader.iter().any(|r| r.konto_id == 2731 && r.ore == 1_256_800));
    assert!(skatt_ver.rader.iter().any(|r| r.konto_id == 1630 && r.ore == -2_256_800));
    // Kan inte föras över igen
    assert!(egen_lon::bokfor_loneskatt(&db, &ctx, post.id, dag(2026, 6, 12)).await.is_err());

    // 4. Efter rättelse av löneverifikationen kan månaden bokföras igen
    tjanst::ratta(&db, &ctx, ver.verifikation.id, Some(dag(2026, 5, 26)), None, None)
        .await
        .unwrap();
    let (post2, _) = egen_lon::bokfor_egen_lon(&db, &ctx, &lon_maj).await.unwrap();
    assert_ne!(post2.id, post.id);

    // 5. När lönepluginet grundbok_lon är aktivt nekas ny bokföring men historiken syns
    modul::registrera_extern(&db, &ctx, "grundbok_lon", "1.0.0", "Löneplugin", "http://127.0.0.1:9100").await.unwrap();
    let lon_juni = BokforLon {
        ar: 2026,
        manad: 6,
        utbetalningsdag: dag(2026, 6, 25),
        brutto_ore: None,
        skatt_ore: None,
        bankkonto: None,
    };
    let fel_plugin = egen_lon::bokfor_egen_lon(&db, &ctx, &lon_juni).await.unwrap_err().to_string();
    assert!(fel_plugin.contains("grundbok_lon"), "{fel_plugin}");
    let ov_efter = egen_lon::oversikt(&db, ctx.id()).await.unwrap();
    assert!(ov_efter.loneplugin_aktivt);
    assert!(!ov_efter.utbetalningar.is_empty());

    // 6. Andra bolagsformer (enskild firma) nekas
    let (db_ef, ctx_ef) = miljo(Bolagsform::Enskild).await;
    assert!(egen_lon::spara_anstalld(
        &db_ef,
        &ctx_ef,
        &SparaAnstalld {
            namn: "Per".into(),
            fodelsedatum: dag(1980, 1, 1),
            manadslon_ore: Ore(3_000_000),
            skatteavdrag_ore: Ore(700_000),
            ny_person: false,
        },
    )
    .await
    .is_err());
}
