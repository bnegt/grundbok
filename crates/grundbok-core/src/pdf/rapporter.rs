//! Resultaträkning, balansräkning och huvudbok som PDF.

use chrono::NaiveDate;

use super::{bryt_till_bredd, build_multi_page_pdf, textbredd, PdfCanvas, HOGER, VANSTER};
use crate::foretag::Foretag;
use crate::rapporter::{BalansRapport, HuvudbokKonto, Jamforelsear, Period, RapportRad, ResultatRapport};
use crate::types::{Ore, Result};

const STORLEK: f32 = 9.0;
const RAD: f32 = 13.0;
const LUFT: f32 = 8.0;
const FORSTA: f32 = 726.0;
const NEDRE: f32 = 60.0;
/// Högerkanten för år, förra året och skillnaden
const TRE_BELOPP: [f32; 3] = [385.0, 465.0, HOGER];
/// Vänsterkanten för datum, nummer och text, och högerkanten för belopp och saldo
const HUVUDBOK: (f32, f32, f32, f32, f32) = (VANSTER, 108.0, 170.0, 465.0, HOGER);

/// Sidor med samma sidhuvud: företag, rapport, period, utskriftsdatum och kolumnrubriker.
struct Blad {
    foretag: String,
    rubrik: String,
    period: String,
    utskriven: String,
    /// (x, högerställd, text)
    kolumner: Vec<(f32, bool, String)>,
    sidor: Vec<PdfCanvas>,
    y: f32,
}

impl Blad {
    fn nytt(foretag: &Foretag, rubrik: &str, period: String, utskriven: NaiveDate, kolumner: Vec<(f32, bool, String)>) -> Self {
        let nr = if foretag.orgnr.is_empty() { String::new() } else { format!(", {}", foretag.orgnr) };
        let mut b = Self {
            foretag: format!("{}{nr}", foretag.namn),
            rubrik: rubrik.into(),
            period,
            utskriven: format!("Utskriven {utskriven}"),
            kolumner,
            sidor: Vec::new(),
            y: 0.0,
        };
        b.ny_sida();
        b
    }

    fn ny_sida(&mut self) {
        let mut c = PdfCanvas::new();
        c.text("F2", 16.0, VANSTER, 790.0, &self.rubrik);
        for (y, text) in [(773.0, &self.foretag), (760.0, &self.period)] {
            // Ett långt företagsnamn får inte skriva över datumet till höger
            c.text("F1", STORLEK, VANSTER, y, &bryt_till_bredd("F1", STORLEK, 380.0, text)[0]);
        }
        hoger(&mut c, "F1", HOGER, 773.0, &self.utskriven);
        for (x, till_hoger, text) in &self.kolumner {
            if *till_hoger {
                hoger(&mut c, "F2", *x, 744.0, text);
            } else {
                c.text("F2", STORLEK, *x, 744.0, text);
            }
        }
        c.hline(VANSTER, HOGER, 739.0);
        self.sidor.push(c);
        self.y = FORSTA;
    }

    /// Ser till att det finns plats för så många rader. Svarar om det blev en ny sida.
    fn plats(&mut self, rader: usize) -> bool {
        let ny = self.y - RAD * (rader as f32 - 1.0) < NEDRE;
        if ny {
            self.ny_sida();
        }
        ny
    }

    /// En rad med text till vänster och högerställda belopp. Lång text bryts.
    fn rad(&mut self, font: &str, x: f32, bredd: f32, text: &str, belopp: &[(f32, String)]) {
        let rader = bryt_till_bredd(font, STORLEK, bredd, text);
        self.plats(rader.len());
        let (y, c) = (self.y, self.sidor.last_mut().expect("bladet har alltid en sida"));
        for (i, rad) in rader.iter().enumerate() {
            c.text(font, STORLEK, x, y - RAD * i as f32, rad);
        }
        for (x, text) in belopp {
            hoger(c, font, *x, y, text);
        }
        self.y -= RAD * rader.len().max(1) as f32;
    }

    fn linje(&mut self) {
        self.sidor.last_mut().expect("bladet har alltid en sida").hline(VANSTER, HOGER, self.y + RAD - 3.5);
        self.y -= 2.0;
    }

    fn pdf(mut self) -> Vec<u8> {
        let antal = self.sidor.len();
        for (i, c) in self.sidor.iter_mut().enumerate() {
            hoger(c, "F1", HOGER, 35.0, &format!("Sida {} av {antal}", i + 1));
        }
        build_multi_page_pdf(&self.sidor.into_iter().map(|c| c.buf).collect::<Vec<_>>())
    }
}

fn hoger(c: &mut PdfCanvas, font: &str, x: f32, y: f32, text: &str) {
    c.text(font, STORLEK, x - textbredd(font, STORLEK, text), y, text);
}

/// Beloppen på en rad: bara årets, eller årets, förra årets och skillnaden.
fn belopp(ore: Ore, fore: Option<Ore>) -> Vec<(f32, String)> {
    match fore {
        None => vec![(HOGER, ore.kr())],
        Some(f) => TRE_BELOPP.into_iter().zip([ore, f, ore - f].map(Ore::kr)).collect(),
    }
}

fn blad_med_jamforelse(foretag: &Foretag, rubrik: &str, period: String, utskriven: NaiveDate, ar: &str, fore: Option<&Jamforelsear>) -> Blad {
    let rubriker = match fore {
        None => vec![(HOGER, true, "Kronor".to_string())],
        Some(f) => TRE_BELOPP.into_iter().zip([ar, &f.ar, "Skillnad"]).map(|(x, t)| (x, true, t.to_string())).collect(),
    };
    let mut b = Blad::nytt(foretag, rubrik, period, utskriven, rubriker);
    if let Some(f) = fore.filter(|f| f.annan_langd) {
        b.rad("F1", VANSTER, 480.0, &format!("Åren är olika långa. Förra räkenskapsåret var {} – {}.", f.start, f.slut), &[]);
        b.y -= LUFT;
    }
    b
}

fn grupp(b: &mut Blad, rubrik: &str, rader: &[RapportRad], summatext: &str, summa: Ore, fore: Option<Ore>) {
    let bredd = if fore.is_some() { 260.0 } else { 400.0 };
    // Rubriken ska inte stå ensam längst ner
    b.plats(3);
    b.rad("F2", VANSTER, bredd, rubrik, &[]);
    b.linje();
    for r in rader {
        b.rad("F1", VANSTER, bredd, &format!("{} {}", r.konto, r.namn), &belopp(r.ore, r.foregaende));
    }
    b.rad("F2", VANSTER, bredd, summatext, &belopp(summa, fore));
    b.y -= LUFT;
}

fn dagar(period: Period) -> String {
    format!("{} – {}", period.fran, period.tom)
}

pub fn resultatrapport_pdf(foretag: &Foretag, r: &ResultatRapport, period: Period, utskriven: NaiveDate) -> Result<Vec<u8>> {
    let f = r.foregaende.as_ref();
    let mut b = blad_med_jamforelse(foretag, "Resultaträkning", dagar(period), utskriven, &r.ar, f.map(|f| &f.ar));
    grupp(&mut b, "Intäkter", &r.intakter, "Summa intäkter", r.summa_intakter, f.map(|f| f.summa_intakter));
    grupp(&mut b, "Kostnader", &r.kostnader, "Summa kostnader", r.summa_kostnader, f.map(|f| f.summa_kostnader));
    b.rad("F2", VANSTER, 260.0, "Resultat", &belopp(r.resultat, f.map(|f| f.resultat)));
    Ok(b.pdf())
}

pub fn balansrapport_pdf(foretag: &Foretag, r: &BalansRapport, period: Period, utskriven: NaiveDate) -> Result<Vec<u8>> {
    let f = r.foregaende.as_ref();
    let mut b = blad_med_jamforelse(foretag, "Balansräkning", format!("Per {}", period.tom), utskriven, &r.ar, f.map(|f| &f.ar));
    grupp(&mut b, "Tillgångar", &r.tillgangar, "Summa tillgångar", r.summa_tillgangar, f.map(|f| f.summa_tillgangar));
    grupp(
        &mut b,
        "Eget kapital och skulder",
        &r.eget_kapital_och_skulder,
        "Summa eget kapital och skulder",
        r.summa_ek_skulder,
        f.map(|f| f.summa_ek_skulder),
    );
    // Efter årsavslutet ligger resultatet redan på eget kapital
    let ej_bokfort = r.summa_tillgangar - r.summa_ek_skulder;
    let ej_bokfort_fore = f.map(|f| f.summa_tillgangar - f.summa_ek_skulder);
    if !ej_bokfort.is_zero() || ej_bokfort_fore.is_some_and(|o| !o.is_zero()) {
        let bredd = if f.is_some() { 260.0 } else { 400.0 };
        b.rad("F2", VANSTER, bredd, "Årets resultat, inte bokfört på eget kapital än", &belopp(ej_bokfort, ej_bokfort_fore));
    }
    Ok(b.pdf())
}

pub fn huvudbok_pdf(foretag: &Foretag, konton: &[HuvudbokKonto], period: Period, utskriven: NaiveDate) -> Result<Vec<u8>> {
    let (datum, nr, text, ore, saldo) = HUVUDBOK;
    let kolumner = [(datum, false, "Datum"), (nr, false, "Nr"), (text, false, "Text"), (ore, true, "Belopp"), (saldo, true, "Saldo")];
    let kolumner = kolumner.map(|(x, h, t)| (x, h, t.to_string())).to_vec();
    let mut b = Blad::nytt(foretag, "Huvudbok", dagar(period), utskriven, kolumner);
    if konton.is_empty() {
        b.rad("F1", VANSTER, 480.0, "Inget är bokfört i perioden.", &[]);
    }
    for k in konton {
        let namn = format!("{} {}", k.konto, k.namn);
        b.plats(4);
        b.rad("F2", VANSTER, 480.0, &namn, &[]);
        b.linje();
        b.rad("F1", VANSTER, 300.0, "Ingående saldo", &[(saldo, k.ingaende.kr())]);
        for p in &k.poster {
            let bredd = ore - 75.0 - text;
            if b.plats(bryt_till_bredd("F1", STORLEK, bredd, &p.text).len()) {
                b.rad("F2", VANSTER, 480.0, &format!("{namn}, fortsättning"), &[]);
                b.linje();
            }
            let y = b.y;
            let c = b.sidor.last_mut().expect("bladet har alltid en sida");
            c.text("F1", STORLEK, datum, y, &p.datum);
            c.text("F1", STORLEK, nr, y, &p.nr);
            b.rad("F1", text, bredd, &p.text, &[(ore, p.ore.kr()), (saldo, p.saldo.kr())]);
        }
        b.rad("F2", VANSTER, 300.0, "Utgående saldo", &[(saldo, k.utgaende.kr())]);
        b.y -= LUFT;
    }
    Ok(b.pdf())
}
