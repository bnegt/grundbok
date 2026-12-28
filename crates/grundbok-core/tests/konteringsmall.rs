//! Tester för konteringsmallar (#317): moms 25/12/6 %, avrundning, inaktivt konto och företagsskydd.

use chrono::NaiveDate;
use grundbok_core::foretag::{self, NyttForetag};
use grundbok_core::konteringsmall::{self, MallRad};
use grundbok_core::tjanst::{self, NyRad, NyVerifikation};
use grundbok_core::{Actor, Bolagsform, Db, ForetagCtx, Metod, Ore};

async fn skapa_testforetag(db: &Db, uid: i64, namn: &str, orgnr: &str, form: Bolagsform) -> ForetagCtx {
    let f = foretag::skapa_foretag(
        db,
        uid,
        NyttForetag {
            namn: namn.into(),
            orgnr: orgnr.into(),
            form,
            metod: Metod::Faktura,
            momsregistrerad: true,
            momsperiod: Some("kvartal".into()),
            ar_borjar: None,
        },
    )
    .await
    .unwrap();
    ForetagCtx::new(f.id, Actor::new(uid, "test", "test"))
}

#[tokio::test]
async fn moms_25_12_och_6_procent_samt_avrundning_balanserar_alltid() {
    let db = Db::connect_memory().await.unwrap();
    let uid = foretag::skapa_anvandare(&db, "anna", "Anna", "a@example.se", "Hemligt123!").await.unwrap();
    let ctx = skapa_testforetag(&db, uid, "Test AB", "556000-0001", Bolagsform::Ab).await;

    // 25 % moms på 1000,00 kr (100000 öre) -> netto 80000, moms 20000, bank -100000
    let r25 = konteringsmall::berakna_rader(
        &db,
        ctx.id(),
        &[
            MallRad::Moms { konto: 6110, sats: 25, kredit: false, netto: true, avrundningsrad: true },
            MallRad::Moms { konto: 2641, sats: 25, kredit: false, netto: false, avrundningsrad: false },
            MallRad::Andel { konto: 1930, procent: 100.0, kredit: true, avrundningsrad: false },
        ],
        Some(100_000),
    )
    .await
    .unwrap();
    assert_eq!(r25[0].ore, 80_000);
    assert_eq!(r25[1].ore, 20_000);
    assert_eq!(r25[2].ore, -100_000);
    assert_eq!(r25.iter().map(|r| r.ore).sum::<i64>(), 0);

    // 12 % moms på 100,00 kr (10000 öre) -> moms = round(10000*12/112) = 1071, netto = 8929
    let r12 = konteringsmall::berakna_rader(
        &db,
        ctx.id(),
        &[
            MallRad::Moms { konto: 6071, sats: 12, kredit: false, netto: true, avrundningsrad: true },
            MallRad::Moms { konto: 2641, sats: 12, kredit: false, netto: false, avrundningsrad: false },
            MallRad::Andel { konto: 1930, procent: 100.0, kredit: true, avrundningsrad: false },
        ],
        Some(10_000),
    )
    .await
    .unwrap();
    assert_eq!(r12[1].ore, 1_071);
    assert_eq!(r12[0].ore, 8_929);
    assert_eq!(r12.iter().map(|r| r.ore).sum::<i64>(), 0);

    // 6 % moms på 100,00 kr (10000 öre) -> moms = round(10000*6/106) = 566, netto = 9434
    let r6 = konteringsmall::berakna_rader(
        &db,
        ctx.id(),
        &[
            MallRad::Moms { konto: 6970, sats: 6, kredit: false, netto: true, avrundningsrad: true },
            MallRad::Moms { konto: 2641, sats: 6, kredit: false, netto: false, avrundningsrad: false },
            MallRad::Andel { konto: 1930, procent: 100.0, kredit: true, avrundningsrad: false },
        ],
        Some(10_000),
    )
    .await
    .unwrap();
    assert_eq!(r6[1].ore, 566);
    assert_eq!(r6[0].ore, 9_434);
    assert_eq!(r6.iter().map(|r| r.ore).sum::<i64>(), 0);

    // Avrundning i ören på 3 lika delar (33.33 % * 3 av 100 öre) hamnar på markerad avrundningsrad (rad 1).
    let avrund = konteringsmall::berakna_rader(
        &db,
        ctx.id(),
        &[
            MallRad::Andel { konto: 6110, procent: 33.33, kredit: false, avrundningsrad: false },
            MallRad::Andel { konto: 5010, procent: 33.33, kredit: false, avrundningsrad: true },
            MallRad::Andel { konto: 6570, procent: 33.33, kredit: false, avrundningsrad: false },
            MallRad::Andel { konto: 1930, procent: 100.0, kredit: true, avrundningsrad: false },
        ],
        Some(100),
    )
    .await
    .unwrap();
    assert_eq!(avrund.iter().map(|r| r.ore).sum::<i64>(), 0);
    assert_eq!(avrund[0].ore, 33);
    assert_eq!(avrund[1].ore, 34); // avrundningsraden tog diffen på +1 öre
    assert_eq!(avrund[2].ore, 33);
    assert_eq!(avrund[3].ore, -100);
}

#[tokio::test]
async fn foretagsskydd_inaktivt_konto_och_spara_verifikation_som_mall() {
    let db = Db::connect_memory().await.unwrap();
    let uid = foretag::skapa_anvandare(&db, "anna", "Anna", "a@example.se", "Hemligt123!").await.unwrap();
    let c1 = skapa_testforetag(&db, uid, "Bolag 1 AB", "556000-0011", Bolagsform::Ab).await;
    let c2 = skapa_testforetag(&db, uid, "Bolag 2 EF", "19800101-1234", Bolagsform::Enskild).await;

    let mall = konteringsmall::skapa(
        &db,
        &c1,
        "Hyra",
        "Lokalhyra",
        "Fastighets AB",
        &[
            MallRad::Andel { konto: 5010, procent: 100.0, kredit: false, avrundningsrad: true },
            MallRad::Andel { konto: 1930, procent: 100.0, kredit: true, avrundningsrad: false },
        ],
    )
    .await
    .unwrap();

    // Företag 2 kan varken läsa, ändra eller ta bort företag 1:s mall.
    assert!(konteringsmall::hamta(&db, c2.id(), mall.id).await.is_err());
    assert!(konteringsmall::uppdatera(&db, &c2, mall.id, "Kapa", "", "", &mall.rader).await.is_err());
    assert!(konteringsmall::ta_bort(&db, &c2, mall.id).await.is_err());
    assert!(konteringsmall::lista(&db, c2.id()).await.unwrap().is_empty());

    // Inaktivt konto ger ett tydligt fel.
    foretag::spara_kontoval(&db, &c1, 5010, "Lokalhyra", None, None, Some(false)).await.unwrap();
    let err = konteringsmall::berakna_rader(&db, c1.id(), &mall.rader, Some(50_000))
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("inaktivt"), "oväntat felmeddelande: {err}");

    // Befintlig verifikation kan sparas som mall utan att påverka bokföringen.
    let ver = tjanst::bokfor(
        &db,
        &c1,
        &NyVerifikation {
            datum: NaiveDate::from_ymd_opt(2026, 1, 15).unwrap(),
            text: "Kaffe".into(),
            motpart: "Kaféet".into(),
            hanvisning: String::new(),
            kalla: "manuell".into(),
            rader: vec![
                NyRad { konto: 6071, ore: Ore(8_929) },
                NyRad { konto: 2641, ore: Ore(1_071) },
                NyRad { konto: 1930, ore: Ore(-10_000) },
            ],
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await
    .unwrap();
    let fran_ver = konteringsmall::spara_verifikation_som_mall(&db, &c1, ver.verifikation.id, "Fika", true)
        .await
        .unwrap();
    assert_eq!(fran_ver.rader.len(), 3);
    let omraknad = konteringsmall::berakna_rader(&db, c1.id(), &fran_ver.rader, Some(20_000))
        .await
        .unwrap();
    assert_eq!(omraknad.iter().map(|r| r.ore).sum::<i64>(), 0);

    // Färdiga mallar fungerar för både AB och enskild firma.
    assert!(konteringsmall::fardiga_mallar(Bolagsform::Enskild, true).iter().any(|m| m.kod == "eget_uttag"));
    assert!(konteringsmall::fardiga_mallar(Bolagsform::Ab, true).iter().any(|m| m.kod == "fskatt_ab"));
}

#[tokio::test]
async fn mall_som_inte_gar_ihop_nekas_i_stallet_for_att_flytta_beloppet() {
    let db = Db::connect_memory().await.unwrap();
    let uid = foretag::skapa_anvandare(&db, "anna", "Anna", "a@example.se", "Hemligt123!").await.unwrap();
    let ctx = skapa_testforetag(&db, uid, "Test AB", "556000-0001", Bolagsform::Ab).await;
    let andel = |konto, procent, kredit| MallRad::Andel { konto, procent, kredit, avrundningsrad: !kredit };
    // 100 % debet mot 50 % kredit är ett skrivfel, inte avrundning
    let fel = konteringsmall::skapa(&db, &ctx, "Fel", "", "", &[andel(6110, 100.0, false), andel(1930, 50.0, true)]).await;
    assert!(fel.unwrap_err().to_string().contains("går inte ihop"));
    let fast = |konto, ore| MallRad::Fast { konto, ore, avrundningsrad: false };
    assert!(konteringsmall::skapa(&db, &ctx, "Fel", "", "", &[fast(6110, 10_000), fast(1930, -9_000)]).await.is_err());
    // Tredjedelar med två decimaler är avrundning, även för stora belopp
    let tredjedelar = [andel(6110, 33.33, false), andel(5010, 33.33, false), andel(6570, 33.33, false), andel(1930, 100.0, true)];
    konteringsmall::skapa(&db, &ctx, "Delad", "", "", &tredjedelar).await.unwrap();
    for total in [1, 99, 12_345_678] {
        let rader = konteringsmall::berakna_rader(&db, ctx.id(), &tredjedelar, Some(total)).await.unwrap();
        assert_eq!(rader.iter().map(|r| r.ore).sum::<i64>(), 0);
        assert_eq!(rader[3].ore, -total);
    }
}

#[tokio::test]
async fn fardiga_mallar_gar_att_anvanda_i_alla_bolagsformer() {
    let db = Db::connect_memory().await.unwrap();
    let uid = foretag::skapa_anvandare(&db, "anna", "Anna", "a@example.se", "Hemligt123!").await.unwrap();
    for (i, form) in [Bolagsform::Enskild, Bolagsform::Hb, Bolagsform::Kb, Bolagsform::Ab].into_iter().enumerate() {
        let ctx = skapa_testforetag(&db, uid, &format!("Prov {i}"), &format!("556000-000{i}"), form).await;
        for momsregistrerad in [true, false] {
            for m in konteringsmall::fardiga_mallar(form, momsregistrerad) {
                let rader = konteringsmall::berakna_rader(&db, ctx.id(), &m.rader, Some(12_345)).await;
                let rader = rader.unwrap_or_else(|e| panic!("{form:?} {}: {e}", m.kod));
                assert_eq!(rader.iter().map(|r| r.ore).sum::<i64>(), 0, "{}", m.kod);
                assert!(momsregistrerad || !m.namn.contains("% moms"), "{}", m.namn);
            }
        }
    }
}
