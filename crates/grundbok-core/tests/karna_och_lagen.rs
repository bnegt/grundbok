mod common;

use common::andra;
use chrono::NaiveDate;
use grundbok_core::bank;
use grundbok_core::bokslut;
use grundbok_core::faktura::{self, NyFakturaRad};
use grundbok_core::foretag::{self, NyttForetag, Rakenskapsar};
use grundbok_core::forslag;
use grundbok_core::paket;
use grundbok_core::rapporter;
use grundbok_core::sie;
use grundbok_core::tjanst::{self, NyRad, NyVerifikation};
use grundbok_core::underlag;
use grundbok_core::{Actor, Bolagsform, Db, FileStore, ForetagCtx, Metod, Ore};

async fn setup(form: Bolagsform, metod: Metod) -> (Db, FileStore, tempfile::TempDir, ForetagCtx) {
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
            form,
            metod,
            momsregistrerad: true,
            momsperiod: Some("ar".to_string()),
            ar_borjar: Some(1),
        },
    )
    .await
    .unwrap();
    let ctx = ForetagCtx::new(f.id, Actor::new(uid, "anna", "test"));
    (db, store, dir, ctx)
}

#[tokio::test]
async fn bokfor_nummerserie_balans_och_bfl_triggers() {
    let (db, _store, _dir, ctx) = setup(Bolagsform::Enskild, Metod::Kontant).await;

    // Obalanserad verifikation måste nekas
    let obalans = tjanst::bokfor(
        &db,
        &ctx,
        &NyVerifikation {
            datum: NaiveDate::from_ymd_opt(2026, 3, 10).unwrap(),
            text: "Felaktig".into(),
            motpart: "Byggmax".into(),
            hanvisning: "".into(),
            kalla: "manuell".into(),
            rader: vec![
                NyRad { konto: 5410, ore: Ore(10000) },
                NyRad { konto: 1930, ore: Ore(-9000) },
            ],
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await;
    assert!(obalans.is_err());

    // Saknad motpart måste nekas (5 kap. 7 § BFL)
    let utan_motpart = tjanst::bokfor(
        &db,
        &ctx,
        &NyVerifikation {
            datum: NaiveDate::from_ymd_opt(2026, 3, 10).unwrap(),
            text: "Skruv".into(),
            motpart: "   ".into(),
            hanvisning: "".into(),
            kalla: "manuell".into(),
            rader: vec![
                NyRad { konto: 5410, ore: Ore(10000) },
                NyRad { konto: 1930, ore: Ore(-10000) },
            ],
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await;
    assert!(utan_motpart.is_err());

    // Giltig verifikation 1 (A1) och 2 (A2)
    let v1 = tjanst::bokfor(
        &db,
        &ctx,
        &NyVerifikation {
            datum: NaiveDate::from_ymd_opt(2026, 3, 10).unwrap(),
            text: "Inköp verktyg".into(),
            motpart: "Jula".into(),
            hanvisning: "Kvitto 1".into(),
            kalla: "manuell".into(),
            rader: vec![
                NyRad { konto: 5410, ore: Ore(80000) },
                NyRad { konto: 2641, ore: Ore(20000) },
                NyRad { konto: 1930, ore: Ore(-100000) },
            ],
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(v1.nr, "2026-A1");
    assert_eq!(v1.omslutning, Ore(100000));

    let v2 = tjanst::bokfor(
        &db,
        &ctx,
        &NyVerifikation {
            datum: NaiveDate::from_ymd_opt(2026, 3, 15).unwrap(),
            text: "Konsultarvode".into(),
            motpart: "Kund AB".into(),
            hanvisning: "Faktura 1".into(),
            kalla: "manuell".into(),
            rader: vec![
                NyRad { konto: 1930, ore: Ore(250000) },
                NyRad { konto: 3001, ore: Ore(-200000) },
                NyRad { konto: 2611, ore: Ore(-50000) },
            ],
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(v2.nr, "2026-A2");

    // BFL-trigger: UPDATE och DELETE på verifikation & verifikationrad måste nekas av SQLite
    let upd = sqlx::query("UPDATE verifikation SET text = 'Fusk' WHERE id = ?")
        .bind(v1.verifikation.id)
        .execute(db.pool())
        .await;
    assert!(upd.is_err(), "BFL-trigger måste stoppa UPDATE på verifikation");

    let del = sqlx::query("DELETE FROM verifikation WHERE id = ?")
        .bind(v1.verifikation.id)
        .execute(db.pool())
        .await;
    assert!(del.is_err(), "BFL-trigger måste stoppa DELETE på verifikation");

    let del_andring = sqlx::query("DELETE FROM andring").execute(db.pool()).await;
    assert!(del_andring.is_err(), "BFL-trigger måste stoppa DELETE på andring");

    // Rapporter & moms
    let ar: Rakenskapsar = sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ?")
        .bind(v1.verifikation.ar_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    let res = rapporter::resultatrapport(&db, &ar).await.unwrap();
    assert_eq!(res.summa_intakter, Ore(200000));
    assert_eq!(res.summa_kostnader, Ore(80000));
    assert_eq!(res.resultat, Ore(120000));

    let moms = tjanst::momsrutor(
        &db,
        ctx.id(),
        NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
        NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(moms["05"], 2000);
    assert_eq!(moms["10"], 500);
    assert_eq!(moms["48"], 200);
    assert_eq!(moms["49"], 300);

    // Rättelse skapar A3, dubbel rättelse nekas
    let (vandning, _) = tjanst::ratta(
        &db,
        &ctx,
        v1.verifikation.id,
        Some(NaiveDate::from_ymd_opt(2026, 3, 20).unwrap()),
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(vandning.nr, "2026-A3");
    assert!(tjanst::ratta(&db, &ctx, v1.verifikation.id, None, None, None).await.is_err());
}

#[tokio::test]
async fn sie4_export_och_import_roundtrip() {
    let (db, _store, _dir, ctx) = setup(Bolagsform::Enskild, Metod::Kontant).await;
    let v = tjanst::bokfor(
        &db,
        &ctx,
        &NyVerifikation {
            datum: NaiveDate::from_ymd_opt(2026, 2, 1).unwrap(),
            text: "Kontorsmaterial".into(),
            motpart: "Staples".into(),
            hanvisning: "".into(),
            kalla: "manuell".into(),
            rader: vec![
                NyRad { konto: 6110, ore: Ore(40000) },
                NyRad { konto: 2641, ore: Ore(10000) },
                NyRad { konto: 1930, ore: Ore(-50000) },
            ],
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await
    .unwrap();
    let ar: Rakenskapsar = sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ?")
        .bind(v.verifikation.ar_id)
        .fetch_one(db.pool())
        .await
        .unwrap();

    let sie_text = sie::exportera(&db, &ctx, &ar).await.unwrap();
    assert!(sie_text.contains("#SIETYP 4"));
    assert!(sie_text.contains("#VER \"A\" 1 20260201"));

    // Importera till ett helt nytt företag och verifiera samma resultat
    let (db2, _s2, _d2, ctx2) = setup(Bolagsform::Enskild, Metod::Kontant).await;
    let antal = sie::importera(&db2, &ctx2, &sie_text).await.unwrap();
    assert_eq!(antal, 1);
    let ar2: Rakenskapsar =
        sqlx::query_as("SELECT * FROM rakenskapsar WHERE foretag_id = ? LIMIT 1")
            .bind(ctx2.id())
            .fetch_one(db2.pool())
            .await
            .unwrap();
    assert_eq!(
        tjanst::resultat(&db2, ar2.id).await.unwrap(),
        tjanst::resultat(&db, ar.id).await.unwrap()
    );
}

#[tokio::test]
async fn underlag_faktura_bank_forslag_och_hb_arsavslut() {
    let (db, store, _dir, ctx) = setup(Bolagsform::Hb, Metod::Faktura).await;

    // Två HB-delägare 50/50
    foretag::lagg_till_delagare(&db, &ctx, 1, "Alice", "person", "", 1, 2)
        .await
        .unwrap();
    foretag::lagg_till_delagare(&db, &ctx, 2, "Bob", "person", "", 1, 2)
        .await
        .unwrap();

    // Kvitto + SHA-256-dubblettskydd + bokföring
    let u = underlag::spara(&db, &store, &ctx, "kvitto.pdf", "application/pdf", b"%PDF-1.4 demo")
        .await
        .unwrap();
    assert!(
        underlag::spara(&db, &store, &ctx, "kopia.pdf", "application/pdf", b"%PDF-1.4 demo")
            .await
            .is_err()
    );
    underlag::bokfor_underlag(
        &db,
        &ctx,
        u.id,
        NaiveDate::from_ymd_opt(2025, 4, 1).unwrap(),
        "Leverantör AB",
        "Programvara",
        5420,
        Ore(12500),
        Ore(2500),
        None,
    )
    .await
    .unwrap();

    // Kundfaktura i faktureringsmetoden → låses av BFL-trigger & bokförs mot 1510
    let kund = faktura::skapa_kund(&db, &ctx, "Kund AB", "Gatan 1", "Stockholm", "556000-0001")
        .await
        .unwrap();
    andra(&db, sqlx::query("UPDATE kund SET land = 'DE' WHERE id = ?")
        .bind(kund.id))
        .await
        .unwrap();
    let utkast = faktura::skapa_utkast(
        &db,
        &ctx,
        kund.id,
        30,
        &[NyFakturaRad {
            beskrivning: "Utveckling".into(),
            antal_tusendelar: 1000,
            enhet: "st".into(),
            apris_ore: 100000,
            momssats: 25,
            extern_artikel_ref: "ART-1".into(),
        }],
    )
    .await
    .unwrap();
    let utf = faktura::utfarda(&db, &ctx, utkast.id, NaiveDate::from_ymd_opt(2025, 4, 10).unwrap())
        .await
        .unwrap();
    assert_eq!(utf.nummer, Some(1));
    // Försök att ändra utfärdad faktura måste blockeras av BFL-trigger
    assert!(
        sqlx::query("UPDATE faktura SET meddelande = 'Ändrad' WHERE id = ?")
            .bind(utf.id)
            .execute(db.pool())
            .await
            .is_err()
    );

    // Inklistrad bankrad + bokföring
    let rader = bank::tolka_klistrad("2025-04-12\tBankavgift\t-50,00\t1000,00").unwrap();
    let (imp_id, nya, dubb) = bank::spara_bankimport(&db, &store, &ctx, "bank.txt", 1930, b"raw", &rader, true)
        .await
        .unwrap();
    assert_eq!((nya, dubb), (1, 0));
    let (brad_id,): (i64,) = sqlx::query_as("SELECT id FROM banktransaktion WHERE imp_id = ?")
        .bind(imp_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    bank::bokfor_bankrad(&db, &ctx, brad_id, 6570, None, "Swedbank")
        .await
        .unwrap();

    // Förslag (Claude föreslår, person godkänner)
    let f = forslag::foresla_ny_verifikation(
        &db,
        &ctx,
        &NyVerifikation {
            datum: NaiveDate::from_ymd_opt(2025, 4, 15).unwrap(),
            text: "Bankavgift".into(),
            motpart: "Swedbank".into(),
            hanvisning: "".into(),
            kalla: "manuell".into(),
            rader: vec![
                NyRad { konto: 6570, ore: Ore(5000) },
                NyRad { konto: 1930, ore: Ore(-5000) },
            ],
            rattar_id: None,
            i_last_period: false,
        },
        "Vanlig månadsavgift",
    )
    .await
    .unwrap();
    let godk = forslag::godkann(&db, &ctx, f.id, "OK").await.unwrap();
    assert!(godk.ver.unwrap().verifikation.nummer >= 3);

    // Redovisa moms och stäm av bank per bokslutsdagen innan årsavslut
    grundbok_core::moms::bokfor_period(
        &db,
        &ctx,
        NaiveDate::from_ymd_opt(2025, 1, 1).unwrap(),
        NaiveDate::from_ymd_opt(2025, 12, 31).unwrap(),
    )
    .await
    .unwrap();

    // Årsavslut HB fördelar vinst 50/50 mellan 2019 och 2029
    let ar: Rakenskapsar =
        sqlx::query_as("SELECT * FROM rakenskapsar WHERE foretag_id = ? LIMIT 1")
            .bind(ctx.id())
            .fetch_one(db.pool())
            .await
            .unwrap();
    bank::skapa_avstamning(
        &db,
        &ctx,
        ar.id,
        1930,
        NaiveDate::from_ymd_opt(2025, 12, 31).unwrap(),
        Ore(-22_500),
        None,
        "Avstämd mot årsbesked",
    )
    .await
    .unwrap();
    grundbok_core::delagare::bekrafta_fordelning(&db, &ctx, ar.id, None).await.unwrap();
    let slut_ver = bokslut::arsavslut(&db, &ctx, ar.id).await.unwrap().unwrap();
    assert!(slut_ver.rader.iter().any(|r| r.konto_id == 2019));
    assert!(slut_ver.rader.iter().any(|r| r.konto_id == 2029));

    // Företagspaket (ZIP) innehåller manifest, SIE och kvitto
    let paket = paket::exportera_paket(&db, &store, &ctx, false).await.unwrap();
    assert!(paket.zip.len() > 100);
}

#[tokio::test]
async fn misslyckad_rattelse_rullar_tillbaka_allt() {
    let (db, _store, _dir, ctx) = setup(Bolagsform::Enskild, Metod::Kontant).await;

    // 1. Bokför 5410 / 1930 på 100 kr (A1)
    let v1 = tjanst::bokfor(
        &db,
        &ctx,
        &NyVerifikation {
            datum: NaiveDate::from_ymd_opt(2026, 3, 10).unwrap(),
            text: "Verktyg".into(),
            motpart: "Byggmax".into(),
            hanvisning: "".into(),
            kalla: "manuell".into(),
            rader: vec![
                NyRad { konto: 5410, ore: Ore(10_000) },
                NyRad { konto: 1930, ore: Ore(-10_000) },
            ],
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(v1.nr, "2026-A1");

    // 2. Rätta med obalanserade nya_rader (50 kr debet, 40 kr kredit) -> måste ge fel
    let fel = tjanst::ratta(
        &db,
        &ctx,
        v1.verifikation.id,
        Some(NaiveDate::from_ymd_opt(2026, 3, 11).unwrap()),
        Some(vec![
            NyRad { konto: 5410, ore: Ore(5_000) },
            NyRad { konto: 1930, ore: Ore(-4_000) },
        ]),
        None,
    )
    .await;
    assert!(fel.is_err());

    // 3. Ingen vändning får ligga kvar och nummerserien måste vara obruten (nästa nummer är fortfarande 2)
    let (antal,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM verifikation")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(antal, 1, "Misslyckad rättelse får inte lämna vändningen kvar");

    let (nasta,): (i64,) = sqlx::query_as("SELECT nasta_vernr FROM rakenskapsar WHERE id = ?")
        .bind(v1.verifikation.ar_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(nasta, 2, "Nummerserien får inte få någon lucka efter tillbakarullad rättelse");
}

#[tokio::test]
async fn utfarda_faktura_i_last_period_rullar_tillbaka_nummer() {
    let (db, _store, _dir, ctx) = setup(Bolagsform::Ab, Metod::Faktura).await;

    // Skapa räkenskapsår 2026 låst till 2026-06-30
    andra(&db, sqlx::query(
        "INSERT INTO rakenskapsar (foretag_id, start, slut, last_till, metod) VALUES (?, '2026-01-01', '2026-12-31', '2026-06-30', 'faktura')",
    )
    .bind(ctx.id()))
    .await
    .unwrap();

    let kund = faktura::skapa_kund(&db, &ctx, "Kund AB", "Gatan 1", "Stockholm", "556000-0001")
        .await
        .unwrap();
    andra(&db, sqlx::query("UPDATE kund SET land = 'DE' WHERE id = ?")
        .bind(kund.id))
        .await
        .unwrap();
    let utkast = faktura::skapa_utkast(
        &db,
        &ctx,
        kund.id,
        30,
        &[NyFakturaRad {
            beskrivning: "Tjänst".into(),
            antal_tusendelar: 1000,
            enhet: "st".into(),
            apris_ore: 10_000,
            momssats: 25,
            extern_artikel_ref: "".into(),
        }],
    )
    .await
    .unwrap();

    // Utfärda i låst period -> måste ge fel OCH rulla tillbaka både fakturanummer och faktura.nummer
    let res = faktura::utfarda(&db, &ctx, utkast.id, NaiveDate::from_ymd_opt(2026, 3, 20).unwrap()).await;
    assert!(res.is_err());

    let (nr,): (Option<i64>,) = sqlx::query_as("SELECT nummer FROM faktura WHERE id = ?")
        .bind(utkast.id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(nr, None, "Misslyckat utfärdande får inte lämna fakturan numrerad och låst");

    let (nasta,): (i64,) = sqlx::query_as("SELECT nasta_fakturanr FROM foretag WHERE id = ?")
        .bind(ctx.id())
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(nasta, 1, "nasta_fakturanr får inte räknas upp vid misslyckat utfärdande");
}

#[tokio::test]
async fn samtidiga_bokfor_bankrad_bokfor_bara_en_gang() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("bank_race.db");
    let db = Db::connect_sqlite(&db_path).await.unwrap();
    let store = FileStore::new(dir.path().join("filer")).unwrap();
    let uid = foretag::skapa_anvandare(&db, "anna", "Anna Test", "anna@example.se", "hemligt123")
        .await
        .unwrap();
    let f = foretag::skapa_foretag(
        &db,
        uid,
        NyttForetag {
            namn: "Banktest AB".to_string(),
            orgnr: "559123-4568".to_string(),
            form: Bolagsform::Ab,
            metod: Metod::Faktura,
            momsregistrerad: true,
            momsperiod: Some("ar".to_string()),
            ar_borjar: Some(1),
        },
    )
    .await
    .unwrap();
    let ctx = ForetagCtx::new(f.id, Actor::new(uid, "anna", "test"));

    let mut bankrader_text = String::new();
    for i in 1..=10 {
        bankrader_text.push_str(&format!("2025-04-{i:02}\tBankavgift {i}\t-50,00\t1000,00\n"));
    }
    let rader = bank::tolka_klistrad(&bankrader_text).unwrap();
    let (imp_id, nya, _) = bank::spara_bankimport(
        &db,
        &store,
        &ctx,
        "bank.txt",
        1930,
        bankrader_text.as_bytes(),
        &rader,
        true,
    )
    .await
    .unwrap();
    assert_eq!(nya, 10);

    let ids: Vec<(i64,)> =
        sqlx::query_as("SELECT id FROM banktransaktion WHERE imp_id = ? ORDER BY id")
            .bind(imp_id)
            .fetch_all(db.pool())
            .await
            .unwrap();
    assert_eq!(ids.len(), 10);

    for (rad_id,) in ids {
        let (r1, r2) = tokio::join!(
            bank::bokfor_bankrad(&db, &ctx, rad_id, 6570, None, "Swedbank"),
            bank::bokfor_bankrad(&db, &ctx, rad_id, 6570, None, "Swedbank"),
        );
        let ok_count = usize::from(r1.is_ok()) + usize::from(r2.is_ok());
        assert_eq!(ok_count, 1, "bankrad {rad_id} måste bokföras exakt en gång");
        let err = r1.err().or_else(|| r2.err()).unwrap();
        assert!(
            matches!(err, grundbok_core::Fel::Konflikt(_)),
            "förväntade Konflikt, fick: {err:?}"
        );
    }

    let (antal_ver,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM verifikation")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(antal_ver, 10);
}

#[tokio::test]
async fn samtidiga_godkann_forslag_bokfor_bara_en_gang() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("forslag_race.db");
    let db = Db::connect_sqlite(&db_path).await.unwrap();
    let uid = foretag::skapa_anvandare(&db, "anna", "Anna Test", "anna@example.se", "hemligt123")
        .await
        .unwrap();
    let f = foretag::skapa_foretag(
        &db,
        uid,
        NyttForetag {
            namn: "Forslagtest AB".to_string(),
            orgnr: "559123-4569".to_string(),
            form: Bolagsform::Ab,
            metod: Metod::Faktura,
            momsregistrerad: true,
            momsperiod: Some("ar".to_string()),
            ar_borjar: Some(1),
        },
    )
    .await
    .unwrap();
    let ctx = ForetagCtx::new(f.id, Actor::new(uid, "anna", "test"));

    let mut forslag_ids = Vec::new();
    for i in 1..=10 {
        let fr = forslag::foresla_ny_verifikation(
            &db,
            &ctx,
            &NyVerifikation {
                datum: NaiveDate::from_ymd_opt(2025, 4, i).unwrap(),
                text: format!("Bankavgift {i}"),
                motpart: "Swedbank".into(),
                hanvisning: "".into(),
                kalla: "manuell".into(),
                rader: vec![
                    NyRad { konto: 6570, ore: Ore(5000) },
                    NyRad { konto: 1930, ore: Ore(-5000) },
                ],
                rattar_id: None,
                i_last_period: false,
            },
            "Vanlig månadsavgift",
        )
        .await
        .unwrap();
        forslag_ids.push(fr.id);
    }

    for fid in forslag_ids {
        let (r1, r2) = tokio::join!(
            forslag::godkann(&db, &ctx, fid, "OK"),
            forslag::godkann(&db, &ctx, fid, "OK"),
        );
        let ok_count = usize::from(r1.is_ok()) + usize::from(r2.is_ok());
        assert_eq!(ok_count, 1, "förslag {fid} måste godkännas exakt en gång");
        let err = r1.err().or_else(|| r2.err()).unwrap();
        assert!(
            matches!(err, grundbok_core::Fel::Konflikt(_)),
            "förväntade Konflikt, fick: {err:?}"
        );
    }

    let (antal_ver,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM verifikation")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(antal_ver, 10);
}

#[tokio::test]
async fn samtidiga_bokfor_underlag_bokfor_bara_en_gang() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("underlag_race.db");
    let db = Db::connect_sqlite(&db_path).await.unwrap();
    let store = FileStore::new(dir.path().join("filer")).unwrap();
    let uid = foretag::skapa_anvandare(&db, "anna", "Anna Test", "anna@example.se", "hemligt123")
        .await
        .unwrap();
    let f = foretag::skapa_foretag(
        &db,
        uid,
        NyttForetag {
            namn: "Kvittotest AB".to_string(),
            orgnr: "559123-4570".to_string(),
            form: Bolagsform::Ab,
            metod: Metod::Faktura,
            momsregistrerad: true,
            momsperiod: Some("ar".to_string()),
            ar_borjar: Some(1),
        },
    )
    .await
    .unwrap();
    let ctx = ForetagCtx::new(f.id, Actor::new(uid, "anna", "test"));

    let mut uids = Vec::new();
    for i in 1..=10 {
        let u = underlag::spara(
            &db,
            &store,
            &ctx,
            &format!("kvitto_{i}.pdf"),
            "application/pdf",
            format!("%PDF-1.4 kvitto {i}").as_bytes(),
        )
        .await
        .unwrap();
        uids.push(u.id);
    }

    let datum = NaiveDate::from_ymd_opt(2025, 4, 1).unwrap();
    for uid_item in uids {
        let (r1, r2) = tokio::join!(
            underlag::bokfor_underlag(
                &db,
                &ctx,
                uid_item,
                datum,
                "Leverantör AB",
                "Programvara",
                5420,
                Ore(12500),
                Ore(2500),
                None,
            ),
            underlag::bokfor_underlag(
                &db,
                &ctx,
                uid_item,
                datum,
                "Leverantör AB",
                "Programvara",
                5420,
                Ore(12500),
                Ore(2500),
                None,
            ),
        );
        let ok_count = usize::from(r1.is_ok()) + usize::from(r2.is_ok());
        assert_eq!(ok_count, 1, "underlag {uid_item} måste bokföras exakt en gång");
        let err = r1.err().or_else(|| r2.err()).unwrap();
        assert!(
            matches!(err, grundbok_core::Fel::Konflikt(_)),
            "förväntade Konflikt, fick: {err:?}"
        );
    }

    let (antal_ver,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM verifikation")
        .fetch_one(db.pool())
        .await
        .unwrap();
    let (antal_kopp,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM koppling")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(antal_ver, 10);
    assert_eq!(antal_kopp, 10);
}

#[tokio::test]
async fn arsavslut_ar_atomart_vid_samtidig_bokforing_och_dubbelanrop() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("arsavslut_race.db");
    let db = Db::connect_sqlite(&db_path).await.unwrap();
    let uid = foretag::skapa_anvandare(&db, "anna", "Anna Test", "anna@example.se", "hemligt123")
        .await
        .unwrap();
    let f = foretag::skapa_foretag(
        &db,
        uid,
        NyttForetag {
            namn: "Bokslutstest AB".to_string(),
            orgnr: "559123-4571".to_string(),
            form: Bolagsform::Ab,
            metod: Metod::Faktura,
            // Utan moms, så att året är öppet för den samtidiga bokföringen
            momsregistrerad: false,
            momsperiod: Some("ar".to_string()),
            ar_borjar: Some(1),
        },
    )
    .await
    .unwrap();
    let ctx = ForetagCtx::new(f.id, Actor::new(uid, "anna", "test"));

    let v = tjanst::bokfor(
        &db,
        &ctx,
        &NyVerifikation {
            datum: NaiveDate::from_ymd_opt(2025, 6, 1).unwrap(),
            text: "Försäljning".into(),
            motpart: "Kund AB".into(),
            hanvisning: "".into(),
            kalla: "manuell".into(),
            rader: vec![
                NyRad { konto: 1930, ore: Ore(100_000) },
                NyRad { konto: 3001, ore: Ore(-100_000) },
            ],
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await
    .unwrap();
    let ar_id = v.verifikation.ar_id;
    bank::skapa_avstamning(
        &db,
        &ctx,
        ar_id,
        1930,
        NaiveDate::from_ymd_opt(2025, 12, 31).unwrap(),
        Ore(100_000),
        None,
        "Avstämd per bokslutsdagen",
    )
    .await
    .unwrap();

    // Kör två samtidiga årsavslut + en samtidig bokföring mot samma år
    let extra = NyVerifikation {
        datum: NaiveDate::from_ymd_opt(2025, 11, 1).unwrap(),
        text: "Sen försäljning".into(),
        motpart: "Kund AB".into(),
        hanvisning: "".into(),
        kalla: "manuell".into(),
        rader: vec![
            NyRad { konto: 1930, ore: Ore(50_000) },
            NyRad { konto: 3001, ore: Ore(-50_000) },
        ],
        rattar_id: None,
        i_last_period: false,
    };

    let (a1, a2, _b) = tokio::join!(
        bokslut::arsavslut(&db, &ctx, ar_id),
        bokslut::arsavslut(&db, &ctx, ar_id),
        tjanst::bokfor(&db, &ctx, &extra),
    );

    let ok_avslut = usize::from(a1.is_ok()) + usize::from(a2.is_ok());
    assert_eq!(ok_avslut, 1, "årsavslut får bara lyckas exakt en gång");
    let err = a1.err().or_else(|| a2.err()).unwrap();
    assert!(matches!(err, grundbok_core::Fel::Konflikt(_)));

    // Oavsett om `extra` bokfördes före eller nekades efter årsavslutet måste 3000–8999 summera till 0
    let (netto_rr,): (i64,) = sqlx::query_as(
        "SELECT COALESCE(SUM(r.ore), 0) \
         FROM verifikationrad r \
         JOIN verifikation v ON v.id = r.verifikation_id \
         WHERE v.ar_id = ? AND r.konto_id >= 3000",
    )
    .bind(ar_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(netto_rr, 0, "resultatkonton måste vara helt nollställda efter årsavslut");

    let (stangt,): (bool,) = sqlx::query_as("SELECT stangt FROM rakenskapsar WHERE id = ?")
        .bind(ar_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert!(stangt);
}

#[tokio::test]
async fn misslyckad_sie_import_rullar_tillbaka_allt() {
    let (db, _store, _dir, ctx) = setup(Bolagsform::Ab, Metod::Faktura).await;

    // Första verifikationen balanserar, men andra verifikationen är obalanserad
    let trasig_sie = r#"#FLAGGA 0
#SIETYP 4
#VER A 1 20250501 "Giltig verifikation"
{
    #TRANS 1930 {} 1000.00
    #TRANS 3001 {} -1000.00
}
#VER A 2 20250502 "Obalanserad verifikation"
{
    #TRANS 1930 {} 500.00
    #TRANS 3001 {} -400.00
}
"#;

    let res = sie::importera(&db, &ctx, trasig_sie).await;
    assert!(res.is_err(), "obalanserad SIE-import ska ge fel");

    let (antal_ver,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM verifikation")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(antal_ver, 0, "inga verifikationer får lämnas kvar efter misslyckad SIE-import");
}

#[tokio::test]
async fn ersattande_verifikation_behaller_underlag_vid_rattelse() {
    let (db, store, _dir, ctx) = setup(Bolagsform::Ab, Metod::Faktura).await;
    let datum = NaiveDate::from_ymd_opt(2025, 4, 1).unwrap();

    let u = underlag::spara(
        &db,
        &store,
        &ctx,
        "kvitto_rattelse.pdf",
        "application/pdf",
        b"%PDF-1.4 kvitto",
    )
    .await
    .unwrap();
    let v = underlag::bokfor_underlag(
        &db,
        &ctx,
        u.id,
        datum,
        "Leverantör AB",
        "Programvara fel konto",
        5420,
        Ore(12_500),
        Ore(2_500),
        None,
    )
    .await
    .unwrap();

    let (_vandning, ersatt) = tjanst::ratta(
        &db,
        &ctx,
        v.verifikation.id,
        Some(datum),
        Some(vec![
            NyRad { konto: 6540, ore: Ore(10_000) },
            NyRad { konto: 2641, ore: Ore(2_500) },
            NyRad { konto: 1930, ore: Ore(-12_500) },
        ]),
        Some("IT-tjänster rätt konto".to_string()),
    )
    .await
    .unwrap();
    let ersatt = ersatt.expect("ersättande verifikation ska skapas");

    // Den gamla verifikationen ska ha sin koppling makulerad
    assert!(
        underlag::for_verifikation(&db, ctx.id(), v.verifikation.id)
            .await
            .unwrap()
            .is_empty()
    );
    // Den ersättande verifikationen ska ha fått med sig underlaget
    let nya_underlag = underlag::for_verifikation(&db, ctx.id(), ersatt.verifikation.id)
        .await
        .unwrap();
    assert_eq!(nya_underlag.len(), 1);
    assert_eq!(nya_underlag[0].id, u.id);
}

#[tokio::test]
async fn kvitto_kan_bokforas_igen_efter_ren_rattelse() {
    let (db, store, _dir, ctx) = setup(Bolagsform::Ab, Metod::Faktura).await;
    let datum = NaiveDate::from_ymd_opt(2025, 4, 1).unwrap();

    let u = underlag::spara(
        &db,
        &store,
        &ctx,
        "kvitto_igen.pdf",
        "application/pdf",
        b"%PDF-1.4 kvitto igen",
    )
    .await
    .unwrap();
    let v1 = underlag::bokfor_underlag(
        &db,
        &ctx,
        u.id,
        datum,
        "Leverantör AB",
        "Programvara",
        5420,
        Ore(12_500),
        Ore(2_500),
        None,
    )
    .await
    .unwrap();

    // Rätta utan ersättning -> kvittot ska återgå till status 'ny'
    tjanst::ratta(&db, &ctx, v1.verifikation.id, Some(datum), None, None)
        .await
        .unwrap();

    // Nu ska kvittot kunna bokföras igen
    let v2 = underlag::bokfor_underlag(
        &db,
        &ctx,
        u.id,
        datum,
        "Leverantör AB",
        "Programvara rättad",
        6540,
        Ore(12_500),
        Ore(2_500),
        None,
    )
    .await
    .unwrap();
    let aktiva = underlag::for_verifikation(&db, ctx.id(), v2.verifikation.id)
        .await
        .unwrap();
    assert_eq!(aktiva.len(), 1);
    assert_eq!(aktiva[0].id, u.id);
}

#[tokio::test]
async fn bankrad_aterstalls_eller_foljer_med_vid_rattelse() {
    let (db, store, _dir, ctx) = setup(Bolagsform::Ab, Metod::Faktura).await;
    let datum = NaiveDate::from_ymd_opt(2025, 4, 12).unwrap();

    let rader = bank::tolka_klistrad("2025-04-12\tBankavgift\t-50,00\t1000,00").unwrap();
    let (imp_id, _, _) =
        bank::spara_bankimport(&db, &store, &ctx, "bank.txt", 1930, b"raw", &rader, true)
            .await
            .unwrap();
    let (rad_id,): (i64,) = sqlx::query_as("SELECT id FROM banktransaktion WHERE imp_id = ?")
        .bind(imp_id)
        .fetch_one(db.pool())
        .await
        .unwrap();

    // 1. Bokför bankraden -> rätta utan ersättning -> bankraden ska bli 'ny' och kunna bokföras igen
    let v1 = bank::bokfor_bankrad(&db, &ctx, rad_id, 6570, None, "Swedbank")
        .await
        .unwrap();
    tjanst::ratta(&db, &ctx, v1.verifikation.id, Some(datum), None, None)
        .await
        .unwrap();
    let (status, ver_ref): (String, Option<i64>) =
        sqlx::query_as("SELECT status, verifikation_id FROM banktransaktion WHERE id = ?")
            .bind(rad_id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(status, "ny");
    assert_eq!(ver_ref, None);

    // 2. Bokför bankraden igen -> rätta med ersättning -> bankraden ska peka på ersättande verifikation
    let v2 = bank::bokfor_bankrad(&db, &ctx, rad_id, 6570, None, "Swedbank")
        .await
        .unwrap();
    let (_vand, ersatt) = tjanst::ratta(
        &db,
        &ctx,
        v2.verifikation.id,
        Some(datum),
        Some(vec![
            NyRad { konto: 1930, ore: Ore(-5_000) },
            NyRad { konto: 6540, ore: Ore(5_000) },
        ]),
        Some("Övriga banktjänster".to_string()),
    )
    .await
    .unwrap();
    let ersatt = ersatt.expect("ersättande verifikation ska skapas");
    let (status2, ver_ref2): (String, Option<i64>) =
        sqlx::query_as("SELECT status, verifikation_id FROM banktransaktion WHERE id = ?")
            .bind(rad_id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(status2, "bokford");
    assert_eq!(ver_ref2, Some(ersatt.verifikation.id));
}

#[tokio::test]
async fn momsperiod_bokfor_las_och_aterkalla_med_provkorning() {
    let (db, _store, _dir, ctx) = setup(Bolagsform::Ab, Metod::Faktura).await;
    andra(&db, sqlx::query("UPDATE foretag SET momsperiod = 'kvartal' WHERE id = ?")
        .bind(ctx.id()))
        .await
        .unwrap();
    let moduler = grundbok_core::modul::ModulRegistry::new();

    // Försäljning 10 000 kr + 2 500 kr moms i Q1 2025
    let v1 = tjanst::bokfor(
        &db,
        &ctx,
        &NyVerifikation {
            datum: NaiveDate::from_ymd_opt(2025, 2, 15).unwrap(),
            text: "Försäljning Q1".into(),
            motpart: "Kund AB".into(),
            hanvisning: "".into(),
            kalla: "manuell".into(),
            rader: vec![
                NyRad { konto: 1930, ore: Ore(1_250_000) },
                NyRad { konto: 3001, ore: Ore(-1_000_000) },
                NyRad { konto: 2611, ore: Ore(-250_000) },
            ],
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await
    .unwrap();

    let q1_start = NaiveDate::from_ymd_opt(2025, 1, 1).unwrap();
    let q1_slut = NaiveDate::from_ymd_opt(2025, 3, 31).unwrap();

    // 1. Provkör momsperiod via Command (dry_run = true) -> sparar inget
    let prov = grundbok_core::command::execute(
        &db,
        &moduler,
        &ctx,
        grundbok_core::command::Command::BokforMomsperiod {
            start: q1_start,
            slut: q1_slut,
        },
        true,
    )
    .await
    .unwrap();
    assert!(prov.dry_run);
    assert_eq!(prov.result["rutor"]["49"], 2500);
    assert!(grundbok_core::moms::lista(&db, ctx.id()).await.unwrap().is_empty());

    // 2. Bokför momsperiod via Command -> låser last_till = 2025-03-31 och tömmer 2611 mot 2650
    let bokf = grundbok_core::command::execute(
        &db,
        &moduler,
        &ctx,
        grundbok_core::command::Command::BokforMomsperiod {
            start: q1_start,
            slut: q1_slut,
        },
        false,
    )
    .await
    .unwrap();
    let mp_id = bokf.result["momsperiod"]["id"].as_i64().unwrap();
    let ar: Rakenskapsar = sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ?")
        .bind(v1.verifikation.ar_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(ar.last_till.as_deref(), Some("2025-03-31"));

    // Försök att bokföra i den låsta perioden måste nekas
    let nekas = tjanst::bokfor(
        &db,
        &ctx,
        &NyVerifikation {
            datum: NaiveDate::from_ymd_opt(2025, 3, 10).unwrap(),
            text: "Sent kvitto".into(),
            motpart: "Lev AB".into(),
            hanvisning: "".into(),
            kalla: "manuell".into(),
            rader: vec![
                NyRad { konto: 5410, ore: Ore(10_000) },
                NyRad { konto: 1930, ore: Ore(-10_000) },
            ],
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await;
    assert!(nekas.is_err(), "bokföring i låst momsperiod ska nekas");

    // 3. Provkör återkallande (dry_run = true) -> sparar inget
    let prov_ater = grundbok_core::command::execute(
        &db,
        &moduler,
        &ctx,
        grundbok_core::command::Command::AterkallaMomsperiod {
            momsperiod_id: mp_id,
            datum: None,
        },
        true,
    )
    .await
    .unwrap();
    assert!(prov_ater.dry_run);
    assert!(prov_ater.result["ny_last_till"].is_null());

    // 4. Återkalla momsperioden -> vändande verifikation skapas och last_till blir NULL
    let ater = grundbok_core::command::execute(
        &db,
        &moduler,
        &ctx,
        grundbok_core::command::Command::AterkallaMomsperiod {
            momsperiod_id: mp_id,
            datum: None,
        },
        false,
    )
    .await
    .unwrap();
    assert_eq!(ater.result["momsperiod"]["aterkallad"], 1);
    assert!(ater.result["verifikation"].is_object());

    let ar_efter: Rakenskapsar = sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ?")
        .bind(v1.verifikation.ar_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(ar_efter.last_till, None);

    // Nu går det åter att bokföra i Q1
    tjanst::bokfor(
        &db,
        &ctx,
        &NyVerifikation {
            datum: NaiveDate::from_ymd_opt(2025, 3, 10).unwrap(),
            text: "Sent kvitto efter återkallande".into(),
            motpart: "Lev AB".into(),
            hanvisning: "".into(),
            kalla: "manuell".into(),
            rader: vec![
                NyRad { konto: 5410, ore: Ore(10_000) },
                NyRad { konto: 1930, ore: Ore(-10_000) },
            ],
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn betalning_kundfaktura_leverantorsfaktura_valuta_och_kundforlust() {
    // 1. Faktureringsmetoden: delbetalning + slutbetalning med kursvinst från bankrad + kundförlust
    let (db, store, _dir, ctx) = setup(Bolagsform::Ab, Metod::Faktura).await;
    let kund = faktura::skapa_kund(&db, &ctx, "Kund AB", "Gatan 1", "Stockholm", "556000-0001")
        .await
        .unwrap();
    andra(&db, sqlx::query("UPDATE kund SET land = 'DE' WHERE id = ?")
        .bind(kund.id))
        .await
        .unwrap();
    let rad = NyFakturaRad {
        beskrivning: "Konsult".into(),
        antal_tusendelar: 1000,
        enhet: "st".into(),
        apris_ore: 100_000, // 1 000 kr + 250 kr moms = 1 250 kr
        momssats: 25,
        extern_artikel_ref: String::new(),
    };
    let f1 = faktura::skapa_utkast(&db, &ctx, kund.id, 30, std::slice::from_ref(&rad))
        .await
        .unwrap();
    let f1 = faktura::utfarda(&db, &ctx, f1.id, NaiveDate::from_ymd_opt(2025, 4, 1).unwrap())
        .await
        .unwrap();

    // Delbetalning 500 kr
    grundbok_core::betalning::betala_kundfaktura(
        &db,
        &ctx,
        f1.id,
        NaiveDate::from_ymd_opt(2025, 4, 10).unwrap(),
        Ore(50_000),
        None,
        None,
        false,
    )
    .await
    .unwrap();
    let oppna_efter_del =
        grundbok_core::reskontra::poster(&db, ctx.id(), "kund", NaiveDate::from_ymd_opt(2025, 4, 15).unwrap())
            .await
            .unwrap();
    assert_eq!(oppna_efter_del.len(), 1);
    assert_eq!(oppna_efter_del[0].ore, Ore(75_000));

    // Slutbetalning från bankrad på 760 kr (10 kr kursvinst på 3960)
    let bank_rader = bank::tolka_klistrad("2025-04-20\tInbetalning Kund AB\t760,00\t1760,00").unwrap();
    let (imp_id, _, _) =
        bank::spara_bankimport(&db, &store, &ctx, "inbet.txt", 1930, b"raw", &bank_rader, true)
            .await
            .unwrap();
    let (brad_id,): (i64,) = sqlx::query_as("SELECT id FROM banktransaktion WHERE imp_id = ?")
        .bind(imp_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    let slut_ver = grundbok_core::betalning::betala_kundfaktura(
        &db,
        &ctx,
        f1.id,
        NaiveDate::from_ymd_opt(2025, 4, 20).unwrap(),
        Ore(76_000),
        None,
        Some(brad_id),
        true,
    )
    .await
    .unwrap();
    assert!(slut_ver.rader.iter().any(|r| r.konto_id == 3960 && r.ore == -1_000));
    let oppna_efter_slut =
        grundbok_core::reskontra::poster(&db, ctx.id(), "kund", NaiveDate::from_ymd_opt(2025, 4, 30).unwrap())
            .await
            .unwrap();
    assert!(oppna_efter_slut.is_empty(), "slutbetald faktura ska inte synas i reskontran");

    // Faktura 2: kundförlust (6351 + 2611 mot 1510) -> försvinner från reskontran
    let f2 = faktura::skapa_utkast(&db, &ctx, kund.id, 30, std::slice::from_ref(&rad))
        .await
        .unwrap();
    let f2 = faktura::utfarda(&db, &ctx, f2.id, NaiveDate::from_ymd_opt(2025, 5, 1).unwrap())
        .await
        .unwrap();
    let forl_ver = grundbok_core::betalning::bokfor_kundforlust(
        &db,
        &ctx,
        f2.id,
        NaiveDate::from_ymd_opt(2025, 6, 1).unwrap(),
        None,
        "Konkurs",
    )
    .await
    .unwrap();
    assert!(forl_ver.rader.iter().any(|r| r.konto_id == 6351 && r.ore == 100_000));
    assert!(forl_ver.rader.iter().any(|r| r.konto_id == 2611 && r.ore == 25_000));
    assert!(forl_ver.rader.iter().any(|r| r.konto_id == 1510 && r.ore == -125_000));
    assert!(
        grundbok_core::reskontra::poster(&db, ctx.id(), "kund", NaiveDate::from_ymd_opt(2025, 6, 10).unwrap())
            .await
            .unwrap()
            .is_empty()
    );

    // 2. Leverantörsfaktura på 2440 med kursförlust (7960) vid betalning
    let lev_u = underlag::spara(&db, &store, &ctx, "lev1.pdf", "application/pdf", b"%PDF-1.4 lev1")
        .await
        .unwrap();
    underlag::bokfor_underlag(
        &db,
        &ctx,
        lev_u.id,
        NaiveDate::from_ymd_opt(2025, 5, 5).unwrap(),
        "Lev AB",
        "Konsulttjänst",
        6540,
        Ore(100_000),
        Ore(20_000),
        Some(2440),
    )
    .await
    .unwrap();
    andra(&db, sqlx::query("UPDATE underlag SET status = 'obetald', valuta = 'EUR' WHERE id = ?")
        .bind(lev_u.id))
        .await
        .unwrap();
    let lev_bet = grundbok_core::betalning::betala_leverantorsfaktura(
        &db,
        &ctx,
        lev_u.id,
        NaiveDate::from_ymd_opt(2025, 5, 25).unwrap(),
        Ore(101_500), // 15 kr kursförlust
        None,
        None,
        true,
        None,
    )
    .await
    .unwrap();
    assert!(lev_bet.rader.iter().any(|r| r.konto_id == 2440 && r.ore == 100_000));
    assert!(lev_bet.rader.iter().any(|r| r.konto_id == 7960 && r.ore == 1_500));
    assert!(
        grundbok_core::reskontra::poster(&db, ctx.id(), "lev", NaiveDate::from_ymd_opt(2025, 6, 1).unwrap())
            .await
            .unwrap()
            .is_empty()
    );

    // 3. Kontantmetoden: delbetalning + slutbetalning bokför intäkt (3001) + moms (2611)
    let (db_k, _store_k, _dir_k, ctx_k) = setup(Bolagsform::Enskild, Metod::Kontant).await;
    let kund_k = faktura::skapa_kund(&db_k, &ctx_k, "Kontantkund AB", "Gatan 2", "Lund", "")
        .await
        .unwrap();
    let fk = faktura::skapa_utkast(&db_k, &ctx_k, kund_k.id, 30, &[rad])
        .await
        .unwrap();
    let fk = faktura::utfarda(&db_k, &ctx_k, fk.id, NaiveDate::from_ymd_opt(2025, 4, 1).unwrap())
        .await
        .unwrap();
    let bk_del = grundbok_core::betalning::betala_kundfaktura(
        &db_k,
        &ctx_k,
        fk.id,
        NaiveDate::from_ymd_opt(2025, 4, 15).unwrap(),
        Ore(62_500),
        None,
        None,
        false,
    )
    .await
    .unwrap();
    assert!(bk_del.rader.iter().any(|r| r.konto_id == 3001 && r.ore == -50_000));
    assert!(bk_del.rader.iter().any(|r| r.konto_id == 2611 && r.ore == -12_500));
    grundbok_core::betalning::betala_kundfaktura(
        &db_k,
        &ctx_k,
        fk.id,
        NaiveDate::from_ymd_opt(2025, 4, 25).unwrap(),
        Ore(62_500),
        None,
        None,
        true,
    )
    .await
    .unwrap();
    assert!(
        grundbok_core::reskontra::poster(&db_k, ctx_k.id(), "kund", NaiveDate::from_ymd_opt(2025, 4, 30).unwrap())
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn kreditfaktura_skapas_bokfors_och_nollar_kundfordran() {
    let (db, _store, _dir, ctx) = setup(Bolagsform::Ab, Metod::Faktura).await;
    let moduler = grundbok_core::modul::ModulRegistry::new();

    let kund = faktura::skapa_kund(&db, &ctx, "Kund AB", "Gatan 1", "Stockholm", "556000-0001")
        .await
        .unwrap();
    andra(&db, sqlx::query("UPDATE kund SET land = 'DE' WHERE id = ?")
        .bind(kund.id))
        .await
        .unwrap();
    let utkast = faktura::skapa_utkast(
        &db,
        &ctx,
        kund.id,
        30,
        &[NyFakturaRad {
            beskrivning: "Utveckling".into(),
            antal_tusendelar: 1000,
            enhet: "st".into(),
            apris_ore: 100_000,
            momssats: 25,
            extern_artikel_ref: "ART-1".into(),
        }],
    )
    .await
    .unwrap();
    let orig = faktura::utfarda(&db, &ctx, utkast.id, NaiveDate::from_ymd_opt(2025, 4, 1).unwrap())
        .await
        .unwrap();

    // Skapa och utfärda kreditfaktura via Command
    let res = grundbok_core::command::execute(
        &db,
        &moduler,
        &ctx,
        grundbok_core::command::Command::KrediteraFaktura {
            faktura_id: orig.id,
            datum: NaiveDate::from_ymd_opt(2025, 4, 5).unwrap(),
            rader: None,
            meddelande: "Felaktigt debiterad".to_string(),
        },
        false,
    )
    .await
    .unwrap();
    assert_eq!(res.result["krediterar_id"], orig.id);
    assert_eq!(res.result["nummer"], 2);

    // Saldo på 1510 ska nu vara 0 (original +125 000 + kredit -125 000)
    let (saldo_1510,): (i64,) = sqlx::query_as(
        "SELECT COALESCE(SUM(ore), 0) FROM verifikationrad WHERE konto_id = 1510",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(saldo_1510, 0);

    // Att kreditera kreditfakturan måste nekas
    let kred_id = res.result["id"].as_i64().unwrap();
    assert!(
        faktura::kreditera(
            &db,
            &ctx,
            kred_id,
            NaiveDate::from_ymd_opt(2025, 4, 6).unwrap(),
            None,
            "",
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn bankregler_skapa_andra_foresla_och_ta_bort() {
    let (db, store, _dir, ctx) = setup(Bolagsform::Ab, Metod::Faktura).await;
    let moduler = grundbok_core::modul::ModulRegistry::new();

    // Importera två bankrader (en utgift, en inkomst)
    let rader = bank::tolka_klistrad(
        "2025-04-10\tSwedbank månadsavgift\t-99,00\t901,00\n\
         2025-04-12\tInbetalning Kund\t1500,00\t2401,00",
    )
    .unwrap();
    bank::spara_bankimport(&db, &store, &ctx, "bank.txt", 1930, b"raw", &rader, true)
        .await
        .unwrap();

    // 1. Skapa bankregel via Command
    let skapad = grundbok_core::command::execute(
        &db,
        &moduler,
        &ctx,
        grundbok_core::command::Command::SkapaBankregel {
            innehaller: "månadsavgift".into(),
            riktning: "ut".into(),
            konto: 6570,
            namn: "Bankavgift".into(),
            motpart: "Swedbank".into(),
            ore: Ore(9_900),
        },
        false,
    )
    .await
    .unwrap();
    let regel_id = skapad.result["id"].as_i64().unwrap();

    // Samma regel en gång till ger ett begripligt fel, både när den skapas och när en annan ändras till den
    let dubblett = bank::skapa_regel(&db, &ctx, "månadsavgift", "ut", 6570, "", "", Ore(9_900)).await;
    assert!(matches!(dubblett, Err(grundbok_core::Fel::Konflikt(_))), "{dubblett:?}");
    let annan = bank::skapa_regel(&db, &ctx, "hyra", "ut", 5010, "", "", Ore::ZERO).await.unwrap();
    let krock = bank::andra_regel(&db, &ctx, annan.id, "månadsavgift", "ut", 6570, "", "", Ore(9_900)).await;
    assert!(matches!(krock, Err(grundbok_core::Fel::Konflikt(_))), "{krock:?}");
    bank::ta_bort_regel(&db, &ctx, annan.id).await.unwrap();

    // 2. Förslag ska matcha exakt den utgående raden
    let forslag = grundbok_core::bankforslag::foresla(&db, ctx.id()).await.unwrap();
    assert_eq!(forslag.len(), 1);
    assert_eq!(forslag[0].regel.as_ref().unwrap().id, regel_id);
    assert_eq!(forslag[0].regel.as_ref().unwrap().konto_id, 6570);

    // 3. Ändra regeln till annat konto och valfritt belopp (ore = 0)
    grundbok_core::command::execute(
        &db,
        &moduler,
        &ctx,
        grundbok_core::command::Command::AndraBankregel {
            regel_id,
            innehaller: "månadsavgift".into(),
            riktning: "ut".into(),
            konto: 6540,
            namn: "IT/Bank".into(),
            motpart: "Swedbank".into(),
            ore: Ore::ZERO,
        },
        false,
    )
    .await
    .unwrap();
    let forslag2 = grundbok_core::bankforslag::foresla(&db, ctx.id()).await.unwrap();
    assert_eq!(forslag2.len(), 1);
    assert_eq!(forslag2[0].regel.as_ref().unwrap().konto_id, 6540);

    // 4. Ta bort regeln -> inga förslag längre
    grundbok_core::command::execute(
        &db,
        &moduler,
        &ctx,
        grundbok_core::command::Command::TaBortBankregel { regel_id },
        false,
    )
    .await
    .unwrap();
    assert!(grundbok_core::bankforslag::foresla(&db, ctx.id()).await.unwrap().is_empty());
}

#[tokio::test]
async fn sie4_export_kodas_i_pc8_cp437() {
    let (db, _store, _dir, ctx) = setup(Bolagsform::Ab, Metod::Faktura).await;
    let v = tjanst::bokfor(
        &db,
        &ctx,
        &NyVerifikation {
            datum: NaiveDate::from_ymd_opt(2025, 3, 10).unwrap(),
            text: "Försäljning åäö ÅÄÖ €".into(),
            motpart: "Kund AB".into(),
            hanvisning: "".into(),
            kalla: "manuell".into(),
            rader: vec![
                NyRad { konto: 1930, ore: Ore(10_000) },
                NyRad { konto: 3001, ore: Ore(-10_000) },
            ],
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await
    .unwrap();
    let ar: Rakenskapsar = sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ?")
        .bind(v.verifikation.ar_id)
        .fetch_one(db.pool())
        .await
        .unwrap();

    let pc8 = sie::exportera_pc8(&db, &ctx, &ar).await.unwrap();
    // Får inte innehålla UTF-8-sekvensen för 'ö' (C3 B6)
    assert!(
        !pc8.windows(2).any(|w| w == [0xC3, 0xB6]),
        "PC8-export får inte innehålla UTF-8-kodat ö"
    );
    // Måste innehålla CP437-sekvensen för "åäö ÅÄÖ ?" -> [0x86, 0x84, 0x94, b' ', 0x8F, 0x8E, 0x99, b' ', b'?']
    let vantad = [0x86, 0x84, 0x94, b' ', 0x8F, 0x8E, 0x99, b' ', b'?'];
    assert!(
        pc8.windows(vantad.len()).any(|w| w == vantad),
        "PC8-export måste koda åäö ÅÄÖ enligt CP437 och ersätta okända tecken med '?'"
    );
}

#[tokio::test]
async fn momsrutor_stryker_oren_mot_noll_for_positiva_och_negativa_belopp() {
    let (db, _store, _dir, ctx) = setup(Bolagsform::Ab, Metod::Faktura).await;

    // 1. Positivt belopp: 100,60 kr utgående moms (2611) och 50,90 kr ingående moms (2641)
    tjanst::bokfor(
        &db,
        &ctx,
        &NyVerifikation {
            datum: NaiveDate::from_ymd_opt(2025, 2, 10).unwrap(),
            text: "Försäljning med ören".into(),
            motpart: "Kund AB".into(),
            hanvisning: "".into(),
            kalla: "manuell".into(),
            rader: vec![
                NyRad { konto: 1930, ore: Ore(50_300) },
                NyRad { konto: 3001, ore: Ore(-40_240) },
                NyRad { konto: 2611, ore: Ore(-10_060) },
            ],
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await
    .unwrap();
    tjanst::bokfor(
        &db,
        &ctx,
        &NyVerifikation {
            datum: NaiveDate::from_ymd_opt(2025, 2, 15).unwrap(),
            text: "Inköp med ören".into(),
            motpart: "Lev AB".into(),
            hanvisning: "".into(),
            kalla: "manuell".into(),
            rader: vec![
                NyRad { konto: 5410, ore: Ore(20_360) },
                NyRad { konto: 2641, ore: Ore(5_090) },
                NyRad { konto: 1930, ore: Ore(-25_450) },
            ],
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await
    .unwrap();

    let rutor_q1 = tjanst::momsrutor(
        &db,
        ctx.id(),
        NaiveDate::from_ymd_opt(2025, 1, 1).unwrap(),
        NaiveDate::from_ymd_opt(2025, 3, 31).unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(rutor_q1["10"], 100, "100,60 kr ska strykas till 100");
    assert_eq!(rutor_q1["48"], 50, "50,90 kr ska strykas till 50");
    assert_eq!(rutor_q1["49"], 50, "ruta 49 ska summeras ur strukna rutor (100 - 50)");

    // 2. Negativt belopp i Q2 (kreditering -100,60 kr på 2611) -> ska strykas mot noll till -100
    tjanst::bokfor(
        &db,
        &ctx,
        &NyVerifikation {
            datum: NaiveDate::from_ymd_opt(2025, 5, 10).unwrap(),
            text: "Kreditering med ören".into(),
            motpart: "Kund AB".into(),
            hanvisning: "".into(),
            kalla: "manuell".into(),
            rader: vec![
                NyRad { konto: 1930, ore: Ore(-50_300) },
                NyRad { konto: 3001, ore: Ore(40_240) },
                NyRad { konto: 2611, ore: Ore(10_060) },
            ],
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await
    .unwrap();
    let rutor_q2 = tjanst::momsrutor(
        &db,
        ctx.id(),
        NaiveDate::from_ymd_opt(2025, 4, 1).unwrap(),
        NaiveDate::from_ymd_opt(2025, 6, 30).unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(rutor_q2["10"], -100, "-100,60 kr ska strykas mot noll till -100");
    assert_eq!(rutor_q2["49"], -100);
}

#[tokio::test]
async fn kundforlust_minskar_ruta_05_och_rattelse_lagger_tillbaka_det() {
    let (db, _store, _dir, ctx) = setup(Bolagsform::Ab, Metod::Faktura).await;
    let kund = faktura::skapa_kund(&db, &ctx, "Kund AB", "Gatan 1", "Stockholm", "556000-0001")
        .await
        .unwrap();
    let utkast = faktura::skapa_utkast(
        &db,
        &ctx,
        kund.id,
        30,
        &[NyFakturaRad {
            beskrivning: "Tjänst".into(),
            antal_tusendelar: 1000,
            enhet: "st".into(),
            apris_ore: 100_000, // 1 000 kr + 250 kr moms
            momssats: 25,
            extern_artikel_ref: String::new(),
        }],
    )
    .await
    .unwrap();
    let f = faktura::utfarda(&db, &ctx, utkast.id, NaiveDate::from_ymd_opt(2025, 2, 1).unwrap())
        .await
        .unwrap();

    let fran = NaiveDate::from_ymd_opt(2025, 1, 1).unwrap();
    let tom = NaiveDate::from_ymd_opt(2025, 12, 31).unwrap();

    let kf = grundbok_core::betalning::bokfor_kundforlust(
        &db,
        &ctx,
        f.id,
        NaiveDate::from_ymd_opt(2025, 3, 1).unwrap(),
        None,
        "Konkurs",
    )
    .await
    .unwrap();
    assert_eq!(kf.verifikation.kalla, "kundforlust");

    let rutor_efter_kf = tjanst::momsrutor(&db, ctx.id(), fran, tom).await.unwrap();
    assert_eq!(rutor_efter_kf["05"], 0, "ruta 05 ska minskas med kundförlustens underlag");
    assert_eq!(rutor_efter_kf["10"], 0, "ruta 10 ska vara 0 efter full kundförlust");

    // Rätta kundförlusten -> ruta 05 och ruta 10 ska återgå till 1000 och 250
    tjanst::ratta(
        &db,
        &ctx,
        kf.verifikation.id,
        Some(NaiveDate::from_ymd_opt(2025, 3, 5).unwrap()),
        None,
        None,
    )
    .await
    .unwrap();
    let rutor_efter_ratt = tjanst::momsrutor(&db, ctx.id(), fran, tom).await.unwrap();
    assert_eq!(rutor_efter_ratt["05"], 1000);
    assert_eq!(rutor_efter_ratt["10"], 250);
}

#[tokio::test]
async fn arsavslut_stoppas_av_hinder_och_kan_stangas_nar_allt_ar_klart() {
    let (db, store, _dir, ctx) = setup(Bolagsform::Ab, Metod::Faktura).await;

    // 1. Pågående år (2026) med nollresultat får inte stängas före 2026-12-31
    let v_2026 = tjanst::bokfor(
        &db,
        &ctx,
        &NyVerifikation {
            datum: NaiveDate::from_ymd_opt(2026, 2, 1).unwrap(),
            text: "Start 2026".into(),
            motpart: "Ägare".into(),
            hanvisning: "".into(),
            kalla: "manuell".into(),
            rader: vec![
                NyRad { konto: 1930, ore: Ore(250_000) },
                NyRad { konto: 2081, ore: Ore(-250_000) },
            ],
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await
    .unwrap();
    let hinder_2026 = bokslut::arsavslut_hinder(&db, ctx.id(), v_2026.verifikation.ar_id)
        .await
        .unwrap();
    assert!(
        hinder_2026.iter().any(|h| h.contains("inte slut ännu")),
        "pågående år ska stoppas: {hinder_2026:?}"
    );
    assert!(bokslut::arsavslut(&db, &ctx, v_2026.verifikation.ar_id).await.is_err());

    // 2. Nytt företag: 2024 öppet + 2025 med oredovisad moms, obokförd bankrad och kvitto
    let (db2, store2, _dir2, ctx2) = setup(Bolagsform::Ab, Metod::Faktura).await;
    let v_2024 = tjanst::bokfor(
        &db2,
        &ctx2,
        &NyVerifikation {
            datum: NaiveDate::from_ymd_opt(2024, 6, 1).unwrap(),
            text: "Intäkt 2024".into(),
            motpart: "Kund AB".into(),
            hanvisning: "".into(),
            kalla: "manuell".into(),
            rader: vec![
                NyRad { konto: 1930, ore: Ore(100_000) },
                NyRad { konto: 3001, ore: Ore(-100_000) },
            ],
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await
    .unwrap();
    let v_2025 = tjanst::bokfor(
        &db2,
        &ctx2,
        &NyVerifikation {
            datum: NaiveDate::from_ymd_opt(2025, 6, 1).unwrap(),
            text: "Försäljning med moms".into(),
            motpart: "Kund AB".into(),
            hanvisning: "".into(),
            kalla: "manuell".into(),
            rader: vec![
                NyRad { konto: 1930, ore: Ore(125_000) },
                NyRad { konto: 3001, ore: Ore(-100_000) },
                NyRad { konto: 2611, ore: Ore(-25_000) },
            ],
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await
    .unwrap();
    let bank_r = bank::tolka_klistrad("2025-07-01\tAvgift\t-50,00\t1000,00").unwrap();
    bank::spara_bankimport(&db2, &store2, &ctx2, "b.txt", 1930, b"b", &bank_r, true)
        .await
        .unwrap();
    underlag::spara(&db2, &store2, &ctx2, "obokf.pdf", "application/pdf", b"%PDF-1.4 x")
        .await
        .unwrap();

    let hinder_2025 = bokslut::arsavslut_hinder(&db2, ctx2.id(), v_2025.verifikation.ar_id)
        .await
        .unwrap();
    assert!(
        hinder_2025.iter().any(|h| h.contains("Tidigare räkenskapsår")),
        "2025 före 2024 ska stoppas: {hinder_2025:?}"
    );
    assert!(
        hinder_2025.iter().any(|h| h.contains("oredovisad moms")),
        "oredovisad moms på 2611 ska stoppas: {hinder_2025:?}"
    );
    assert!(
        hinder_2025.iter().any(|h| h.contains("obokförda bankrader")),
        "obokförd bankrad ska stoppas: {hinder_2025:?}"
    );
    assert!(
        hinder_2025.iter().any(|h| h.contains("obokförda underlag")),
        "obokfört kvitto ska stoppas: {hinder_2025:?}"
    );
    assert!(
        hinder_2025.iter().any(|h| h.contains("Bankavstämning")),
        "saknad bankavstämning ska stoppas: {hinder_2025:?}"
    );
    assert!(bokslut::arsavslut(&db2, &ctx2, v_2025.verifikation.ar_id).await.is_err());

    // 2024 har dessutom ett obokfört kvitto utan datum -> stoppas tills det bokförts eller inte finns
    let _ = (store, v_2024);
}

#[tokio::test]
async fn kontantmetoden_bokslutsfordringar_hinder_och_betalning_aret_efter() {
    let (db, store, _dir, ctx) = setup(Bolagsform::Enskild, Metod::Kontant).await;
    let moduler = grundbok_core::modul::ModulRegistry::new();

    // Skapa räkenskapsår 2025 via en liten startverifikation
    let start_v = tjanst::bokfor(
        &db,
        &ctx,
        &NyVerifikation {
            datum: NaiveDate::from_ymd_opt(2025, 1, 15).unwrap(),
            text: "Egen insättning".into(),
            motpart: "Ägare".into(),
            hanvisning: "".into(),
            kalla: "manuell".into(),
            rader: vec![
                NyRad { konto: 1930, ore: Ore(100_000) },
                NyRad { konto: 2018, ore: Ore(-100_000) },
            ],
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await
    .unwrap();
    let ar_id = start_v.verifikation.ar_id;

    // 1. Obetald kundfaktura på 1 250 kr utfärdad i mars 2025
    let kund = faktura::skapa_kund(&db, &ctx, "Kund AB", "Gatan 1", "Stockholm", "556000-0001")
        .await
        .unwrap();
    let utkast = faktura::skapa_utkast(
        &db,
        &ctx,
        kund.id,
        30,
        &[NyFakturaRad {
            beskrivning: "Konsult".into(),
            antal_tusendelar: 1000,
            enhet: "st".into(),
            apris_ore: 100_000,
            momssats: 25,
            extern_artikel_ref: String::new(),
        }],
    )
    .await
    .unwrap();
    let f = faktura::utfarda(&db, &ctx, utkast.id, NaiveDate::from_ymd_opt(2025, 3, 10).unwrap())
        .await
        .unwrap();

    // 2. Obetald leverantörsfaktura på 500 kr (inkl 100 kr moms) i november 2025
    let lev_u = underlag::spara(&db, &store, &ctx, "lev_kontant.pdf", "application/pdf", b"%PDF-1.4 k")
        .await
        .unwrap();
    andra(&db, sqlx::query(
        "UPDATE underlag SET status = 'obetald', leverantor = 'Lev AB', datum = '2025-11-20', \
         total_ore = 50000, moms_ore = 10000, konto_id = 5410 WHERE id = ?",
    )
    .bind(lev_u.id))
    .await
    .unwrap();

    // 3. Årsavslut måste nekas innan obetalda fakturor tagits upp på 1510/2440
    assert!(
        bokslut::arsavslut(&db, &ctx, ar_id).await.is_err(),
        "årsavslut ska nekas när obetalda fakturor saknar bokslutsbokning"
    );

    // 4. Provkör bokfor_bokslutsfordringar (?dry_run=true) -> sparar inget
    let prov = grundbok_core::command::execute(
        &db,
        &moduler,
        &ctx,
        grundbok_core::command::Command::BokforBokslutsfordringar { ar_id },
        true,
    )
    .await
    .unwrap();
    assert!(prov.dry_run);
    assert_eq!(prov.result.as_array().unwrap().len(), 2);

    // 5. Bokför bokslutsfordringar på 2025-12-31
    let bokf = grundbok_core::command::execute(
        &db,
        &moduler,
        &ctx,
        grundbok_core::command::Command::BokforBokslutsfordringar { ar_id },
        false,
    )
    .await
    .unwrap();
    assert_eq!(bokf.result.as_array().unwrap().len(), 2);

    // Nu återstår bara momsen (som omfattar de obetalda fakturorna) och bankavstämningen
    let ar_slut = NaiveDate::from_ymd_opt(2025, 12, 31).unwrap();
    grundbok_core::moms::bokfor_period(&db, &ctx, NaiveDate::from_ymd_opt(2025, 1, 1).unwrap(), ar_slut)
        .await
        .unwrap();
    grundbok_core::bank::skapa_avstamning(&db, &ctx, ar_id, 1930, ar_slut, Ore(100_000), None, "")
        .await
        .unwrap();
    bokslut::arsavslut(&db, &ctx, ar_id).await.unwrap();

    // 6. Betalning i januari 2026 ska reglera 1510 och 2440 (inte dubbelbokföra intäkt/kostnad)
    let bet_kund = grundbok_core::betalning::betala_kundfaktura(
        &db,
        &ctx,
        f.id,
        NaiveDate::from_ymd_opt(2026, 1, 15).unwrap(),
        Ore(125_000),
        None,
        None,
        true,
    )
    .await
    .unwrap();
    assert!(bet_kund.rader.iter().any(|r| r.konto_id == 1510 && r.ore == -125_000));
    assert!(!bet_kund.rader.iter().any(|r| r.konto_id == 3001));

    let bet_lev = grundbok_core::betalning::betala_leverantorsfaktura(
        &db,
        &ctx,
        lev_u.id,
        NaiveDate::from_ymd_opt(2026, 1, 20).unwrap(),
        Ore(50_000),
        None,
        None,
        true,
        None,
    )
    .await
    .unwrap();
    assert!(bet_lev.rader.iter().any(|r| r.konto_id == 2440 && r.ore == 50_000));
    assert!(!bet_lev.rader.iter().any(|r| r.konto_id == 5410));
}

#[tokio::test]
async fn sie4_verifikation_har_registreringsdatum_och_ursprunglig_signatur() {
    let (db, _store, _dir, ctx_base) = setup(Bolagsform::Ab, Metod::Faktura).await;

    let anna_id: i64 = sqlx::query_scalar(
        "SELECT id FROM anvandare WHERE anvandarnamn = 'anna'",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    let revisor_id = foretag::skapa_anvandare(&db, "revisorn", "Revisor Test", "", "hemligt123").await.unwrap();

    let ctx_anna = ForetagCtx::new(ctx_base.id(), Actor::new(anna_id, "anna", "test"));
    let ctx_revisor = ForetagCtx::new(ctx_base.id(), Actor::new(revisor_id, "revisorn", "test"));

    let ver = tjanst::bokfor(
        &db,
        &ctx_anna,
        &NyVerifikation {
            datum: NaiveDate::from_ymd_opt(2026, 3, 10).unwrap(),
            text: "Prov".into(),
            motpart: "Leverantör AB".into(),
            hanvisning: "".into(),
            kalla: "manuell".into(),
            rader: vec![
                NyRad { konto: 5410, ore: Ore(10_000) },
                NyRad { konto: 1930, ore: Ore(-10_000) },
            ],
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await
    .unwrap();

    let reg_datum = chrono::DateTime::parse_from_rfc3339(&ver.verifikation.skapad)
        .map(|dt| grundbok_core::types::svenskt_datum(dt.with_timezone(&chrono::Utc)))
        .unwrap();
    let reg_str = reg_datum.format("%Y%m%d").to_string();

    let ar: foretag::Rakenskapsar =
        sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ?")
            .bind(ver.verifikation.ar_id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    let sie_text = sie::exportera(&db, &ctx_revisor, &ar).await.unwrap();

    let ver_rad = sie_text
        .lines()
        .find(|l| l.starts_with("#VER "))
        .expect("SIE-exporten ska innehålla en #VER-rad");
    let forvantad = format!("#VER \"A\" 1 20260310 \"Prov\" {reg_str} \"anna\"");
    assert_eq!(ver_rad, forvantad);
    assert!(
        sie_text.contains("\"revisorn\""),
        "#GEN ska fortfarande ange vem som skapade exporten"
    );
}

#[tokio::test]
async fn sie_granskning_visar_fel_och_bokfor_inget() {
    let db = Db::connect_memory().await.unwrap();
    let uid = foretag::skapa_anvandare(&db, "sie", "Sie", "sie@example.se", "hemligt123").await.unwrap();
    let nytt = foretag::NyttForetag {
        namn: "Importen AB".into(),
        orgnr: "559111-2233".into(),
        form: Bolagsform::Ab,
        metod: Metod::Faktura,
        momsregistrerad: false,
        momsperiod: None,
        ar_borjar: Some(1),
    };
    let f = foretag::skapa_foretag(&db, uid, nytt).await.unwrap();
    let ctx = ForetagCtx::new(f.id, Actor::new(uid, "sie", "test"));
    let fil = |orgnr: &str, kredit: &str, konto: u16| {
        format!(
            "#FNAMN \"Importen AB\"\r\n#ORGNR {orgnr}\r\n#RAR 0 20250101 20251231\r\n#IB 0 1930 100.00\r\n\
             #VER A 1 20250310 \"Porto\"\r\n{{\r\n#TRANS {konto} {{}} 50.00\r\n#TRANS 1930 {{}} -{kredit}\r\n}}\r\n"
        )
    };
    let antal = || async {
        let (n,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM verifikation").fetch_one(db.pool()).await.unwrap();
        n
    };

    let ratt = fil("559111-2233", "50.00", 6250);
    let g = sie::granska_import(&db, &ctx, &ratt).await.unwrap();
    assert_eq!((g.antal_verifikationer, g.hinder, g.ingaende_balans.len()), (1, None, 1));
    assert_eq!(antal().await, 0, "granskningen bokför inget");

    let g = sie::granska_import(&db, &ctx, &fil("556000-0175", "50.00", 6250)).await.unwrap();
    assert!(g.varningar.iter().any(|v| v.contains("Organisationsnumret")), "{:?}", g.varningar);
    let g = sie::granska_import(&db, &ctx, &fil("559111-2233", "40.00", 6250)).await.unwrap();
    assert!(g.hinder.unwrap().contains("Debet och kredit"));
    let g = sie::granska_import(&db, &ctx, &fil("559111-2233", "50.00", 6999)).await.unwrap();
    assert_eq!(g.saknade_konton, [6999]);
    assert!(g.hinder.is_some());

    sie::importera(&db, &ctx, &ratt).await.unwrap();
    let g = sie::granska_import(&db, &ctx, &ratt).await.unwrap();
    assert!(g.varningar.iter().any(|v| v.contains("redan")), "{:?}", g.varningar);
    assert_eq!(antal().await, 1);
}
