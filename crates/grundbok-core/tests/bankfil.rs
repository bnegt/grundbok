//! Bankfiler: gissade kolumner, förhandsgranskning och val av rader, med påhittade uppgifter.

use grundbok_core::bank;
use grundbok_core::bankfil::{self, Forhandsgranskning, Granskning, Kolumner};
use grundbok_core::foretag::{self, NyttForetag};
use grundbok_core::{Actor, Bolagsform, Db, FileStore, ForetagCtx, Metod};

struct Miljo {
    db: Db,
    store: FileStore,
    ctx: ForetagCtx,
    _dir: tempfile::TempDir,
}

async fn miljo() -> Miljo {
    let db = Db::connect_memory().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::new(dir.path()).unwrap();
    let uid = foretag::skapa_anvandare(&db, "karin", "Karin", "k@example.se", "hemligt123").await.unwrap();
    let nytt = NyttForetag {
        namn: "Snickeri Test".into(),
        orgnr: "559000-0001".into(),
        form: Bolagsform::Enskild,
        metod: Metod::Kontant,
        momsregistrerad: false,
        momsperiod: None,
        ar_borjar: Some(1),
    };
    let f = foretag::skapa_foretag(&db, uid, nytt).await.unwrap();
    let ctx = ForetagCtx::new(f.id, Actor::new(uid, "karin", "test"));
    Miljo { db, store, ctx, _dir: dir }
}

fn fil(innehall: &str) -> Granskning<'_> {
    Granskning { innehall, konto: 1930, ..Granskning::default() }
}

impl Miljo {
    async fn granska(&self, innehall: &str) -> Forhandsgranskning {
        bankfil::granska_csv(&self.db, &self.ctx, &fil(innehall)).await.unwrap()
    }

    async fn importera(&self, text: &str, valda: Option<&[usize]>) -> (i64, usize, usize) {
        let rader = bankfil::las_klistrad(text).valj(valda).unwrap();
        bank::spara_valda_bankrader(&self.db, &self.store, &self.ctx, "b.txt", 1930, text.as_bytes(), &rader, true)
            .await
            .unwrap()
    }
}

fn kol(datum: usize, text: usize, belopp: usize, saldo: Option<usize>) -> Option<Kolumner> {
    Some(Kolumner { datum, text, belopp, saldo, referens: None })
}

#[tokio::test]
async fn kolumnerna_gissas_i_olika_sorters_filer() {
    let m = miljo().await;
    // Rader före rubrikerna, flera datum, ett kontonummer och saldo
    let a = m
        .granska(
            "Kontoutdrag;;;;;\nRadnr;Bokföringsdag;Transaktionsdag;Referens;Belopp;Bokfört saldo\n\
             1;2025-03-02;2025-03-01;Kaffe;-45,00;955,00\n2;2025-03-03;2025-03-03;Hyra;-500,00;455,00\n",
        )
        .await;
    let form = a.fil.unwrap();
    assert_eq!((form.avgransare, form.rubrikrad, form.kalla.as_str()), (';', 2, "gissade"));
    assert_eq!(form.kolumner, kol(1, 3, 4, Some(5)));
    assert_eq!(a.rader.iter().map(|r| (r.rad, r.data.ore.raw())).collect::<Vec<_>>(), [(3, -4500), (4, -50000)]);
    assert!(a.varningar.is_empty() && a.olasta.is_empty(), "{:?} {:?}", a.varningar, a.olasta);

    // Komma som avgränsare, citerade belopp och BOM
    let b = m.granska("\u{feff}Datum,Beskrivning,Belopp\n2025-03-02,\"Kaffe, två\",\"-1 045,00\"\n").await;
    assert_eq!(b.fil.unwrap().kolumner, kol(0, 1, 2, None));
    assert_eq!((b.rader[0].data.text.as_str(), b.rader[0].data.ore.raw()), ("Kaffe, två", -104_500));

    // Tabb och inga rubriker. Den längre referensen med bara siffror är inte beloppet
    let c = m.granska("20250302\t5012345678\tKaffe\t-45.00\n20250303\t5012345679\tHyra\t-500.00\n").await;
    let form = c.fil.unwrap();
    assert_eq!((form.avgransare, form.rubrikrad), ('\t', 0));
    assert_eq!(form.kolumner, kol(0, 2, 3, None));
    assert_eq!(c.rader.len(), 2);

    let d = m.granska("hej\nhopp\n").await;
    assert_eq!(d.fil.unwrap().kalla, "saknas");
    assert!(d.rader.is_empty());
}

#[tokio::test]
async fn varnar_nar_saldot_inte_gar_ihop() {
    let m = miljo().await;
    let granska = |t: &'static str| bankfil::granska_klistrad(&m.db, &m.ctx, 1930, t);
    let stigande = "2025-03-01\tA\t-10,00\t90,00\n2025-03-02\tB\t-20,00\t70,00\n2025-03-03\tC\t5,00\t75,00";
    assert!(granska(stigande).await.unwrap().varningar.is_empty());
    let fallande = "2025-03-03\tC\t5,00\t75,00\n2025-03-02\tB\t-20,00\t70,00\n2025-03-01\tA\t-10,00\t90,00";
    assert!(granska(fallande).await.unwrap().varningar.is_empty());
    let lucka = "2025-03-01\tA\t-10,00\t90,00\n2025-03-02\tB\t-20,00\t70,00\n2025-03-04\tD\t-1,00\t74,00\n2025-03-05\tE\t-4,00\t70,00";
    let v = granska(lucka).await.unwrap().varningar;
    assert_eq!(v.len(), 1, "{v:?}");
    assert!(v[0].contains("rad 2 och 3"), "{v:?}");
}

#[tokio::test]
async fn bara_valda_rader_laggs_in_och_lika_rader_raknas_ratt() {
    let m = miljo().await;
    let text = "Datum\tText\tBelopp\n2025-03-01\tKaffe\t-45,00\n2025-03-01\tKaffe\t-45,00\n2025-03-02\tHyra\t-500,00";
    let g = bankfil::granska_klistrad(&m.db, &m.ctx, 1930, text).await.unwrap();
    assert_eq!(g.olasta.len(), 1);
    assert_eq!(g.rader.iter().map(|r| (r.rad, r.finns)).collect::<Vec<_>>(), [(2, false), (3, false), (4, false)]);

    let (forsta, nya, _) = m.importera(text, Some(&[2])).await;
    assert_eq!(nya, 1);
    let g = bankfil::granska_klistrad(&m.db, &m.ctx, 1930, text).await.unwrap();
    assert_eq!(g.rader.iter().map(|r| r.finns).collect::<Vec<_>>(), [true, false, false]);
    // Det andra av två lika köp är inte en dubblett
    assert_eq!(m.importera(text, Some(&[3])).await.1, 1);
    let (_, nya, dubbletter) = m.importera(text, Some(&[2, 3, 4])).await;
    assert_eq!((nya, dubbletter), (1, 2));

    assert!(bankfil::las_klistrad(text).valj(Some(&[])).is_err());
    assert!(bankfil::las_klistrad(text).valj(Some(&[1])).is_err(), "rubrikraden går inte att välja");
    assert!(bankfil::las_klistrad(text).valj(None).is_err());

    let importer = bank::lista_importer(&m.db, m.ctx.id()).await.unwrap();
    assert_eq!(importer.len(), 3);
    assert!(importer[0].id > importer[2].id && importer.iter().all(|i| i.kan_angras));
    bank::angra_bankimport(&m.db, &m.ctx, forsta).await.unwrap();
    assert_eq!(bank::lista_importer(&m.db, m.ctx.id()).await.unwrap().len(), 2);
    // En rad som ångrats kan läggas in igen
    assert_eq!(m.importera(text, Some(&[2, 3])).await.1, 1);
}

#[tokio::test]
async fn kolumnvalet_sparas_till_nasta_fil_med_samma_rubriker() {
    let m = miljo().await;
    let mallar = || async {
        let (n,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM bankmall").fetch_one(m.db.pool()).await.unwrap();
        n
    };
    let forsta = "Datum;Text;Meddelande;Belopp\n2025-03-01;Kortköp;Kaffe;-45,00\n";
    let valda = Kolumner { datum: 0, text: 2, belopp: 3, saldo: None, referens: None };
    assert_ne!(m.granska(forsta).await.fil.unwrap().kolumner, Some(valda));
    bankfil::spara_kolumnval(&m.db, &m.ctx, &fil(forsta), valda).await.unwrap();
    let nasta = m.granska("Datum;Text;Meddelande;Belopp\n2025-04-01;Kortköp;Bensin;-450,00\n").await;
    let form = nasta.fil.unwrap();
    assert_eq!((form.kalla.as_str(), form.kolumner), ("sparade", Some(valda)));
    assert_eq!(nasta.rader[0].data.text, "Bensin");

    // Samma val igen ger ingen ny händelse
    let handelser = || async {
        let (n,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM handelse").fetch_one(m.db.pool()).await.unwrap();
        n
    };
    let fore = handelser().await;
    bankfil::spara_kolumnval(&m.db, &m.ctx, &fil(forsta), valda).await.unwrap();
    assert_eq!((handelser().await, mallar().await), (fore, 1));

    // Mallarna delas mellan företag, så en affärshändelse får aldrig sparas som rubrik
    let utan = Granskning { rubrikrad: Some(1), ..fil("2025-03-01;Lön Karin;x;-45,00\n2025-03-02;Hyra;x;-5,00\n") };
    bankfil::spara_kolumnval(&m.db, &m.ctx, &utan, valda).await.unwrap();
    assert_eq!(mallar().await, 1);
}

#[tokio::test]
async fn swedbank_referens_slas_ihop_med_beskrivning_och_gar_att_stanga_av() {
    let m = miljo().await;
    // Rad som redan var inläst med den gamla texten (utan referens) men med samma saldo
    assert_eq!(m.importera("2026-03-02\tÖverföring via internet\t-500,00\t1 000,00", None).await.1, 1);

    let csv = "Bokföringsdag,Referens,Beskrivning,Belopp,Bokfört saldo\n\
               2026-03-02,\"12345\",\"Överföring via internet\",-500.00,1000.00\n\
               2026-03-03,\"ICA Nära\",\"ICA Nära\",-120.00,880.00\n\
               2026-03-04,\"\",\"Bankavgift\",-25.00,855.00\n";
    let g = m.granska(csv).await;
    let form = g.fil.unwrap();
    assert_eq!(
        form.kolumner,
        Some(Kolumner { datum: 0, text: 2, belopp: 3, saldo: Some(4), referens: Some(1) })
    );
    assert_eq!(g.rader[0].data.text, "12345 – Överföring via internet");
    assert!(g.rader[0].finns, "rad som redan var inläst med den gamla texten ska inte bli ny");
    assert_eq!(g.rader[1].data.text, "ICA Nära");
    assert_eq!(g.rader[2].data.text, "Bankavgift");

    // Stäng av referenskolumnen och spara valet
    let utan_ref = Kolumner { datum: 0, text: 2, belopp: 3, saldo: Some(4), referens: None };
    bankfil::spara_kolumnval(&m.db, &m.ctx, &fil(csv), utan_ref).await.unwrap();
    let g2 = m.granska(csv).await;
    assert_eq!(g2.fil.unwrap().kolumner, Some(utan_ref));
    assert_eq!(g2.rader[0].data.text, "Överföring via internet");
}

#[tokio::test]
async fn inklistrad_swedbank_flerradig_tolkas_med_bokforingsdatum_och_rubriker_hoppas_over() {
    let m = miljo().await;
    let text = "\
TransaktionerTransaktioner
TransaktionsdatumTransaktionsdatum
BokföringsdatumBokföringsdatum
BeloppBelopp
SaldoSaldo
Exempelbutiken
2026-03-02
2026-03-03
-125,00
1 875,00

Kund AB
2026-03-01
2026-03-01
2 000,00
2 000,00

Trasig rad som inte går att läsa
";
    let g = bankfil::granska_klistrad(&m.db, &m.ctx, 1930, text).await.unwrap();
    assert!(g.varningar.is_empty(), "saldona ska gå ihop: {:?}", g.varningar);
    assert_eq!(g.rader.len(), 2);
    // Första händelsen: bokföringsdatum (2026-03-03, samma som CSV) används, inte transaktionsdatum
    assert_eq!(g.rader[0].data.text, "Exempelbutiken");
    assert_eq!(g.rader[0].data.datum.to_string(), "2026-03-03");
    assert_eq!(g.rader[0].data.ore.raw(), -12_500);
    assert_eq!(g.rader[0].data.saldo_ore.map(|o| o.raw()), Some(187_500));

    assert_eq!(g.rader[1].data.text, "Kund AB");
    assert_eq!(g.rader[1].data.datum.to_string(), "2026-03-01");
    assert_eq!(g.rader[1].data.ore.raw(), 200_000);
    assert_eq!(g.rader[1].data.saldo_ore.map(|o| o.raw()), Some(200_000));

    // Rubrikerna överst hamnar inte i olasta, men trasiga rader visas fortfarande
    assert_eq!(g.olasta.len(), 1);
    assert_eq!(g.olasta[0].text, "Trasig rad som inte går att läsa");
}

#[tokio::test]
async fn dubbletter_med_olika_text_och_samma_saldo_kanns_igen() {
    let m = miljo().await;

    // 1. Migrerad rad (med referens + beskrivning + saldo)
    let migrerad = "2026-03-02\t12345 – Överföring via internet\t-500,00\t1 000,00";
    assert_eq!(m.importera(migrerad, None).await.1, 1);

    // 2. Samma händelse från CSV med annan text (utan referens) men samma belopp OCH saldo -> räknas som inläst
    let csv = "Bokföringsdag,Beskrivning,Belopp,Bokfört saldo\n\
               2026-03-02,\"Överföring via internet\",-500.00,1000.00\n";
    let g_csv = m.granska(csv).await;
    assert_eq!(g_csv.rader.len(), 1);
    assert!(g_csv.rader[0].finns, "samma saldo och belopp räknas som redan inläst även med annan text");
    assert_eq!(
        g_csv.rader[0].liknar.as_ref().map(|l| l.text.as_str()),
        Some("12345 – Överföring via internet")
    );
    // Även spara_bankimport hoppar över den som dubblett
    let tolkad_csv = bankfil::las_csv(csv, b',', g_csv.fil.unwrap().kolumner.unwrap(), 1).valj(None).unwrap();
    let (_, nya, dubb) = bank::spara_valda_bankrader(&m.db, &m.store, &m.ctx, "s.csv", 1930, csv.as_bytes(), &tolkad_csv, false)
        .await
        .unwrap();
    assert_eq!((nya, dubb), (0, 1));

    // 3. Inklistrad rad utan saldo men samma datum och belopp och annan text -> trolig dubblett (inte finns, men liknar)
    let klistrad = "2026-03-02\tÖverföring\t-500,00";
    let g_kl = bankfil::granska_klistrad(&m.db, &m.ctx, 1930, klistrad).await.unwrap();
    assert_eq!(g_kl.rader.len(), 1);
    assert!(!g_kl.rader[0].finns);
    assert_eq!(
        g_kl.rader[0].liknar.as_ref().map(|l| l.text.as_str()),
        Some("12345 – Överföring via internet")
    );

    // 4. Två verkliga köp samma dag med samma belopp: den ena finns redan, den andra är ny och går att läsa in
    let tva_kop = "2026-03-02\tAnnan butik\t-500,00\n2026-03-02\tTredje butik\t-500,00";
    let g_tva = bankfil::granska_klistrad(&m.db, &m.ctx, 1930, tva_kop).await.unwrap();
    assert_eq!(g_tva.rader.len(), 2);
    assert!(!g_tva.rader[0].finns && g_tva.rader[0].liknar.is_some());
    assert!(!g_tva.rader[1].finns && g_tva.rader[1].liknar.is_none());
    // Användaren kan välja den andra raden (eller båda om det var verkliga köp)
    assert_eq!(m.importera(tva_kop, Some(&[2])).await.1, 1);
}

#[tokio::test]
async fn rader_inlasta_med_kopdag_kanns_igen_vid_granskning_med_bokforingsdag() {
    let m = miljo().await;

    // 1. Rad inläst med köpdag (2026-03-02) och saldo 1 875,00
    assert_eq!(m.importera("2026-03-02\tExempelbutiken\t-125,00\t1 875,00", None).await.1, 1);

    // 2. Samma händelse inklistrad från Swedbank med både köpdag (2026-03-02) och bokföringsdag (2026-03-03)
    let swedbank = "Exempelbutiken\n2026-03-02\n2026-03-03\n-125,00\n1 875,00\n";
    let g1 = bankfil::granska_klistrad(&m.db, &m.ctx, 1930, swedbank).await.unwrap();
    assert_eq!(g1.rader.len(), 1);
    assert_eq!(g1.rader[0].data.datum.to_string(), "2026-03-03");
    assert!(g1.rader[0].finns, "rad med både köpdag och bokföringsdag ska kännas igen som redan inläst");

    // 3. CSV med bara bokföringsdag (2026-03-05, 3 dagar senare) men samma belopp och saldo -> räknas som inläst
    let csv_senare = "Bokföringsdag,Beskrivning,Belopp,Bokfört saldo\n2026-03-05,\"Annan text\",-125.00,1875.00\n";
    let g2 = m.granska(csv_senare).await;
    assert!(g2.rader[0].finns, "samma konto, belopp och saldo inom några dagar räknas som inläst");

    // 4. Utan saldo men samma belopp och text 2 dagar senare -> trolig dubblett (liknar, inte finns)
    let utan_saldo = "2026-03-04\tExempelbutiken\t-125,00";
    let g3 = bankfil::granska_klistrad(&m.db, &m.ctx, 1930, utan_saldo).await.unwrap();
    assert!(!g3.rader[0].finns);
    assert_eq!(g3.rader[0].liknar.as_ref().map(|l| l.datum.as_str()), Some("2026-03-02"));

    // 5. Månatlig betalning (en månad senare) med samma belopp och text -> INTE dubblett
    let manatlig = "2026-04-02\tExempelbutiken\t-125,00";
    let g4 = bankfil::granska_klistrad(&m.db, &m.ctx, 1930, manatlig).await.unwrap();
    assert!(!g4.rader[0].finns && g4.rader[0].liknar.is_none(), "månatlig betalning ska inte flaggas som dubblett");
}

/// Bygger en minimal, giltig .xlsx-fil i minnet för tester.
fn bygg_test_xlsx(sheet_xml: &str) -> Vec<u8> {
    use std::io::Write;
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut buf);
        let opts = zip::write::SimpleFileOptions::default();
        let filer = [
            (
                "[Content_Types].xml",
                r#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
  <Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>
</Types>"#,
            ),
            (
                "_rels/.rels",
                r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#,
            ),
            (
                "xl/workbook.xml",
                r#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="Transaktioner" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#,
            ),
            (
                "xl/styles.xml",
                r#"<?xml version="1.0" encoding="UTF-8"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <cellXfs count="2">
    <xf numFmtId="0" fontId="0" fillId="0" borderId="0"/>
    <xf numFmtId="14" fontId="0" fillId="0" borderId="0" applyNumberFormat="1"/>
  </cellXfs>
</styleSheet>"#,
            ),
            ("xl/worksheets/sheet1.xml", sheet_xml),
        ];
        for (namn, innehall) in filer {
            zip.start_file(namn, opts).unwrap();
            zip.write_all(innehall.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }
    buf.into_inner()
}

#[tokio::test]
async fn excel_fil_granskas_och_ger_samma_rader_som_csv() {
    let m = miljo().await;
    // Swedbank-liknande Excel med metadata ovanför, tom rad, textdatum + Excel-datum (46084 = 2026-03-03) och flyttal
    let sheet = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1"><c r="A1" t="inlineStr"><is><t>Clearingnummer: 12345</t></is></c></row>
    <row r="2"><c r="A2" t="inlineStr"><is><t>Kontonummer: 1234567890</t></is></c></row>
    <row r="4">
      <c r="A4" t="inlineStr"><is><t>Bokföringsdag</t></is></c>
      <c r="B4" t="inlineStr"><is><t>Referens</t></is></c>
      <c r="C4" t="inlineStr"><is><t>Beskrivning</t></is></c>
      <c r="D4" t="inlineStr"><is><t>Belopp</t></is></c>
      <c r="E4" t="inlineStr"><is><t>Bokfört saldo</t></is></c>
    </row>
    <row r="5">
      <c r="A5" t="inlineStr"><is><t>2026-03-02</t></is></c>
      <c r="B5"><v>12345</v></c>
      <c r="C5" t="inlineStr"><is><t>Överföring via internet</t></is></c>
      <c r="D5"><v>-500</v></c>
      <c r="E5"><v>1000</v></c>
    </row>
    <row r="6">
      <c r="A6" s="1"><v>46084</v></c>
      <c r="B6" t="inlineStr"><is><t>Kaffe</t></is></c>
      <c r="C6" t="inlineStr"><is><t>Kaffe</t></is></c>
      <c r="D6"><v>-45.49999999999999</v></c>
      <c r="E6"><v>954.5</v></c>
    </row>
  </sheetData>
</worksheet>"#;
    let xlsx = bygg_test_xlsx(sheet);

    let g = bankfil::granska_xlsx(&m.db, &m.ctx, 1930, &xlsx, None, None).await.unwrap();
    let form = g.fil.unwrap();
    assert_eq!(form.rubrikrad, 4);
    assert_eq!(g.rader.len(), 2);
    assert_eq!(g.rader[0].data.datum.to_string(), "2026-03-02");
    assert_eq!(g.rader[0].data.text, "12345 – Överföring via internet");
    assert_eq!(g.rader[0].data.ore.raw(), -50_000);
    assert_eq!(g.rader[0].data.saldo_ore.map(|o| o.raw()), Some(100_000));

    // Excel-datum (46084 = 2026-03-03) och flyttal (-45.49999999999999 -> -4550 öre)
    assert_eq!(g.rader[1].data.datum.to_string(), "2026-03-03");
    assert_eq!(g.rader[1].data.text, "Kaffe");
    assert_eq!(g.rader[1].data.ore.raw(), -4_550);
    assert_eq!(g.rader[1].data.saldo_ore.map(|o| o.raw()), Some(95_450));
    assert!(g.varningar.is_empty(), "{:?}", g.varningar);

    // Importera Excel-filen och verifiera att motsvarande CSV ger 0 nya rader (100% dubbletter)
    let tolkad = bankfil::las_xlsx(&xlsx, form.kolumner.unwrap(), form.rubrikrad).unwrap().valj(None).unwrap();
    let (_, nya, _) = bank::spara_valda_bankrader(&m.db, &m.store, &m.ctx, "swedbank.xlsx", 1930, &xlsx, &tolkad, false)
        .await
        .unwrap();
    assert_eq!(nya, 2);

    let csv = "Bokföringsdag,Referens,Beskrivning,Belopp,Bokfört saldo\n\
               2026-03-02,\"12345\",\"Överföring via internet\",-500.00,1000.00\n\
               2026-03-03,\"Kaffe\",\"Kaffe\",-45.50,954.50\n";
    let g_csv = m.granska(csv).await;
    assert!(g_csv.rader.iter().all(|r| r.finns), "CSV från samma export ska inte ge nya rader");
}

#[tokio::test]
async fn binara_filer_nekas_vid_text_och_csv_granskning() {
    let m = miljo().await;
    for ogiltig in [
        "%PDF-1.7\n1 0 obj",
        "PK\x03\x04\x14\x00_rels/.rels",
        "\u{00d0}\u{00cf}\x11\u{00e0}gammal excel",
        "\u{0089}PNG\r\n\x1a\n",
        "text med\0nul-byte",
    ] {
        let fel = bankfil::granska_csv(&m.db, &m.ctx, &fil(ogiltig)).await.unwrap_err();
        assert!(fel.to_string().contains("CSV"), "oväntat fel för {ogiltig:?}: {fel}");
    }
    // Vanlig CSV med åäö, tankstreck och BOM fungerar som förut
    let ok = "\u{feff}Datum;Text;Belopp\n2026-03-02;Åhléns – Överföring;-100,00\n";
    let g = bankfil::granska_csv(&m.db, &m.ctx, &fil(ok)).await.unwrap();
    assert_eq!(g.rader.len(), 1);
}

#[tokio::test]
async fn varnar_nar_bankfil_eller_inklistrad_text_laggs_pa_fel_bankkonto() {
    let m = miljo().await;
    // Lägg in kontonummer med clearingnummer, mellanslag och bindestreck på 1930 och lägg till 1940
    foretag::lagg_till_bankkonto(&m.db, &m.ctx, 1930, "8327-9, 123 456 789-0").await.unwrap();
    foretag::lagg_till_bankkonto(&m.db, &m.ctx, 1940, "8327-9, 987 654 321-0").await.unwrap();

    // 1. Kontonummer i CSV matchar 1930 trots att clearingnummer och formatering skiljer sig
    assert!(bankfil::samma_kontonummer("8327-9, 123 456 789-0", "1234567890"));
    assert!(!bankfil::samma_kontonummer("8327-9, 123 456 789-0", "9876543210"));

    let csv = "Kontonummer,Bokföringsdag,Beskrivning,Belopp,Bokfört saldo\n\
               1234567890,2026-03-02,\"Kaffe\",-50.00,950.00\n\
               1234567890,2026-03-03,\"Lunch\",-100.00,850.00\n";
    let pa_ratt = bankfil::granska_csv(&m.db, &m.ctx, &Granskning { innehall: csv, konto: 1930, ..Granskning::default() })
        .await
        .unwrap();
    assert_eq!(pa_ratt.foreslaget_konto, None);
    assert!(pa_ratt.varningar.is_empty(), "{:?}", pa_ratt.varningar);

    let pa_fel = bankfil::granska_csv(&m.db, &m.ctx, &Granskning { innehall: csv, konto: 1940, ..Granskning::default() })
        .await
        .unwrap();
    assert_eq!(pa_fel.foreslaget_konto, Some(1930));
    assert!(pa_fel.varningar.iter().any(|v| v.contains("1930")), "{:?}", pa_fel.varningar);

    // 2. Inklistrad text utan kontonummer: importera på 1930, granska sedan på 1940 -> varnar och föreslår 1930
    let inklistrad = "2026-03-02\tKaffe\t-50,00\t950,00\n2026-03-03\tLunch\t-100,00\t850,00";
    assert_eq!(m.importera(inklistrad, None).await.1, 2);
    let kl_fel = bankfil::granska_klistrad(&m.db, &m.ctx, 1940, inklistrad).await.unwrap();
    assert_eq!(kl_fel.foreslaget_konto, Some(1930));
    assert!(kl_fel.varningar.iter().any(|v| v.contains("1930")), "{:?}", kl_fel.varningar);

    // 3. En enstaka överföring mellan egna konton ger ingen varning
    let overforing = "2026-03-04\tÖverföring\t50,00\t5 050,00";
    let kl_ok = bankfil::granska_klistrad(&m.db, &m.ctx, 1940, overforing).await.unwrap();
    assert_eq!(kl_ok.foreslaget_konto, None);
    assert!(kl_ok.varningar.is_empty(), "{:?}", kl_ok.varningar);
}

#[test]
fn radnumren_stammer_i_filer_med_windows_radslut() {
    let kolumner = grundbok_core::bankfil::Kolumner { datum: 0, text: 1, belopp: 2, saldo: None, referens: None };
    let fil = "Datum;Text;Belopp\n2025-01-02;Hyra;-100,00\n2025-01-03;Fel;abc\n";
    for fil in [fil.to_string(), fil.replace('\n', "\r\n")] {
        let t = grundbok_core::bankfil::las_csv(&fil, b';', kolumner, 1);
        assert_eq!((t.rader[0].rad, t.olasta[0].rad), (2, 3), "{fil:?}");
    }
}
