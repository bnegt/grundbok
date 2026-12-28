//! SRU-filer till Skatteverket, med påhittade företag.

mod common;
use common::andra;

use chrono::NaiveDate;
use grundbok_core::foretag::{self, NyttForetag, Rakenskapsar};
use grundbok_core::tjanst::{self, NyRad, NyVerifikation};
use grundbok_core::{sru, Actor, Bolagsform, Db, ForetagCtx, Metod, Ore};

const PERSON: &str = "811218-9876"; // Skatteverkets exempelnummer
const BOLAG: &str = "556000-0175";

async fn miljo(form: Bolagsform, slut: &str) -> (Db, ForetagCtx, Rakenskapsar) {
    let d = |s: &str| NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap();
    let db = Db::connect_memory().await.unwrap();
    let uid = foretag::skapa_anvandare(&db, "karin", "Karin", "k@example.se", "hemligt123").await.unwrap();
    let nytt = NyttForetag {
        namn: "Påhittade Bröd #1".into(),
        orgnr: if form == Bolagsform::Enskild { PERSON } else { BOLAG }.into(),
        form,
        metod: Metod::Faktura,
        momsregistrerad: false,
        momsperiod: None,
        ar_borjar: Some(1),
    };
    let f = foretag::skapa_foretag(&db, uid, nytt).await.unwrap();
    let ctx = ForetagCtx::new(f.id, Actor::new(uid, "karin", "test"));
    let slut = d(slut);
    let start = slut + chrono::Duration::days(1) - chrono::Months::new(12);
    let ar = foretag::satt_forsta_rakenskapsar(&db, &ctx, start, slut).await.unwrap();
    andra(&db, sqlx::query("UPDATE foretag SET postnr = '123 45', ort = 'Örebro', adress = 'Gatan 1', verksamhet = 'Bageri'")).await.unwrap();
    (db, ctx, ar)
}

async fn bokfor(db: &Db, ctx: &ForetagCtx, datum: &str, rader: &[(u16, i64)]) {
    let v = NyVerifikation {
        datum: NaiveDate::parse_from_str(datum, "%Y-%m-%d").unwrap(),
        text: "Prov".into(),
        motpart: "Provbolaget".into(),
        hanvisning: String::new(),
        kalla: "manuell".into(),
        rader: rader.iter().map(|&(konto, kr)| NyRad { konto, ore: Ore(kr * 100) }).collect(),
        rattar_id: None,
        i_last_period: false,
    };
    tjanst::bokfor(db, ctx, &v).await.unwrap();
}

async fn stang(db: &Db, id: i64) -> Rakenskapsar {
    andra(db, sqlx::query("UPDATE rakenskapsar SET stangt = 1 WHERE id = ?").bind(id)).await.unwrap();
    sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ?").bind(id).fetch_one(db.pool()).await.unwrap()
}

async fn filer(db: &Db, ar: &Rakenskapsar) -> (String, String) {
    let nu = NaiveDate::from_ymd_opt(2026, 2, 3).unwrap().and_hms_opt(9, 5, 7).unwrap();
    let (a, b) = sru::filer(db, ar, nu).await.unwrap();
    // ISO 8859-1: varje byte är ett tecken
    let text = |v: Vec<u8>| v.into_iter().map(char::from).collect::<String>().replace("\r\n", "\n");
    (text(a), text(b))
}

#[tokio::test]
async fn ne_for_enskild_firma() {
    let (db, ctx, ar) = miljo(Bolagsform::Enskild, "2025-12-31").await;
    bokfor(&db, &ctx, "2025-03-01", &[(1930, 1000), (3004, -1000)]).await;
    bokfor(&db, &ctx, "2025-04-01", &[(6110, 300), (1930, -300)]).await;

    let u = sru::underlag(&db, &ar).await.unwrap();
    assert!(u.hinder.iter().any(|h| h.contains("Avsluta räkenskapsåret")), "{:?}", u.hinder);
    assert!(sru::filer(&db, &ar, chrono::NaiveDateTime::default()).await.is_err());

    let ar = stang(&db, ar.id).await;
    let u = sru::underlag(&db, &ar).await.unwrap();
    assert!(u.hinder.is_empty(), "{:?}", u.hinder);
    assert!(u.saknas.iter().any(|s| s.starts_with("R13–R48")));

    let (info, blanketter) = filer(&db, &ar).await;
    assert_eq!(
        info,
        format!(
            "#DATABESKRIVNING_START\n#PRODUKT SRU\n#SKAPAD 20260203 090507\n#PROGRAM Grundbok {}\n#FILNAMN BLANKETTER.SRU\n\
             #DATABESKRIVNING_SLUT\n#MEDIELEV_START\n#ORGNR 198112189876\n#NAMN Påhittade Bröd 1\n#ADRESS Gatan 1\n\
             #POSTNR 12345\n#POSTORT Örebro\n#MEDIELEV_SLUT\n",
            env!("CARGO_PKG_VERSION")
        )
    );
    assert_eq!(
        blanketter,
        "#BLANKETT NE-2025P4\n#IDENTITET 198112189876 20260203 090507\n#NAMN Påhittade Bröd 1\n\
         #UPPGIFT 7011 20250101\n#UPPGIFT 7012 20251231\n#UPPGIFT 7020 Bageri\n#UPPGIFT 7280 700\n#UPPGIFT 7300 700\n\
         #UPPGIFT 7401 1000\n#UPPGIFT 7501 300\n#UPPGIFT 7440 700\n#UPPGIFT 7600 700\n#BLANKETTSLUT\n#FIL_SLUT\n"
    );
}

#[tokio::test]
async fn ink2_med_tre_block_for_brutet_ar() {
    let (db, ctx, ar) = miljo(Bolagsform::Ab, "2026-04-30").await;
    bokfor(&db, &ctx, "2025-06-01", &[(1930, 50_000), (2081, -50_000)]).await;
    bokfor(&db, &ctx, "2025-07-01", &[(6110, 2_000), (1930, -2_000)]).await;
    let svar = [("1.16".to_string(), Some(serde_json::json!(500))), ("revision".to_string(), Some(serde_json::json!("nej")))].into();
    grundbok_core::ink2_blankett::spara(&db, &ctx, ar.id, &svar).await.unwrap();
    let ar = stang(&db, ar.id).await;

    let u = sru::underlag(&db, &ar).await.unwrap();
    assert_eq!(u.period, "2026P1");
    let typer: Vec<&str> = u.blanketter.iter().map(|b| b.typ.as_str()).collect();
    assert_eq!(typer, ["INK2-2026P1", "INK2R-2026P1", "INK2S-2026P1"]);
    assert!(u.varningar.iter().any(|v| v.contains("1.16")), "{:?}", u.varningar);
    assert!(u.saknas.iter().any(|s| s.contains("Uppdragstagare")));
    assert!(!u.saknas.iter().any(|s| s.contains("revision")));

    let (info, blanketter) = filer(&db, &ar).await;
    assert!(info.contains("#ORGNR 165560000175\n"));
    // Underskott 1.2, kassa och bank, aktiekapital, förlust, och svaret nej om revision
    for rad in ["7114 2000", "7281 48000", "7301 50000", "7550 2000", "7750 2000", "7770 2000", "8045 X"] {
        assert!(blanketter.contains(&format!("#UPPGIFT {rad}\n")), "{rad} saknas i\n{blanketter}");
    }
    assert!(!blanketter.contains("#UPPGIFT 1581"));
    for block in blanketter.split("#BLANKETTSLUT\n") {
        let mut koder: Vec<&str> = block.lines().filter_map(|r| r.strip_prefix("#UPPGIFT ")?.split(' ').next()).collect();
        let antal = koder.len();
        koder.sort_unstable();
        koder.dedup();
        assert_eq!(koder.len(), antal, "en fältkod får bara finnas en gång per block:\n{block}");
    }
}

#[tokio::test]
async fn ink4_har_ett_block_per_delagare() {
    let (db, ctx, ar) = miljo(Bolagsform::Hb, "2025-12-31").await;
    foretag::lagg_till_delagare(&db, &ctx, 1, "Anna Påhittad", "person", PERSON, 1, 2).await.unwrap();
    foretag::lagg_till_delagare(&db, &ctx, 2, "Provbolaget AB", "foretag", "556000-0100", 1, 2).await.unwrap();
    bokfor(&db, &ctx, "2025-03-01", &[(1930, 1000), (3004, -1000)]).await;
    bokfor(&db, &ctx, "2025-03-02", &[(2013, 200), (1930, -200)]).await;
    let ar = stang(&db, ar.id).await;

    let (_, blanketter) = filer(&db, &ar).await;
    let typer: Vec<&str> = blanketter.lines().filter_map(|r| r.strip_prefix("#BLANKETT ")).collect();
    assert_eq!(typer, ["INK4R-2025P4", "INK4S-2025P4", "INK4DU-2025P4", "INK4DU-2025P4"]);
    assert!(blanketter.contains("#UPPGIFT 8100 198112189876\n#UPPGIFT 8101 500\n#UPPGIFT 8104 200\n"), "{blanketter}");
    assert!(blanketter.contains("#UPPGIFT 8100 165560000100\n#UPPGIFT 8101 500\n#BLANKETTSLUT\n"), "{blanketter}");

    andra(&db, sqlx::query("UPDATE delagare SET nr = '' WHERE plats = 2")).await.unwrap();
    let u = sru::underlag(&db, &ar).await.unwrap();
    assert!(u.hinder.iter().any(|h| h.contains("Provbolaget AB")), "{:?}", u.hinder);
}

#[tokio::test]
async fn ar_utan_faltkoder_nekas() {
    let (db, _, ar) = miljo(Bolagsform::Ab, "2025-12-31").await;
    for slut in ["2021-12-31", "2027-12-31"] {
        let ar = Rakenskapsar { slut: slut.into(), ..ar.clone() };
        let fel = sru::underlag(&db, &ar).await.unwrap_err().to_string();
        assert!(fel.contains("fältkoder"), "{fel}");
    }
}
