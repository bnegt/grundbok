//! Delägare i handelsbolag: ändringar, resultatfördelning och kapital, med påhittade uppgifter.

use chrono::NaiveDate;
use grundbok_core::delagare::{self, Resultatdel, UppdateraDelagare};
use grundbok_core::foretag::{self, NyttForetag, Rakenskapsar};
use grundbok_core::tjanst::{self, NyRad, NyVerifikation};
use grundbok_core::{angra, bokslut, ink4, Actor, Bolagsform, Db, ForetagCtx, Metod, Ore};

struct Miljo {
    db: Db,
    ctx: ForetagCtx,
}

async fn miljo(form: Bolagsform) -> Miljo {
    let db = Db::connect_memory().await.unwrap();
    let uid = foretag::skapa_anvandare(&db, "eva", "Eva Test", "eva@example.se", "hemligt123").await.unwrap();
    let nytt = NyttForetag {
        namn: "Två Bolagsmän".into(),
        orgnr: "969700-1234".into(),
        form,
        metod: Metod::Faktura,
        momsregistrerad: false,
        momsperiod: None,
        ar_borjar: Some(1),
    };
    let f = foretag::skapa_foretag(&db, uid, nytt).await.unwrap();
    let ctx = ForetagCtx::new(f.id, Actor::new(uid, "eva", "test"));
    Miljo { db, ctx }
}

impl Miljo {
    async fn delagare(&self, plats: u8, t: i64, n: i64) -> i64 {
        foretag::lagg_till_delagare(&self.db, &self.ctx, plats, &format!("Delägare {plats}"), "person", "", t, n)
            .await
            .unwrap()
            .id
    }

    /// Bokför och ger räkenskapsåret.
    async fn bokfor(&self, datum: &str, rader: &[(u16, i64)]) -> i64 {
        let ny = NyVerifikation {
            datum: datum.parse::<NaiveDate>().unwrap(),
            text: "Prov".into(),
            motpart: "Prov".into(),
            hanvisning: String::new(),
            kalla: "manuell".into(),
            rader: rader.iter().map(|&(konto, ore)| NyRad { konto, ore: Ore(ore) }).collect(),
            rattar_id: None,
            i_last_period: false,
        };
        tjanst::bokfor(&self.db, &self.ctx, &ny).await.unwrap().verifikation.ar_id
    }

    async fn ar(&self, id: i64) -> Rakenskapsar {
        sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ?").bind(id).fetch_one(self.db.pool()).await.unwrap()
    }

    /// (början, uttag, insatt, resultat, slut) per delägare
    async fn kapital(&self, ar_id: i64) -> (bool, Vec<[i64; 5]>) {
        let k = delagare::kapital(&self.db, &self.ctx, &self.ar(ar_id).await).await.unwrap();
        let rader = k.delagare.iter().map(|d| [d.borjan, d.uttag, d.insatt, d.resultat, d.slut].map(|o| o.raw()));
        (k.bekraftad, rader.collect())
    }

    async fn hinder(&self, ar_id: i64) -> String {
        bokslut::arsavslut_hinder(&self.db, self.ctx.id(), ar_id).await.unwrap().join(" ")
    }

    async fn senaste_handelse(&self, kommando: &str) -> i64 {
        sqlx::query_scalar("SELECT MAX(id) FROM handelse WHERE kommando = ? AND status = 'ok'")
            .bind(kommando)
            .fetch_one(self.db.pool())
            .await
            .unwrap()
    }
}

fn del(delagare_id: i64, belopp: i64) -> Resultatdel {
    Resultatdel { delagare_id, belopp: Ore(belopp) }
}

#[tokio::test]
async fn delagare_andras_och_tas_bort() {
    let m = miljo(Bolagsform::Hb).await;
    let (a, b, c) = (m.delagare(1, 1, 2).await, m.delagare(2, 1, 2).await, m.delagare(3, 1, 3).await);
    let andra = |id, andring: UppdateraDelagare| {
        let m = &m;
        async move { delagare::uppdatera(&m.db, &m.ctx, id, &andring).await }
    };
    let d = andra(a, UppdateraDelagare { namn: Some(" Anna ".into()), andel_n: Some(3), ..Default::default() }).await.unwrap();
    assert_eq!((d.namn.as_str(), d.andel_t, d.andel_n, d.plats), ("Anna", 1, 3, 1));
    assert!(andra(a, UppdateraDelagare { namn: Some(" ".into()), ..Default::default() }).await.is_err());
    assert!(andra(a, UppdateraDelagare { andel_t: Some(4), ..Default::default() }).await.is_err());
    assert!(andra(a, UppdateraDelagare { roll: Some("komplementar".into()), ..Default::default() }).await.is_err());

    m.bokfor("2024-03-01", &[(1910, 5_000), (2028, -5_000)]).await;
    delagare::ta_bort(&m.db, &m.ctx, c).await.unwrap();
    assert!(delagare::ta_bort(&m.db, &m.ctx, c).await.is_err());
    let fel = delagare::ta_bort(&m.db, &m.ctx, b).await.unwrap_err().to_string();
    assert!(fel.contains("finns i bokföringen"), "{fel}");
    delagare::ta_bort(&m.db, &m.ctx, a).await.unwrap();
    // Tillägget kan inte heller ångras när delägaren är använd
    let handelse: i64 = sqlx::query_scalar("SELECT handelse_id FROM andring WHERE slag = 'Delagare' AND objekt = ? AND handling = 'ny'")
        .bind(b)
        .fetch_one(m.db.pool())
        .await
        .unwrap();
    assert!(angra::angra(&m.db, &m.ctx, handelse, false).await.is_err());

    let enskild = miljo(Bolagsform::Enskild).await;
    assert!(foretag::lagg_till_delagare(&enskild.db, &enskild.ctx, 1, "Eva", "person", "", 1, 1).await.is_err());
}

#[tokio::test]
async fn fordelningen_bekraftas_fore_arsavslutet() {
    let m = miljo(Bolagsform::Hb).await;
    let (a, b) = (m.delagare(1, 1, 3).await, m.delagare(2, 1, 3).await);
    let ar = m.bokfor("2024-03-01", &[(1910, 90_000), (3004, -90_000)]).await;
    m.bokfor("2024-04-01", &[(2023, 10_000), (1910, -10_000)]).await;
    m.bokfor("2024-05-01", &[(1910, 4_000), (2018, -4_000)]).await;
    assert!(m.hinder(ar).await.contains("hela bolaget"));
    let halva = UppdateraDelagare { andel_n: Some(2), ..Default::default() };
    for id in [a, b] {
        delagare::uppdatera(&m.db, &m.ctx, id, &halva).await.unwrap();
    }
    assert!(m.hinder(ar).await.contains("900,00 kr, är inte bekräftad"), "{}", m.hinder(ar).await);
    assert_eq!(m.kapital(ar).await, (false, vec![[0, 0, 4_000, 45_000, 49_000], [0, -10_000, 0, 45_000, 35_000]]));
    // Nästa år börjar med samma preliminära fördelning
    let nasta = m.bokfor("2025-01-02", &[(1910, 100), (2028, -100)]).await;
    assert_eq!(m.kapital(nasta).await.1[1], [35_000, 0, 100, 0, 35_100]);

    let bekrafta = |delar: Option<Vec<Resultatdel>>| {
        let m = &m;
        async move { delagare::bekrafta_fordelning(&m.db, &m.ctx, ar, delar.as_deref()).await }
    };
    assert!(bekrafta(Some(vec![del(a, 60_000), del(b, 20_000)])).await.is_err(), "fel summa");
    assert!(bekrafta(Some(vec![del(a, 90_000)])).await.is_err(), "en delägare saknas");
    assert!(bekrafta(Some(vec![del(a, 45_000), del(a, 45_000)])).await.is_err());
    assert_eq!(bekrafta(None).await.unwrap().delar[0].belopp, Ore(45_000));
    assert_eq!(m.hinder(ar).await, "");

    // Ändras resultatet ska det bekräftas igen
    m.bokfor("2024-06-01", &[(1910, 10_000), (3004, -10_000)]).await;
    assert!(bokslut::arsavslut(&m.db, &m.ctx, ar).await.is_err());
    bekrafta(Some(vec![del(a, 75_000), del(b, 25_000)])).await.unwrap();
    let handelse = m.senaste_handelse("bekrafta_resultatfordelning").await;
    let v = bokslut::arsavslut(&m.db, &m.ctx, ar).await.unwrap().unwrap();
    let rader: Vec<_> = v.rader.iter().map(|r| (r.konto_id, r.ore)).collect();
    assert_eq!(rader, [(8999, 100_000), (2019, -75_000), (2029, -25_000)]);

    assert_eq!(m.kapital(ar).await, (true, vec![[0, 0, 4_000, 75_000, 79_000], [0, -10_000, 0, 25_000, 15_000]]));
    assert_eq!(m.kapital(nasta).await.1[1][0], 15_000);
    let skatt = ink4::berakna(&m.db, &m.ar(ar).await).await.unwrap();
    assert_eq!(skatt.delagare.iter().map(|d| d.skattemassigt_resultat_kr).collect::<Vec<_>>(), [750, 250]);

    assert!(bekrafta(None).await.is_err(), "året är avslutat");
    assert!(angra::angra(&m.db, &m.ctx, handelse, false).await.is_err());
    let slag = UppdateraDelagare { slag: Some("foretag".into()), ..Default::default() };
    assert!(delagare::uppdatera(&m.db, &m.ctx, a, &slag).await.is_err());
}

#[tokio::test]
async fn forlust_och_ensam_delagare() {
    let m = miljo(Bolagsform::Hb).await;
    let a = m.delagare(1, 1, 2).await;
    let ar = m.bokfor("2024-03-01", &[(5410, 30_001), (1910, -30_001)]).await;
    assert!(m.hinder(ar).await.contains("minst två delägare"));
    let b = m.delagare(2, 1, 2).await;
    let f = delagare::bekrafta_fordelning(&m.db, &m.ctx, ar, None).await.unwrap();
    assert_eq!(f.resultat, Ore(-30_001));
    assert_eq!(f.delar.iter().map(|d| d.belopp.raw()).sum::<i64>(), -30_001);
    assert_eq!((f.delar[0].delagare_id, f.delar[1].delagare_id), (a, b));
    // En ny delägare gör att bekräftelsen inte gäller
    m.delagare(3, 1, 2).await;
    assert!(m.hinder(ar).await.contains("inte bekräftad"));
}

#[tokio::test]
async fn hb_och_kb_med_fysisk_delagare_kraver_kalenderar() {
    let dag = |y, m, d| NaiveDate::from_ymd_opt(y, m, d).unwrap();
    let m = miljo(Bolagsform::Hb).await;
    m.delagare(1, 1, 2).await;
    // Brutet år nekas när en fysisk person är delägare (3 kap. 1 § BFL)
    let brutet = foretag::satt_forsta_rakenskapsar(&m.db, &m.ctx, dag(2024, 5, 1), dag(2025, 4, 30)).await;
    assert!(brutet.unwrap_err().to_string().contains("kalenderår"));
    // Förkortat eller förlängt år som slutar 31 december går bra
    let kalender = foretag::satt_forsta_rakenskapsar(&m.db, &m.ctx, dag(2024, 5, 1), dag(2024, 12, 31)).await;
    assert!(kalender.is_ok());

    // HB/KB med brutet räkenskapsår: bara juridiska delägare ("foretag") tillåts
    let db = Db::connect_memory().await.unwrap();
    let uid = foretag::skapa_anvandare(&db, "a", "A", "", "hemligt123").await.unwrap();
    let nytt = NyttForetag {
        namn: "Brutet KB".into(),
        orgnr: "969000-0001".into(),
        form: Bolagsform::Kb,
        metod: Metod::Faktura,
        momsregistrerad: false,
        momsperiod: None,
        ar_borjar: Some(5),
    };
    let f = foretag::skapa_foretag(&db, uid, nytt).await.unwrap();
    let ctx = ForetagCtx::new(f.id, Actor::new(uid, "a", "test"));

    let person = foretag::lagg_till_kb_delagare(&db, &ctx, 1, "Anna", "person", "komplementar", Ore::ZERO, "", 1, 2).await;
    assert!(person.unwrap_err().to_string().contains("kalenderår"));

    let bolag = foretag::lagg_till_kb_delagare(&db, &ctx, 1, "Moder AB", "foretag", "komplementar", Ore::ZERO, "", 1, 2)
        .await
        .unwrap();
    // Byte till fysisk person i efterhand nekas också
    let byte = delagare::uppdatera(&db, &ctx, bolag.id, &UppdateraDelagare { slag: Some("person".into()), ..Default::default() }).await;
    assert!(byte.unwrap_err().to_string().contains("kalenderår"));

    // Brutet första räkenskapsår tillåts när bara juridiska personer är delägare
    let ok = foretag::satt_forsta_rakenskapsar(&db, &ctx, dag(2024, 5, 1), dag(2025, 4, 30)).await;
    assert!(ok.is_ok());
}

#[tokio::test]
async fn eget_uttag_ger_ratt_konto_kopplar_bankrad_och_nekar_ogiltiga() {
    use grundbok_core::{bank, delagare::EgetUttag, filstore::FileStore, moms};
    let dag = |y: i32, m: u32, d: u32| chrono::NaiveDate::from_ymd_opt(y, m, d).unwrap();

    // 1. Enskild firma: konto 2013 + bankrad kopplas och kan inte bokföras två gånger
    let db = Db::connect_memory().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::new(dir.path()).unwrap();
    let uid = foretag::skapa_anvandare(&db, "a", "A", "", "hemligt123").await.unwrap();
    let ef = foretag::skapa_foretag(
        &db,
        uid,
        NyttForetag {
            namn: "EF".into(),
            orgnr: "800101-1234".into(),
            form: Bolagsform::Enskild,
            metod: Metod::Kontant,
            momsregistrerad: true,
            momsperiod: Some("kvartal".into()),
            ar_borjar: Some(1),
        },
    )
    .await
    .unwrap();
    let ef_ctx = ForetagCtx::new(ef.id, Actor::new(uid, "a", "test"));

    // Importera en bankrad (-500,00 kr)
    let rad = bank::ImporteradRad {
        datum: dag(2025, 2, 10),
        transaktionsdatum: None,
        text: "Överföring privat".into(),
        ore: Ore(-50_000),
        saldo_ore: None,
    };
    bank::spara_bankimport(&db, &store, &ef_ctx, "bank.csv", 1930, b"csv", &[rad], false).await.unwrap();
    let (bankrad_id,): (i64,) = sqlx::query_as("SELECT id FROM banktransaktion LIMIT 1")
        .fetch_one(db.pool())
        .await
        .unwrap();

    // Noll och negativt nekas
    for fel_ore in [0, -100] {
        assert!(delagare::bokfor_eget_uttag(
            &db,
            &ef_ctx,
            &EgetUttag { datum: dag(2025, 2, 10), belopp_ore: Ore(fel_ore), bankkonto: Some(1930), delagare_id: None, text: String::new(), bankrad_id: None },
        )
        .await
        .is_err());
    }

    // Provkörning + bokföring med bankrad_id
    let uttag = EgetUttag {
        datum: dag(2025, 2, 10),
        belopp_ore: Ore(50_000),
        bankkonto: Some(1930),
        delagare_id: None,
        text: String::new(),
        bankrad_id: Some(bankrad_id),
    };
    let prov = delagare::provkor_eget_uttag(&db, &ef_ctx, &uttag).await.unwrap();
    assert_eq!(prov.rader.len(), 2);
    let ver = delagare::bokfor_eget_uttag(&db, &ef_ctx, &uttag).await.unwrap();
    assert!(ver.rader.iter().any(|r| r.konto_id == 2013 && r.ore == 50_000));
    assert!(ver.rader.iter().any(|r| r.konto_id == 1930 && r.ore == -50_000));

    // Samma bankrad kan inte bokföras igen
    assert!(delagare::bokfor_eget_uttag(&db, &ef_ctx, &uttag).await.is_err());

    // Låst momsperiod nekar
    moms::bokfor_period(&db, &ef_ctx, dag(2025, 1, 1), dag(2025, 3, 31)).await.unwrap();
    assert!(delagare::bokfor_eget_uttag(
        &db,
        &ef_ctx,
        &EgetUttag { datum: dag(2025, 2, 15), belopp_ore: Ore(10_000), bankkonto: Some(1930), delagare_id: None, text: String::new(), bankrad_id: None },
    )
    .await
    .is_err());

    // 2. HB: delägare på plats 1–4 får 2013, 2023, 2033, 2043
    let hb = foretag::skapa_foretag(
        &db,
        uid,
        NyttForetag {
            namn: "HB".into(),
            orgnr: "969000-0010".into(),
            form: Bolagsform::Hb,
            metod: Metod::Faktura,
            momsregistrerad: false,
            momsperiod: None,
            ar_borjar: Some(1),
        },
    )
    .await
    .unwrap();
    let hb_ctx = ForetagCtx::new(hb.id, Actor::new(uid, "a", "test"));
    for (plats, vantat_konto) in [(1_u8, 2013_i64), (2, 2023), (3, 2033), (4, 2043)] {
        let d = foretag::lagg_till_delagare(&db, &hb_ctx, plats, &format!("Delägare {plats}"), "person", "", 1, 4)
            .await
            .unwrap();
        let v = delagare::bokfor_eget_uttag(
            &db,
            &hb_ctx,
            &EgetUttag {
                datum: dag(2025, 4, u32::from(plats)),
                belopp_ore: Ore(10_000),
                bankkonto: Some(1930),
                delagare_id: Some(d.id),
                text: String::new(),
                bankrad_id: None,
            },
        )
        .await
        .unwrap();
        assert!(v.rader.iter().any(|r| r.konto_id == vantat_konto && r.ore == 10_000));
    }

    // 3. Aktiebolag nekas med hänvisning till lön
    let ab = foretag::skapa_foretag(
        &db,
        uid,
        NyttForetag {
            namn: "AB".into(),
            orgnr: "559000-0011".into(),
            form: Bolagsform::Ab,
            metod: Metod::Faktura,
            momsregistrerad: false,
            momsperiod: None,
            ar_borjar: Some(1),
        },
    )
    .await
    .unwrap();
    let ab_ctx = ForetagCtx::new(ab.id, Actor::new(uid, "a", "test"));
    let fel = delagare::bokfor_eget_uttag(
        &db,
        &ab_ctx,
        &EgetUttag { datum: dag(2025, 4, 1), belopp_ore: Ore(10_000), bankkonto: Some(1930), delagare_id: None, text: String::new(), bankrad_id: None },
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(fel.contains("lön"), "AB ska hänvisa till lön: {fel}");
}

#[tokio::test]
async fn ink4_har_alla_belopp_och_gar_ihop() {
    let m = miljo(Bolagsform::Hb).await;
    for plats in 1..=3 {
        m.delagare(plats, 1, 3).await;
    }
    for konto in [1380, 1470, 2420, 3800, 4010, 4990, 8070, 8210] {
        foretag::spara_kontoval(&m.db, &m.ctx, konto, "Eget konto", None, None, Some(true)).await.unwrap();
    }
    let forra = m.bokfor("2024-03-01", &[(1910, 1_000_050), (2010, -500_025), (2020, -500_025)]).await;
    delagare::bekrafta_fordelning(&m.db, &m.ctx, forra, None).await.unwrap();
    m.bokfor("2024-04-01", &[(1910, 100_000), (3004, -100_000)]).await;
    delagare::bekrafta_fordelning(&m.db, &m.ctx, forra, None).await.unwrap();
    bokslut::arsavslut(&m.db, &m.ctx, forra).await.unwrap();

    let ar = m.bokfor("2025-02-01", &[(1380, 200_033), (1470, 50_033), (1910, -250_066)]).await;
    for rader in [
        vec![(1910, 1_000_049), (3004, -900_016), (3800, -100_033)],
        vec![(4010, 100_049), (4990, 20_049), (6072, 10_000), (8070, 30_000), (1910, -160_098)],
        vec![(1910, 5_000), (8314, -5_000)],
        vec![(1910, 40_000), (8210, -40_000)],
        vec![(2013, 70_000), (1910, -70_000)],
        vec![(1910, 25_000), (2028, -25_000)],
        vec![(1910, 60_000), (2420, -60_000)],
    ] {
        m.bokfor("2025-06-01", &rader).await;
    }

    let kontrollera = |u: &ink4::Ink4Underlag| {
        let i = |poster: &[ink4::Ink4Post]| poster.iter().map(|p| (p.ruta.clone(), p.kod.unwrap(), p.kronor)).collect::<Vec<_>>();
        let rutor = |v: &[(&str, u16, i64)]| v.iter().map(|&(r, k, b)| (r.to_string(), k, b)).collect::<Vec<_>>();
        assert_eq!(u.varningar, Vec::<String>::new());
        assert_eq!(i(&u.skulder), rutor(&[("2.31", 7362, 600)]));
        assert_eq!(i(&u.resultat), rutor(&[
            ("3.1", 7410, 9_000), ("3.2", 7510, -200), ("3.3", 7412, 1_000), ("3.6", 7512, 1_000), ("3.7", 7513, 100),
            ("3.13", 7416, 400), ("3.14", 7417, 50), ("3.15", 7521, 300), ("3.18", 7450, 8_850),
        ]));
        // Intäkter 10 450,49 minus kostnader 1 600,98. Öresskillnaden i kapitalet hamnar i 2.20.
        assert_eq!(i(&u.eget_kapital), rutor(&[
            ("2.19", 7310, 11_001), ("2.20", 7311, -451), ("2.21", 7312, 8_850), ("2.23", 7314, 19_400),
        ]));
        let tillgangar: i64 = u.tillgangar.iter().map(|p| p.kronor).sum();
        assert_eq!(tillgangar, 20_000);
        assert!(u.tillgangar.iter().any(|p| p.ruta == "2.10" && p.konton == [1380]));
        assert!(u.tillgangar.iter().any(|p| p.ruta == "2.12"));

        let just: Vec<_> = u.justeringar.iter().map(|j| (j.ruta.as_str(), j.kod, j.tecken * j.kronor)).collect();
        assert_eq!(just, [("4.1", 7650, 8_850), ("4.3a", 7652, 300), ("4.3b", 7653, 100), ("4.5b", 7754, -50), ("4.12", 7670, 9_200)]);
        // 9 200 kr går inte jämnt upp på tre delägare
        assert_eq!(u.delagare.iter().map(|d| d.skattemassigt_resultat_kr).sum::<i64>(), 9_200);
        assert_eq!(u.delagare.iter().map(|d| (d.tillskott_kr, d.uttag_kr)).collect::<Vec<_>>(), [(0, 700), (250, 0), (0, 0)]);
    };
    kontrollera(&ink4::berakna(&m.db, &m.ar(ar).await).await.unwrap());
    // Samma rutor när året är avslutat
    delagare::bekrafta_fordelning(&m.db, &m.ctx, ar, None).await.unwrap();
    bokslut::arsavslut(&m.db, &m.ctx, ar).await.unwrap();
    kontrollera(&ink4::berakna(&m.db, &m.ar(ar).await).await.unwrap());
}

#[tokio::test]
async fn ink4_forlust_och_konto_utan_ruta() {
    let m = miljo(Bolagsform::Hb).await;
    m.delagare(1, 1, 2).await;
    m.delagare(2, 1, 2).await;
    let ar = m.bokfor("2025-03-01", &[(5410, 30_000), (1910, -30_000)]).await;
    let u = ink4::berakna(&m.db, &m.ar(ar).await).await.unwrap();
    assert_eq!((u.resultat[1].ruta.as_str(), u.resultat[1].kod, u.resultat[1].kronor), ("3.19", Some(7550), 300));
    assert!(u.eget_kapital.iter().any(|p| p.ruta == "2.22" && p.kod == Some(7313) && p.kronor == 300));
    let just: Vec<_> = u.justeringar.iter().map(|j| (j.ruta.as_str(), j.tecken * j.kronor)).collect();
    assert_eq!(just, [("4.2", -300), ("4.13", -300)]);
    assert_eq!(u.delagare.iter().map(|d| d.skattemassigt_resultat_kr).collect::<Vec<_>>(), [-150, -150]);

    m.bokfor("2025-04-01", &[(8910, 10_000), (1910, -10_000)]).await;
    let u = ink4::berakna(&m.db, &m.ar(ar).await).await.unwrap();
    assert!(u.varningar.len() == 1 && u.varningar[0].contains("8910") && u.varningar[0].contains("100,00"), "{:?}", u.varningar);
}
