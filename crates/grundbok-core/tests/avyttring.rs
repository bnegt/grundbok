//! Försäljning och utrangering av inventarier, och uppgifterna på utfärdade fakturor.

use chrono::NaiveDate;
use grundbok_core::faktura::{self, Kund, NyFakturaRad, UppdateraKund};
use grundbok_core::foretag::{self, Foretag, NyttForetag, Rakenskapsar, UppdateraForetag};
use grundbok_core::inventarier::{self, Avyttring, Inventarie};
use grundbok_core::tjanst::{self, NyRad, NyVerifikation};
use grundbok_core::{planenlig, Actor, Bolagsform, Db, ForetagCtx, Metod, Ore};

fn dag(ar: i32, manad: u32, dag: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(ar, manad, dag).unwrap()
}

async fn miljo(form: Bolagsform) -> (Db, ForetagCtx) {
    let db = Db::connect_memory().await.unwrap();
    let uid = foretag::skapa_anvandare(&db, "eva", "Eva Test", "eva@example.se", "hemligt123").await.unwrap();
    let nytt = NyttForetag {
        namn: "Maskinfirman".into(),
        orgnr: "559111-2233".into(),
        form,
        metod: Metod::Faktura,
        momsregistrerad: true,
        momsperiod: Some("ar".into()),
        ar_borjar: Some(1),
    };
    let f = foretag::skapa_foretag(&db, uid, nytt).await.unwrap();
    (db, ForetagCtx::new(f.id, Actor::new(uid, "eva", "test")))
}

/// Köper en maskin för 100 000 kr utan moms i januari 2025, med fem års användningstid.
async fn kop(db: &Db, ctx: &ForetagCtx) -> (Inventarie, Rakenskapsar) {
    let ver = NyVerifikation {
        datum: dag(2025, 1, 2),
        text: "Maskin".into(),
        motpart: "Maskinhandlaren".into(),
        hanvisning: String::new(),
        kalla: "manuell".into(),
        rader: vec![
            NyRad { konto: 1220, ore: Ore(10_000_000) },
            NyRad { konto: 1930, ore: Ore(-10_000_000) },
        ],
        rattar_id: None,
        i_last_period: false,
    };
    let v = tjanst::bokfor(db, ctx, &ver).await.unwrap();
    let ar = sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ?")
        .bind(v.verifikation.ar_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    let inv = inventarier::skapa_inventarie(db, ctx, "Maskin", 1220, dag(2025, 1, 2), Ore(10_000_000), Some(5), "")
        .await
        .unwrap();
    (inv, ar)
}

fn sald(datum: NaiveDate, ersattning: i64, moms: i64) -> Avyttring {
    Avyttring {
        slag: "sald".into(),
        datum,
        ersattning_ore: Ore(ersattning),
        moms_ore: Ore(moms),
        betalkonto: 1930,
        motpart: "Köparen AB".into(),
    }
}

fn skrotad(datum: NaiveDate) -> Avyttring {
    Avyttring { slag: "utrangerad".into(), ..sald(datum, 0, 0) }
}

async fn saldo(db: &Db, konto: i64) -> i64 {
    let (s,): (i64,) = sqlx::query_as("SELECT COALESCE(SUM(ore), 0) FROM verifikationrad WHERE konto_id = ?")
        .bind(konto)
        .fetch_one(db.pool())
        .await
        .unwrap();
    s
}

async fn hamta(db: &Db, id: i64) -> Inventarie {
    sqlx::query_as("SELECT * FROM inventarie WHERE id = ?").bind(id).fetch_one(db.pool()).await.unwrap()
}

#[tokio::test]
async fn enskild_firma_kan_skriva_av_efter_forsaljning_och_utrangering() {
    for (avyttring, kostnad) in [(sald(dag(2025, 6, 1), 4_000_000, 1_000_000), 6_000_000), (skrotad(dag(2025, 6, 1)), 10_000_000)] {
        let (db, ctx) = miljo(Bolagsform::Enskild).await;
        let (inv, ar) = kop(&db, &ctx).await;
        let (efter, ver) = inventarier::avyttra(&db, &ctx, inv.id, &avyttring).await.unwrap();
        assert_eq!(ver.is_some(), avyttring.slag == "sald");
        assert_eq!(efter.avgang, avyttring.slag);
        let underlag = inventarier::berakna(&db, &ar, 12).await.unwrap();
        assert_eq!(underlag.skillnad, Ore::ZERO, "förteckningen ska stämma med kontona");
        inventarier::bokfor_avskrivning(&db, &ctx, &ar, "huvud", 12).await.unwrap();
        assert_eq!(saldo(&db, 1220).await + saldo(&db, 1229).await, 0, "inget värde kvar");
        assert_eq!(saldo(&db, 7832).await, kostnad);
        assert_eq!(saldo(&db, 7973).await, 0);
    }
}

#[tokio::test]
async fn aktiebolag_bokfor_vinst_eller_forlust_mot_det_avskrivna_vardet() {
    let (db, ctx) = miljo(Bolagsform::Ab).await;
    let (inv, ar) = kop(&db, &ctx).await;
    let forsaljning = sald(dag(2026, 3, 1), 7_000_000, 1_750_000);
    let fel = inventarier::avyttra(&db, &ctx, inv.id, &forsaljning).await.unwrap_err();
    assert!(fel.to_string().contains("avskrivningen"), "{fel}");

    planenlig::bokfor_ar(&db, &ctx, &ar, false).await.unwrap();
    // Bokfört värde 80 000 kr, såld för 70 000 kr
    inventarier::avyttra(&db, &ctx, inv.id, &forsaljning).await.unwrap();
    assert_eq!(saldo(&db, 7973).await, 1_000_000);
    assert_eq!(saldo(&db, 1220).await, 0);
    assert_eq!(saldo(&db, 1229).await, 0);
    assert_eq!(saldo(&db, 2611).await, -1_750_000);
}

#[tokio::test]
async fn vand_avskrivning_raknas_inte_med_vid_forsaljning_samma_ar() {
    let (db, ctx) = miljo(Bolagsform::Ab).await;
    let (inv, ar) = kop(&db, &ctx).await;
    let avskrivning = planenlig::bokfor_ar(&db, &ctx, &ar, false).await.unwrap();
    let forsaljning = sald(dag(2025, 12, 1), 9_000_000, 0);
    assert!(inventarier::avyttra(&db, &ctx, inv.id, &forsaljning).await.is_err(), "avskrivningen är bokförd");
    tjanst::ratta(&db, &ctx, avskrivning.verifikation.id, Some(dag(2025, 12, 31)), None, None).await.unwrap();
    inventarier::avyttra(&db, &ctx, inv.id, &forsaljning).await.unwrap();
    assert_eq!(saldo(&db, 7973).await, 1_000_000);
    assert_eq!(saldo(&db, 1229).await, 0);
}

#[tokio::test]
async fn avyttring_gar_att_angra() {
    for form in [Bolagsform::Enskild, Bolagsform::Ab] {
        let (db, ctx) = miljo(form).await;
        let (inv, _) = kop(&db, &ctx).await;
        for avyttring in [sald(dag(2025, 6, 1), 4_000_000, 1_000_000), skrotad(dag(2025, 6, 1))] {
            inventarier::avyttra(&db, &ctx, inv.id, &avyttring).await.unwrap();
            let efter = inventarier::angra_avyttring(&db, &ctx, inv.id).await.unwrap();
            assert!(efter.avgang.is_empty() && efter.avgang_datum.is_none() && efter.avgang_ver_id.is_none());
            assert_eq!(saldo(&db, 1220).await, 10_000_000);
            assert_eq!(saldo(&db, 1930).await, -10_000_000);
        }
        // Att vända verifikationen direkt ger samma sak, men den får inte ersättas med andra rader
        let (_, ver) = inventarier::avyttra(&db, &ctx, inv.id, &sald(dag(2025, 6, 1), 4_000_000, 0)).await.unwrap();
        let id = ver.unwrap().verifikation.id;
        let nya = vec![NyRad { konto: 1930, ore: Ore(1) }, NyRad { konto: 1220, ore: Ore(-1) }];
        assert!(tjanst::ratta(&db, &ctx, id, Some(dag(2025, 6, 1)), Some(nya), None).await.is_err());
        assert_eq!(hamta(&db, inv.id).await.avgang, "sald");
        tjanst::ratta(&db, &ctx, id, Some(dag(2025, 6, 1)), None, None).await.unwrap();
        assert_eq!(hamta(&db, inv.id).await.avgang, "");
    }
}

#[tokio::test]
async fn orimliga_avyttringar_nekas() {
    let (db, ctx) = miljo(Bolagsform::Enskild).await;
    let (inv, _) = kop(&db, &ctx).await;
    let bas = sald(dag(2025, 6, 1), 4_000_000, 1_000_000);
    for (fall, a) in [
        ("såld utan ersättning", Avyttring { ersattning_ore: Ore(0), moms_ore: Ore(0), ..bas.clone() }),
        ("för hög moms", Avyttring { moms_ore: Ore(2_000_000), ..bas.clone() }),
        ("inventariekonto som betalkonto", Avyttring { betalkonto: 1220, ..bas.clone() }),
        ("kostnadskonto som betalkonto", Avyttring { betalkonto: 5010, ..bas.clone() }),
        ("moms på redan bokförd försäljning", Avyttring { betalkonto: 3970, ..bas.clone() }),
        ("före köpet", Avyttring { datum: dag(2025, 1, 1), ..bas.clone() }),
        ("okänt slag", Avyttring { slag: "borta".into(), ..bas.clone() }),
    ] {
        assert!(inventarier::provkor_avyttra(&db, &ctx, inv.id, &a).await.is_err(), "{fall}");
        assert!(inventarier::avyttra(&db, &ctx, inv.id, &a).await.is_err(), "{fall}");
    }
    assert_eq!(hamta(&db, inv.id).await.avgang, "");
}

#[tokio::test]
async fn utfardad_faktura_behaller_uppgifterna_nar_kund_och_foretag_andras() {
    let (db, ctx) = miljo(Bolagsform::Enskild).await;
    let foretag = UppdateraForetag { bankgiro: Some("111-1111".into()), ..Default::default() };
    foretag::uppdatera_foretag(&db, &ctx, &foretag).await.unwrap();
    let kund = faktura::skapa_kund(&db, &ctx, "Kund AB", "Gamla vägen 1", "Lund", "").await.unwrap();
    let rad = NyFakturaRad {
        beskrivning: "Arbete".into(),
        antal_tusendelar: 1000,
        enhet: "tim".into(),
        apris_ore: 100_000,
        momssats: 25,
        extern_artikel_ref: String::new(),
    };
    let u = faktura::skapa_utkast(&db, &ctx, kund.id, 30, &[rad]).await.unwrap();
    let f = faktura::utfarda(&db, &ctx, u.id, dag(2025, 3, 10)).await.unwrap();

    let andring = UppdateraKund {
        adress: Some("Nya vägen 2".into()),
        postnr: Some("111 11".into()),
        ort: Some("Malmö".into()),
        ..Default::default()
    };
    faktura::uppdatera_kund(&db, &ctx, kund.id, &andring).await.unwrap();
    let foretag = UppdateraForetag { bankgiro: Some("222-2222".into()), ..Default::default() };
    foretag::uppdatera_foretag(&db, &ctx, &foretag).await.unwrap();

    let nu_f: Foretag = sqlx::query_as("SELECT * FROM foretag").fetch_one(db.pool()).await.unwrap();
    let nu_k: Kund = sqlx::query_as("SELECT * FROM kund").fetch_one(db.pool()).await.unwrap();
    let (sf, sk) = faktura::uppgifter_vid_utfardandet(nu_f.clone(), nu_k.clone(), f.kopia.as_deref());
    assert_eq!(sf.bankgiro, "111-1111");
    assert_eq!((sk.adress.as_str(), sk.postnr.as_str(), sk.ort.as_str()), ("Gamla vägen 1", "", "Lund"));

    // Äldre kopia utan postnummer: namnet från kopian, men adressen hel från i dag
    let gammal = r#"{"foretag":{"namn":"Gamla firman"},"kund":{"namn":"Gamla kunden","adress":"Gamla vägen 1","ort":"Lund"}}"#;
    let (sf, sk) = faktura::uppgifter_vid_utfardandet(nu_f, nu_k, Some(gammal));
    assert_eq!((sf.namn.as_str(), sf.bankgiro.as_str()), ("Gamla firman", "222-2222"));
    assert_eq!((sk.namn.as_str(), sk.adress.as_str(), sk.ort.as_str()), ("Gamla kunden", "Nya vägen 2", "Malmö"));

    // Loggen visar bara det som ändrats
    let (logg,): (String,) = sqlx::query_as(
        "SELECT falt FROM andring WHERE slag = 'Kund' AND handling = 'andrad' ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert!(logg.contains("Gamla vägen 1") && logg.contains("Nya vägen 2") && !logg.contains("epost"), "{logg}");
}

async fn last_till_arets_slut(db: &Db, ctx: &ForetagCtx) {
    grundbok_core::moms::bokfor_period(db, ctx, dag(2025, 1, 1), dag(2025, 12, 31)).await.unwrap();
}

#[tokio::test]
async fn avskrivningen_kan_angras_och_goras_om_aven_nar_momsen_ar_last() {
    let (db, ctx) = miljo(Bolagsform::Ab).await;
    let (inv, ar) = kop(&db, &ctx).await;
    let historik = || async {
        let (h,): (String,) =
            sqlx::query_as("SELECT avskrivningar FROM inventarie WHERE id = ?").bind(inv.id).fetch_one(db.pool()).await.unwrap();
        h
    };
    assert!(inventarier::angra_avskrivning(&db, &ctx, ar.id).await.is_err(), "inget är bokfört");
    last_till_arets_slut(&db, &ctx).await;
    planenlig::bokfor_ar(&db, &ctx, &ar, false).await.unwrap();
    assert_eq!(historik().await, format!(r#"{{"{}":2000000}}"#, ar.id));
    let vandning = inventarier::angra_avskrivning(&db, &ctx, ar.id).await.unwrap();
    assert_eq!(vandning.verifikation.datum, "2025-12-31");
    assert_eq!(historik().await, "{}");

    let andring = inventarier::UppdateraInventarie { anvandningstid: Some(10), ..Default::default() };
    inventarier::uppdatera_inventarie(&db, &ctx, inv.id, &andring).await.unwrap();
    planenlig::bokfor_ar(&db, &ctx, &ar, false).await.unwrap();
    assert_eq!(historik().await, format!(r#"{{"{}":1000000}}"#, ar.id));
    assert!(planenlig::bokfor_ar(&db, &ctx, &ar, false).await.is_err());
    assert!(inventarier::valj_utan_avskrivning(&db, &ctx, ar.id, true).await.is_err(), "bolag skriver av enligt plan");
}

#[tokio::test]
async fn inventarie_kan_tas_bort_tills_det_ingar_i_en_avskrivning() {
    let (db, ctx) = miljo(Bolagsform::Enskild).await;
    let (inv, ar) = kop(&db, &ctx).await;
    let ny = |namn: &'static str| {
        inventarier::skapa_inventarie(&db, &ctx, namn, 1220, dag(2025, 2, 1), Ore(5_000_000), None, "")
    };
    let dubblett = ny("Dubblett").await.unwrap();
    assert!(inventarier::bokfor_avskrivning(&db, &ctx, &ar, "huvud", 12).await.is_err(), "förteckningen stämmer inte");
    inventarier::ta_bort_inventarie(&db, &ctx, dubblett.id).await.unwrap();
    inventarier::bokfor_avskrivning(&db, &ctx, &ar, "huvud", 12).await.unwrap();
    let fel = inventarier::ta_bort_inventarie(&db, &ctx, inv.id).await.unwrap_err().to_string();
    assert!(fel.contains("avskrivning"), "{fel}");
    // Ett inventarie som lades in efter avskrivningen ingår inte i den
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let sent = ny("Sent").await.unwrap();
    inventarier::ta_bort_inventarie(&db, &ctx, sent.id).await.unwrap();

    inventarier::angra_avskrivning(&db, &ctx, ar.id).await.unwrap();
    let hinder = || async {
        let h = grundbok_core::bokslut::arsavslut_hinder(&db, ctx.id(), ar.id).await.unwrap();
        h.iter().any(|h| h.contains("avskrivning"))
    };
    assert!(hinder().await);
    inventarier::valj_utan_avskrivning(&db, &ctx, ar.id, true).await.unwrap();
    assert!(!hinder().await);
    assert!(inventarier::bokfor_avskrivning(&db, &ctx, &ar, "full", 12).await.is_err());

    inventarier::avyttra(&db, &ctx, inv.id, &sald(dag(2025, 6, 1), 100_000, 0)).await.unwrap();
    assert!(inventarier::ta_bort_inventarie(&db, &ctx, inv.id).await.is_err(), "sålt");
}

#[tokio::test]
async fn aldre_inventarie_skrivs_bara_av_med_det_som_ar_kvar() {
    let (db, ctx) = miljo(Bolagsform::Ab).await;
    let (_, ar) = kop(&db, &ctx).await;
    let aldre = |avskrivet| {
        inventarier::skapa_aldre_inventarie(&db, &ctx, "Gammal", 1220, dag(2021, 1, 1), Ore(1_000_000), Some(5), "", Ore(avskrivet))
    };
    assert!(aldre(1_000_001).await.is_err());
    assert!(aldre(-1).await.is_err());
    let inv = aldre(900_000).await.unwrap();
    let plan = planenlig::berakna(&db, &ar).await.unwrap();
    let rad = plan.rader.iter().find(|r| r.inventarie_id == inv.id).unwrap();
    assert_eq!((rad.fore, rad.arets, rad.kvarvarde), (Ore(900_000), Ore(100_000), Ore(0)));

    let (db, ctx) = miljo(Bolagsform::Enskild).await;
    let fel = inventarier::skapa_aldre_inventarie(&db, &ctx, "Gammal", 1220, dag(2021, 1, 1), Ore(1_000_000), None, "", Ore(5)).await;
    assert!(fel.unwrap_err().to_string().contains("ingående balansen"));
}

#[tokio::test]
async fn underlag_kopplas_till_inventarium_blir_bilaga_och_loggas() {
    use grundbok_core::filstore::FileStore;
    use grundbok_core::inventarier::UppdateraInventarie;
    use grundbok_core::{underlag, Fel};

    let (db, ctx) = miljo(Bolagsform::Ab).await;
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::new(dir.path()).unwrap();

    // Två fakturor i samma företag + en i ett annat företag
    let u1 = underlag::spara(&db, &store, &ctx, "maskin1.pdf", "application/pdf", b"%PDF-1.4 maskin 1")
        .await
        .unwrap();
    let u2 = underlag::spara(&db, &store, &ctx, "maskin2.pdf", "application/pdf", b"%PDF-1.4 maskin 2")
        .await
        .unwrap();
    let f2 = foretag::skapa_foretag(
        &db,
        ctx.actor.user_id,
        NyttForetag {
            namn: "Annat AB".into(),
            orgnr: "559111-9999".into(),
            form: Bolagsform::Ab,
            metod: Metod::Faktura,
            momsregistrerad: true,
            momsperiod: Some("ar".into()),
            ar_borjar: Some(1),
        },
    )
    .await
    .unwrap();
    let ctx2 = ForetagCtx::new(f2.id, ctx.actor.clone());
    let u_annat = underlag::spara(&db, &store, &ctx2, "annat.pdf", "application/pdf", b"%PDF-1.4 annat")
        .await
        .unwrap();

    // 1. Underlag från annat företag nekas vid skapande
    let fel_skapa = inventarier::skapa_inventarie_med_underlag(
        &db, &ctx, "Svarv", 1220, dag(2024, 5, 1), Ore(5_000_000), Some(5), "", Ore::ZERO, Some(u_annat.id),
    )
    .await;
    assert!(matches!(fel_skapa, Err(Fel::Saknas(_))));

    // 2. Koppla u1 när inventariet skapas -> u1 får status bilaga och ingen verifikation skapas
    let inv = inventarier::skapa_inventarie_med_underlag(
        &db, &ctx, "Svarv", 1220, dag(2024, 5, 1), Ore(5_000_000), Some(5), "", Ore::ZERO, Some(u1.id),
    )
    .await
    .unwrap();
    assert_eq!(inv.underlag_id, Some(u1.id));
    let (status1,): (String,) = sqlx::query_as("SELECT status FROM underlag WHERE id = ?")
        .bind(u1.id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(status1, "bilaga");
    let (antal_ver,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM verifikation")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(antal_ver, 0, "koppling till inventarium bokför inget");

    // 3. Uppdatering utan underlag_id behåller kopplingen
    let inv_behall = inventarier::uppdatera_inventarie(
        &db,
        &ctx,
        inv.id,
        &UppdateraInventarie { anteckning: Some("Serienr 42".into()), ..Default::default() },
    )
    .await
    .unwrap();
    assert_eq!(inv_behall.underlag_id, Some(u1.id));

    // 4. Byt koppling till u2 -> u2 blir bilaga och bytet syns i ändringsloggen
    let inv_bytt = inventarier::uppdatera_inventarie(
        &db,
        &ctx,
        inv.id,
        &UppdateraInventarie { underlag_id: Some(Some(u2.id)), ..Default::default() },
    )
    .await
    .unwrap();
    assert_eq!(inv_bytt.underlag_id, Some(u2.id));
    let (status2,): (String,) = sqlx::query_as("SELECT status FROM underlag WHERE id = ?")
        .bind(u2.id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(status2, "bilaga");
    let andringar = db.lista_andringar(ctx.id(), Some("Inventarie"), Some(10), None).await.unwrap();
    assert!(
        andringar.iter().any(|a| a.falt.contains("underlag_id")),
        "ändringen av underlag_id ska synas i ändringsloggen: {andringar:?}"
    );

    // 5. Underlag från annat företag nekas även vid byte
    let fel_byt = inventarier::uppdatera_inventarie(
        &db,
        &ctx,
        inv.id,
        &UppdateraInventarie { underlag_id: Some(Some(u_annat.id)), ..Default::default() },
    )
    .await;
    assert!(matches!(fel_byt, Err(Fel::Saknas(_))));

    // 6. Rensa koppling med Some(None)
    let inv_rensad = inventarier::uppdatera_inventarie(
        &db,
        &ctx,
        inv.id,
        &UppdateraInventarie { underlag_id: Some(None), ..Default::default() },
    )
    .await
    .unwrap();
    assert_eq!(inv_rensad.underlag_id, None);
}
