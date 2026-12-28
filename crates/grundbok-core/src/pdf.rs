//! Beroendefri ren-Rust PDF 1.4-generator med WinAnsi-kodning (åäöÅÄÖ) och vektor-QR-koder.

use qrcode::QrCode;

use crate::arsbokslut::{ForenklatArsbokslut, HbArsbokslut};
use crate::dokument::{Dokument, DokumentRad};
use crate::faktura::{fakturasummor, swish_payload, Faktura, FakturaRad, Kund};
use crate::foretag::Foretag;
use crate::k2_ab::{FlerarsRad, K2Arsredovisning, K2Rad, Slag};
use crate::mall::{Bild, Utseende};
use crate::rapporter::GrundbokRapport;
use crate::types::{Ore, Result};

mod rapporter;
pub use rapporter::{balansrapport_pdf, huvudbok_pdf, resultatrapport_pdf};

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
            '−' => b'-',
            '€' => 0x80,
            '…' => 0x85,
            '’' => 0x92,
            '“' => 0x93,
            '”' => 0x94,
            '•' => 0x95,
            '–' => 0x96,
            '—' => 0x97,
            // Radbrytningar och andra styrtecken syns inte
            c if (c as u32) < 0x20 || (0x7F..0xA0).contains(&(c as u32)) => b' ',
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
    pdf_med_bilder(pages, &[])
}

/// Som `build_multi_page_pdf`, med bilder som sidorna kan rita under sina namn.
fn pdf_med_bilder(pages: &[Vec<u8>], bilder: &[(&str, &Bild)]) -> Vec<u8> {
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

    // Bilderna ligger efter sidorna: bilden och sedan dess genomskinlighet
    let bild_id = |i: usize| 5 + 2 * pages.len() + 2 * i;
    let xobject = if bilder.is_empty() {
        String::new()
    } else {
        let namn: Vec<String> = bilder.iter().enumerate().map(|(i, (n, _))| format!("/{n} {} 0 R", bild_id(i))).collect();
        format!(" /XObject << {} >>", namn.join(" "))
    };
    for (i, stream) in pages.iter().enumerate() {
        let page_id = 5 + 2 * i;
        let content_id = 6 + 2 * i;
        push_obj(
            &mut pdf,
            &mut offsets,
            page_id,
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 3 0 R /F2 4 0 R >>{xobject} >> /Contents {content_id} 0 R >>"
            )
            .as_bytes(),
        );
        let mut content_obj = format!("<< /Length {} >>\nstream\n", stream.len()).into_bytes();
        content_obj.extend_from_slice(stream);
        content_obj.extend_from_slice(b"\nendstream");
        push_obj(&mut pdf, &mut offsets, content_id, &content_obj);
    }
    for (i, (_, bild)) in bilder.iter().enumerate() {
        let id = bild_id(i);
        let objekt = |fargrymd: &str, filter: &str, extra: &str, data: &[u8]| {
            let mut o = format!(
                "<< /Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace /{fargrymd} /BitsPerComponent 8 /Filter /{filter}{extra} /Length {} >>\nstream\n",
                bild.bredd,
                bild.hojd,
                data.len()
            )
            .into_bytes();
            o.extend_from_slice(data);
            o.extend_from_slice(b"\nendstream");
            o
        };
        let smask = if bild.mask.is_some() { format!(" /SMask {} 0 R", id + 1) } else { String::new() };
        push_obj(&mut pdf, &mut offsets, id, &objekt(bild.fargrymd, bild.filter, &smask, &bild.data));
        let mask = bild.mask.as_ref().map_or_else(|| b"null".to_vec(), |m| objekt("DeviceGray", "FlateDecode", "", m));
        push_obj(&mut pdf, &mut offsets, id + 1, &mask);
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

    /// Färgen på det som ritas härnäst.
    fn farg(&mut self, [r, g, b]: [f32; 3]) {
        self.buf.extend_from_slice(format!("{r:.3} {g:.3} {b:.3} rg {r:.3} {g:.3} {b:.3} RG\n").as_bytes());
    }

    fn ruta(&mut self, x: f32, y: f32, bredd: f32, hojd: f32) {
        self.buf.extend_from_slice(format!("{x:.1} {y:.1} {bredd:.1} {hojd:.1} re f\n").as_bytes());
    }

    /// Ritar en bild med nedre vänstra hörnet i (x, y).
    fn bild(&mut self, namn: &str, x: f32, y: f32, bredd: f32, hojd: f32) {
        self.buf.extend_from_slice(format!("q {bredd:.2} 0 0 {hojd:.2} {x:.2} {y:.2} cm /{namn} Do Q\n").as_bytes());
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

/// Bredden på tecknen 0x20–0x7E i Helvetica, i tusendelar av teckenstorleken.
const BREDDER: [u16; 95] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278, 556, 556, 556, 556, 556, 556, 556, 556,
    556, 556, 278, 278, 584, 584, 584, 556, 1015, 667, 667, 722, 722, 667, 611, 778, 722, 278, 500, 667, 556, 833, 722, 778,
    667, 778, 722, 667, 611, 722, 667, 944, 667, 667, 611, 278, 278, 278, 469, 556, 333, 556, 556, 500, 556, 556, 278, 556,
    556, 222, 222, 500, 222, 833, 556, 556, 556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584,
];

/// Textens bredd i punkter. Fet stil är lite bredare, men siffrorna är lika breda.
fn textbredd(font: &str, size: f32, text: &str) -> f32 {
    let summa: f32 = text
        .chars()
        .map(|c| {
            let bas = match c {
                'å' | 'ä' | 'à' | 'á' | 'â' => 'a',
                'Å' | 'Ä' | 'À' | 'Á' => 'A',
                'ö' | 'ó' | 'ô' => 'o',
                'Ö' => 'O',
                'é' | 'è' | 'ê' | 'ë' => 'e',
                'É' => 'E',
                'ü' => 'u',
                'Ü' => 'U',
                '\u{00a0}' => ' ',
                '−' => '-',
                '–' => '0',
                '’' => 'i',
                '”' | '“' => 'r',
                c => c,
            };
            let bredd = (bas as usize).checked_sub(32).and_then(|i| BREDDER.get(i)).copied().unwrap_or(700);
            let fet = font == "F2" && bas.is_alphabetic();
            f32::from(bredd) * if fet { 1.1 } else { 1.0 }
        })
        .sum();
    summa * size / 1000.0
}

/// Delar text i rader som får plats på `max` punkter. Ett ord som är för långt delas.
fn bryt_till_bredd(font: &str, size: f32, max: f32, text: &str) -> Vec<String> {
    let mut ut = Vec::new();
    for stycke in text.lines() {
        let mut rad = String::new();
        for ord in stycke.split_whitespace() {
            if !rad.is_empty() {
                if textbredd(font, size, &format!("{rad} {ord}")) <= max {
                    rad.push(' ');
                    rad.push_str(ord);
                    continue;
                }
                ut.push(std::mem::take(&mut rad));
            }
            for tecken in ord.chars() {
                if !rad.is_empty() && textbredd(font, size, &format!("{rad}{tecken}")) > max {
                    ut.push(std::mem::take(&mut rad));
                }
                rad.push(tecken);
            }
        }
        ut.push(rad);
    }
    ut
}

const VANSTER: f32 = 50.0;
const HOGER: f32 = 545.0;
/// Under den här höjden börjar sidfoten.
const NEDRE: f32 = 112.0;
const MM: f32 = 72.0 / 25.4;
const SVART: [f32; 3] = [0.0; 3];

/// `#rrggbb` som tre tal mellan 0 och 1. Svart om färgen är ogiltig.
fn rgb(farg: &str) -> [f32; 3] {
    let del = |i: usize| farg.get(i..i + 2).and_then(|d| u8::from_str_radix(d, 16).ok()).map(|v| f32::from(v) / 255.0);
    match (del(1), del(3), del(5)) {
        (Some(r), Some(g), Some(b)) => [r, g, b],
        _ => SVART,
    }
}

/// Det som skiljer en faktura, en offert och en följesedel åt.
struct Affarsdokument<'a> {
    rubrik: String,
    /// Uppgifterna under rubriken, till exempel datum.
    uppgifter: Vec<(&'static str, String)>,
    foretag: &'a Foretag,
    mottagare: Vec<String>,
    rader: &'a [FakturaRad],
    /// Vad slutsumman heter. `None` ger ett dokument utan priser.
    slutsumma: Option<&'static str>,
    kredit: bool,
    inledning: String,
    texter: Vec<String>,
    swish: Option<String>,
    /// Rubriken över raden för underskrift.
    underskrift: Option<&'static str>,
    utseende: &'a Utseende,
}

/// Flera sidor som fylls uppifrån.
struct Sidor<'a> {
    dok: &'a Affarsdokument<'a>,
    sidor: Vec<PdfCanvas>,
    c: PdfCanvas,
    y: f32,
}

impl Sidor<'_> {
    /// Ser till att det finns plats för `hojd` punkter, annars börjar en ny sida.
    fn plats(&mut self, hojd: f32) -> bool {
        if self.y - hojd >= NEDRE {
            return false;
        }
        let (ny, topp) = self.dok.ny_sida();
        self.sidor.push(std::mem::replace(&mut self.c, ny));
        self.c.text("F2", 12.0, VANSTER, topp, &format!("{}, fortsättning", self.dok.rubrik));
        self.y = topp - 30.0;
        true
    }

    fn stycke(&mut self, text: &str) {
        if text.trim().is_empty() {
            return;
        }
        for rad in bryt_till_bredd("F1", 10.0, HOGER - VANSTER, text) {
            self.plats(0.0);
            self.c.text("F1", 10.0, VANSTER, self.y, &rad);
            self.y -= 14.0;
        }
        self.y -= 6.0;
    }

    fn hoger(&mut self, font: &str, size: f32, x: f32, text: &str) {
        self.c.text(font, size, x - textbredd(font, size, text), self.y, text);
    }

    fn kolumnrubriker(&mut self, moms: bool) {
        let fylld = self.dok.utseende.mall.fylld_tabell;
        if fylld {
            let farg = rgb(&self.dok.utseende.mall.farg);
            self.c.farg(farg);
            self.c.ruta(VANSTER - 4.0, self.y - 6.0, HOGER - VANSTER + 8.0, 19.0);
            // Vit text på en mörk färg, svart på en ljus
            let ljus = farg[0] * 0.299 + farg[1] * 0.587 + farg[2] * 0.114 > 0.59;
            self.c.farg(if ljus { SVART } else { [1.0; 3] });
        }
        self.c.text("F2", 10.0, VANSTER, self.y, "Beskrivning");
        self.hoger("F2", 10.0, if self.dok.slutsumma.is_some() { 335.0 } else { HOGER }, "Antal");
        if self.dok.slutsumma.is_some() {
            self.hoger("F2", 10.0, 415.0, "Pris");
            if moms {
                self.hoger("F2", 10.0, 460.0, "Moms");
            }
            self.hoger("F2", 10.0, HOGER, "Belopp (kr)");
        }
        if fylld {
            self.c.farg(SVART);
        } else {
            self.c.hline(VANSTER, HOGER, self.y - 6.0);
        }
        self.y -= 22.0;
    }
}

fn antal(r: &FakturaRad) -> String {
    let (hela, delar) = (r.antal_tusendelar / 1000, (r.antal_tusendelar % 1000).abs());
    let tecken = if r.antal_tusendelar < 0 && hela == 0 { "-" } else { "" };
    let decimaler = format!("{delar:03}");
    let decimaler = decimaler.trim_end_matches('0');
    let komma = if decimaler.is_empty() { "" } else { "," };
    format!("{tecken}{hela}{komma}{decimaler} {}", r.enhet).trim().to_string()
}

impl Affarsdokument<'_> {
    /// En tom sida, med brevpapper om det finns, och höjden där innehållet börjar.
    fn ny_sida(&self) -> (PdfCanvas, f32) {
        let mut c = PdfCanvas::new();
        if self.utseende.brevpapper.is_none() {
            return (c, 790.0);
        }
        c.bild("Brevpapper", 0.0, 0.0, 595.0, 842.0);
        (c, 842.0 - self.utseende.mall.topp.clamp(10, 120) as f32 * MM - 14.0)
    }

    fn pdf(&self) -> Vec<u8> {
        let mall = &self.utseende.mall;
        let (c, topp) = self.ny_sida();
        let mut s = Sidor { dok: self, sidor: Vec::new(), c, y: topp };
        if let Some(bild) = &self.utseende.logotyp {
            let form = bild.hojd as f32 / bild.bredd as f32;
            let bredd = (mall.logotyp_bredd.clamp(10, 95) as f32 * MM).min(28.0 * MM / form);
            let hojd = bredd * form;
            s.y = topp + 14.0 - hojd;
            s.c.bild("Logotyp", VANSTER, s.y, bredd, hojd);
            s.y -= 24.0;
        } else if self.utseende.brevpapper.is_none() {
            for rad in bryt_till_bredd("F2", 18.0, 310.0, &self.foretag.namn) {
                s.c.text("F2", 18.0, VANSTER, s.y, &rad);
                s.y -= 21.0;
            }
        }
        let mut hoger_y = topp + 18.0;
        s.c.farg(rgb(&mall.farg));
        for rad in bryt_till_bredd("F2", 16.0, HOGER - 380.0, &self.rubrik) {
            hoger_y -= 18.0;
            s.c.text("F2", 16.0, 380.0, hoger_y, &rad);
        }
        s.c.farg(SVART);
        hoger_y -= 6.0;
        for (namn, varde) in self.uppgifter.iter().filter(|(_, v)| !v.trim().is_empty()) {
            for rad in bryt_till_bredd("F1", 10.0, HOGER - 380.0, &format!("{namn}: {varde}")) {
                hoger_y -= 14.0;
                s.c.text("F1", 10.0, 380.0, hoger_y, &rad);
            }
        }
        s.y = s.y.min(topp - 60.0);
        s.c.text("F2", 10.0, VANSTER, s.y, "Kund");
        for rad in self.mottagare.iter().filter(|r| !r.trim().is_empty()) {
            for rad in bryt_till_bredd("F1", 10.0, 300.0, rad) {
                s.y -= 14.0;
                s.c.text("F1", 10.0, VANSTER, s.y, &rad);
            }
        }
        s.y = s.y.min(hoger_y) - 36.0;
        if !self.inledning.trim().is_empty() {
            s.stycke(&self.inledning);
            s.y -= 10.0;
        }

        // Den som inte är momsregistrerad får inte skriva ut någon moms
        let moms = self.foretag.momsregistrerad || self.rader.iter().any(|r| r.momssats > 0);
        let textslut = if self.slutsumma.is_some() { 280.0 } else { 440.0 };
        s.kolumnrubriker(moms);
        for r in self.rader {
            let beskrivning = bryt_till_bredd("F1", 10.0, textslut - VANSTER, &r.beskrivning);
            for (i, rad) in beskrivning.iter().enumerate() {
                if s.plats(0.0) {
                    s.kolumnrubriker(moms);
                }
                s.c.text("F1", 10.0, VANSTER, s.y, rad);
                if i == 0 {
                    s.hoger("F1", 10.0, if self.slutsumma.is_some() { 335.0 } else { HOGER }, &antal(r));
                    if self.slutsumma.is_some() {
                        s.hoger("F1", 10.0, 415.0, &Ore(r.apris_ore).kr());
                        if moms {
                            s.hoger("F1", 10.0, 460.0, &format!("{} %", r.momssats));
                        }
                        s.hoger("F1", 10.0, HOGER, &r.netto().kr());
                    }
                }
                s.y -= 13.0;
            }
            s.y -= 4.0;
        }

        if let Some(slutsumma) = self.slutsumma {
            let summor = fakturasummor(self.rader);
            s.plats(40.0 + 15.0 * summor.satser.len() as f32);
            s.c.hline(280.0, HOGER, s.y + 4.0);
            s.y -= 12.0;
            if moms {
                for (sats, netto, belopp) in &summor.satser {
                    s.c.text("F1", 10.0, 280.0, s.y, &format!("Moms {sats} % på {} kr", netto.kr()));
                    s.hoger("F1", 10.0, HOGER, &format!("{} kr", belopp.kr()));
                    s.y -= 15.0;
                }
                s.c.text("F1", 10.0, 280.0, s.y, "Summa utan moms");
                s.hoger("F1", 10.0, HOGER, &format!("{} kr", summor.netto.kr()));
                s.y -= 17.0;
            }
            s.c.text("F2", 11.0, 280.0, s.y, slutsumma);
            s.hoger("F2", 11.0, HOGER, &format!("{} kr", if self.kredit { -summor.total } else { summor.total }.kr()));
            s.y -= 30.0;
        }
        for text in &self.texter {
            s.stycke(text);
        }
        if let Some(swish) = &self.swish {
            s.plats(98.0);
            s.c.text("F1", 9.0, VANSTER, s.y, "Betala med Swish:");
            let y = s.y - 90.0;
            s.c.qr(swish, VANSTER, y, 82.0);
        }
        if let Some(rubrik) = self.underskrift {
            s.plats(75.0);
            s.y -= 12.0;
            s.c.text("F2", 10.0, VANSTER, s.y, rubrik);
            s.y -= 42.0;
            for (x, text) in [(VANSTER, "Ort och datum"), (220.0, "Underskrift"), (390.0, "Namnförtydligande")] {
                s.c.hline(x, x + 155.0, s.y);
                s.c.text("F1", 8.5, x, s.y - 11.0, text);
            }
        }

        s.sidor.push(s.c);
        let antal = s.sidor.len();
        for (i, c) in s.sidor.iter_mut().enumerate() {
            self.sidfot(c, if antal > 1 { format!("Sida {} av {antal}", i + 1) } else { String::new() });
        }
        let bilder: Vec<(&str, &Bild)> = [("Brevpapper", &self.utseende.brevpapper), ("Logotyp", &self.utseende.logotyp)]
            .into_iter()
            .filter_map(|(namn, bild)| Some((namn, bild.as_ref()?)))
            .collect();
        pdf_med_bilder(&s.sidor.into_iter().map(|c| c.buf).collect::<Vec<_>>(), &bilder)
    }

    /// Företagets uppgifter i tre spalter. Tomma uppgifter utelämnas. Är sidfoten avstängd på ett brevpapper skrivs de
    /// i löpande text i stället, eftersom en faktura måste ha dem.
    fn sidfot(&self, c: &mut PdfCanvas, sida: String) {
        let f = self.foretag;
        let med = |namn: &str, varde: &str| if varde.trim().is_empty() { String::new() } else { format!("{namn}: {varde}") };
        let ja = |villkor: bool, text: &str| if villkor { text.to_string() } else { String::new() };
        let spalter = [
            vec![f.namn.clone(), f.adress.clone(), format!("{} {}", f.postnr, f.ort).trim().to_string(), med("Säte", &f.sate),
                ja(f.i_likvidation, "I likvidation")],
            vec![med("Org.nr", &f.orgnr), med("Momsreg.nr", &f.momsregnr), ja(f.f_skatt, "Godkänd för F-skatt"),
                f.epost.clone(), f.telefon.clone(), self.utseende.mall.fot_text.clone()],
            vec![med("Bankgiro", &f.bankgiro), med("Plusgiro", &f.plusgiro), med("IBAN", &f.iban), med("Swish", &f.swish), sida.clone()],
        ];
        if self.utseende.brevpapper.is_some() && !self.utseende.mall.visa_fot {
            let mut delar: Vec<String> = spalter.concat().into_iter().filter(|t| !t.trim().is_empty()).collect();
            if !sida.is_empty() {
                delar.pop();
            }
            let rader = bryt_till_bredd("F1", 7.5, HOGER - VANSTER - 60.0, &delar.join(" · "));
            for (i, rad) in rader.iter().rev().enumerate() {
                c.text("F1", 7.5, VANSTER, 28.0 + 9.5 * i as f32, rad);
            }
            c.text("F1", 7.5, HOGER - textbredd("F1", 7.5, &sida), 28.0, &sida);
            return;
        }
        c.farg(rgb(&self.utseende.mall.farg));
        c.hline(VANSTER, HOGER, 98.0);
        c.farg(SVART);
        for (x, spalt) in [VANSTER, 215.0, 380.0].into_iter().zip(spalter) {
            let rader = spalt
                .iter()
                .filter(|t| !t.trim().is_empty())
                .flat_map(|t| bryt_till_bredd("F1", 8.5, 158.0, t));
            for (i, rad) in rader.enumerate() {
                c.text("F1", 8.5, x, 85.0 - 11.0 * i as f32, &rad);
            }
        }
    }
}

/// Kundens namn, adress och momsnummer. Numret krävs på en faktura där kunden ska redovisa momsen.
fn kundens_adress(kund: &Kund) -> Vec<String> {
    let momsregnr = if kund.momsregnr.trim().is_empty() { String::new() } else { format!("Momsreg.nr: {}", kund.momsregnr) };
    vec![kund.namn.clone(), kund.adress.clone(), format!("{} {}", kund.postnr, kund.ort), kund.land.clone(), momsregnr]
}

/// Genererar kundfaktura som PDF, med uppgifterna som krävs enligt 17 kap. 24 § mervärdesskattelagen, och valfri Swish-QR.
pub fn faktura_pdf(foretag: &Foretag, kund: &Kund, faktura: &Faktura, rader: &[FakturaRad], utseende: &Utseende) -> Result<Vec<u8>> {
    let mall = &utseende.mall;
    let kredit = faktura.krediterar_id.is_some();
    let slag = if kredit { "Kreditfaktura" } else { "Faktura" };
    let rubrik = faktura.nummer.map_or_else(|| format!("{slag} (utkast)"), |n| format!("{slag} {n}"));
    let avser = faktura
        .kopia
        .as_deref()
        .and_then(|k| serde_json::from_str::<serde_json::Value>(k).ok())
        .and_then(|k| k["krediterar_nummer"].as_i64())
        .map(|n| format!("faktura {n}"))
        .unwrap_or_default();
    let summor = fakturasummor(rader);
    // Ett utkast eller en kreditfaktura ska inte betalas
    let swish = (faktura.nummer.is_some() && !kredit && mall.visa_qr).then(|| swish_payload(&foretag.swish, summor.total, &rubrik)).flatten();
    let datum = |d: &Option<String>| d.clone().unwrap_or_default();
    Ok(Affarsdokument {
        uppgifter: vec![
            ("Datum", datum(&faktura.datum)),
            ("Leveransdatum", datum(&faktura.leveransdatum)),
            ("Förfallodatum", if kredit { String::new() } else { datum(&faktura.forfallodatum) }),
            ("Avser", avser),
            ("Er referens", faktura.er_referens.clone()),
            ("Vår referens", mall.var_referens.clone()),
        ],
        rubrik,
        foretag,
        mottagare: kundens_adress(kund),
        rader,
        slutsumma: Some(if kredit { "Att kreditera" } else { "Att betala" }),
        kredit,
        inledning: if kredit { String::new() } else { mall.faktura_inledning.clone() },
        texter: vec![
            faktura.momstext.clone(),
            faktura.meddelande.clone(),
            if kredit { String::new() } else { mall.faktura_avslut.clone() },
        ],
        swish,
        underskrift: None,
        utseende,
    }
    .pdf())
}

/// Genererar offert eller följesedel som PDF.
pub fn dokument_pdf(foretag: &Foretag, kund: &Kund, dok: &Dokument, rader: &[DokumentRad], utseende: &Utseende) -> Result<Vec<u8>> {
    let offert = dok.slag == "offert";
    let mall = &utseende.mall;
    let (rubrik, standard) = if offert { (&mall.offert_rubrik, "Offert") } else { (&mall.foljesedel_rubrik, "Följesedel") };
    let slag = if rubrik.trim().is_empty() { standard } else { rubrik.trim() };
    let rader: Vec<FakturaRad> = rader.iter().map(DokumentRad::som_fakturarad).collect();
    let mottagare = if dok.leveransadress.trim().is_empty() {
        kundens_adress(kund)
    } else {
        std::iter::once(kund.namn.clone()).chain(dok.leveransadress.lines().map(String::from)).collect()
    };
    Ok(Affarsdokument {
        rubrik: dok.nummer.map_or_else(|| format!("{slag} (utkast)"), |n| format!("{slag} {n}")),
        uppgifter: vec![
            ("Datum", dok.datum.clone().unwrap_or_default()),
            ("Giltig till", if offert { dok.giltig_till.clone().unwrap_or_default() } else { String::new() }),
            ("Fraktsätt", dok.fraktsatt.clone()),
            ("Kolli", dok.kolli.clone()),
            ("Vikt", dok.vikt.clone()),
            ("Er referens", dok.er_referens.clone()),
            ("Vår referens", mall.var_referens.clone()),
            ("Märkning", dok.markning.clone()),
        ],
        foretag,
        mottagare,
        rader: &rader,
        slutsumma: offert.then_some("Totalt"),
        kredit: false,
        inledning: if offert { &mall.offert_inledning } else { &mall.foljesedel_inledning }.clone(),
        texter: vec![dok.meddelande.clone(), if offert { &mall.offert_avslut } else { &mall.foljesedel_avslut }.clone()],
        swish: None,
        underskrift: match offert {
            true if mall.offert_underskrift => Some("Vi accepterar offerten"),
            false if mall.foljesedel_underskrift => Some("Varorna är mottagna"),
            _ => None,
        },
        utseende,
    }
    .pdf())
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

/// Genererar grundbok (registreringsordning, 5 kap. 1 § BFL) som PDF.
pub fn grundbok_pdf(foretag: &Foretag, gb: &GrundbokRapport) -> Result<Vec<u8>> {
    let mut sidor: Vec<Vec<u8>> = Vec::new();
    let mut c = PdfCanvas::new();
    c.text("F2", 16.0, 50.0, 790.0, &format!("Grundbok {}", gb.ar));
    c.text("F1", 10.0, 50.0, 772.0, &format!("{} ({})", foretag.namn, foretag.orgnr));
    c.text("F1", 9.0, 50.0, 758.0, &format!("Räkenskapsår: {} – {}  |  {} verifikationer", gb.start, gb.slut, gb.antal));
    c.hline(50.0, 545.0, 750.0);

    let mut y: f32 = 732.0;
    let ny_sida = |c: &mut PdfCanvas, sidor: &mut Vec<Vec<u8>>, y: &mut f32| {
        sidor.push(std::mem::replace(c, PdfCanvas::new()).buf);
        c.text("F2", 10.0, 50.0, 810.0, &format!("{} – Grundbok {}", foretag.namn, gb.ar));
        c.hline(50.0, 545.0, 802.0);
        *y = 784.0;
    };

    for p in &gb.poster {
        if y < 90.0 {
            ny_sida(&mut c, &mut sidor, &mut y);
        }
        let skapad_dag = p.skapad.get(..10).unwrap_or(&p.skapad);
        let rubrik = format!("{}  {}  (reg. {})  {} – {}", p.nr, p.datum, skapad_dag, p.motpart, p.text);
        c.text("F2", 9.0, 50.0, y, &rubrik.chars().take(95).collect::<String>());
        y -= 13.0;
        for r in &p.rader {
            if y < 60.0 {
                ny_sida(&mut c, &mut sidor, &mut y);
            }
            c.text("F1", 8.5, 65.0, y, &format!("{} {}", r.konto, r.namn));
            if r.ore.raw() >= 0 {
                c.text("F1", 8.5, 385.0, y, &format!("{} kr", r.ore.kr()));
            } else {
                c.text("F1", 8.5, 465.0, y, &format!("{} kr", (-r.ore).kr()));
            }
            y -= 12.0;
        }
        y -= 6.0;
    }

    if y < 70.0 {
        ny_sida(&mut c, &mut sidor, &mut y);
    }
    c.hline(50.0, 545.0, y + 6.0);
    c.text("F2", 9.5, 50.0, y - 8.0, "Summa omslutning");
    c.text("F2", 9.5, 385.0, y - 8.0, &format!("{} kr", gb.summa_debet.kr()));
    c.text("F2", 9.5, 465.0, y - 8.0, &format!("{} kr", gb.summa_kredit.kr()));

    sidor.push(c.buf);
    Ok(build_multi_page_pdf(&sidor))
}

/// Genererar årsbokslut enligt 6 kap. 4 § BFL för handels- och kommanditbolag (utan juridisk person som delägare).
pub fn hb_arsbokslut_pdf(hb: &HbArsbokslut) -> Result<Vec<u8>> {
    let mut sidor: Vec<Vec<u8>> = Vec::new();
    let mut c = PdfCanvas::new();
    c.text("F2", 16.0, 50.0, 790.0, &format!("Årsbokslut {}", hb.ar));
    c.text("F1", 10.0, 50.0, 772.0, &format!("{} ({})", hb.foretag_namn, hb.orgnr));
    c.text("F1", 9.0, 50.0, 758.0, &format!("Räkenskapsår: {} – {}  |  Upprättat enligt 6 kap. 4 § BFL", hb.start, hb.slut));
    c.hline(50.0, 545.0, 750.0);

    let mut y: f32 = 730.0;
    let ny_sida = |c: &mut PdfCanvas, sidor: &mut Vec<Vec<u8>>, y: &mut f32| {
        sidor.push(std::mem::replace(c, PdfCanvas::new()).buf);
        c.text("F2", 10.0, 50.0, 810.0, &format!("{} – Årsbokslut {}", hb.foretag_namn, hb.ar));
        c.hline(50.0, 545.0, 802.0);
        *y = 782.0;
    };
    let rad = |c: &mut PdfCanvas, sidor: &mut Vec<Vec<u8>>, y: &mut f32, font: &str, text: &str, belopp: &str| {
        if *y < 60.0 {
            ny_sida(c, sidor, y);
        }
        c.text(font, 9.5, 50.0, *y, text);
        if !belopp.is_empty() {
            c.text(font, 9.5, 420.0, *y, belopp);
        }
        *y -= 14.0;
    };

    rad(&mut c, &mut sidor, &mut y, "F2", "Resultaträkning", "");
    for r in &hb.resultat.intakter {
        rad(&mut c, &mut sidor, &mut y, "F1", &format!("{} {}", r.konto, r.namn), &format!("{} kr", r.ore.kr()));
    }
    rad(&mut c, &mut sidor, &mut y, "F2", "Summa intäkter", &format!("{} kr", hb.resultat.summa_intakter.kr()));
    for r in &hb.resultat.kostnader {
        rad(&mut c, &mut sidor, &mut y, "F1", &format!("{} {}", r.konto, r.namn), &format!("-{} kr", r.ore.kr()));
    }
    rad(&mut c, &mut sidor, &mut y, "F2", "Summa kostnader", &format!("-{} kr", hb.resultat.summa_kostnader.kr()));
    rad(&mut c, &mut sidor, &mut y, "F2", "Årets resultat", &format!("{} kr", hb.resultat.resultat.kr()));
    y -= 10.0;

    rad(&mut c, &mut sidor, &mut y, "F2", "Balansräkning – Tillgångar", "");
    for r in &hb.balans.tillgangar {
        rad(&mut c, &mut sidor, &mut y, "F1", &format!("{} {}", r.konto, r.namn), &format!("{} kr", r.ore.kr()));
    }
    rad(&mut c, &mut sidor, &mut y, "F2", "Summa tillgångar", &format!("{} kr", hb.balans.summa_tillgangar.kr()));
    y -= 8.0;

    rad(&mut c, &mut sidor, &mut y, "F2", "Balansräkning – Eget kapital och skulder", "");
    for r in &hb.balans.eget_kapital_och_skulder {
        rad(&mut c, &mut sidor, &mut y, "F1", &format!("{} {}", r.konto, r.namn), &format!("{} kr", r.ore.kr()));
    }
    rad(
        &mut c,
        &mut sidor,
        &mut y,
        "F2",
        "Summa eget kapital och skulder",
        &format!("{} kr", hb.balans.summa_ek_skulder.kr()),
    );
    y -= 10.0;

    if !hb.kapital.delagare.is_empty() {
        rad(&mut c, &mut sidor, &mut y, "F2", "Delägarnas egna kapital", "");
        for d in &hb.kapital.delagare {
            rad(
                &mut c,
                &mut sidor,
                &mut y,
                "F1",
                &format!(
                    "{}: IB {} / uttag {} / insättn. {} / res. {}",
                    d.namn,
                    d.borjan.kr(),
                    d.uttag.kr(),
                    d.insatt.kr(),
                    d.resultat.kr()
                ),
                &format!("UB {} kr", d.slut.kr()),
            );
        }
        y -= 14.0;
    }

    if y < 120.0 {
        ny_sida(&mut c, &mut sidor, &mut y);
    }
    rad(&mut c, &mut sidor, &mut y, "F2", "Underskrifter (samtliga obegränsat ansvariga delägare, 6 kap. 5 § BFL)", "");
    rad(&mut c, &mut sidor, &mut y, "F1", "Ort och datum: ________________________________________", "");
    y -= 12.0;
    for d in &hb.kapital.delagare {
        if y < 60.0 {
            ny_sida(&mut c, &mut sidor, &mut y);
        }
        rad(&mut c, &mut sidor, &mut y, "F1", &format!("____________________________________   {}", d.namn), "");
        y -= 10.0;
    }

    sidor.push(c.buf);
    Ok(build_multi_page_pdf(&sidor))
}

/// Hela kronor med mellanrum mellan tusentalen.
fn hela_kronor(kr: i64) -> String {
    let siffror = kr.unsigned_abs().to_string();
    let mut ut = String::new();
    for (i, c) in siffror.chars().enumerate() {
        if i > 0 && (siffror.len() - i).is_multiple_of(3) {
            ut.push(' ');
        }
        ut.push(c);
    }
    if kr < 0 { format!("-{ut}") } else { ut }
}

/// Löpande text och tabeller över så många sidor som behövs.
struct Rapport {
    sidor: Vec<PdfCanvas>,
    y: f32,
}

impl Rapport {
    const TOPP: f32 = 775.0;
    const BOTTEN: f32 = 60.0;

    fn new() -> Self {
        Self { sidor: vec![PdfCanvas::new()], y: Self::TOPP }
    }

    fn c(&mut self) -> &mut PdfCanvas {
        self.sidor.last_mut().expect("det finns alltid en sida")
    }

    fn ny_sida(&mut self) {
        self.sidor.push(PdfCanvas::new());
        self.y = Self::TOPP;
    }

    fn plats(&mut self, hojd: f32) {
        if self.y - hojd < Self::BOTTEN {
            self.ny_sida();
        }
    }

    fn rubrik(&mut self, storlek: f32, text: &str) {
        // Rubriken ska inte stå ensam längst ner
        self.plats(storlek + 45.0);
        self.y -= storlek * 0.6;
        for rad in bryt_till_bredd("F2", storlek, HOGER - VANSTER, text) {
            let y = self.y;
            self.c().text("F2", storlek, VANSTER, y, &rad);
            self.y -= storlek * 1.3;
        }
        self.y -= 2.0;
    }

    fn stycke(&mut self, text: &str) {
        for rad in bryt_till_bredd("F1", 10.0, HOGER - VANSTER, text) {
            self.plats(12.0);
            let y = self.y;
            self.c().text("F1", 10.0, VANSTER, y, &rad);
            self.y -= 13.5;
        }
        self.y -= 5.0;
    }

    /// En rad med text till vänster och högerställda värden som slutar på `x`.
    fn rad(&mut self, font: &str, storlek: f32, text: &str, bredd: f32, varden: &[(f32, String)]) {
        let mut rader = bryt_till_bredd(font, storlek, bredd, text);
        if rader.is_empty() {
            rader.push(String::new());
        }
        self.plats(rader.len() as f32 * (storlek + 3.5));
        for (i, rad) in rader.iter().enumerate() {
            let y = self.y;
            self.c().text(font, storlek, VANSTER, y, rad);
            // Beloppen står på sista raden
            if i + 1 == rader.len() {
                for (x, v) in varden {
                    self.c().text(font, storlek, x - textbredd(font, storlek, v), y, v);
                }
            }
            self.y -= storlek + 3.5;
        }
    }

    fn linje(&mut self) {
        let y = self.y + 8.0;
        self.c().hline(VANSTER, HOGER, y);
        self.y -= 4.0;
    }
}

/// Resultat- eller balansräkning med jämförelsetal i en kolumn till höger (3.10).
fn k2_rakning(r: &mut Rapport, rubrik: &str, k2: &K2Arsredovisning, rader: &[K2Rad], kolumn: [&str; 2]) {
    let varden = |not: String, nu: String, fore: String| {
        let mut v = vec![(375.0, not), (460.0, nu)];
        if k2.foregaende_ar.is_some() {
            v.push((HOGER, fore));
        }
        v
    };
    r.rubrik(14.0, rubrik);
    r.rad("F2", 9.0, "Belopp i hela kronor", 250.0, &varden("Not".into(), kolumn[0].into(), kolumn[1].into()));
    r.linje();
    let belopp = |kr: Option<i64>| kr.map(hela_kronor).unwrap_or_default();
    for rad in rader {
        match rad.slag {
            Slag::Rubrik => r.rubrik(11.5, &rad.namn),
            Slag::Underrubrik => {
                r.plats(40.0);
                r.y -= 4.0;
                r.rad("F2", 10.0, &rad.namn, 300.0, &[]);
            }
            Slag::Post => {
                let not = rad.not.map(|n| n.to_string()).unwrap_or_default();
                r.rad("F1", 9.5, &rad.namn, 290.0, &varden(not, belopp(rad.kronor), belopp(rad.foregaende_kr)));
            }
            Slag::Summa => {
                r.rad("F2", 9.5, &rad.namn, 290.0, &varden(String::new(), belopp(rad.kronor), belopp(rad.foregaende_kr)));
                r.y -= 5.0;
            }
        }
    }
}

/// Årsredovisningen enligt K2 (BFNAR 2016:10) i ordningen förvaltningsberättelse, resultaträkning, balansräkning och
/// noter (3.2), med underskrifter och sist fastställelseintyget. Innan året är avslutat och allt är ifyllt står det "UTKAST" på varje sida.
pub fn k2_arsredovisning_pdf(k2: &K2Arsredovisning) -> Result<Vec<u8>> {
    const LINJE: &str = "____________________";
    let u = &k2.uppgifter;
    let falt = |v: &str| if v.trim().is_empty() { LINJE.to_string() } else { v.trim().to_string() };
    let mut r = Rapport::new();
    r.rubrik(20.0, "Årsredovisning");
    r.stycke(&format!("{}, org.nr {}", k2.foretag_namn, k2.orgnr));
    r.stycke(&format!("Räkenskapsåret {} – {}. Beloppen är i hela svenska kronor.", k2.start, k2.slut));

    r.rubrik(15.0, "Förvaltningsberättelse");
    r.rubrik(12.0, "Verksamheten");
    r.rubrik(10.5, "Allmänt om verksamheten");
    r.stycke(&u.verksamhet);
    r.stycke(&format!("Bolaget har sitt säte i {}.", falt(&k2.sate)));
    for (rubrik, text) in [("Väsentliga händelser under räkenskapsåret", &u.handelser), ("Egna aktier", &u.egna_aktier)] {
        if !text.trim().is_empty() {
            r.rubrik(10.5, rubrik);
            r.stycke(text);
        }
    }

    r.rubrik(12.0, "Flerårsöversikt");
    let kolumn = |i: usize| 300.0 + 81.0 * i as f32;
    let fleras = |v: &dyn Fn(&FlerarsRad) -> String| k2.flerarsoversikt.iter().enumerate().map(|(i, a)| (kolumn(i), v(a))).collect::<Vec<_>>();
    r.rad("F2", 9.5, "", 160.0, &fleras(&|a| a.ar.clone()));
    r.linje();
    r.rad("F1", 9.5, "Nettoomsättning", 160.0, &fleras(&|a| hela_kronor(a.nettoomsattning_kr)));
    r.rad("F1", 9.5, "Resultat efter finansiella poster", 160.0, &fleras(&|a| hela_kronor(a.resultat_efter_fin_kr)));
    r.rad("F1", 9.5, "Soliditet", 160.0, &fleras(&|a| format!("{:.1} %", a.soliditet_procent).replace('.', ",")));
    r.y -= 6.0;
    if !u.omsattning_kommentar.trim().is_empty() {
        r.stycke(&u.omsattning_kommentar);
    }

    let ek = &k2.eget_kapital;
    r.rubrik(12.0, "Förändringar i eget kapital");
    // Kolumnerna delas på flera tabeller om de inte får plats
    let sist = ek.kolumner.len().saturating_sub(1);
    let grupper: Vec<Vec<usize>> = if ek.kolumner.len() <= 5 {
        vec![(0..ek.kolumner.len()).collect()]
    } else {
        let alla: Vec<usize> = (0..sist).collect();
        let antal = alla.chunks(4).len();
        alla.chunks(4).enumerate().map(|(i, g)| g.iter().copied().chain((i + 1 == antal).then_some(sist)).collect()).collect()
    };
    for grupp in grupper {
        let hoger = |i: usize| HOGER - 76.0 * (grupp.len() - 1 - i) as f32;
        let rubriker: Vec<Vec<String>> = grupp.iter().map(|k| bryt_till_bredd("F2", 8.5, 72.0, &ek.kolumner[*k])).collect();
        let hojd = rubriker.iter().map(Vec::len).max().unwrap_or(0);
        r.plats(hojd as f32 * 12.0 + 45.0);
        for rad in 0..hojd {
            let varden: Vec<_> = rubriker.iter().enumerate().filter_map(|(i, t)| Some((hoger(i), t.get(rad)?.clone()))).collect();
            r.rad("F2", 8.5, "", 100.0, &varden);
        }
        r.linje();
        for (i, (namn, belopp)) in ek.rader.iter().enumerate() {
            let font = if i == 0 || i + 1 == ek.rader.len() { "F2" } else { "F1" };
            let varden: Vec<_> = grupp.iter().enumerate().map(|(i, k)| (hoger(i), hela_kronor(belopp[*k]))).collect();
            r.rad(font, 9.0, namn, 112.0, &varden);
        }
        r.y -= 10.0;
    }

    let d = &k2.disposition;
    let belopp = |r: &mut Rapport, font: &str, namn: &str, kr: i64| r.rad(font, 10.0, namn, 330.0, &[(460.0, hela_kronor(kr))]);
    r.rubrik(12.0, "Resultatdisposition");
    r.stycke("Till årsstämmans förfogande står:");
    for (namn, kr) in &d.medel {
        belopp(&mut r, "F1", namn, *kr);
    }
    belopp(&mut r, "F2", "Summa", d.till_forfogande_kr);
    r.y -= 6.0;
    r.stycke("Styrelsen föreslår att medlen disponeras så här:");
    if d.utdelning_kr > 0 {
        belopp(&mut r, "F1", "Utdelning till aktieägarna", d.utdelning_kr);
    }
    belopp(&mut r, "F1", "Balanseras i ny räkning", d.balanseras_kr);
    belopp(&mut r, "F2", "Summa", d.till_forfogande_kr);
    if d.utdelning_kr > 0 && !u.yttrande_utdelning.trim().is_empty() {
        r.rubrik(10.5, "Styrelsens yttrande om utdelningen");
        r.stycke(&u.yttrande_utdelning);
    }

    let fore = k2.foregaende_ar.as_deref().unwrap_or_default();
    r.ny_sida();
    k2_rakning(&mut r, "Resultaträkning", k2, &k2.resultat, [&k2.ar, fore]);
    let forra_balansdagen = chrono::NaiveDate::parse_from_str(&k2.start, "%Y-%m-%d")
        .ok()
        .and_then(|d| d.pred_opt())
        .map(|d| d.to_string())
        .unwrap_or_default();
    let dagar = [k2.slut.as_str(), forra_balansdagen.as_str()];
    r.ny_sida();
    k2_rakning(&mut r, "Balansräkning, tillgångar", k2, &k2.tillgangar, dagar);
    r.ny_sida();
    k2_rakning(&mut r, "Balansräkning, eget kapital och skulder", k2, &k2.ek_och_skulder, dagar);

    r.ny_sida();
    r.rubrik(15.0, "Noter");
    for not in &k2.noter {
        r.rubrik(10.5, &format!("Not {} {}", not.nr, not.rubrik));
        not.text.iter().for_each(|t| r.stycke(t));
        for (namn, kr) in &not.belopp {
            let font = if namn.starts_with("Utgående") || namn == "Redovisat värde" { "F2" } else { "F1" };
            r.rad(font, 9.5, namn, 330.0, &[(460.0, hela_kronor(*kr))]);
        }
        r.y -= 4.0;
    }

    r.rubrik(13.0, "Underskrifter");
    r.stycke(&format!("Styrelsen har beslutat om årsredovisningen den {}. Ort: {}", falt(&u.datum), falt(&u.ort)));
    let tomma = [crate::k2_ab::Underskrift::default(), crate::k2_ab::Underskrift::default()];
    for p in if u.underskrifter.is_empty() { &tomma[..] } else { &u.underskrifter[..] } {
        r.plats(65.0);
        r.y -= 34.0;
        let y = r.y;
        r.c().hline(VANSTER, 300.0, y);
        r.y -= 13.0;
        let namn = [p.namn.trim(), p.roll.trim()].iter().filter(|t| !t.is_empty()).copied().collect::<Vec<_>>().join(", ");
        r.rad("F1", 10.0, if namn.is_empty() { "Namn och roll" } else { &namn }, 260.0, &[(HOGER, format!("Datum: {}", falt(&p.datum)))]);
    }

    r.ny_sida();
    r.rubrik(15.0, "Fastställelseintyg");
    r.stycke(&format!(
        "Undertecknad styrelseledamot eller verkställande direktör i {} intygar att resultaträkningen och balansräkningen har fastställts på årsstämma den {LINJE}. Stämman beslutade också att godkänna styrelsens förslag till hur resultatet ska disponeras.",
        k2.foretag_namn
    ));
    r.stycke("Jag intygar också att innehållet i dessa handlingar överensstämmer med originalen och att originalen undertecknats av samtliga personer som enligt lag ska göra det.");
    r.y -= 30.0;
    r.stycke(&format!("Ort och datum: {LINJE}{LINJE}"));
    r.y -= 25.0;
    r.stycke(&format!("Namnteckning: {LINJE}{LINJE}"));
    r.stycke(&format!("Namnförtydligande: {LINJE}{LINJE}"));

    let antal = r.sidor.len();
    let utkast = if k2.avslutat && k2.fel.is_empty() { "" } else { "UTKAST  |  " };
    for (i, c) in r.sidor.iter_mut().enumerate() {
        c.text("F2", 9.0, VANSTER, 810.0, &k2.foretag_namn);
        let hoger = format!("{utkast}{}  |  Sida {} av {antal}", k2.orgnr, i + 1);
        c.text("F1", 9.0, HOGER - textbredd("F1", 9.0, &hoger), 810.0, &hoger);
        c.hline(VANSTER, HOGER, 802.0);
    }
    Ok(build_multi_page_pdf(&r.sidor.into_iter().map(|c| c.buf).collect::<Vec<_>>()))
}

/// Underlag till årsstämmans protokoll. Det som saknas blir linjer att fylla i för hand.
pub fn stammoprotokoll_pdf(p: &crate::ab_bokslut::Stammoprotokoll) -> Vec<u8> {
    const LINJE: &str = "______________________";
    let falt = |v: &Option<String>| v.clone().unwrap_or_else(|| LINJE.to_string());
    let kr = |kr: i64| format!("{} kr", Ore(kr * 100).kr());
    let (ordforande, justerare) = (falt(&p.ordforande), falt(&p.justerare));
    let ny_rakning = kr(p.till_forfogande_kr - p.utdelning_kr);
    let disposition = if p.utdelning_kr > 0 {
        format!("dela ut {} till aktieägarna och föra över {ny_rakning} i ny räkning", kr(p.utdelning_kr))
    } else {
        format!("föra över {ny_rakning} i ny räkning, utan utdelning")
    };
    let punkter = [
        format!("Stämman öppnades. Till ordförande valdes {ordforande}."),
        format!("Röstlängden godkändes. {LINJE} av {LINJE} aktier var företrädda."),
        format!("Till att justera protokollet valdes {justerare}."),
        "Stämman förklarades vara behörigen sammankallad.".to_string(),
        "Dagordningen godkändes.".to_string(),
        format!("Styrelsen lade fram årsredovisningen för räkenskapsåret {} – {}.", p.start, p.slut),
        "Stämman fastställde resultaträkningen och balansräkningen i årsredovisningen.".to_string(),
        format!("Till stämmans förfogande står {}. Stämman beslutade att {disposition}.", kr(p.till_forfogande_kr)),
        "Styrelsens ledamöter, och verkställande direktören om det finns en, beviljades ansvarsfrihet för räkenskapsåret."
            .to_string(),
        format!("Till styrelse fram till nästa årsstämma valdes {LINJE}{LINJE}."),
        "Stämman avslutades.".to_string(),
    ];

    let mut c = PdfCanvas::new();
    c.text("F2", 16.0, VANSTER, 785.0, "Protokoll fört vid årsstämma");
    let mut y = 760.0;
    let mut stycke = |c: &mut PdfCanvas, nr: &str, text: &str| {
        c.text("F1", 10.5, VANSTER, y, nr);
        for rad in bryt_till_bredd("F1", 10.5, HOGER - VANSTER - 25.0, text) {
            c.text("F1", 10.5, VANSTER + 25.0, y, &rad);
            y -= 14.5;
        }
        y -= 7.0;
    };
    stycke(&mut c, "", &format!("{}, org.nr {}", p.foretag, p.orgnr));
    let ort = if p.ort.is_empty() { LINJE } else { &p.ort };
    stycke(&mut c, "", &format!("Datum: {}    Plats: {ort}", falt(&p.datum)));
    for (i, punkt) in punkter.iter().enumerate() {
        stycke(&mut c, &format!("{}.", i + 1), punkt);
    }
    y -= 45.0;
    for (x, roll, namn) in [(VANSTER, "Ordförande", &p.ordforande), (310.0, "Justeras", &p.justerare)] {
        c.hline(x, x + 220.0, y);
        c.text("F1", 9.0, x, y - 12.0, roll);
        if let Some(namn) = namn {
            c.text("F1", 9.0, x, y - 24.0, namn);
        }
    }
    build_single_page_pdf(&c.buf)
}

/// Lönebesked som PDF för en utbetalning av egen lön i aktiebolag (#311).
pub fn lonebesked_pdf(b: &crate::egen_lon::Lonebesked) -> Vec<u8> {
    let mut c = PdfCanvas::new();
    c.text("F2", 18.0, VANSTER, 785.0, "Lönebesked");
    c.text("F1", 10.5, HOGER - 160.0, 785.0, &format!("Period: {}-{:02}", b.ar, b.manad));
    c.text("F1", 10.5, HOGER - 160.0, 770.0, &format!("Utbetalningsdag: {}", b.utbetalningsdag));

    c.text("F2", 10.0, VANSTER, 750.0, "Arbetsgivare");
    c.text("F1", 10.0, VANSTER, 736.0, &b.foretag);
    if !b.orgnr.is_empty() {
        c.text("F1", 10.0, VANSTER, 722.0, &format!("Org.nr: {}", b.orgnr));
    }

    c.text("F2", 10.0, 310.0, 750.0, "Anställd");
    c.text("F1", 10.0, 310.0, 736.0, &b.anstalld_namn);
    c.text("F1", 10.0, 310.0, 722.0, &format!("Födelsedatum: {}", b.fodelsedatum));

    let mut y = 685.0;
    c.hline(VANSTER, HOGER, y);
    y -= 16.0;
    c.text("F2", 10.0, VANSTER, y, "Specifikation");
    c.text("F2", 10.0, HOGER - 95.0, y, "Belopp (kr)");
    y -= 8.0;
    c.hline(VANSTER, HOGER, y);

    let rader = [
        ("Bruttolön (månadslön)", format!("{} kr", b.brutto_ore.kr())),
        ("Preliminärskatteavdrag", format!("-{} kr", b.skatt_ore.kr())),
    ];
    for (etikett, belopp) in rader {
        y -= 18.0;
        c.text("F1", 10.5, VANSTER, y, etikett);
        c.text("F1", 10.5, HOGER - 95.0, y, &belopp);
    }

    y -= 12.0;
    c.hline(VANSTER, HOGER, y);
    y -= 20.0;
    c.text("F2", 12.0, VANSTER, y, "Att utbetala (nettolön)");
    c.text("F2", 12.0, HOGER - 95.0, y, &format!("{} kr", b.netto_ore.kr()));
    y -= 10.0;
    c.hline(VANSTER, HOGER, y);

    y -= 28.0;
    c.text("F2", 10.0, VANSTER, y, "Arbetsgivaravgifter (betalas av arbetsgivaren)");
    y -= 16.0;
    c.text("F1", 10.0, VANSTER, y, &b.avgift_text);
    c.text("F1", 10.0, HOGER - 95.0, y, &format!("{} kr", b.arbetsgivaravgift_ore.kr()));

    y -= 32.0;
    c.text("F2", 10.0, VANSTER, y, &format!("Ackumulerat under {}", b.ar));
    y -= 16.0;
    for (etikett, belopp) in [
        ("Bruttolön hittills i år", format!("{} kr", b.ack_brutto_ore.kr())),
        ("Avdragen skatt hittills i år", format!("{} kr", b.ack_skatt_ore.kr())),
        ("Utbetald nettolön hittills i år", format!("{} kr", b.ack_netto_ore.kr())),
    ] {
        c.text("F1", 10.0, VANSTER, y, etikett);
        c.text("F1", 10.0, HOGER - 95.0, y, &belopp);
        y -= 15.0;
    }

    build_single_page_pdf(&c.buf)
}
