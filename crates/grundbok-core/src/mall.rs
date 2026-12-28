//! Utseendet på fakturor, offerter och följesedlar: logotyp, brevpapper och förhandsvisning av mallen.

use std::io::{Cursor, Write};

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{ColorType, DynamicImage, ImageDecoder, ImageReader, Rgb, RgbImage};

use crate::ctx::ForetagCtx;
use crate::db::Db;
use crate::dokument::{Dokument, DokumentRad};
use crate::faktura::{Faktura, FakturaRad, Kund};
use crate::filstore::{validera_bild, FileStore, MAX_FILSTORLEK};
use crate::foretag::{self, Mall, UppdateraMall};
use crate::pdf;
use crate::types::{Fel, Result};

/// En bild i den form som en PDF innehåller den.
#[derive(Debug, Clone)]
pub struct Bild {
    pub(crate) bredd: u32,
    pub(crate) hojd: u32,
    pub(crate) filter: &'static str,
    pub(crate) fargrymd: &'static str,
    pub(crate) data: Vec<u8>,
    /// Genomskinligheten, komprimerad med Flate.
    pub(crate) mask: Option<Vec<u8>>,
}

fn olaslig<E>(_: E) -> Fel {
    Fel::regel("Bilden går inte att läsa")
}

fn komprimera(data: &[u8]) -> Result<Vec<u8>> {
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    z.write_all(data)?;
    Ok(z.finish()?)
}

/// Bilden rättvänd, även när kameran har sparat den liggande.
fn avkoda(data: &[u8]) -> Result<DynamicImage> {
    validera_bild(data)?;
    let mut avkodare = ImageReader::new(Cursor::new(data)).with_guessed_format()?.into_decoder().map_err(olaslig)?;
    let riktning = avkodare.orientation().map_err(olaslig)?;
    let mut bild = DynamicImage::from_decoder(avkodare).map_err(olaslig)?;
    bild.apply_orientation(riktning);
    Ok(bild)
}

impl Bild {
    fn las(data: &[u8]) -> Result<Self> {
        let (bredd, hojd) = validera_bild(data)?;
        if data.starts_with(&[0xFF, 0xD8]) {
            let farg = ImageReader::new(Cursor::new(data)).with_guessed_format()?.into_decoder().map_err(olaslig)?.color_type();
            let fargrymd = if farg == ColorType::L8 { "DeviceGray" } else { "DeviceRGB" };
            return Ok(Self { bredd, hojd, filter: "DCTDecode", fargrymd, data: data.to_vec(), mask: None });
        }
        let bild = avkoda(data)?.to_rgba8();
        let farger: Vec<u8> = bild.pixels().flat_map(|p| [p[0], p[1], p[2]]).collect();
        let mask: Vec<u8> = bild.pixels().map(|p| p[3]).collect();
        Ok(Self {
            bredd: bild.width(),
            hojd: bild.height(),
            filter: "FlateDecode",
            fargrymd: "DeviceRGB",
            data: komprimera(&farger)?,
            mask: if mask.iter().all(|a| *a == 255) { None } else { Some(komprimera(&mask)?) },
        })
    }
}

/// Mallen med sina bilder inlästa.
#[derive(Debug, Clone)]
pub struct Utseende {
    pub mall: Mall,
    pub logotyp: Option<Bild>,
    pub brevpapper: Option<Bild>,
}

impl Default for Utseende {
    fn default() -> Self {
        Self { mall: Mall::standard(0), logotyp: None, brevpapper: None }
    }
}

/// Dokumentslagets egen logotyp om den finns, annars den gemensamma.
fn logotyp_for<'a>(mall: &'a Mall, slag: &str) -> &'a str {
    let egen = match slag {
        "offert" => &mall.offert_logotyp,
        "foljesedel" => &mall.foljesedel_logotyp,
        _ => &mall.faktura_logotyp,
    };
    if egen.is_empty() { &mall.logotyp } else { egen }
}

fn las_bild(store: &FileStore, fil: &str) -> Result<Option<Bild>> {
    if fil.is_empty() {
        return Ok(None);
    }
    Bild::las(&store.read_verified(fil, None)?).map(Some)
}

/// Utseendet för en faktura (`faktura`), offert eller följesedel. Den som har fått sitt nummer behåller mallen den
/// hade då. Saknas den i `kopia` används standardmallen. En bild som inte går att läsa utelämnas, så att dokumentet
/// ändå går att skriva ut.
pub async fn utseende(
    db: &Db,
    store: &FileStore,
    foretag_id: i64,
    slag: &str,
    nummer: Option<i64>,
    kopia: Option<&str>,
) -> Result<Utseende> {
    let mall = if nummer.is_some() {
        kopia
            .and_then(|k| serde_json::from_str::<serde_json::Value>(k).ok())
            .and_then(|mut k| serde_json::from_value(k["mall"].take()).ok())
            .unwrap_or_else(|| Mall::standard(foretag_id))
    } else {
        foretag::hamta_mall(db, foretag_id).await?
    };
    let bild = |fil: &str| {
        las_bild(store, fil).unwrap_or_else(|e| {
            tracing::warn!("Bilden {fil} i mallen utelämnas: {e}");
            None
        })
    };
    let (logotyp, brevpapper) = (bild(logotyp_for(&mall, slag)), bild(&mall.brevpapper));
    Ok(Utseende { mall, logotyp, brevpapper })
}

/// Sparar en logotyp eller ett brevpapper och returnerar filens namn. Den används först när namnet sparas i mallen
/// med `uppdatera_mall`. Filen ligger kvar när den byts ut, eftersom äldre fakturor och ångra behöver den.
pub fn spara_bild(store: &FileStore, ctx: &ForetagCtx, falt: &str, data: &[u8]) -> Result<String> {
    let brevpapper = match falt {
        "brevpapper" => true,
        "logotyp" | "faktura_logotyp" | "offert_logotyp" | "foljesedel_logotyp" => false,
        _ => return Err(Fel::regel("falt ska vara logotyp, faktura_logotyp, offert_logotyp, foljesedel_logotyp eller brevpapper")),
    };
    if data.len() > MAX_FILSTORLEK {
        return Err(Fel::regel("Filen är för stor (max 25 MB)"));
    }
    if data.starts_with(b"%PDF") {
        return Err(Fel::regel("En PDF går inte att använda här. Spara den som bild (PNG, JPEG eller WebP)"));
    }
    let bild = avkoda(data)?;
    let (b, h) = if brevpapper { (1500, 2130) } else { (1200, 1200) };
    let forminska = |bild: DynamicImage| {
        if bild.width() > b || bild.height() > h { bild.resize(b, h, FilterType::Lanczos3) } else { bild }
    };
    let mut ut = Vec::new();
    let typ = if brevpapper {
        if !(1.3..1.53).contains(&(f64::from(bild.height()) / f64::from(bild.width()))) {
            return Err(Fel::regel("Brevpappret ska vara i A4-format, stående"));
        }
        // JPEG saknar genomskinlighet, så bilden läggs på vitt
        let rgba = forminska(bild).to_rgba8();
        let vit = RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
            let p = rgba.get_pixel(x, y);
            let a = u32::from(p[3]);
            let blanda = |f: u8| ((u32::from(f) * a + 255 * (255 - a)) / 255) as u8;
            Rgb([blanda(p[0]), blanda(p[1]), blanda(p[2])])
        });
        vit.write_with_encoder(JpegEncoder::new_with_quality(&mut ut, 88)).map_err(olaslig)?;
        "jpg"
    } else {
        let rgba = forminska(bild).to_rgba8();
        rgba.write_to(&mut Cursor::new(&mut ut), image::ImageFormat::Png).map_err(olaslig)?;
        "png"
    };
    let fil = format!("{}/mall/{}.{typ}", ctx.id(), FileStore::sha256_hex(&ut));
    Ok(store.write_atomic(&fil, &ut)?.rel_path)
}

/// Bara företagets egna uppladdade bilder får användas i mallen.
pub(crate) fn kontrollera_bildnamn(foretag_id: i64, fil: &str, brevpapper: bool) -> Result<()> {
    let namn = fil.strip_prefix(&format!("{foretag_id}/mall/")).and_then(|n| n.strip_suffix(if brevpapper { ".jpg" } else { ".png" }));
    if namn.is_some_and(|n| n.len() == 64 && n.bytes().all(|b| b.is_ascii_hexdigit())) {
        return Ok(());
    }
    Err(Fel::regel("Ladda upp bilden först och ange namnet du fick då"))
}

/// Kontrollerar att bilderna i ändringen är uppladdade.
pub(crate) fn kontrollera_filer(store: &FileStore, andring: &UppdateraMall) -> Result<()> {
    let bilder = [&andring.logotyp, &andring.faktura_logotyp, &andring.offert_logotyp, &andring.foljesedel_logotyp, &andring.brevpapper];
    for fil in bilder.into_iter().flatten() {
        las_bild(store, fil)?;
    }
    Ok(())
}

/// Visar mallen som PDF med påhittade uppgifter. `andring` är det som inte är sparat än.
pub async fn forhandsvisning(db: &Db, store: &FileStore, foretag_id: i64, slag: &str, andring: &UppdateraMall) -> Result<Vec<u8>> {
    let mall = andring.tillampa(&foretag::hamta_mall(db, foretag_id).await?)?;
    let utseende = Utseende {
        logotyp: las_bild(store, logotyp_for(&mall, slag))?,
        brevpapper: las_bild(store, &mall.brevpapper)?,
        mall,
    };
    let foretag = foretag::hamta_foretag(db, foretag_id).await?;
    let kund = Kund {
        id: 0,
        foretag_id,
        namn: "Exempelkunden AB".into(),
        orgnr: "000000-0000".into(),
        momsregnr: String::new(),
        referens: String::new(),
        adress: "Exempelgatan 1".into(),
        postnr: "000 00".into(),
        ort: "Exempelstad".into(),
        land: String::new(),
        epost: String::new(),
        betalningsvillkor: None,
        aktiv: true,
    };
    let momssats = if foretag.momsregistrerad { 25 } else { 0 };
    let rader = [("Konsultarbete", 7_500, "tim", 95_000), ("Material enligt överenskommelse", 1_000, "st", 125_000)];
    let meddelande = "Det här är ett exempel med påhittade uppgifter.".to_string();
    let idag = chrono::Local::now().date_naive();
    let datum = Some(idag.to_string());
    let om_30_dagar = Some((idag + chrono::Duration::days(30)).to_string());
    if slag == "faktura" {
        let rader: Vec<FakturaRad> = rader
            .iter()
            .map(|(beskrivning, antal, enhet, pris)| FakturaRad {
                id: 0,
                faktura_id: 0,
                extern_artikel_ref: String::new(),
                article_number: String::new(),
                stock_location: String::new(),
                beskrivning: (*beskrivning).into(),
                antal_tusendelar: *antal,
                enhet: (*enhet).into(),
                apris_ore: *pris,
                momssats,
            })
            .collect();
        let faktura = Faktura {
            id: 0,
            foretag_id,
            nummer: Some(1234),
            kund_id: 0,
            krediterar_id: None,
            datum: datum.clone(),
            leveransdatum: datum,
            betalningsvillkor: 30,
            forfallodatum: om_30_dagar,
            er_referens: "Kim Exempel".into(),
            meddelande,
            momsfritt: String::new(),
            momstext: String::new(),
            kopia: None,
            pdf: String::new(),
            pdf_sha256: String::new(),
            skapad: String::new(),
            skapad_av_id: 0,
            utfardad: None,
        };
        return pdf::faktura_pdf(&foretag, &kund, &faktura, &rader, &utseende);
    }
    if !matches!(slag, "offert" | "foljesedel") {
        return Err(Fel::regel("slag ska vara faktura, offert eller foljesedel"));
    }
    let rader: Vec<DokumentRad> = rader
        .iter()
        .map(|(beskrivning, antal, enhet, pris)| DokumentRad {
            id: 0,
            dokument_id: 0,
            extern_artikel_ref: String::new(),
            article_number: String::new(),
            stock_location: String::new(),
            beskrivning: (*beskrivning).into(),
            antal_tusendelar: *antal,
            enhet: (*enhet).into(),
            apris_ore: *pris,
            momssats,
        })
        .collect();
    let dokument = Dokument {
        id: 0,
        foretag_id,
        slag: slag.into(),
        nummer: Some(1234),
        kund_id: 0,
        datum,
        giltig_till: om_30_dagar,
        svar: String::new(),
        er_referens: "Kim Exempel".into(),
        markning: "Exempelprojektet".into(),
        leveransadress: String::new(),
        fraktsatt: String::new(),
        kolli: String::new(),
        vikt: String::new(),
        meddelande,
        fran_id: None,
        faktura_id: None,
        kopia: None,
        pdf: String::new(),
        skapad: String::new(),
        skapad_av_id: 0,
    };
    pdf::dokument_pdf(&foretag, &kund, &dokument, &rader, &utseende)
}
