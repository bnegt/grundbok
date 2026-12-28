//! AI-avläsning mot en låtsasserver. Inga anrop lämnar datorn.

mod common;

use common::andra;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use chrono::Datelike;
use grundbok_core::ai_providers::{Anslutning, Protokoll};
use grundbok_core::avlasning::{self, las_av_med};
use grundbok_core::foretag::{self, NyttForetag};
use grundbok_core::{reskontra, types, underlag};
use grundbok_core::{Actor, Bolagsform, Db, Fel, FileStore, ForetagCtx, Metod, Ore};
use serde_json::{json, Value};

struct Miljo {
    db: Db,
    store: FileStore,
    ctx: ForetagCtx,
    uid: i64,
    _dir: tempfile::TempDir,
}

async fn foretag(db: &Db, uid: i64, orgnr: &str, momsregistrerad: bool) -> ForetagCtx {
    let f = foretag::skapa_foretag(
        db,
        uid,
        NyttForetag {
            namn: "Snickeri Test".into(),
            orgnr: orgnr.into(),
            form: Bolagsform::Enskild,
            metod: Metod::Faktura,
            momsregistrerad,
            momsperiod: momsregistrerad.then(|| "ar".into()),
            ar_borjar: Some(1),
        },
    )
    .await
    .unwrap();
    ForetagCtx::new(f.id, Actor::new(uid, "karin", "test"))
}

async fn miljo(momsregistrerad: bool) -> Miljo {
    let db = Db::connect_memory().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::new(dir.path()).unwrap();
    let uid = foretag::skapa_anvandare(&db, "karin", "Karin", "k@example.se", "hemligt123").await.unwrap();
    let ctx = foretag(&db, uid, "559000-0001", momsregistrerad).await;
    Miljo { db, store, ctx, uid, _dir: dir }
}

impl Miljo {
    async fn ladda_upp(&self, data: &[u8]) -> i64 {
        underlag::spara(&self.db, &self.store, &self.ctx, "kvitto.bin", "application/octet-stream", data)
            .await
            .unwrap()
            .id
    }
    async fn las(&self, id: i64, a: &Anslutning) -> grundbok_core::Result<avlasning::Avlasningsresultat> {
        las_av_med(&self.db, &self.store, &self.ctx, id, a).await
    }
    async fn underlag(&self, id: i64) -> underlag::Underlag {
        sqlx::query_as("SELECT * FROM underlag WHERE id = ?").bind(id).fetch_one(self.db.pool()).await.unwrap()
    }
    async fn avlasningar(&self) -> Vec<(String, String, bool, Option<i64>)> {
        sqlx::query_as("SELECT status, fel, anvand, tokens_in FROM avlasning ORDER BY id")
            .fetch_all(self.db.pool())
            .await
            .unwrap()
    }
    async fn bokfor(&self, id: i64) {
        let dag = types::idag();
        underlag::bokfor_underlag(
            &self.db, &self.ctx, id, dag, "Järnia", "Skruv", 5460, Ore(10_000), Ore(2_000), None,
        )
        .await
        .unwrap();
    }
}

fn bild(bredd: u32, hojd: u32) -> Vec<u8> {
    let mut ut = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(bredd, hojd, image::Rgb([250, 250, 250]))
        .write_to(&mut ut, image::ImageFormat::Png)
        .unwrap();
    ut.into_inner()
}

/// (huvud, kropp) för varje anrop som kommit in.
type Anrop = Arc<Mutex<Vec<(String, Value)>>>;

fn server(status: u16, svar: Value, vanta: Duration) -> (String, Anrop) {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let anrop: Anrop = Arc::default();
    let logg = anrop.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let mut s = s.unwrap();
            let mut buf = Vec::new();
            let mut del = [0u8; 65536];
            let (huvud, start, langd) = loop {
                let n = s.read(&mut del).unwrap();
                buf.extend_from_slice(&del[..n]);
                if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let huvud = String::from_utf8_lossy(&buf[..i]).to_lowercase();
                    let langd: usize = huvud
                        .lines()
                        .find_map(|r| r.strip_prefix("content-length: "))
                        .unwrap()
                        .parse()
                        .unwrap();
                    break (huvud, i + 4, langd);
                }
            };
            while buf.len() < start + langd {
                let n = s.read(&mut del).unwrap();
                buf.extend_from_slice(&del[..n]);
            }
            logg.lock().unwrap().push((huvud, serde_json::from_slice(&buf[start..]).unwrap()));
            std::thread::sleep(vanta);
            let kropp = svar.to_string();
            let _ = write!(
                s,
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{kropp}",
                kropp.len()
            );
        }
    });
    (url, anrop)
}

fn anslutning(protokoll: Protokoll, url: String) -> Anslutning {
    let (motor, modell) = match protokoll {
        Protokoll::Ollama => ("ollama", "qwen3-vl:8b"),
        Protokoll::OpenAiKompatibel => ("strata", "vision-7b"),
        Protokoll::Claude => ("claude", "claude-opus-5-6"),
        Protokoll::OpenAi => ("codex", "gpt-4.1"),
        Protokoll::Gemini => ("agy", "gemini-2.5-pro"),
    };
    let har_nyckel = matches!(protokoll, Protokoll::Claude | Protokoll::OpenAi | Protokoll::Gemini);
    Anslutning {
        motor: motor.into(),
        modell: modell.into(),
        url,
        protokoll,
        nyckel: har_nyckel.then(|| "test-nyckel".to_string().into()),
    }
}

fn kvitto(andringar: Value) -> Value {
    let mut k = json!({
        "leverantor": "Järnia", "typ": "kvitto", "datum": "2026-03-10", "forfallodatum": "",
        "valuta": "SEK", "total": 125.0, "moms_total": 25.0, "beskrivning": "Skruv",
        "kategori": "Förbrukningsmaterial (skruv, lim, elmaterial)"
    });
    for (f, v) in andringar.as_object().unwrap() {
        k[f] = v.clone();
    }
    k
}

fn ollama(k: &Value) -> Value {
    json!({ "message": { "content": k.to_string() }, "done_reason": "stop", "prompt_eval_count": 900, "eval_count": 80 })
}

fn claude(k: &Value) -> Value {
    json!({
        "stop_reason": "end_turn",
        "content": [{ "type": "thinking", "thinking": "" }, { "type": "text", "text": k.to_string() }],
        "usage": { "input_tokens": 1500, "output_tokens": 90 }
    })
}

const DIREKT: Duration = Duration::ZERO;

#[tokio::test]
async fn ollama_fyller_i_ett_forslag_men_bokfor_inget() {
    let m = miljo(true).await;
    let svar = kvitto(json!({ "typ": "faktura", "forfallodatum": "2026-04-09" }));
    let (url, anrop) = server(200, ollama(&svar), DIREKT);
    let id = m.ladda_upp(&bild(3000, 1500)).await;
    let r = m.las(id, &anslutning(Protokoll::Ollama, url)).await.unwrap();

    assert!(r.anvand);
    assert_eq!(r.kontoforslag, Some(5460));
    let u = m.underlag(id).await;
    assert_eq!((u.status.as_str(), u.leverantor.as_str()), ("klar", "Järnia"));
    assert_eq!((u.total_ore, u.moms_ore), (Some(12_500), 2_500));
    assert_eq!(u.forfallodatum.as_deref(), Some("2026-04-09"));
    assert_eq!(u.konto_id, None, "kontot väljs av en person");
    assert_eq!(u.varningar, "[]");
    assert_eq!(m.avlasningar().await, [("klar".to_string(), String::new(), true, Some(900))]);

    let (antal,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM verifikation").fetch_one(m.db.pool()).await.unwrap();
    assert_eq!(antal, 0);
    let skuld = reskontra::reskontra(&m.db, m.ctx.id(), "leverantor", types::idag()).await.unwrap();
    assert_eq!(skuld.summa, Ore::ZERO, "en tolkad faktura är ingen skuld förrän den bokförs");

    let anrop = anrop.lock().unwrap();
    assert!(anrop[0].0.starts_with("post /api/chat"));
    let b64 = anrop[0].1["messages"][0]["images"][0].as_str().unwrap();
    let skickad = base64::engine::general_purpose::STANDARD.decode(b64).unwrap();
    let skickad = image::load_from_memory(&skickad).unwrap();
    assert_eq!((skickad.width(), skickad.height()), (2200, 1100));
}

#[tokio::test]
async fn claude_laser_pdf_och_hoppar_over_tankeblocket() {
    let m = miljo(true).await;
    let (url, anrop) = server(200, claude(&kvitto(json!({}))), DIREKT);
    let id = m.ladda_upp(b"%PDF-1.4 kvitto").await;
    m.las(id, &anslutning(Protokoll::Claude, url)).await.unwrap();
    assert_eq!(m.underlag(id).await.total_ore, Some(12_500));
    assert_eq!(m.avlasningar().await[0].3, Some(1500));

    let anrop = anrop.lock().unwrap();
    let (huvud, kropp) = &anrop[0];
    assert!(huvud.starts_with("post /v1/messages") && huvud.contains("x-api-key: test-nyckel"));
    assert_eq!(kropp["messages"][0]["content"][0]["type"], "document");
    assert_eq!(kropp["output_config"]["format"]["type"], "json_schema");
}

#[tokio::test]
async fn openai_kompatibel_server_fungerar() {
    let m = miljo(true).await;
    let svar = json!({
        "choices": [{ "finish_reason": "stop", "message": { "content": kvitto(json!({})).to_string() } }],
        "usage": { "prompt_tokens": 700, "completion_tokens": 60 }
    });
    let (url, anrop) = server(200, svar, DIREKT);
    let id = m.ladda_upp(&bild(80, 40)).await;
    m.las(id, &anslutning(Protokoll::OpenAiKompatibel, url)).await.unwrap();
    assert_eq!(m.underlag(id).await.leverantor, "Järnia");
    let anrop = anrop.lock().unwrap();
    assert!(anrop[0].0.starts_with("post /v1/chat/completions"));
    let bild = anrop[0].1["messages"][0]["content"][0]["image_url"]["url"].as_str().unwrap();
    assert!(bild.starts_with("data:image/jpeg;base64,"));
}

#[tokio::test]
async fn misslyckat_anrop_gors_inte_om_och_ror_inte_underlaget() {
    let avbojt = json!({ "stop_reason": "refusal", "content": [], "usage": { "input_tokens": 1500 } });
    let kapat = json!({ "stop_reason": "max_tokens", "content": [{ "type": "text", "text": "{\"lever" }] });
    for (status, svar) in [(500, json!({ "error": { "message": "fel" } })), (200, avbojt), (200, kapat)] {
        let m = miljo(true).await;
        let (url, anrop) = server(status, svar, DIREKT);
        let id = m.ladda_upp(b"%PDF-1.4 kvitto").await;
        let a = anslutning(Protokoll::Claude, url);
        assert!(m.las(id, &a).await.is_err());
        assert_eq!(anrop.lock().unwrap().len(), 1, "betalda anrop körs aldrig om");
        let u = m.underlag(id).await;
        assert_eq!((u.status.as_str(), u.total_ore, u.tolkning), ("ny", None, None));
        let rader = m.avlasningar().await;
        assert!(rader[0].0 == "fel" && !rader[0].1.is_empty() && !rader[0].1.contains("test-nyckel"));
        // Användaren kan själv försöka igen
        assert!(m.las(id, &a).await.is_err());
        assert_eq!(anrop.lock().unwrap().len(), 2);
    }
}

#[tokio::test]
async fn otillatna_underlag_skickas_aldrig() {
    let m = miljo(true).await;
    let (url, anrop) = server(200, ollama(&kvitto(json!({}))), DIREKT);
    let a = anslutning(Protokoll::Ollama, url);

    let pdf = m.ladda_upp(b"%PDF-1.4 kvitto").await;
    assert!(matches!(m.las(pdf, &a).await, Err(Fel::Regel(_))), "trasig PDF skickas inte");
    let text = m.ladda_upp(b"bara text").await;
    assert!(m.las(text, &a).await.is_err());

    let bokford = m.ladda_upp(&bild(20, 20)).await;
    m.bokfor(bokford).await;
    assert!(matches!(m.las(bokford, &a).await, Err(Fel::Konflikt(_))));

    let annat = foretag(&m.db, m.uid, "559000-0002", true).await;
    let mitt = m.ladda_upp(&bild(30, 30)).await;
    assert!(matches!(las_av_med(&m.db, &m.store, &annat, mitt, &a).await, Err(Fel::Saknas(_))));
    assert!(anrop.lock().unwrap().is_empty());
}

#[tokio::test]
async fn samtidiga_avlasningar_och_bokforing_under_tiden() {
    let m = miljo(true).await;
    let (url, anrop) = server(200, ollama(&kvitto(json!({ "leverantor": "Fel AB" }))), Duration::from_millis(600));
    let a = anslutning(Protokoll::Ollama, url);
    let id = m.ladda_upp(&bild(20, 20)).await;
    let (forsta, (andra, ())) = tokio::join!(m.las(id, &a), async {
        for _ in 0..1000 {
            if !anrop.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let andra = m.las(id, &a).await;
        (andra, m.bokfor(id).await)
    });
    assert!(matches!(andra, Err(Fel::Konflikt(_))), "samma underlag läses bara av en gång åt gången");
    assert_eq!(anrop.lock().unwrap().len(), 1);
    assert!(!forsta.unwrap().anvand);
    let u = m.underlag(id).await;
    assert_eq!((u.status.as_str(), u.leverantor.as_str()), ("bokford", "Järnia"), "bokfört underlag ändras inte");
}

#[tokio::test]
async fn uppgifter_som_sparas_under_tiden_skrivs_inte_over() {
    let m = miljo(true).await;
    let (url, anrop) = server(200, ollama(&kvitto(json!({ "leverantor": "Fel AB" }))), Duration::from_millis(600));
    let a = anslutning(Protokoll::Ollama, url);
    let id = m.ladda_upp(&bild(20, 20)).await;
    let (last, sparat) = tokio::join!(m.las(id, &a), async {
        for _ in 0..1000 {
            if !anrop.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let mitt = underlag::UnderlagUppgifter { leverantor: Some("Rätt AB".into()), ..Default::default() };
        underlag::spara_uppgifter(&m.db, &m.ctx, id, &mitt).await
    });
    sparat.unwrap();
    assert!(!last.unwrap().anvand);
    assert_eq!(m.underlag(id).await.leverantor, "Rätt AB");

    underlag::markera_bilaga(&m.db, &m.ctx, id, None).await.unwrap();
    assert!(matches!(m.las(id, &a).await, Err(Fel::Konflikt(_))), "en bilaga läses inte av av misstag");
}

#[tokio::test]
async fn avbruten_avlasning_sparrar_inte_for_alltid() {
    let m = miljo(true).await;
    let (url, _) = server(200, ollama(&kvitto(json!({}))), DIREKT);
    let a = anslutning(Protokoll::Ollama, url);
    let id = m.ladda_upp(&bild(20, 20)).await;
    let lagg_in = |minuter: &'static str| {
        andra(&m.db, sqlx::query(
            "INSERT INTO avlasning (foretag_id, underlag_id, filnamn, sha256, motor, modell, satt, skapad_av_id, skapad) \
             SELECT foretag_id, id, filnamn, sha256, 'ollama', 'm', 'en', skapad_av_id, \
                    strftime('%Y-%m-%dT%H:%M:%fZ', 'now', ?) FROM underlag WHERE id = ?",
        )
        .bind(minuter)
        .bind(id))
    };
    lagg_in("-20 minutes").await.unwrap();
    m.las(id, &a).await.unwrap();
    lagg_in("-5 minutes").await.unwrap();
    assert!(matches!(m.las(id, &a).await, Err(Fel::Konflikt(_))));
}

#[tokio::test]
async fn orimliga_uppgifter_fylls_inte_i() {
    let fall = [
        // (momsregistrerad, ändring, total, moms, fält som varnas)
        (true, json!({ "valuta": "EUR", "total": 100.0, "moms_total": 20.0 }), None, 0, vec!["total"]),
        (true, json!({ "total": null }), None, 0, vec!["total"]),
        (true, json!({ "total": 1e300 }), None, 0, vec!["total"]),
        (true, json!({ "moms_total": 100.0 }), Some(12_500), 0, vec!["moms"]),
        (true, json!({ "datum": "2026-13-45" }), Some(12_500), 2_500, vec!["datum"]),
        (false, json!({}), Some(12_500), 0, vec![]),
    ];
    for (momsregistrerad, andring, total, moms, varnade) in fall {
        let m = miljo(momsregistrerad).await;
        let (url, _) = server(200, ollama(&kvitto(andring.clone())), DIREKT);
        let id = m.ladda_upp(&bild(20, 20)).await;
        let u = m.las(id, &anslutning(Protokoll::Ollama, url)).await.unwrap().underlag;
        assert_eq!((u.total_ore, u.moms_ore), (total, moms), "{andring}");
        let varningar: Vec<(String, String)> = serde_json::from_str(&u.varningar).unwrap();
        let falt: Vec<&str> = varningar.iter().map(|(f, _)| f.as_str()).collect();
        assert_eq!(falt, varnade, "{andring}");
    }
}

/// Bygger en minimal, giltig PDF 1.4 med korrekt xref-tabell för tester.
fn bygg_test_pdf(strom: &str) -> Vec<u8> {
    let mut ut = Vec::from(&b"%PDF-1.4\n"[..]);
    let mut offsets = vec![0usize];
    let objekt = [
        "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n".to_string(),
        "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n".to_string(),
        "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>\nendobj\n".to_string(),
        "4 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n".to_string(),
        format!(
            "5 0 obj\n<< /Length {} >>\nstream\n{strom}\nendstream\nendobj\n",
            strom.len()
        ),
    ];
    for obj in &objekt {
        offsets.push(ut.len());
        ut.extend_from_slice(obj.as_bytes());
    }
    let xref_pos = ut.len();
    ut.extend_from_slice(format!("xref\n0 {}\n", offsets.len()).as_bytes());
    ut.extend_from_slice(b"0000000000 65535 f \n");
    for off in &offsets[1..] {
        ut.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    ut.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n",
            offsets.len()
        )
        .as_bytes(),
    );
    ut
}

#[tokio::test]
async fn lokal_modell_laser_text_pdf_utifran_texten() {
    let m = miljo(true).await;
    let pdf = bygg_test_pdf(
        "BT /F1 12 Tf 20 350 Td (Faktura 9901 Jarnia AB 2026-03-10 Totalt 125.00 SEK Moms 25.00 SEK) Tj ET",
    );

    // Ollama får texten i content utan images-fält
    let (ol_url, ol_anrop) = server(200, ollama(&kvitto(json!({ "leverantor": "Järnia AB" }))), DIREKT);
    let id1 = m.ladda_upp(&pdf).await;
    let res1 = m.las(id1, &anslutning(Protokoll::Ollama, ol_url)).await.unwrap();
    assert_eq!(res1.underlag.leverantor, "Järnia AB");
    {
        let logg = ol_anrop.lock().unwrap();
        assert_eq!(logg.len(), 1);
        let msg = &logg[0].1["messages"][0];
        assert!(msg.get("images").is_none(), "text-PDF skickas som text utan bild");
        let text = msg["content"].as_str().unwrap();
        assert!(text.contains("Faktura 9901"), "extraherad PDF-text ska finnas i prompten: {text}");
    }

    // OpenAI-kompatibel lokal server får också texten direkt
    let pdf2 = bygg_test_pdf(
        "BT /F1 12 Tf 20 350 Td (Faktura 9902 Strata PDF AB 2026-03-11 Totalt 125.00 SEK Moms 25.00 SEK) Tj ET",
    );
    let oai_svar = json!({
        "choices": [{
            "finish_reason": "stop",
            "message": { "content": kvitto(json!({ "leverantor": "Strata PDF AB" })).to_string() }
        }],
        "usage": { "prompt_tokens": 111, "completion_tokens": 22 }
    });
    let (oai_url, oai_anrop) = server(200, oai_svar, DIREKT);
    let id2 = m.ladda_upp(&pdf2).await;
    let res2 = m.las(id2, &anslutning(Protokoll::OpenAiKompatibel, oai_url)).await.unwrap();
    assert_eq!(res2.underlag.leverantor, "Strata PDF AB");
    {
        let logg = oai_anrop.lock().unwrap();
        let text = logg[0].1["messages"][0]["content"].as_str().unwrap();
        assert!(text.contains("Faktura 9902"), "extraherad PDF-text ska finnas i prompten: {text}");
    }
}

#[tokio::test]
async fn lokal_modell_renderar_skannad_pdf_till_bild() {
    let m = miljo(true).await;
    // PDF utan text (bara grafik — motsvarar en skannad faktura)
    let skannad_pdf = bygg_test_pdf("0.1 0.2 0.7 rg 20 20 260 360 re f");

    let (ol_url, ol_anrop) = server(200, ollama(&kvitto(json!({ "leverantor": "Skannad AB" }))), DIREKT);
    let id = m.ladda_upp(&skannad_pdf).await;
    let res = m.las(id, &anslutning(Protokoll::Ollama, ol_url)).await.unwrap();
    assert_eq!(res.underlag.leverantor, "Skannad AB");

    let logg = ol_anrop.lock().unwrap();
    assert_eq!(logg.len(), 1);
    let b64 = logg[0].1["messages"][0]["images"][0].as_str().expect("skannad PDF ska skickas som bild");
    let jpeg = base64::engine::general_purpose::STANDARD.decode(b64).unwrap();
    let img = image::load_from_memory(&jpeg).expect("renderad sida ska vara en giltig JPEG-bild");
    assert_eq!(img.width(), 600);
    assert_eq!(img.height(), 800);
}

#[tokio::test]
async fn pdf_som_kraschar_textlasningen_faller_tillbaka_pa_bild() {
    let m = miljo(true).await;

    // PDF med /Encoding /CustomEncoding på typsnittet — får pdf-extract 0.12.1 att panicka
    // i encoding_to_unicode_table (lib.rs:359), medan bildrenderingen klarar filen.
    let strom = "BT /F1 12 Tf 20 350 Td (Faktura 5555 Test AB 2026-03-10 Totalt 125.00 SEK) Tj ET";
    let mut pdf = Vec::from(&b"%PDF-1.4\n"[..]);
    let mut offsets = vec![0usize];
    let objekt = [
        "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n".to_string(),
        "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n".to_string(),
        "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>\nendobj\n".to_string(),
        "4 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /CustomEncoding >>\nendobj\n".to_string(),
        format!("5 0 obj\n<< /Length {} >>\nstream\n{strom}\nendstream\nendobj\n", strom.len()),
    ];
    for obj in &objekt {
        offsets.push(pdf.len());
        pdf.extend_from_slice(obj.as_bytes());
    }
    let xref_pos = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len()).as_bytes());
    for off in &offsets[1..] {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n", offsets.len()).as_bytes(),
    );

    let (ol_url, ol_anrop) = server(200, ollama(&kvitto(json!({ "leverantor": "Fallback AB" }))), DIREKT);
    let id = m.ladda_upp(&pdf).await;
    let res = m.las(id, &anslutning(Protokoll::Ollama, ol_url)).await.unwrap();
    assert_eq!(res.underlag.leverantor, "Fallback AB");

    let logg = ol_anrop.lock().unwrap();
    assert_eq!(logg.len(), 1);
    let b64 = logg[0].1["messages"][0]["images"][0]
        .as_str()
        .expect("när textläsningen kraschar ska första sidan skickas som bild");
    let jpeg = base64::engine::general_purpose::STANDARD.decode(b64).unwrap();
    let img = image::load_from_memory(&jpeg).expect("renderad sida ska vara en giltig JPEG-bild");
    assert_eq!((img.width(), img.height()), (600, 800));
}

#[tokio::test]
async fn chatgpt_openai_och_antigravity_gemini_laser_bild_och_pdf() {
    let m = miljo(true).await;

    // ChatGPT / OpenAI
    let oai_svar = json!({
        "choices": [{
            "finish_reason": "stop",
            "message": { "content": kvitto(json!({ "leverantor": "OpenAI Test AB" })).to_string() }
        }],
        "usage": { "prompt_tokens": 321, "completion_tokens": 45 }
    });
    let (oai_url, oai_anrop) = server(200, oai_svar, DIREKT);
    let oai = Anslutning {
        motor: "codex".into(),
        modell: "gpt-4.1".into(),
        url: format!("{oai_url}/v1"),
        protokoll: Protokoll::OpenAi,
        nyckel: Some(secrecy::SecretString::from("sk-test-hemlig-123".to_string())),
    };
    let pdf_id = m.ladda_upp(b"%PDF-1.4\n%test").await;
    let res = m.las(pdf_id, &oai).await.unwrap();
    assert_eq!(res.underlag.leverantor, "OpenAI Test AB");
    {
        let logg = oai_anrop.lock().unwrap();
        assert_eq!(logg.len(), 1);
        assert!(logg[0].0.contains("post /v1/chat/completions"));
        assert!(logg[0].0.contains("authorization: bearer sk-test-hemlig-123"));
        assert_eq!(logg[0].1.pointer("/messages/1/content/0/type"), Some(&json!("file")));
    }

    // Antigravity / Gemini
    let gem_svar = json!({
        "candidates": [{
            "finishReason": "STOP",
            "content": {
                "parts": [{ "text": kvitto(json!({ "leverantor": "Gemini Test AB" })).to_string() }]
            }
        }],
        "usageMetadata": { "promptTokenCount": 210, "candidatesTokenCount": 33 }
    });
    let (gem_url, gem_anrop) = server(200, gem_svar, DIREKT);
    let gem = Anslutning {
        motor: "agy".into(),
        modell: "gemini-2.5-pro".into(),
        url: gem_url,
        protokoll: Protokoll::Gemini,
        nyckel: Some(secrecy::SecretString::from("AIza-test-hemlig-456".to_string())),
    };
    let pdf2_id = m.ladda_upp(b"%PDF-1.4\n%test2").await;
    let res2 = m.las(pdf2_id, &gem).await.unwrap();
    assert_eq!(res2.underlag.leverantor, "Gemini Test AB");
    {
        let logg = gem_anrop.lock().unwrap();
        assert_eq!(logg.len(), 1);
        assert!(logg[0].0.contains("post /v1beta/models/gemini-2.5-pro:generatecontent"));
        assert!(logg[0].0.contains("x-goog-api-key: aiza-test-hemlig-456"));
        assert_eq!(
            logg[0].1.pointer("/contents/0/parts/0/inlineData/mimeType"),
            Some(&json!("application/pdf"))
        );
        assert_eq!(
            logg[0].1.pointer("/generationConfig/responseSchema/properties/total/nullable"),
            Some(&json!(true))
        );
    }
}

#[tokio::test]
async fn ai_installning_sparar_nyckel_dolt_och_anvands_vid_avlasning() {
    let m = miljo(true).await;
    let hemlig = "sk-mycket-hemlig-nyckel-9999";

    grundbok_core::ai_providers::spara_installning(
        &m.db,
        &m.ctx,
        "chatgpt",
        "gpt-4.1-mini",
        Some("http://127.0.0.1:9999/v1"),
        Some(hemlig),
        false,
    )
    .await
    .unwrap();

    // Anslutningen får normaliserad leverantör, sparad URL och skyddad nyckel.
    let a = grundbok_core::ai_providers::anslutning_for_foretag(&m.db, m.ctx.id()).await.unwrap();
    assert_eq!(a.motor, "codex");
    assert_eq!(a.protokoll, Protokoll::OpenAi);
    assert_eq!(a.modell, "gpt-4.1-mini");
    assert_eq!(a.url, "http://127.0.0.1:9999/v1");
    assert!(a.nyckel.is_some());

    // Översikten visar att nyckel finns men exponerar den aldrig i JSON.
    let ov = grundbok_core::ai_providers::oversikt_for_foretag(&m.db, "http://127.0.0.1:8100", m.ctx.id())
        .await
        .unwrap();
    let ov_json = serde_json::to_string(&ov).unwrap();
    assert!(!ov_json.contains(hemlig), "API-nyckeln får aldrig läcka i AI-översikten");
    assert_eq!(ov.aktiv_leverantor, "codex");
    assert_eq!(ov.aktiv_modell, "gpt-4.1-mini");
    assert!(ov.installningar.iter().any(|i| i.leverantor == "codex" && i.har_nyckel));

    // Ändringsloggen döljer api_nyckel och får aldrig innehålla klartext.
    let andringar: Vec<(String,)> = sqlx::query_as("SELECT falt FROM andring")
        .fetch_all(m.db.pool())
        .await
        .unwrap();
    for (falt,) in &andringar {
        assert!(!falt.contains(hemlig), "API-nyckeln får aldrig hamna i ändringsloggen: {falt}");
    }

    // Råkolumnen i databasen ska vara krypterad (enc:v1:...) och aldrig innehålla klartext.
    let (ra,): (String,) = sqlx::query_as("SELECT api_nyckel FROM ai_installning WHERE foretag_id = ? AND leverantor = 'codex'")
        .bind(m.ctx.id())
        .fetch_one(m.db.pool())
        .await
        .unwrap();
    assert!(ra.starts_with("enc:v1:"), "sparad nyckel ska vara krypterad: {ra}");
    assert!(!ra.contains(hemlig), "klartext får inte finnas i sparad kolumn");
}

#[tokio::test]
async fn ai_nycklar_krypteras_vid_uppgradering_rensas_ur_fil_och_hanterar_ny_dator() {
    use grundbok_core::nyckelskydd::Nyckelskydd;

    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("grundbok.db");
    let nyckel1 = Nyckelskydd::fran_nyckel([0x11; 32]);
    let nyckel2 = Nyckelskydd::fran_nyckel([0x22; 32]);
    let klartext = "sk-ant-klartext-fore-uppgradering-987654321";

    // 1. Simulera en äldre databas med en API-nyckel i klartext.
    let foretag_id = {
        let db = Db::connect_sqlite_med_nyckel(&db_path, nyckel1.clone()).await.unwrap();
        let uid = foretag::skapa_anvandare(&db, "u", "U", "u@example.se", "hemligt123").await.unwrap();
        let ctx = foretag(&db, uid, "559000-0030", true).await;
        // Skriv in klartext direkt (som före #300)
        let mut tx = db.begin_handelse(&ctx, "valj_ai_leverantor").await.unwrap();
        sqlx::query("UPDATE foretag SET avlasare = 'claude', claude_modell = 'claude-opus-5-6' WHERE id = ?")
            .bind(ctx.id())
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO ai_installning (foretag_id, leverantor, bas_url, modell, api_nyckel) \
             VALUES (?, 'claude', '', 'claude-opus-5-6', ?)",
        )
        .bind(ctx.id())
        .bind(klartext)
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        db.pool().close().await;
        ctx.id()
    };

    // 2. Öppna databasen igen: klartextnyckeln ska krypteras och rensas ur både db-fil och WAL-fil.
    {
        let db = Db::connect_sqlite_med_nyckel(&db_path, nyckel1.clone()).await.unwrap();
        let (ra,): (String,) = sqlx::query_as(
            "SELECT api_nyckel FROM ai_installning WHERE foretag_id = ? AND leverantor = 'claude'",
        )
        .bind(foretag_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert!(ra.starts_with("enc:v1:"), "klartext ska ha krypterats vid start");
        assert!(!ra.contains(klartext));

        // Anslutningen dekrypterar nyckeln som vanligt.
        let a = grundbok_core::ai_providers::anslutning_for_foretag(&db, foretag_id).await.unwrap();
        assert_eq!(a.motor, "claude");
        assert!(a.nyckel.is_some());
        db.pool().close().await;

        let db_bytes = std::fs::read(&db_path).unwrap();
        assert!(
            !db_bytes.windows(klartext.len()).any(|w| w == klartext.as_bytes()),
            "klartextnyckeln får inte ligga kvar i databasfilen efter uppgradering"
        );
        let wal_path = tmp.path().join("grundbok.db-wal");
        if wal_path.exists() {
            let wal_bytes = std::fs::read(&wal_path).unwrap();
            assert!(
                !wal_bytes.windows(klartext.len()).any(|w| w == klartext.as_bytes()),
                "klartextnyckeln får inte ligga kvar i WAL-filen efter uppgradering"
            );
        }
    }

    // 3. Öppna samma databas med en annan huvudnyckel (återställning på ny dator):
    //    Grundbok startar som vanligt, bokföringen är orörd och användaren ombeds ange nyckeln igen.
    {
        let db = Db::connect_sqlite_med_nyckel(&db_path, nyckel2).await.unwrap();
        let f = foretag::hamta_foretag(&db, foretag_id).await.unwrap();
        assert_eq!(f.orgnr, "559000-0030");

        let ov = grundbok_core::ai_providers::oversikt_for_foretag(&db, "http://127.0.0.1:8100", foretag_id)
            .await
            .unwrap();
        let claude = ov.installningar.iter().find(|i| i.leverantor == "claude").unwrap();
        assert!(!claude.har_nyckel);
        assert!(claude.nyckel_olaslig);

        if std::env::var("GRUNDBOK_ANTHROPIC_KEY").is_err() && std::env::var("ANTHROPIC_API_KEY").is_err() {
            let err = grundbok_core::ai_providers::anslutning_for_foretag(&db, foretag_id)
                .await
                .unwrap_err()
                .to_string();
            assert!(err.contains("kunde inte läsas"), "tydligt felmeddelande: {err}");
        }
        db.pool().close().await;
    }
}

#[tokio::test]
async fn databasen_oppnas_aven_nar_nyckelfilen_inte_gar_att_skapa() {
    use grundbok_core::nyckelskydd::Nyckelskydd;

    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("fil"), "x").unwrap();
    let skydd = Nyckelskydd::fran_fil(tmp.path().join("fil").join("ai.key"));
    let db_path = tmp.path().join("grundbok.db");
    let db = Db::connect_sqlite_med_nyckel(&db_path, skydd.clone()).await.unwrap();
    let uid = foretag::skapa_anvandare(&db, "u", "U", "u@example.se", "hemligt123").await.unwrap();
    let ctx = foretag(&db, uid, "559000-0030", true).await;

    // Felet kommer först när en nyckel ska sparas
    let spara = |nyckel| grundbok_core::ai_providers::spara_installning(&db, &ctx, "claude", "claude-opus-5-6", None, nyckel, false);
    let fel = spara(Some("sk-prov")).await.err().unwrap().to_string();
    assert!(fel.contains("GRUNDBOK_NYCKELFIL"), "{fel}");
    spara(None).await.unwrap();

    // En nyckel i klartext från en äldre version stoppar inte heller starten
    let mut tx = db.begin_handelse(&ctx, "valj_ai_leverantor").await.unwrap();
    sqlx::query("INSERT OR REPLACE INTO ai_installning (foretag_id, leverantor, bas_url, modell, api_nyckel) VALUES (?, 'claude', '', '', 'sk-gammal')")
        .bind(ctx.id())
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    db.pool().close().await;
    let db = Db::connect_sqlite_med_nyckel(&db_path, skydd).await.unwrap();
    assert!(grundbok_core::ai_providers::anslutning_for_foretag(&db, ctx.id()).await.unwrap().nyckel.is_some());
    db.pool().close().await;

    // Den krypteras så snart det går
    let db = Db::connect_sqlite_med_nyckel(&db_path, Nyckelskydd::fran_fil(tmp.path().join("ai.key"))).await.unwrap();
    let (ra,): (String,) = sqlx::query_as("SELECT api_nyckel FROM ai_installning").fetch_one(db.pool()).await.unwrap();
    assert!(ra.starts_with("enc:v1:"), "{ra}");
}

#[tokio::test]
async fn proba_egen_lokal_server_hittar_modeller() {
    let m = miljo(true).await;
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    std::thread::spawn(move || {
        if let Ok((mut s, _)) = l.accept() {
            let mut buf = [0u8; 2048];
            let _ = s.read(&mut buf);
            let body = json!({"data": [{"id": "qwen3-vl:8b"}, {"id": "mistral-small"}]}).to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = s.write_all(resp.as_bytes());
        }
    });

    let res = grundbok_core::ai_providers::proba_leverantor(&m.db, m.ctx.id(), "custom", Some(&url), None)
        .await
        .unwrap();
    assert!(res.ok);
    assert_eq!(res.protokoll, "openai_kompatibel");
    assert_eq!(res.modeller, vec!["qwen3-vl:8b", "mistral-small"]);
}

#[tokio::test]
async fn moms_null_momssats_netto_retur_och_eget_foretag_varnas_ratt() {
    let m = miljo(true).await;
    let varningar_for = |u: &underlag::Underlag| -> Vec<(String, String)> {
        serde_json::from_str(&u.varningar).unwrap()
    };

    // #286 / #302: både moms_total: null och moms_total: 0 på svenskt kvitto ger varning på moms
    let (u_null_url, _) = server(200, ollama(&kvitto(json!({ "moms_total": null }))), DIREKT);
    let id1 = m.ladda_upp(&bild(20, 21)).await;
    let u1 = m.las(id1, &anslutning(Protokoll::Ollama, u_null_url)).await.unwrap().underlag;
    assert_eq!(u1.moms_ore, 0);
    assert!(varningar_for(&u1).iter().any(|(f, _)| f == "moms"), "null moms ska varna");

    let (u_noll_url, _) = server(200, ollama(&kvitto(json!({ "moms_total": 0.0 }))), DIREKT);
    let id2 = m.ladda_upp(&bild(20, 22)).await;
    let u2 = m.las(id2, &anslutning(Protokoll::Ollama, u_noll_url)).await.unwrap().underlag;
    assert_eq!(u2.moms_ore, 0);
    assert!(
        varningar_for(&u2).iter().any(|(f, msg)| f == "moms" && msg.contains("0 kr")),
        "0 kr moms på svenskt kvitto ska varna (#302): {:?}",
        varningar_for(&u2)
    );

    // #287: momssatsen 25 kr på 347 kr ger varning på moms, men 25 kr på 125 kr ger ingen varning
    let (u_sats_url, _) = server(200, ollama(&kvitto(json!({ "total": 347.0, "moms_total": 25.0 }))), DIREKT);
    let id3 = m.ladda_upp(&bild(20, 23)).await;
    let u3 = m.las(id3, &anslutning(Protokoll::Ollama, u_sats_url)).await.unwrap().underlag;
    assert!(varningar_for(&u3).iter().any(|(f, msg)| f == "moms" && msg.contains("25 %")));

    let (u_125_url, _) = server(200, ollama(&kvitto(json!({ "total": 125.0, "moms_total": 25.0 }))), DIREKT);
    let id4 = m.ladda_upp(&bild(20, 24)).await;
    let u4 = m.las(id4, &anslutning(Protokoll::Ollama, u_125_url)).await.unwrap().underlag;
    assert!(varningar_for(&u4).is_empty(), "125 kr med 25 kr moms ska inte varna");

    // #288: summa utan moms (800 kr + 200 kr moms -> 1000 kr) varnar på total och behåller momsen
    let (u_netto_url, _) = server(200, ollama(&kvitto(json!({ "total": 800.0, "moms_total": 200.0 }))), DIREKT);
    let id5 = m.ladda_upp(&bild(20, 25)).await;
    let u5 = m.las(id5, &anslutning(Protokoll::Ollama, u_netto_url)).await.unwrap().underlag;
    assert_eq!((u5.total_ore, u5.moms_ore), (Some(80_000), 20_000), "både total och moms behålls synliga");
    assert!(varningar_for(&u5).iter().any(|(f, msg)| f == "total" && msg.contains("1000.00")));

    // #289 / #303: retur/kreditfaktura (-799 kr, -159.80 kr moms) behålls och varningen nämner både retur och felläst köp
    let (u_ret_url, _) = server(200, ollama(&kvitto(json!({ "total": -799.0, "moms_total": -159.8 }))), DIREKT);
    let id6 = m.ladda_upp(&bild(20, 26)).await;
    let u6 = m.las(id6, &anslutning(Protokoll::Ollama, u_ret_url)).await.unwrap().underlag;
    assert_eq!((u6.total_ore, u6.moms_ore), (Some(-79_900), -15_980));
    assert!(varningar_for(&u6)
        .iter()
        .any(|(f, msg)| f == "total" && msg.contains("retur") && msg.contains("vanligt köp")));

    let (u_zero_url, _) = server(200, ollama(&kvitto(json!({ "total": 0.0, "moms_total": 0.0 }))), DIREKT);
    let id7 = m.ladda_upp(&bild(20, 27)).await;
    let u7 = m.las(id7, &anslutning(Protokoll::Ollama, u_zero_url)).await.unwrap().underlag;
    assert_eq!(u7.total_ore, None);
    assert!(varningar_for(&u7).iter().any(|(f, _)| f == "total"));

    // #290: mottagaren (det egna företagets namn "Snickeri Test") som leverantör ger varning
    let (u_eget_url, _) = server(200, ollama(&kvitto(json!({ "leverantor": "Snickeri Test AB" }))), DIREKT);
    let id8 = m.ladda_upp(&bild(20, 28)).await;
    let u8 = m.las(id8, &anslutning(Protokoll::Ollama, u_eget_url)).await.unwrap().underlag;
    assert!(varningar_for(&u8).iter().any(|(f, msg)| f == "leverantor" && msg.contains("eget företag")));
}

#[tokio::test]
async fn kontoforslag_anvander_tidigare_leverantor_och_undviker_1220_under_gransen() {
    let m = miljo(true).await;
    let dag = types::idag();

    // Bokför två kvitton från "Byggmax AB" på 4000 och ett på 5460, samt ett i ett ANNAT företag på 6110
    for (konto, storlek) in [(4000, 31), (4000, 32), (5460, 33)] {
        let uid = m.ladda_upp(&bild(20, storlek)).await;
        underlag::bokfor_underlag(&m.db, &m.ctx, uid, dag, "Byggmax AB", "Virke", konto, Ore(10_000), Ore(2_000), None)
            .await
            .unwrap();
    }
    let annat = foretag(&m.db, m.uid, "559000-0099", true).await;
    for storlek in [34, 35, 36] {
        let uid = underlag::spara(&m.db, &m.store, &annat, "k.bin", "application/octet-stream", &bild(20, storlek))
            .await
            .unwrap()
            .id;
        underlag::bokfor_underlag(&m.db, &annat, uid, dag, "Annan Lev AB", "Papper", 6110, Ore(10_000), Ore(2_000), None)
            .await
            .unwrap();
    }

    // Nytt kvitto från "byggmax" (små bokstäver, utan AB): föreslår 4000 ("Som förra gången"), inte modellens 5460
    let (url1, _) = server(200, ollama(&kvitto(json!({ "leverantor": "byggmax" }))), DIREKT);
    let id1 = m.ladda_upp(&bild(20, 37)).await;
    let res1 = m.las(id1, &anslutning(Protokoll::Ollama, url1)).await.unwrap();
    assert_eq!(res1.kontoforslag, Some(4000));
    assert_eq!(res1.kontoforslag_orsak.as_deref(), Some("Som förra gången"));

    // Ett annat företags historik används aldrig ("Annan Lev" finns bara i `annat`)
    let (url2, _) = server(200, ollama(&kvitto(json!({ "leverantor": "Annan Lev" }))), DIREKT);
    let id2 = m.ladda_upp(&bild(20, 38)).await;
    let res2 = m.las(id2, &anslutning(Protokoll::Ollama, url2)).await.unwrap();
    assert_ne!(res2.kontoforslag, Some(6110));
    assert_eq!(res2.kontoforslag_orsak.as_deref(), Some("Enligt modellens kategori"));

    // 1220 föreslås inte för köp under ett halvt prisbasbelopp (t.ex. 500 kr -> blir 5410)
    let (url3, _) = server(
        200,
        ollama(&kvitto(json!({
            "leverantor": "Verktygsboden",
            "total": 500.0,
            "moms_total": 100.0,
            "kategori": "Maskin eller inventarie (dyrare, skrivs av)"
        }))),
        DIREKT,
    );
    let id3 = m.ladda_upp(&bild(20, 39)).await;
    let res3 = m.las(id3, &anslutning(Protokoll::Ollama, url3)).await.unwrap();
    assert_eq!(res3.kontoforslag, Some(5410), "1220 får inte föreslås under gränsen för mindre värde");
}

#[tokio::test]
async fn datum_utanfor_rakenskapsar_och_prompttext_som_leverantor_varnas() {
    let m = miljo(true).await;
    foretag::satt_forsta_rakenskapsar(
        &m.db,
        &m.ctx,
        chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
        chrono::NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
    )
    .await
    .unwrap();
    let varningar_for = |u: &underlag::Underlag| -> Vec<(String, String)> {
        serde_json::from_str(&u.varningar).unwrap()
    };

    // #291: datum före det öppna räkenskapsåret (2025-12-31) varnar med det lästa datumet
    let (u_gammal_url, _) = server(200, ollama(&kvitto(json!({ "datum": "2025-12-31" }))), DIREKT);
    let id1 = m.ladda_upp(&bild(20, 41)).await;
    let u1 = m.las(id1, &anslutning(Protokoll::Ollama, u_gammal_url)).await.unwrap().underlag;
    assert!(
        varningar_for(&u1).iter().any(|(f, msg)| f == "datum" && msg.contains("2025-12-31")),
        "datum före öppet räkenskapsår ska varna: {:?}",
        varningar_for(&u1)
    );

    // #291: datum i det öppna året ger ingen varning
    let (u_ratt_url, _) = server(200, ollama(&kvitto(json!({ "datum": "2026-03-10" }))), DIREKT);
    let id2 = m.ladda_upp(&bild(20, 42)).await;
    let u2 = m.las(id2, &anslutning(Protokoll::Ollama, u_ratt_url)).await.unwrap().underlag;
    assert!(varningar_for(&u2).is_empty(), "{:?}", varningar_for(&u2));

    // #291: datum efter det öppna året (framtida 2028-01-15) ger varning på datum
    let (u_efter_url, _) = server(200, ollama(&kvitto(json!({ "datum": "2028-01-15" }))), DIREKT);
    let id3 = m.ladda_upp(&bild(20, 43)).await;
    let u3 = m.las(id3, &anslutning(Protokoll::Ollama, u_efter_url)).await.unwrap().underlag;
    assert!(varningar_for(&u3).iter().any(|(f, _)| f == "datum"));

    // #292: prompttext som leverantör ("butikens eller säljarens namn") rensas och ger varning på leverantör
    let (u_prompt_url, _) = server(
        200,
        ollama(&kvitto(json!({ "leverantor": "butikens eller säljarens namn" }))),
        DIREKT,
    );
    let id4 = m.ladda_upp(&bild(20, 44)).await;
    let u4 = m.las(id4, &anslutning(Protokoll::Ollama, u_prompt_url)).await.unwrap().underlag;
    assert_eq!(u4.leverantor, "");
    assert!(varningar_for(&u4).iter().any(|(f, _)| f == "leverantor"));

    // #292: tom leverantör ger också varning på leverantör
    let (u_tom_url, _) = server(200, ollama(&kvitto(json!({ "leverantor": "" }))), DIREKT);
    let id5 = m.ladda_upp(&bild(20, 45)).await;
    let u5 = m.las(id5, &anslutning(Protokoll::Ollama, u_tom_url)).await.unwrap().underlag;
    assert_eq!(u5.leverantor, "");
    assert!(varningar_for(&u5).iter().any(|(f, _)| f == "leverantor"));
}

#[tokio::test]
async fn aammdd_datum_och_forfallodag_kontrolleras_mot_dokumenttext() {
    let m = miljo(true).await;
    foretag::satt_forsta_rakenskapsar(
        &m.db,
        &m.ctx,
        chrono::NaiveDate::from_ymd_opt(2025, 1, 1).unwrap(),
        chrono::NaiveDate::from_ymd_opt(2025, 12, 31).unwrap(),
    )
    .await
    .unwrap();
    let varningar_for = |u: &underlag::Underlag| -> Vec<(String, String)> {
        serde_json::from_str(&u.varningar).unwrap()
    };

    // #302 / #303 / #298: prompten har rätt formuleringar
    assert!(avlasning::PROMPT_BAS.contains("- moms_total: total moms i kronor (tal, eller null)."));
    assert!(!avlasning::PROMPT_BAS.contains("negativt vid retur"));
    assert!(avlasning::PROMPT_BAS.contains("251023"));

    let faktura_pdf = bygg_test_pdf(
        "BT /F1 12 Tf 20 350 Td (Faktura 8801 Exempel Leverantor AB Datum 251023 Forfallodag 251122 Totalt 1250.00 SEK Moms 250.00 SEK) Tj ET",
    );

    // Modellen tolkar 251023/251122 fel som DDMMÅÅ -> 2023-10-25 och 2022-11-25
    let (fel_url, _) = server(
        200,
        ollama(&kvitto(json!({
            "leverantor": "Exempel Leverantör AB",
            "typ": "faktura",
            "datum": "2023-10-25",
            "forfallodatum": "2022-11-25",
            "total": 1250.0,
            "moms_total": 250.0
        }))),
        DIREKT,
    );
    let id_fel = m.ladda_upp(&faktura_pdf).await;
    let u_fel = m.las(id_fel, &anslutning(Protokoll::Ollama, fel_url)).await.unwrap().underlag;
    let v_fel = varningar_for(&u_fel);
    assert!(
        v_fel.iter().any(|(f, msg)| f == "datum" && msg.contains("finns inte i dokumentets text")),
        "felläst ÅÅMMDD ska varna mot dokumenttexten: {v_fel:?}"
    );
    assert!(
        v_fel.iter().any(|(f, msg)| f == "forfallodatum" && msg.contains("före fakturadatumet")),
        "förfallodag före fakturadatum ska varna: {v_fel:?}"
    );

    // Modellen tolkar 251023/251122 rätt -> 2025-10-23 och 2025-11-22: inga varningar
    let faktura_pdf2 = bygg_test_pdf(
        "BT /F1 12 Tf 20 350 Td (Faktura 8802 Exempel Leverantor AB Datum 251023 Forfallodag 251122 Totalt 1250.00 SEK Moms 250.00 SEK) Tj ET",
    );
    let (ratt_url, _) = server(
        200,
        ollama(&kvitto(json!({
            "leverantor": "Exempel Leverantör AB",
            "typ": "faktura",
            "datum": "2025-10-23",
            "forfallodatum": "2025-11-22",
            "total": 1250.0,
            "moms_total": 250.0
        }))),
        DIREKT,
    );
    let id_ratt = m.ladda_upp(&faktura_pdf2).await;
    let u_ratt = m.las(id_ratt, &anslutning(Protokoll::Ollama, ratt_url)).await.unwrap().underlag;
    assert!(
        varningar_for(&u_ratt).is_empty(),
        "rätt tolkat 251023/251122 ska inte varna: {:?}",
        varningar_for(&u_ratt)
    );
}

#[tokio::test]
async fn orderdatum_i_stallet_for_fakturadatum_ger_varning() {
    let m = miljo(true).await;
    let ar = grundbok_core::types::idag().year();
    let dag = |md: &str| format!("{ar}-{md}");
    let fall = [
        // Svensk faktura med rubrik och datum på olika rader
        (format!("BT /F1 12 Tf 20 350 Td (Faktura 8801 Exempel AB) Tj 0 -20 Td (Orderdatum Fakturadatum) Tj 0 -20 Td ({ar}-01-02 {ar}-01-03) Tj ET"), "faktura", "01-02", true),
        (format!("BT /F1 12 Tf 20 350 Td (Faktura 8802 Exempel AB) Tj 0 -20 Td (Orderdatum Fakturadatum) Tj 0 -20 Td ({ar}-01-02 {ar}-01-03) Tj ET"), "faktura", "01-03", false),
        // Engelsk faktura med datumet bredvid
        (format!("BT /F1 12 Tf 20 350 Td (Invoice 8803 Example Ltd) Tj 0 -20 Td (Order date: 2 Jan {ar}) Tj 0 -20 Td (Invoice date: 3 Jan {ar}) Tj ET"), "faktura", "01-02", true),
        // Kvitto utan fakturadatum
        (format!("BT /F1 12 Tf 20 350 Td (Kvitto Exempelbutiken) Tj 0 -20 Td ({ar}-01-02 14:35 Kassa 3) Tj ET"), "kvitto", "01-02", false),
    ];
    for (strom, typ, last, varnar) in fall {
        let (url, _) = server(200, ollama(&kvitto(json!({ "typ": typ, "datum": dag(last), "forfallodatum": "" }))), DIREKT);
        let id = m.ladda_upp(&bygg_test_pdf(&strom)).await;
        let u = m.las(id, &anslutning(Protokoll::Ollama, url)).await.unwrap().underlag;
        assert_eq!(u.datum.as_deref(), Some(dag(last).as_str()));
        let v: Vec<(String, String)> = serde_json::from_str(&u.varningar).unwrap();
        let traff = v.iter().any(|(f, t)| f == "datum" && t.contains(&format!("ser ut att vara {}", dag("01-03"))));
        assert_eq!(traff, varnar, "{strom}: {v:?}");
    }
}
