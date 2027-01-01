//! Förslag för bankrader, bankköp utan kvitto och återkommande rader, med påhittade uppgifter.

use chrono::NaiveDate;
use grundbok_core::bank;
use grundbok_core::bankforslag::{self, Forslag, Slag};
use grundbok_core::ctx::{Actor, ForetagCtx};
use grundbok_core::db::Db;
use grundbok_core::faktura::{self, NyFakturaRad};
use grundbok_core::filstore::FileStore;
use grundbok_core::foretag::{self, NyttForetag};
use grundbok_core::tjanst::{self, NyRad, NyVerifikation};
use grundbok_core::types::{Bolagsform, Metod, Ore};
use grundbok_core::underlag::{self, KvittoBokforing, UnderlagUppgifter};

struct Miljo {
    db: Db,
    store: FileStore,
    ctx: ForetagCtx,
    _dir: tempfile::TempDir,
}

fn d(m: u32, dag: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2025, m, dag).unwrap()
}

async fn miljo() -> Miljo {
    let db = Db::connect_memory().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::new(dir.path()).unwrap();
    let uid = foretag::skapa_anvandare(&db, "karin", "Karin", "k@example.se", "hemligt123").await.unwrap();
    let f = foretag::skapa_foretag(
        &db,
        uid,
        NyttForetag {
            namn: "Snickeri Test".into(),
            orgnr: "559000-0001".into(),
            form: Bolagsform::Enskild,
            metod: Metod::Kontant,
            momsregistrerad: true,
            momsperiod: Some("kvartal".into()),
            ar_borjar: Some(1),
        },
    )
    .await
    .unwrap();
    let ctx = ForetagCtx::new(f.id, Actor::new(uid, "karin", "test"));
    Miljo { db, store, ctx, _dir: dir }
}

impl Miljo {
    /// Läser in bankrader och ger deras id i samma ordning.
    async fn bank(&self, konto: u16, rader: &[(&str, &str, &str)]) -> Vec<i64> {
        let text: Vec<String> = rader.iter().map(|(d, t, o)| format!("{d}\t{t}\t{o}")).collect();
        let text = text.join("\n");
        let tolkade = bank::tolka_klistrad(&text).unwrap();
        let (imp, _, _) =
            bank::spara_bankimport(&self.db, &self.store, &self.ctx, "b.txt", konto, text.as_bytes(), &tolkade, true)
                .await
                .unwrap();
        let mut ut = Vec::new();
        for (_, t, _) in rader {
            let (id,): (i64,) = sqlx::query_as("SELECT id FROM banktransaktion WHERE imp_id = ? AND text = ?")
                .bind(imp)
                .bind(t)
                .fetch_one(self.db.pool())
                .await
                .unwrap();
            ut.push(id);
        }
        ut
    }

    async fn forslag(&self, rad: i64) -> Vec<Forslag> {
        let alla = bankforslag::foresla(&self.db, self.ctx.id()).await.unwrap();
        alla.into_iter().find(|f| f.bankrad.id == rad).map(|f| f.forslag).unwrap_or_default()
    }

    async fn kort(&self, rad: i64) -> Vec<(Slag, i64, bool)> {
        self.forslag(rad).await.into_iter().map(|f| (f.slag, f.id, f.sakert)).collect()
    }

    async fn faktura(&self, kund: &str, ore: i64) -> i64 {
        let k = faktura::skapa_kund(&self.db, &self.ctx, kund, "", "", "").await.unwrap();
        let rad = NyFakturaRad {
            beskrivning: "Arbete".into(),
            antal_tusendelar: 1000,
            enhet: "st".into(),
            apris_ore: ore,
            momssats: 25,
            extern_artikel_ref: String::new(),
        };
        let u = faktura::skapa_utkast(&self.db, &self.ctx, k.id, 30, &[rad]).await.unwrap();
        faktura::utfarda(&self.db, &self.ctx, u.id, d(3, 1)).await.unwrap().id
    }

    async fn kvitto(&self, namn: &str, datum: NaiveDate, ore: i64, obetald: bool) -> i64 {
        let data = format!("%PDF-1.4 {namn} {datum} {ore}");
        let id = underlag::spara(&self.db, &self.store, &self.ctx, "k.pdf", "application/pdf", data.as_bytes())
            .await
            .unwrap()
            .id;
        let u = UnderlagUppgifter {
            leverantor: Some(namn.into()),
            datum: Some(datum),
            total_ore: Some(Ore(ore)),
            moms_ore: Some(Ore(ore / 5)),
            konto: Some(5410),
            obetald: Some(obetald),
            ..Default::default()
        };
        underlag::spara_uppgifter(&self.db, &self.ctx, id, &u).await.unwrap();
        id
    }

    async fn boka(&self, datum: NaiveDate, rader: &[(u16, i64)]) -> i64 {
        let ny = NyVerifikation {
            datum,
            text: "Test".into(),
            motpart: "Motpart".into(),
            hanvisning: String::new(),
            kalla: "manuell".into(),
            rader: rader.iter().map(|&(konto, ore)| NyRad { konto, ore: Ore(ore) }).collect(),
            rattar_id: None,
            i_last_period: false,
        };
        tjanst::bokfor(&self.db, &self.ctx, &ny).await.unwrap().verifikation.id
    }
}

#[tokio::test]
async fn kundbetalning_hittas_pa_belopp_namn_och_nummer() {
    let m = miljo().await;
    let ek = m.faktura("Ek Bygg AB", 10_000).await;
    let alm = m.faktura("Alm Måleri", 10_000).await;
    let r = m
        .bank(
            1930,
            &[
                ("2025-03-10", "Insättning", "125,00"),
                ("2025-03-11", "EK BYGG", "125,00"),
                ("2025-03-12", "Faktura 2", "125,00"),
                ("2025-03-13", "Alm Måleri del", "50,00"),
                ("2025-03-14", "Ekonomi", "50,00"),
                ("2025-02-20", "Ek Bygg före", "125,00"),
                ("2025-03-15", "Ek Bygg för mycket", "126,00"),
            ],
        )
        .await;
    assert_eq!(m.kort(r[0]).await, [(Slag::Kundfaktura, ek, false), (Slag::Kundfaktura, alm, false)]);
    assert_eq!(m.kort(r[1]).await, [(Slag::Kundfaktura, ek, true), (Slag::Kundfaktura, alm, false)]);
    assert_eq!(m.kort(r[2]).await[0], (Slag::Kundfaktura, alm, true));
    assert_eq!(m.kort(r[3]).await, [(Slag::Kundfaktura, alm, false)]);
    assert_eq!(m.forslag(r[3]).await[0].kvar_ore, Some(Ore(12_500)));
    for i in [4, 5, 6] {
        assert!(m.kort(r[i]).await.is_empty(), "rad {i}");
    }
}

#[tokio::test]
async fn leverantorsfaktura_och_kvitto_foreslas() {
    let m = miljo().await;
    let lev = m.kvitto("Elbolaget", d(2, 1), 50_000, true).await;
    let kvitto = m.kvitto("Järnia", d(3, 8), 12_500, false).await;
    m.kvitto("Gammalt", d(1, 2), 12_500, false).await;
    let r = m.bank(1930, &[("2025-03-10", "Kortköp", "-125,00"), ("2025-03-11", "Bg 123", "-500,00")]).await;
    assert_eq!(m.kort(r[0]).await, [(Slag::Kvitto, kvitto, true)]);
    assert_eq!(m.kort(r[1]).await, [(Slag::Leverantorsfaktura, lev, true)]);
}

#[tokio::test]
async fn kvitto_bokfort_fran_bankraden_hanterar_raden() {
    let m = miljo().await;
    let id = m.kvitto("Järnia", d(3, 8), 12_500, false).await;
    let r = m.bank(1930, &[("2025-03-10", "Kortköp", "-125,00")]).await;
    let k = KvittoBokforing {
        datum: d(3, 10),
        leverantor: "Järnia".into(),
        text: "Köp".into(),
        total_ore: Ore(12_500),
        moms_ore: Ore(2_500),
        bankrad_id: Some(r[0]),
        ..Default::default()
    };
    for fel in [
        KvittoBokforing { datum: d(3, 8), ..k.clone() },
        KvittoBokforing { total_ore: Ore(12_400), ..k.clone() },
        KvittoBokforing { motkonto: Some(1940), ..k.clone() },
        KvittoBokforing { betalt_med: Some("privat".into()), ..k.clone() },
    ] {
        assert!(underlag::bokfor_kvitto(&m.db, &m.ctx, id, &fel).await.is_err());
    }
    underlag::provkor_bokfor_kvitto(&m.db, &m.ctx, id, &k).await.unwrap();
    assert_eq!(m.kort(r[0]).await.len(), 1, "provkörningen ändrar inget");
    let ver = underlag::bokfor_kvitto(&m.db, &m.ctx, id, &k).await.unwrap().verifikation.id;
    let (status, ver_id): (String, i64) =
        sqlx::query_as("SELECT status, verifikation_id FROM banktransaktion WHERE id = ?")
            .bind(r[0])
            .fetch_one(m.db.pool())
            .await
            .unwrap();
    assert_eq!((status.as_str(), ver_id), ("bokford", ver));
    let (datum,): (String,) =
        sqlx::query_as("SELECT datum FROM underlag WHERE id = ?").bind(id).fetch_one(m.db.pool()).await.unwrap();
    assert_eq!(datum, "2025-03-08", "kvittots eget datum");
    assert!(m.kort(r[0]).await.is_empty());
}

#[tokio::test]
async fn redan_bokford_betalning_kopplas_i_stallet_for_att_bokforas_igen() {
    let m = miljo().await;
    let ver = m.boka(d(3, 9), &[(5410, 12_500), (1930, -12_500)]).await;
    let annan = m.boka(d(3, 9), &[(5410, 9_900), (1930, -9_900)]).await;
    let r = m.bank(1930, &[("2025-03-10", "Kort A", "-125,00"), ("2025-03-10", "Kort B", "-125,00")]).await;
    assert_eq!(m.kort(r[0]).await, [(Slag::Verifikation, ver, true)]);
    let koppla = |rad, ver| bank::koppla_bankrad(&m.db, &m.ctx, rad, ver);
    assert!(koppla(r[0], annan).await.is_err(), "fel belopp");
    assert!(koppla(r[0], 9_999).await.is_err(), "finns inte");
    assert_eq!(koppla(r[0], ver).await.unwrap().verifikation_id, Some(ver));
    assert!(koppla(r[0], ver).await.is_err(), "redan hanterad");
    assert!(koppla(r[1], ver).await.is_err(), "verifikationen hör till en annan rad");
    assert!(m.kort(r[1]).await.is_empty());
    tjanst::ratta(&m.db, &m.ctx, annan, Some(d(3, 9)), None, None).await.unwrap();
    let r = m.bank(1930, &[("2025-03-10", "Kort C", "-99,00")]).await;
    assert!(m.kort(r[0]).await.is_empty(), "rättad");
    assert!(koppla(r[0], annan).await.is_err(), "rättad");
}

#[tokio::test]
async fn overforing_mellan_egna_konton_bokfors_en_gang() {
    let m = miljo().await;
    let fran = m.bank(1930, &[("2025-03-10", "Till sparkonto", "-1000,00")]).await[0];
    let till = m.bank(1940, &[("2025-03-11", "Från företagskonto", "1000,00")]).await[0];
    let f = m.forslag(fran).await;
    assert_eq!((f.len(), f[0].slag, f[0].id, f[0].konto, f[0].sakert), (1, Slag::Flytt, till, Some(1940), true));
    let ver = bank::bokfor_bankrad(&m.db, &m.ctx, fran, 1940, None, "Egen").await.unwrap().verifikation.id;
    assert_eq!(m.kort(till).await, [(Slag::Verifikation, ver, true)]);
    bank::koppla_bankrad(&m.db, &m.ctx, till, ver).await.unwrap();
    assert!(bankforslag::foresla(&m.db, m.ctx.id()).await.unwrap().is_empty());
}

#[tokio::test]
async fn bankkop_utan_kvitto_hittas_at_bada_hallen() {
    let m = miljo().await;
    let r = m
        .bank(
            1930,
            &[("2025-03-10", "Järnia", "-125,00"), ("2025-03-11", "Bankavgift", "-50,00"), ("2025-03-12", "Uttag", "-500,00")],
        )
        .await;
    for (rad, konto) in [(r[0], 5410), (r[1], 6570), (r[2], 2013)] {
        bank::bokfor_bankrad(&m.db, &m.ctx, rad, konto, None, "X").await.unwrap();
    }
    let saknas = bankforslag::saknar_kvitto(&m.db, m.ctx.id()).await.unwrap();
    assert_eq!(saknas.iter().map(|k| k.bankrad_id).collect::<Vec<_>>(), [r[0]]);

    let id = m.kvitto("Järnia", d(3, 8), 12_500, false).await;
    let for_sent = m.kvitto("Järnia", d(3, 25), 12_500, false).await;
    assert!(bankforslag::kop_for_kvitto(&m.db, m.ctx.id(), for_sent).await.unwrap().is_empty());
    let passar = bankforslag::kop_for_kvitto(&m.db, m.ctx.id(), id).await.unwrap();
    assert_eq!(passar.len(), 1);
    underlag::komplettera(&m.db, &m.ctx, id, passar[0].verifikation_id, None).await.unwrap();
    assert!(bankforslag::saknar_kvitto(&m.db, m.ctx.id()).await.unwrap().is_empty());
    assert!(bankforslag::kop_for_kvitto(&m.db, m.ctx.id(), id).await.unwrap().is_empty());
}

#[tokio::test]
async fn aterkommande_rader_utan_regel() {
    let m = miljo().await;
    m.bank(
        1930,
        &[
            ("2025-01-02", "Hyra lokal 2025-01", "-3000,00"),
            ("2025-02-02", "Hyra lokal 2025-02", "-3000,00"),
            ("2025-03-02", "Hyra lokal 2025-03", "-3000,00"),
            ("2025-01-05", "Elbolaget 1", "-200,00"),
            ("2025-02-05", "Elbolaget 2", "-250,00"),
            ("2025-02-06", "Elbolaget 3", "250,00"),
            ("2025-02-07", "En gång", "-10,00"),
        ],
    )
    .await;
    let a = bankforslag::aterkommande(&m.db, m.ctx.id()).await.unwrap();
    let kort: Vec<_> = a.iter().map(|a| (a.text.as_str(), a.riktning.as_str(), a.antal, a.ore)).collect();
    assert_eq!(kort, [("Hyra lokal", "ut", 3, Some(Ore(300_000))), ("Elbolaget", "ut", 2, None)]);
    bank::skapa_regel(&m.db, &m.ctx, &a[0].text, "ut", 5010, "", "", Ore::ZERO).await.unwrap();
    assert_eq!(bankforslag::aterkommande(&m.db, m.ctx.id()).await.unwrap().len(), 1);
}

#[tokio::test]
async fn ett_annat_foretag_syns_inte() {
    let m = miljo().await;
    m.kvitto("Järnia", d(3, 8), 12_500, false).await;
    let r = m.bank(1930, &[("2025-03-10", "Kortköp", "-125,00")]).await;
    let ver = m.boka(d(3, 10), &[(5410, 12_500), (1930, -12_500)]).await;
    let nytt = NyttForetag {
        namn: "Annat".into(),
        orgnr: "559000-0002".into(),
        form: Bolagsform::Enskild,
        metod: Metod::Kontant,
        momsregistrerad: false,
        momsperiod: None,
        ar_borjar: Some(1),
    };
    let f = foretag::skapa_foretag(&m.db, m.ctx.actor.user_id, nytt).await.unwrap();
    let annan = ForetagCtx::new(f.id, m.ctx.actor.clone());
    assert!(bankforslag::foresla(&m.db, f.id).await.unwrap().is_empty());
    assert!(bank::koppla_bankrad(&m.db, &annan, r[0], ver).await.is_err());
}

#[test]
fn siffra_sist_i_texten_hor_inte_till_beloppet() {
    let rader = bank::tolka_klistrad(
        "2025-03-12\tFaktura 2\t125,00\n2025-03-13\tFaktura 3\t1\u{a0}250,00\t12 375,50\n2025-03-14\tHyra 4\t-1 000,00",
    )
    .unwrap();
    let kort: Vec<_> = rader.iter().map(|r| (r.text.as_str(), r.ore.raw(), r.saldo_ore.map(|o| o.raw()))).collect();
    assert_eq!(
        kort,
        [("Faktura 2", 12_500, None), ("Faktura 3", 125_000, Some(1_237_550)), ("Hyra 4", -100_000, None)]
    );
}

#[tokio::test]
async fn insattningar_utan_underlag_visar_intakter_och_skatt_men_inte_ranta_eller_flytt() {
    let m = miljo().await;
    let r = m
        .bank(
            1930,
            &[
                ("2025-03-01", "Försäljning", "1250,00"),
                ("2025-03-02", "Momsåterbäring", "1000,00"),
                ("2025-03-03", "Skattekonto", "500,00"),
                ("2025-03-04", "Ränta", "15,00"),
                ("2025-03-05", "Överföring", "2000,00"),
                ("2025-03-06", "Egen insättning", "3000,00"),
                ("2025-03-07", "Rättad försäljning", "400,00"),
            ],
        )
        .await;
    let bokfor = |rad: i64, konto: u16| bank::bokfor_bankrad(&m.db, &m.ctx, rad, konto, None, "Motpart");
    let v_fors = bokfor(r[0], 3001).await.unwrap().verifikation.id;
    bokfor(r[1], 1650).await.unwrap();
    bokfor(r[2], 1630).await.unwrap();
    bokfor(r[3], 8310).await.unwrap();
    bokfor(r[4], 1940).await.unwrap();
    bokfor(r[5], 2018).await.unwrap();
    let v_rattad = bokfor(r[6], 3001).await.unwrap().verifikation.id;
    tjanst::ratta(&m.db, &m.ctx, v_rattad, Some(d(3, 8)), None, None).await.unwrap();

    // Köp utan kvitto ska fortfarande inte ta med insättningar
    assert!(bankforslag::saknar_kvitto(&m.db, m.ctx.id()).await.unwrap().is_empty());

    let ins = bankforslag::insattningar_utan_underlag(&m.db, m.ctx.id()).await.unwrap();
    let texter: Vec<_> = ins.iter().map(|i| i.text.as_str()).collect();
    assert_eq!(texter, ["Skattekonto", "Momsåterbäring", "Försäljning"]);

    // Kopplas ett underlag försvinner raden ur listan
    let u = m.kvitto("Underlag", d(3, 1), 125_000, false).await;
    underlag::koppla_till_verifikation(&m.db, &m.ctx, v_fors, u).await.unwrap();
    let ins2 = bankforslag::insattningar_utan_underlag(&m.db, m.ctx.id()).await.unwrap();
    assert_eq!(ins2.iter().map(|i| i.text.as_str()).collect::<Vec<_>>(), ["Skattekonto", "Momsåterbäring"]);
}

#[tokio::test]
async fn egna_uttag_matchas_mot_privata_kop_och_kan_markeras_privat() {
    let m = miljo().await;
    // Privata köp på 2018: 400 kr (matchar 1-1), 200 kr + 300 kr (matchar samlat uttag 500 kr), samt ett rättat köp 700 kr
    m.boka(d(3, 1), &[(6110, 32_000), (2641, 8_000), (2018, -40_000)]).await;
    m.boka(d(3, 2), &[(6110, 16_000), (2641, 4_000), (2018, -20_000)]).await;
    m.boka(d(3, 3), &[(6110, 24_000), (2641, 6_000), (2018, -30_000)]).await;
    let rattat_kop = m.boka(d(3, 4), &[(5611, 56_000), (2641, 14_000), (2018, -70_000)]).await;
    tjanst::ratta(&m.db, &m.ctx, rattat_kop, Some(d(3, 8)), None, None).await.unwrap();

    let r = m
        .bank(
            1930,
            &[
                ("2025-03-03", "Ersättning 400", "-400,00"),
                ("2025-03-04", "Andra 400 (saknar köp)", "-400,00"),
                ("2025-03-05", "Samlat 500", "-500,00"),
                ("2025-03-06", "Diesel", "-700,00"),
                ("2025-03-07", "Rättat uttag", "-900,00"),
            ],
        )
        .await;
    for &rad in &r[..4] {
        bank::bokfor_bankrad(&m.db, &m.ctx, rad, 2013, None, "Ägaren").await.unwrap();
    }
    let v_rattat = bank::bokfor_bankrad(&m.db, &m.ctx, r[4], 2013, None, "Ägaren").await.unwrap().verifikation.id;
    tjanst::ratta(&m.db, &m.ctx, v_rattat, Some(d(3, 8)), None, None).await.unwrap();

    // Första 400 matchar 400-köpet, 500 matchar 200+300, rättat uttag ignoreras.
    // Kvar: "Diesel" (700-köpet var rättat) och "Andra 400" (400-köpet användes bara en gång).
    let uttag = bankforslag::egna_uttag_utan_kop(&m.db, m.ctx.id()).await.unwrap();
    assert_eq!(uttag.iter().map(|u| u.text.as_str()).collect::<Vec<_>>(), ["Diesel", "Andra 400 (saknar köp)"]);

    // Markera "Diesel" som rent privat -> försvinner ur listan
    bank::markera_privat_uttag(&m.db, &m.ctx, r[3], true).await.unwrap();
    let kvar = bankforslag::egna_uttag_utan_kop(&m.db, m.ctx.id()).await.unwrap();
    assert_eq!(kvar.iter().map(|u| u.text.as_str()).collect::<Vec<_>>(), ["Andra 400 (saknar köp)"]);
}
