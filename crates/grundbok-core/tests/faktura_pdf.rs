//! Fakturan som PDF: uppgifterna som lagen kräver, och att inget hamnar utanför sidan.

use chrono::NaiveDate;
use grundbok_core::dokument::{self, DokumentRad};
use grundbok_core::faktura::{self, Faktura, FakturaRad, Fakturatexter, Kund, NyFakturaRad, UppdateraKund};
use grundbok_core::foretag::{self, Foretag, NyttForetag, UppdateraForetag};
use grundbok_core::mall::Utseende;
use grundbok_core::{pdf, Actor, Bolagsform, Db, ForetagCtx, Metod};

struct Miljo {
    db: Db,
    ctx: ForetagCtx,
    kund: Kund,
}

fn dag(m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2025, m, d).unwrap()
}

fn rad(beskrivning: &str, apris_ore: i64, momssats: u8) -> NyFakturaRad {
    NyFakturaRad {
        beskrivning: beskrivning.into(),
        antal_tusendelar: 1500,
        enhet: "tim".into(),
        apris_ore,
        momssats,
        extern_artikel_ref: String::new(),
    }
}

async fn miljo(momsregistrerad: bool) -> Miljo {
    let db = Db::connect_memory().await.unwrap();
    let anna = foretag::skapa_anvandare(&db, "anna", "Anna", "", "ett-langt-losenord").await.unwrap();
    let nytt = NyttForetag {
        namn: "Säljaren & Söner Åkeri AB".into(),
        orgnr: "000000-0000".into(),
        form: Bolagsform::Ab,
        metod: Metod::Faktura,
        momsregistrerad,
        momsperiod: momsregistrerad.then(|| "kvartal".into()),
        ar_borjar: Some(1),
    };
    let f = foretag::skapa_foretag(&db, anna, nytt).await.unwrap();
    let ctx = ForetagCtx::new(f.id, Actor::new(anna, "anna", "test"));
    let andring = UppdateraForetag {
        momsregnr: momsregistrerad.then(|| "SE000000000001".into()),
        adress: Some("Säljargatan 1".into()),
        postnr: Some("111 11".into()),
        ort: Some("Säljstad".into()),
        sate: Some("Säljstad".into()),
        bankgiro: Some("000-0000".into()),
        plusgiro: Some("00 00 00-0".into()),
        iban: Some("SE00 0000 0000 0000 0000 0000".into()),
        ..Default::default()
    };
    foretag::uppdatera_foretag(&db, &ctx, &andring).await.unwrap();
    let kund = faktura::skapa_kund(&db, &ctx, "Köparen AB", "Köpgatan 2", "Köpstad", "").await.unwrap();
    let andring = UppdateraKund { postnr: Some("222 22".into()), momsregnr: Some("SE111111111101".into()), ..Default::default() };
    let kund = faktura::uppdatera_kund(&db, &ctx, kund.id, &andring).await.unwrap();
    Miljo { db, ctx, kund }
}

impl Miljo {
    async fn utfarda(&self, rader: &[NyFakturaRad], texter: &Fakturatexter) -> Faktura {
        let u = faktura::skapa_utkast_med_texter(&self.db, &self.ctx, self.kund.id, 30, rader, texter).await.unwrap();
        faktura::utfarda(&self.db, &self.ctx, u.id, dag(3, 1)).await.unwrap()
    }

    /// Texterna på varje sida, som (x, y, text).
    async fn sidor(&self, f: &Faktura) -> Vec<Vec<(f32, f32, String)>> {
        let rader: Vec<FakturaRad> = sqlx::query_as("SELECT * FROM fakturarad WHERE faktura_id = ? ORDER BY id")
            .bind(f.id)
            .fetch_all(self.db.pool())
            .await
            .unwrap();
        let foretag: Foretag = foretag::hamta_foretag(&self.db, self.ctx.id()).await.unwrap();
        let bytes = pdf::faktura_pdf(&foretag, &self.kund, f, &rader, &Utseende::default()).unwrap();
        texter(&bytes)
    }

    async fn text(&self, f: &Faktura) -> String {
        self.sidor(f).await.into_iter().flatten().map(|(.., t)| t + "\n").collect()
    }
}

/// Texterna på varje sida, som (x, y, text).
fn texter(pdf: &[u8]) -> Vec<Vec<(f32, f32, String)>> {
    let text: String = pdf.iter().map(|b| *b as char).collect();
    text.split("\nstream\n")
        .skip(1)
        .map(|sida| {
            let sida = sida.split("\nendstream").next().unwrap();
            sida.lines()
                .filter(|r| r.starts_with("BT "))
                .map(|r| {
                    let mut plats = r.split(" Tf ").nth(1).unwrap().split(' ');
                    let x = plats.next().unwrap().parse().unwrap();
                    let y = plats.next().unwrap().parse().unwrap();
                    let text = &r[r.find('(').unwrap() + 1..r.rfind(')').unwrap()];
                    (x, y, text.replace("\\(", "(").replace("\\)", ")").replace("\\\\", "\\"))
                })
                .collect()
        })
        .collect()
}

fn krav(text: &str, delar: &[&str]) {
    for d in delar {
        assert!(text.contains(d), "saknar {d} i:\n{text}");
    }
}

#[tokio::test]
async fn fakturan_har_uppgifterna_som_lagen_kraver() {
    let m = miljo(true).await;
    let texter = Fakturatexter {
        er_referens: "Rut Referens".into(),
        meddelande: "Tack för köpet".into(),
        momstext: "Omvänd betalningsskyldighet".into(),
        leveransdatum: Some(dag(2, 27)),
    };
    let f = m.utfarda(&[rad("Arbete", 100_000, 25), rad("Resa", 20_000, 6), rad("Bygge", 50_000, 0)], &texter).await;
    let text = m.text(&f).await;
    krav(&text, &["Faktura 1", "Datum: 2025-03-01", "Leveransdatum: 2025-02-27", "Förfallodatum: 2025-03-31", "Er referens: Rut Referens"]);
    // Båda parternas namn, adress och momsnummer
    krav(&text, &["Säljaren & Söner Åkeri AB", "Säljargatan 1", "111 11 Säljstad", "Säte: Säljstad", "Momsreg.nr: SE000000000001"]);
    krav(&text, &["Köparen AB", "Köpgatan 2", "222 22 Köpstad", "Momsreg.nr: SE111111111101"]);
    krav(&text, &["1,5 tim", "1 000,00", "Moms 25 % på 1 500,00 kr", "375,00 kr", "Moms 6 % på 300,00 kr", "18,00 kr"]);
    krav(&text, &["Moms 0 % på 750,00 kr", "Omvänd betalningsskyldighet", "Tack för köpet", "Att betala", "2 943,00 kr"]);
    krav(&text, &["Bankgiro: 000-0000", "Plusgiro: 00 00 00-0", "IBAN: SE00 0000"]);

    let k = faktura::kreditera(&m.db, &m.ctx, f.id, dag(3, 5), Some(&[rad("Arbete", 10_000, 25)]), "").await.unwrap();
    let text = m.text(&k).await;
    krav(&text, &["Kreditfaktura 2", "Avser: faktura 1", "Att kreditera", "187,50 kr"]);
    assert!(!text.contains("Att betala") && !text.contains("Förfallodatum"), "{text}");
}

#[tokio::test]
async fn den_som_inte_ar_momsregistrerad_skriver_ingen_moms() {
    let m = miljo(false).await;
    let f = m.utfarda(&[rad("Arbete", 100_000, 0)], &Fakturatexter::default()).await;
    let text = m.text(&f).await;
    assert!(!text.contains("Moms\n") && !text.contains("Moms 0") && !text.contains("utan moms"), "{text}");
    krav(&text, &["Att betala", "1 500,00 kr"]);
}

#[tokio::test]
async fn alla_rader_syns_och_ryms_pa_sidan() {
    let m = miljo(true).await;
    let lang = "En lång beskrivning av arbetet med många ord ".repeat(6) + &"W".repeat(80);
    for antal in [1, 25, 30, 31, 32, 33, 34, 35, 80] {
        let mut rader: Vec<_> = (1..=antal).map(|i| rad(&format!("Radnummer{i}."), 100_000, 25)).collect();
        rader.push(rad(&lang, 123_456_789, 12));
        let texter = Fakturatexter { meddelande: "Meddelandet ".repeat(60), ..Default::default() };
        let f = m.utfarda(&rader, &texter).await;
        let sidor = m.sidor(&f).await;
        let alla: String = sidor.iter().flatten().map(|(.., t)| format!("{t}\n")).collect();
        for i in 1..=antal {
            assert_eq!(alla.matches(&format!("Radnummer{i}.")).count(), 1, "rad {i} av {antal}");
        }
        assert_eq!(alla.matches('W').count(), 80);
        assert_eq!(alla.matches("Meddelandet").count(), 60);
        assert_eq!(alla.matches("Att betala").count(), 1);
        for (nr, sida) in sidor.iter().enumerate() {
            assert!(sida.iter().all(|(x, y, _)| *x >= 50.0 && *x < 545.0 && *y >= 30.0 && *y <= 800.0), "sida {nr}: {sida:?}");
            // Ingen text skrivs ovanpå en annan
            let mut platser: Vec<_> = sida.iter().map(|(x, y, _)| (*x as i32, *y as i32)).collect();
            platser.sort_unstable();
            let fore = platser.len();
            platser.dedup();
            assert_eq!(platser.len(), fore, "två texter på samma plats på sida {nr}");
            assert_eq!(sidor.len() > 1, sida.iter().any(|(.., t)| *t == format!("Sida {} av {}", nr + 1, sidor.len())));
            assert!(sida.iter().any(|(.., t)| t.starts_with("Org.nr")), "sidfoten saknas på sida {nr}");
        }
    }
}

#[tokio::test]
async fn offert_har_samma_summa_som_fakturan_och_foljesedel_har_inga_priser() {
    let m = miljo(true).await;
    // Tre rader där momsen avrundas olika per rad och på summan
    let rader = [rad("Ett", 1, 25), rad("Två", 1, 25), rad("Tre", 1, 25)];
    let foretag = foretag::hamta_foretag(&m.db, m.ctx.id()).await.unwrap();
    let mut texterna = Vec::new();
    for slag in ["offert", "foljesedel"] {
        let d = dokument::skapa_och_numrera(&m.db, &m.ctx, slag, m.kund.id, dag(3, 1), 30, &rader).await.unwrap();
        let drader: Vec<DokumentRad> = sqlx::query_as("SELECT * FROM dokumentrad WHERE dokument_id = ? ORDER BY id")
            .bind(d.id)
            .fetch_all(m.db.pool())
            .await
            .unwrap();
        let pdf = pdf::dokument_pdf(&foretag, &m.kund, &d, &drader, &Utseende::default()).unwrap();
        texterna.push(texter(&pdf).into_iter().flatten().map(|(.., t)| t + "\n").collect::<String>());
    }
    let f = m.utfarda(&rader, &Fakturatexter::default()).await;
    let faktura = m.text(&f).await;
    let slutsumma = faktura.split("Att betala\n").nth(1).unwrap().lines().next().unwrap().to_string();
    krav(&texterna[0], &["Offert 1", "Giltig till: 2025-03-31", &format!("Totalt\n{slutsumma}")]);
    krav(&texterna[1], &["Följesedel 1", "1,5 tim", "Köpgatan 2"]);
    assert!(!texterna[1].contains("kr\n") && !texterna[1].contains("Pris"), "{}", texterna[1]);
}
