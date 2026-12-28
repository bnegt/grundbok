//! Mallen: bilderna, förhandsvisningen och att en utfärdad faktura behåller sitt utseende.

use std::io::Cursor;

use chrono::NaiveDate;
use grundbok_core::faktura::{self, Faktura, Fakturatexter, NyFakturaRad};
use grundbok_core::foretag::{self, NyttForetag, UppdateraMall};
use grundbok_core::{mall, pdf, Actor, Bolagsform, Db, FileStore, ForetagCtx, Metod};
use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};

async fn foretaget(db: &Db, anna: i64, namn: &str) -> ForetagCtx {
    let nytt = NyttForetag {
        namn: namn.into(),
        orgnr: "000000-0000".into(),
        form: Bolagsform::Ab,
        metod: Metod::Faktura,
        momsregistrerad: true,
        momsperiod: Some("kvartal".into()),
        ar_borjar: Some(1),
    };
    let f = foretag::skapa_foretag(db, anna, nytt).await.unwrap();
    ForetagCtx::new(f.id, Actor::new(anna, "anna", "test"))
}

async fn miljo() -> (Db, FileStore, tempfile::TempDir, ForetagCtx, ForetagCtx) {
    let db = Db::connect_memory().await.unwrap();
    let mapp = tempfile::tempdir().unwrap();
    let store = FileStore::new(mapp.path()).unwrap();
    let anna = foretag::skapa_anvandare(&db, "anna", "Anna", "", "ett-langt-losenord").await.unwrap();
    let ett = foretaget(&db, anna, "Mallbolaget AB").await;
    let tva = foretaget(&db, anna, "Grannbolaget AB").await;
    let uppgifter = foretag::UppdateraForetag {
        momsregnr: Some("SE000000000001".into()),
        adress: Some("Mallgatan 1".into()),
        postnr: Some("111 11".into()),
        ort: Some("Mallstad".into()),
        sate: Some("Mallstad".into()),
        bankgiro: Some("000-0000".into()),
        swish: Some("1230000000".into()),
        ..Default::default()
    };
    foretag::uppdatera_foretag(&db, &ett, &uppgifter).await.unwrap();
    (db, store, mapp, ett, tva)
}

/// En halvt genomskinlig ring på genomskinlig botten, eller en ljus sida med färgat band.
fn bild(bredd: u32, hojd: u32, format: ImageFormat) -> Vec<u8> {
    let b = RgbaImage::from_fn(bredd, hojd, |x, y| {
        if hojd > bredd {
            return if y < hojd / 10 { Rgba([70, 120, 90, 255]) } else { Rgba([250, 248, 240, 255]) };
        }
        let i = |v: u32, max: u32| (f64::from(v) - f64::from(max) / 2.0) / (f64::from(max) / 2.0);
        let avstand = i(x, bredd).hypot(i(y, hojd));
        if (0.6..1.0).contains(&avstand) { Rgba([200, 60, 20, 200]) } else { Rgba([0, 0, 0, 0]) }
    });
    let mut ut = Cursor::new(Vec::new());
    let b = DynamicImage::ImageRgba8(b);
    if format == ImageFormat::Jpeg { b.to_rgb8().write_to(&mut ut, format) } else { b.write_to(&mut ut, format) }.unwrap();
    ut.into_inner()
}

fn text(pdf: &[u8]) -> String {
    pdf.iter().map(|b| *b as char).collect()
}

/// Skriver PDF:en till mappen i `PDF_UT`, för att granskas med ögat.
fn spara(namn: &str, pdf: &[u8]) {
    if let Ok(mapp) = std::env::var("PDF_UT") {
        std::fs::write(format!("{mapp}/{namn}.pdf"), pdf).unwrap();
    }
}

#[tokio::test]
async fn bara_ratt_sorts_bilder_gar_att_ladda_upp() {
    let (_, store, _mapp, ctx, _) = miljo().await;
    for format in [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::WebP] {
        let fil = mall::spara_bild(&store, &ctx, "logotyp", &bild(300, 100, format)).unwrap();
        assert!(fil.starts_with(&format!("{}/mall/", ctx.id())) && fil.ends_with(".png"), "{fil}");
    }
    let fil = mall::spara_bild(&store, &ctx, "brevpapper", &bild(1600, 2263, ImageFormat::Png)).unwrap();
    let sparad = image::load_from_memory(&store.read_verified(&fil, None).unwrap()).unwrap();
    assert!(sparad.width() <= 1500 && sparad.height() <= 2130, "{}x{}", sparad.width(), sparad.height());

    for (falt, data, orsak) in [
        ("logotyp", b"GIF89a".to_vec(), "PNG, JPEG eller WebP"),
        ("logotyp", b"<svg onload='x'/>".to_vec(), "PNG, JPEG eller WebP"),
        ("brevpapper", b"%PDF-1.4".to_vec(), "PDF"),
        ("brevpapper", bild(300, 100, ImageFormat::Png), "A4"),
        ("val", bild(300, 100, ImageFormat::Png), "falt"),
    ] {
        let fel = mall::spara_bild(&store, &ctx, falt, &data).unwrap_err().to_string();
        assert!(fel.contains(orsak), "{falt}: {fel}");
    }
}

#[tokio::test]
async fn mallen_tar_bara_foretagets_egna_bilder_och_giltiga_varden() {
    let (db, store, _mapp, ett, tva) = miljo().await;
    let grannens = mall::spara_bild(&store, &tva, "logotyp", &bild(300, 100, ImageFormat::Png)).unwrap();
    let egen = mall::spara_bild(&store, &ett, "logotyp", &bild(300, 100, ImageFormat::Png)).unwrap();
    let underlag = format!("{}/underlag/2025/01/x.png", ett.id());
    for fil in [grannens.as_str(), "../hemligt.png", underlag.as_str()] {
        let andring = UppdateraMall { logotyp: Some(fil.into()), ..Default::default() };
        assert!(foretag::uppdatera_mall(&db, &ett, &andring).await.is_err(), "{fil}");
        assert!(mall::forhandsvisning(&db, &store, ett.id(), "faktura", &andring).await.is_err(), "{fil}");
    }
    for andring in [
        UppdateraMall { farg: Some("röd".into()), ..Default::default() },
        UppdateraMall { logotyp_bredd: Some(200), ..Default::default() },
        UppdateraMall { topp: Some(0), ..Default::default() },
        // En logotyp är inget brevpapper
        UppdateraMall { brevpapper: Some(egen.clone()), ..Default::default() },
    ] {
        assert!(foretag::uppdatera_mall(&db, &ett, &andring).await.is_err(), "{andring:?}");
    }

    let sparad = foretag::uppdatera_mall(&db, &ett, &UppdateraMall { logotyp: Some(egen.clone()), ..Default::default() }).await.unwrap();
    assert_eq!(sparad, foretag::hamta_mall(&db, ett.id()).await.unwrap());
    assert_eq!(sparad.logotyp, egen);
    let borta = foretag::uppdatera_mall(&db, &ett, &UppdateraMall { logotyp: Some(String::new()), ..Default::default() }).await.unwrap();
    assert_eq!(borta.logotyp, "");
}

#[tokio::test]
async fn forhandsvisningen_visar_det_osparade_och_sparar_inget() {
    let (db, store, _mapp, ctx, _) = miljo().await;
    let logotyp = mall::spara_bild(&store, &ctx, "logotyp", &bild(300, 100, ImageFormat::Png)).unwrap();
    let brevpapper = mall::spara_bild(&store, &ctx, "brevpapper", &bild(1240, 1754, ImageFormat::Png)).unwrap();
    let fore = foretag::hamta_mall(&db, ctx.id()).await.unwrap();
    let andring = UppdateraMall {
        logotyp: Some(logotyp),
        farg: Some("#1a5fb4".into()),
        fylld_tabell: Some(true),
        fot_text: Some("Öppet vardagar".into()),
        var_referens: Some("Anna Andersson".into()),
        faktura_inledning: Some("Tack för din beställning.".into()),
        faktura_avslut: Some("Välkommen åter!".into()),
        offert_rubrik: Some("Prisförslag".into()),
        ..Default::default()
    };
    for (slag, delar) in [
        ("faktura", &["Faktura 1234", "Tack f\u{f6}r din", "V\u{e4}lkommen \u{e5}ter!", "Anna Andersson", "Swish", "\u{d6}ppet vardagar"][..]),
        ("offert", &["Prisf\u{f6}rslag 1234", "Vi accepterar offerten"]),
        ("foljesedel", &["F\u{f6}ljesedel 1234", "Varorna \u{e4}r mottagna"]),
    ] {
        let pdf = mall::forhandsvisning(&db, &store, ctx.id(), slag, &andring).await.unwrap();
        spara(&format!("mall-{slag}"), &pdf);
        let t = text(&pdf);
        for del in delar.iter().chain(&["Exempelkunden AB", "/Logotyp Do", "/SMask", "0.102 0.373 0.706 rg"]) {
            assert!(t.contains(del), "{slag} saknar {del}");
        }
    }
    // På ett brevpapper utan sidfot står uppgifterna som en faktura måste ha ändå kvar
    let andring = UppdateraMall { brevpapper: Some(brevpapper), visa_fot: Some(false), visa_qr: Some(false), ..Default::default() };
    let pdf = mall::forhandsvisning(&db, &store, ctx.id(), "faktura", &andring).await.unwrap();
    spara("mall-brevpapper", &pdf);
    let t = text(&pdf);
    for del in ["/Brevpapper Do", "DCTDecode", "Mallbolaget AB", "SE000000000001", "Bankgiro: 000-0000"] {
        assert!(t.contains(del), "brevpapper saknar {del}");
    }
    assert!(!t.contains("Betala med Swish"));

    assert_eq!(fore, foretag::hamta_mall(&db, ctx.id()).await.unwrap());
    assert!(mall::forhandsvisning(&db, &store, ctx.id(), "kvitto", &UppdateraMall::default()).await.is_err());
}

#[tokio::test]
async fn en_utfardad_faktura_behaller_mallen_den_hade() {
    let (db, store, mapp, ctx, _) = miljo().await;
    let logotyp = mall::spara_bild(&store, &ctx, "logotyp", &bild(300, 100, ImageFormat::Png)).unwrap();
    let andring = UppdateraMall { logotyp: Some(logotyp.clone()), faktura_avslut: Some("Gamla hälsningen".into()), ..Default::default() };
    foretag::uppdatera_mall(&db, &ctx, &andring).await.unwrap();
    let kund = faktura::skapa_kund(&db, &ctx, "Köparen AB", "Köpgatan 2", "Köpstad", "").await.unwrap();
    let rader = [NyFakturaRad {
        beskrivning: "Arbete".into(),
        antal_tusendelar: 1000,
        enhet: "tim".into(),
        apris_ore: 100_000,
        momssats: 25,
        extern_artikel_ref: String::new(),
    }];
    let utkast = faktura::skapa_utkast_med_texter(&db, &ctx, kund.id, 30, &rader, &Fakturatexter::default()).await.unwrap();
    let utfardad = faktura::utfarda(&db, &ctx, utkast.id, NaiveDate::from_ymd_opt(2025, 3, 1).unwrap()).await.unwrap();
    let andring = UppdateraMall { logotyp: Some(String::new()), faktura_avslut: Some("Nya hälsningen".into()), ..Default::default() };
    foretag::uppdatera_mall(&db, &ctx, &andring).await.unwrap();

    let foretag = foretag::hamta_foretag(&db, ctx.id()).await.unwrap();
    let skriv_ut = |f: Faktura| {
        let (db, store, foretag, kund) = (&db, &store, &foretag, &kund);
        async move {
            let u = mall::utseende(db, store, foretag.id, "faktura", f.nummer, f.kopia.as_deref()).await.unwrap();
            text(&pdf::faktura_pdf(foretag, kund, &f, &[], &u).unwrap())
        }
    };
    let gammal = skriv_ut(utfardad.clone()).await;
    assert!(gammal.contains("Gamla") && gammal.contains("/Logotyp Do") && !gammal.contains("Nya h"));
    let nytt = skriv_ut(utkast).await;
    assert!(nytt.contains("Nya") && !nytt.contains("/Logotyp Do"));
    // En faktura från före mallen sparades får standardmallen, inte dagens
    let utan = skriv_ut(Faktura { kopia: Some("{}".into()), ..utfardad.clone() }).await;
    assert!(!utan.contains("Nya h") && !utan.contains("Gamla"));
    // Går logotypen inte att läsa skrivs fakturan ut med namnet i stället
    std::fs::remove_file(mapp.path().join(&logotyp)).unwrap();
    let utan_bild = skriv_ut(utfardad).await;
    assert!(utan_bild.contains("Gamla") && !utan_bild.contains("/Logotyp Do") && utan_bild.contains("Mallbolaget AB"));
}
