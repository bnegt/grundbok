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
    let (_imp, nya, dubb) = bank::spara_bankimport(&db, &store, &ctx, "bank.txt", 1930, b"raw", &rader, true)
        .await
        .unwrap();
    assert_eq!((nya, dubb), (1, 0));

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
    assert!(godk.verifikation.nummer >= 3);

    // Årsavslut HB fördelar vinst 50/50 mellan 2019 och 2029
    let ar: Rakenskapsar =
        sqlx::query_as("SELECT * FROM rakenskapsar WHERE foretag_id = ? LIMIT 1")
            .bind(ctx.id())
            .fetch_one(db.pool())
            .await
            .unwrap();
    let slut_ver = bokslut::arsavslut(&db, &ctx, ar.id).await.unwrap().unwrap();
    assert!(slut_ver.rader.iter().any(|r| r.konto_id == 2019));
    assert!(slut_ver.rader.iter().any(|r| r.konto_id == 2029));

    // Företagspaket (ZIP) innehåller manifest, SIE och kvitto
    let zip_bytes = paket::exportera_paket(&db, &store, &ctx).await.unwrap();
    assert!(zip_bytes.len() > 100);
}

#[tokio::test]
async fn momsperiod_bokfor_las_och_aterkalla_med_provkorning() {
    let (db, _store, _dir, ctx) = setup(Bolagsform::Ab, Metod::Faktura).await;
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
