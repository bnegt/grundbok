//! Beroendefri ren-Rust PDF 1.4-generator med WinAnsi-kodning (åäöÅÄÖ) och vektor-QR-koder.

use qrcode::QrCode;

use crate::arsbokslut::ForenklatArsbokslut;
use crate::dokument::{Dokument, DokumentRad};
use crate::faktura::{fakturasummor, swish_payload, Faktura, FakturaRad, Kund};
use crate::foretag::Foretag;
use crate::k2_ab::K2Arsredovisning;
use crate::types::{avrunda_kvot, Ore, Result};

/// Kodar UTF-8-text till PDF WinAnsiEncoding (ISO-8859-1 / CP1252 för svenska tecken) och escape:ar PDF-parenteser.
fn pdf_str(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() + 2);
    out.push(b'(');
    for ch in s.chars() {
        let b = match ch {
            '(' => {
                out.extend_from_slice(b"\\(");
                continue;
            }
            ')' => {
                out.extend_from_slice(b"\\)");
                continue;
            }
            '\\' => {
                out.extend_from_slice(b"\\\\");
                continue;
            }
            '\u{00a0}' => b' ',
            '–' | '—' | '−' => b'-',
            c if (c as u32) <= 0xFF => c as u8,
            _ => b'?',
        };
        out.push(b);
    }
    out.push(b')');
    out
}

/// Bygger en komplett flersidig A4 PDF 1.4 ur ett slice av sid-streams.
fn build_multi_page_pdf(pages: &[Vec<u8>]) -> Vec<u8> {
    let mut pdf = Vec::new();
    pdf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");

    let mut offsets = Vec::new();
    let push_obj = |pdf: &mut Vec<u8>, offsets: &mut Vec<usize>, id: usize, body: &[u8]| {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(b"\nendobj\n");
    };

    let kids: Vec<String> = (0..pages.len()).map(|i| format!("{} 0 R", 5 + 2 * i)).collect();
    push_obj(&mut pdf, &mut offsets, 1, b"<< /Type /Catalog /Pages 2 0 R >>");
    push_obj(
        &mut pdf,
        &mut offsets,
        2,
        format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), pages.len()).as_bytes(),
    );
    push_obj(
        &mut pdf,
        &mut offsets,
        3,
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
    );
    push_obj(
        &mut pdf,
        &mut offsets,
        4,
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding >>",
    );

    for (i, stream) in pages.iter().enumerate() {
        let page_id = 5 + 2 * i;
        let content_id = 6 + 2 * i;
        push_obj(
            &mut pdf,
            &mut offsets,
            page_id,
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 3 0 R /F2 4 0 R >> >> /Contents {content_id} 0 R >>"
            )
            .as_bytes(),
        );
        let mut content_obj = format!("<< /Length {} >>\nstream\n", stream.len()).into_bytes();
        content_obj.extend_from_slice(stream);
        content_obj.extend_from_slice(b"\nendstream");
        push_obj(&mut pdf, &mut offsets, content_id, &content_obj);
    }

    let xref_pos = pdf.len();
    let size = offsets.len() + 1;
    pdf.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for off in offsets {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n").as_bytes(),
    );
    pdf
}

/// Bygger en komplett en-sidig A4 PDF 1.4 ur ett content-stream.
fn build_single_page_pdf(stream: &[u8]) -> Vec<u8> {
    build_multi_page_pdf(&[stream.to_vec()])
}

/// Delar text i rader om högst `bredd` tecken, vid mellanslag när det går. Radbrytningar i texten behålls.
fn bryt_text(text: &str, bredd: usize) -> Vec<String> {
    let mut ut = Vec::new();
    for stycke in text.lines() {
        let mut rad = String::new();
        for ord in stycke.split_whitespace() {
            let tecken: Vec<char> = ord.chars().collect();
            for bit in tecken.chunks(bredd) {
                if !rad.is_empty() && rad.chars().count() + 1 + bit.len() > bredd {
                    ut.push(std::mem::take(&mut rad));
                }
                if !rad.is_empty() {
                    rad.push(' ');
                }
                rad.extend(bit);
            }
        }
        ut.push(rad);
    }
    ut
}

struct PdfCanvas {
    buf: Vec<u8>,
}

impl PdfCanvas {
    fn new() -> Self {
        Self { buf: Vec::new() }
    }

    fn text(&mut self, font: &str, size: f32, x: f32, y: f32, text: &str) {
        self.buf
            .extend_from_slice(format!("BT /{font} {size:.1} Tf {x:.1} {y:.1} Td ").as_bytes());
        self.buf.extend_from_slice(&pdf_str(text));
        self.buf.extend_from_slice(b" Tj ET\n");
    }

    fn hline(&mut self, x1: f32, x2: f32, y: f32) {
        self.buf
            .extend_from_slice(format!("0.5 w {x1:.1} {y:.1} m {x2:.1} {y:.1} l S\n").as_bytes());
    }

    /// Ritar en skarp vektor-QR-kod på angiven plats (x, y = nedre vänstra hörnet).
    fn qr(&mut self, payload: &str, x: f32, y: f32, size_pt: f32) {
        let Ok(code) = QrCode::new(payload.as_bytes()) else {
            return;
        };
        let width = code.width();
        let cell = size_pt / width as f32;
        self.buf.extend_from_slice(b"0 0 0 rg\n");
        for row in 0..width {
            for col in 0..width {
                if code[(col, row)] == qrcode::Color::Dark {
                    let rx = x + col as f32 * cell;
                    let ry = y + (width - 1 - row) as f32 * cell;
                    self.buf.extend_from_slice(
                        format!("{rx:.2} {ry:.2} {cell:.2} {cell:.2} re f\n").as_bytes(),
                    );
                }
            }
        }
    }
}

/// En sida med rubrik och textrader.
pub(crate) fn text_pdf(rubrik: &str, rader: &[String]) -> Vec<u8> {
    let mut c = PdfCanvas::new();
    c.text("F2", 16.0, 50.0, 780.0, rubrik);
    for (i, rad) in rader.iter().enumerate() {
        c.text("F1", 11.0, 50.0, 750.0 - 18.0 * i as f32, rad);
    }
    build_single_page_pdf(&c.buf)
}

/// Genererar kundfaktura som PDF med rader, momssummering och valfri Swish-QR.
pub fn faktura_pdf(foretag: &Foretag, kund: &Kund, faktura: &Faktura, rader: &[FakturaRad]) -> Result<Vec<u8>> {
    let mut c = PdfCanvas::new();
    let rubrik = match (faktura.krediterar_id.is_some(), faktura.nummer) {
        (true, Some(n)) => format!("Kreditfaktura {n}"),
        (false, Some(n)) => format!("Faktura {n}"),
        (true, None) => "Kreditfaktura (utkast)".to_string(),
        (false, None) => "Faktura (utkast)".to_string(),
    };

    c.text("F2", 18.0, 50.0, 790.0, &foretag.namn);
    c.text("F2", 16.0, 380.0, 790.0, &rubrik);
    c.text("F1", 10.0, 380.0, 770.0, &format!("Datum: {}", faktura.datum.as_deref().unwrap_or("-")));
    c.text(
        "F1",
        10.0,
        380.0,
        756.0,
        &format!("Förfallodatum: {}", faktura.forfallodatum.as_deref().unwrap_or("-")),
    );

    c.text("F2", 10.0, 50.0, 730.0, "Kund");
    c.text("F1", 10.0, 50.0, 716.0, &kund.namn);
    c.text("F1", 10.0, 50.0, 702.0, &kund.adress);
    c.text("F1", 10.0, 50.0, 688.0, format!("{} {}", kund.postnr, kund.ort).trim());

    let mut y = 640.0;
    c.text("F2", 10.0, 50.0, y, "Beskrivning");
    c.text("F2", 10.0, 340.0, y, "Antal");
    c.text("F2", 10.0, 410.0, y, "Moms");
    c.text("F2", 10.0, 470.0, y, "Belopp (kr)");
    y -= 6.0;
    c.hline(50.0, 545.0, y);
    y -= 16.0;

    for r in rader {
        c.text("F1", 10.0, 50.0, y, &r.beskrivning);
        let antal = format!("{:.2} {}", r.antal_tusendelar as f64 / 1000.0, r.enhet);
        c.text("F1", 10.0, 340.0, y, antal.trim());
        c.text("F1", 10.0, 410.0, y, &format!("{} %", r.momssats));
        c.text("F1", 10.0, 470.0, y, &r.netto().kr());
        y -= 16.0;
    }

    let summor = fakturasummor(rader);
    y -= 6.0;
    c.hline(340.0, 545.0, y);
    y -= 16.0;
    c.text("F1", 10.0, 340.0, y, "Netto:");
    c.text("F1", 10.0, 470.0, y, &format!("{} kr", summor.netto.kr()));
    y -= 15.0;
    c.text("F1", 10.0, 340.0, y, "Moms:");
    c.text("F1", 10.0, 470.0, y, &format!("{} kr", summor.moms.kr()));
    y -= 17.0;
    c.text("F2", 11.0, 340.0, y, "Att betala:");
    c.text("F2", 11.0, 470.0, y, &format!("{} kr", summor.total.kr()));

    // Valfri Swish-QR (endast för 123-företagsnummer)
    if let Some(payload) = swish_payload(&foretag.swish, summor.total, &rubrik) {
        c.text("F1", 9.0, 50.0, 165.0, "Betala med Swish:");
        c.qr(&payload, 50.0, 75.0, 82.0);
    }

    // Sidfot
    c.hline(50.0, 545.0, 60.0);
    let fot = format!(
        "{}  |  Org.nr: {}  |  BG: {}  |  {}",
        foretag.namn,
        foretag.orgnr,
        foretag.bankgiro,
        if foretag.f_skatt { "Godkänd för F-skatt" } else { "" }
    );
    c.text("F1", 8.5, 50.0, 45.0, &fot);

    Ok(build_single_page_pdf(&c.buf))
}

/// Genererar offert eller följesedel som PDF.
pub fn dokument_pdf(
    foretag: &Foretag,
    kund: &Kund,
    dok: &Dokument,
    rader: &[DokumentRad],
) -> Result<Vec<u8>> {
    let mut c = PdfCanvas::new();
    let ar_offert = dok.slag == "offert";
    let rubrik = match (ar_offert, dok.nummer) {
        (true, Some(n)) => format!("Offert {n}"),
        (true, None) => "Offert (utkast)".to_string(),
        (false, Some(n)) => format!("Följesedel {n}"),
        (false, None) => "Följesedel (utkast)".to_string(),
    };

    c.text("F2", 18.0, 50.0, 790.0, &foretag.namn);
    c.text("F2", 16.0, 380.0, 790.0, &rubrik);
    c.text(
        "F1",
        10.0,
        380.0,
        770.0,
        &format!("Datum: {}", dok.datum.as_deref().unwrap_or("-")),
    );
    if ar_offert {
        c.text(
            "F1",
            10.0,
            380.0,
            756.0,
            &format!("Giltig till: {}", dok.giltig_till.as_deref().unwrap_or("-")),
        );
    } else if !dok.fraktsatt.is_empty() {
        c.text("F1", 10.0, 380.0, 756.0, &format!("Fraktsätt: {}", dok.fraktsatt));
    }

    c.text("F2", 10.0, 50.0, 730.0, "Kund");
    c.text("F1", 10.0, 50.0, 716.0, &kund.namn);
    if !dok.leveransadress.is_empty() {
        c.text("F1", 10.0, 50.0, 702.0, &dok.leveransadress);
    } else {
        c.text("F1", 10.0, 50.0, 702.0, &kund.adress);
        c.text("F1", 10.0, 50.0, 688.0, format!("{} {}", kund.postnr, kund.ort).trim());
    }

    let mut y = 640.0;
    c.text("F2", 10.0, 50.0, y, "Beskrivning");
    c.text("F2", 10.0, 340.0, y, "Antal");
    if ar_offert {
        c.text("F2", 10.0, 410.0, y, "Moms");
        c.text("F2", 10.0, 470.0, y, "Belopp (kr)");
    }
    y -= 6.0;
    c.hline(50.0, 545.0, y);
    y -= 16.0;

    let mut netto_sum = Ore::ZERO;
    let mut moms_sum = Ore::ZERO;
    for r in rader {
        c.text("F1", 10.0, 50.0, y, &r.beskrivning);
        let antal = format!("{:.2} {}", r.antal_tusendelar as f64 / 1000.0, r.enhet);
        c.text("F1", 10.0, 340.0, y, antal.trim());
        if ar_offert {
            let rad_netto = Ore(avrunda_kvot(
                i128::from(r.antal_tusendelar) * i128::from(r.apris_ore),
                1000,
            ));
            let rad_moms = Ore(avrunda_kvot(
                i128::from(rad_netto.raw()) * i128::from(r.momssats),
                100,
            ));
            netto_sum += rad_netto;
            moms_sum += rad_moms;
            c.text("F1", 10.0, 410.0, y, &format!("{} %", r.momssats));
            c.text("F1", 10.0, 470.0, y, &rad_netto.kr());
        }
        y -= 16.0;
    }

    if ar_offert {
        let total = netto_sum + moms_sum;
        y -= 6.0;
        c.hline(340.0, 545.0, y);
        y -= 16.0;
        c.text("F1", 10.0, 340.0, y, "Netto:");
        c.text("F1", 10.0, 470.0, y, &format!("{} kr", netto_sum.kr()));
        y -= 15.0;
        c.text("F1", 10.0, 340.0, y, "Moms:");
        c.text("F1", 10.0, 470.0, y, &format!("{} kr", moms_sum.kr()));
        y -= 17.0;
        c.text("F2", 11.0, 340.0, y, "Totalt:");
        c.text("F2", 11.0, 470.0, y, &format!("{} kr", total.kr()));
    } else if !dok.kolli.is_empty() || !dok.vikt.is_empty() {
        y -= 12.0;
        c.text(
            "F1",
            10.0,
            50.0,
            y,
            &format!("Kolli: {}   Vikt: {}", dok.kolli, dok.vikt),
        );
    }

    c.hline(50.0, 545.0, 60.0);
    let fot = format!(
        "{}  |  Org.nr: {}  |  {}",
        foretag.namn,
        foretag.orgnr,
        if foretag.f_skatt { "Godkänd för F-skatt" } else { "" }
    );
    c.text("F1", 8.5, 50.0, 45.0, &fot);

    Ok(build_single_page_pdf(&c.buf))
}

/// Genererar förenklat årsbokslut (K1/NE) som PDF.
pub fn arsbokslut_pdf(foretag: &Foretag, k1: &ForenklatArsbokslut) -> Result<Vec<u8>> {
    let mut c = PdfCanvas::new();
    c.text("F2", 16.0, 50.0, 790.0, &format!("Förenklat årsbokslut {}", k1.ar));
    c.text("F1", 10.0, 50.0, 772.0, &format!("{} ({})", foretag.namn, foretag.orgnr));
    c.hline(50.0, 545.0, 762.0);

    let mut y = 740.0;
    for (ruta, kr) in &k1.rutor {
        if *kr == 0 {
            continue;
        }
        c.text("F1", 10.0, 50.0, y, ruta);
        c.text("F1", 10.0, 420.0, y, &format!("{kr} kr"));
        y -= 15.0;
        if y < 60.0 {
            break;
        }
    }

    let upplysningar = [
        ("U1", k1.upplysningar.u1.trim()),
        ("U2", k1.upplysningar.u2.trim()),
        ("U3", k1.upplysningar.u3.trim()),
        ("U4", k1.upplysningar.u4.trim()),
    ];
    // Upplysningarna är en del av bokslutet, så lång text bryts och fortsätter på nästa sida
    let mut sidor = Vec::new();
    if upplysningar.iter().any(|(_, v)| !v.is_empty()) {
        y -= 10.0;
        c.text("F2", 11.0, 50.0, y, "Tilläggsupplysningar");
        y -= 15.0;
        for (kod, text) in upplysningar.into_iter().filter(|(_, t)| !t.is_empty()) {
            for rad in bryt_text(&format!("{kod}: {text}"), 85) {
                if y < 50.0 {
                    sidor.push(std::mem::replace(&mut c, PdfCanvas::new()).buf);
                    y = 790.0;
                }
                c.text("F1", 9.5, 50.0, y, &rad);
                y -= 14.0;
            }
        }
    }
    sidor.push(c.buf);
    Ok(build_multi_page_pdf(&sidor))
}

/// Genererar komplett 4-sidig K2-årsredovisning (BFNAR 2016:10) för aktiebolag som PDF.
pub fn k2_arsredovisning_pdf(k2: &K2Arsredovisning) -> Result<Vec<u8>> {
    let sidhuvud = |c: &mut PdfCanvas, sida: usize| {
        c.text("F2", 10.0, 50.0, 810.0, &k2.foretag_namn);
        c.text("F1", 9.0, 420.0, 810.0, &format!("Org.nr {}  |  Sida {sida} av 4", k2.orgnr));
        c.hline(50.0, 545.0, 802.0);
    };

    // Sida 1: Förvaltningsberättelse, flerårsöversikt & eget kapital
    let mut p1 = PdfCanvas::new();
    sidhuvud(&mut p1, 1);
    p1.text("F2", 18.0, 50.0, 765.0, "Årsredovisning (K2)");
    p1.text("F1", 11.0, 50.0, 745.0, &format!("Räkenskapsår: {} – {}", k2.start, k2.slut));
    if !k2.sate.is_empty() {
        p1.text("F1", 10.0, 50.0, 728.0, &format!("Styrelsens säte: {}", k2.sate));
    }
    p1.text("F2", 13.0, 50.0, 695.0, "Förvaltningsberättelse");
    p1.text(
        "F1",
        10.0,
        50.0,
        678.0,
        if k2.verksamhet.is_empty() {
            "Styrelsen avger härmed årsredovisning för räkenskapsåret."
        } else {
            &k2.verksamhet
        },
    );

    p1.text("F2", 11.0, 50.0, 640.0, "Flerårsöversikt (kr)");
    p1.text("F2", 9.5, 50.0, 622.0, "År");
    p1.text("F2", 9.5, 130.0, 622.0, "Nettoomsättning");
    p1.text("F2", 9.5, 250.0, 622.0, "Res. efter fin. poster");
    p1.text("F2", 9.5, 385.0, 622.0, "Balansomslutning");
    p1.text("F2", 9.5, 490.0, 622.0, "Soliditet");
    p1.hline(50.0, 545.0, 616.0);
    let mut y = 600.0;
    for r in &k2.flerarsoversikt {
        p1.text("F1", 9.5, 50.0, y, &r.ar);
        p1.text("F1", 9.5, 130.0, y, &format!("{}", r.nettoomsattning_kr));
        p1.text("F1", 9.5, 250.0, y, &format!("{}", r.resultat_efter_fin_kr));
        p1.text("F1", 9.5, 385.0, y, &format!("{}", r.balansomslutning_kr));
        p1.text("F1", 9.5, 490.0, y, &format!("{:.1} %", r.soliditet_procent));
        y -= 15.0;
    }

    y -= 20.0;
    p1.text("F2", 11.0, 50.0, y, "Eget kapital vid räkenskapsårets slut (kr)");
    y -= 18.0;
    p1.text("F1", 10.0, 50.0, y, &format!("Bundet eget kapital: {} kr", k2.eget_kapital.bundet_ek_kr));
    y -= 15.0;
    p1.text("F1", 10.0, 50.0, y, &format!("Fritt eget kapital (exkl. årets resultat): {} kr", k2.eget_kapital.fritt_ek_kr));
    y -= 15.0;
    p1.text("F1", 10.0, 50.0, y, &format!("Årets resultat: {} kr", k2.eget_kapital.arets_resultat_kr));
    y -= 16.0;
    p1.text("F2", 10.0, 50.0, y, &format!("Summa eget kapital: {} kr", k2.eget_kapital.summa_ek_kr));

    // Sida 2: Resultaträkning
    let mut p2 = PdfCanvas::new();
    sidhuvud(&mut p2, 2);
    p2.text("F2", 14.0, 50.0, 770.0, "Resultaträkning (kr)");
    p2.text("F2", 10.0, 390.0, 750.0, &k2.ar);
    if let Some(ref fa) = k2.foregaende_ar {
        p2.text("F2", 10.0, 475.0, 750.0, fa);
    }
    p2.hline(50.0, 545.0, 744.0);
    let mut y2 = 726.0;
    for post in &k2.resultat {
        p2.text("F1", 9.5, 50.0, y2, &format!("{} {}", post.ruta, post.namn));
        p2.text("F1", 9.5, 390.0, y2, &format!("{}", post.kronor));
        if let Some(prev) = k2.resultat_foregaende.iter().find(|p| p.ruta == post.ruta) {
            p2.text("F1", 9.5, 475.0, y2, &format!("{}", prev.kronor));
        }
        y2 -= 15.0;
    }
    p2.hline(50.0, 545.0, y2 - 2.0);
    p2.text("F2", 10.5, 50.0, y2 - 18.0, "Årets resultat");
    p2.text("F2", 10.5, 390.0, y2 - 18.0, &format!("{} kr", k2.arets_resultat_kr));

    // Sida 3: Balansräkning
    let mut p3 = PdfCanvas::new();
    sidhuvud(&mut p3, 3);
    p3.text("F2", 14.0, 50.0, 770.0, "Balansräkning (kr)");
    p3.text("F2", 10.0, 390.0, 750.0, &k2.slut);
    p3.hline(50.0, 545.0, 744.0);
    let mut y3 = 726.0;
    p3.text("F2", 10.5, 50.0, y3, "TILLGÅNGAR");
    y3 -= 16.0;
    for post in &k2.tillgangar {
        p3.text("F1", 9.5, 50.0, y3, &format!("{} {}", post.ruta, post.namn));
        p3.text("F1", 9.5, 390.0, y3, &format!("{}", post.kronor));
        y3 -= 14.0;
    }
    p3.text("F2", 10.0, 50.0, y3 - 4.0, "Summa tillgångar");
    p3.text("F2", 10.0, 390.0, y3 - 4.0, &format!("{} kr", k2.summa_tillgangar_kr));

    y3 -= 28.0;
    p3.text("F2", 10.5, 50.0, y3, "EGET KAPITAL OCH SKULDER");
    y3 -= 16.0;
    for post in &k2.ek_och_skulder {
        p3.text("F1", 9.5, 50.0, y3, &format!("{} {}", post.ruta, post.namn));
        p3.text("F1", 9.5, 390.0, y3, &format!("{}", post.kronor));
        y3 -= 14.0;
    }
    p3.text("F2", 10.0, 50.0, y3 - 4.0, "Summa eget kapital och skulder");
    p3.text("F2", 10.0, 390.0, y3 - 4.0, &format!("{} kr", k2.summa_ek_skulder_kr));

    // Sida 4: Noter, underskrifter & fastställelseintyg
    let mut p4 = PdfCanvas::new();
    sidhuvud(&mut p4, 4);
    p4.text("F2", 14.0, 50.0, 770.0, "Noter");
    let mut y4 = 746.0;
    for not in &k2.noter {
        let mut rad = String::new();
        for ord in not.split_whitespace() {
            if rad.len() + ord.len() + 1 > 85 {
                p4.text("F1", 9.5, 50.0, y4, &rad);
                y4 -= 13.0;
                rad.clear();
            }
            if !rad.is_empty() {
                rad.push(' ');
            }
            rad.push_str(ord);
        }
        if !rad.is_empty() {
            p4.text("F1", 9.5, 50.0, y4, &rad);
            y4 -= 20.0;
        }
    }

    y4 -= 25.0;
    p4.text("F2", 12.0, 50.0, y4, "Underskrifter");
    p4.text("F1", 10.0, 50.0, y4 - 22.0, &format!("Ort och datum: {} ____________________", k2.sate));
    p4.text("F1", 10.0, 50.0, y4 - 62.0, "____________________________________      ____________________________________");
    p4.text("F1", 9.0, 50.0, y4 - 76.0, "Styrelseledamot                                             Styrelseledamot / VD");

    y4 -= 120.0;
    p4.hline(50.0, 545.0, y4 + 12.0);
    p4.text("F2", 11.0, 50.0, y4 - 4.0, "Fastställelseintyg");
    p4.text(
        "F1",
        9.5,
        50.0,
        y4 - 22.0,
        "Undertecknad styrelseledamot intygar att resultat- och balansräkningen fastställts på årsstämma.",
    );
    p4.text("F1", 9.5, 50.0, y4 - 42.0, "Årsstämma datum: ____________________    Namnteckning: __________________________");

    Ok(build_multi_page_pdf(&[p1.buf, p2.buf, p3.buf, p4.buf]))
}
