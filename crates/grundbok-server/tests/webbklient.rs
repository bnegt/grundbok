//! Webbklientens inloggning: första start, session, rättigheter och skydd mot andra webbplatser.

use std::sync::Arc;

use axum::body::{to_bytes, Body};
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::Router;
use grundbok_core::auth::hash_token;
use grundbok_core::modul::ModulRegistry;
use grundbok_core::{foretag, underlag, Actor, Db, FileStore, ForetagCtx};
use grundbok_server::events::EventBus;
use grundbok_server::losenord::Aterstallning;
use grundbok_server::{build_router, AppState};
use serde_json::{json, Value};
use tower::ServiceExt;

const TOKEN: &str = "tjanst-token-for-test";
const HAR: &str = "http://127.0.0.1:8100";
const SESSION: &str = "/api/v1/auth/session";
const SETUP: &str = "/api/v1/auth/setup";

struct Server {
    app: Router,
    db: Db,
    store: FileStore,
    _dir: tempfile::TempDir,
}

struct Svar {
    status: StatusCode,
    huvuden: HeaderMap,
    kropp: Value,
}

impl Svar {
    /// Cookien som webbläsaren skickar tillbaka.
    fn cookie(&self) -> String {
        self.huvuden[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_string()
    }
}

impl Server {
    async fn ny(local_mode: bool) -> Self {
        Self::med_namn(if local_mode { &[] } else { &["bok.example.se"] }).await
    }

    async fn med_namn(servernamn: &[&str]) -> Self {
        let db = Db::connect_memory().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let store = FileStore::new(dir.path()).unwrap();
        let app = build_router(Arc::new(AppState {
            db: db.clone(),
            store: store.clone(),
            moduler: ModulRegistry::new(),
            events: EventBus::new(),
            service_token_hash: hash_token(TOKEN),
            local_mode: servernamn.is_empty(),
            servernamn: servernamn.iter().map(|s| s.to_string()).collect(),
            sessioner: Default::default(),
            avslut: Default::default(),
            aterstallning: Aterstallning::i_katalog(dir.path()),
            plugins: Default::default(),
        }));
        Self { app, db, store, _dir: dir }
    }

    async fn anropa(&self, metod: Method, adress: &str, huvuden: &[(&str, &str)], kropp: Option<Value>) -> Svar {
        let mut req = Request::builder().method(metod).uri(adress).header(header::HOST, "127.0.0.1:8100");
        for (namn, varde) in huvuden {
            req = req.header(*namn, *varde);
        }
        let kropp = kropp.map_or(Body::empty(), |k| Body::from(k.to_string()));
        let req = req.header(header::CONTENT_TYPE, "application/json").body(kropp).unwrap();
        let svar = self.app.clone().oneshot(req).await.unwrap();
        let (status, huvuden) = (svar.status(), svar.headers().clone());
        let bytes = to_bytes(svar.into_body(), 1 << 20).await.unwrap();
        Svar { status, huvuden, kropp: serde_json::from_slice(&bytes).unwrap_or(Value::Null) }
    }

    async fn hamta(&self, adress: &str, cookie: &str) -> Svar {
        self.anropa(Method::GET, adress, &[("cookie", cookie)], None).await
    }

    async fn skicka(&self, adress: &str, cookie: &str, kropp: Value) -> Svar {
        self.anropa(Method::POST, adress, &[("origin", HAR), ("cookie", cookie)], Some(kropp)).await
    }

    async fn logga_in(&self, namn: &str, losenord: &str) -> Svar {
        self.skicka(SESSION, "", json!({ "anvandarnamn": namn, "losenord": losenord })).await
    }
}

fn anna() -> Value {
    json!({ "anvandarnamn": "anna", "namn": "Anna", "losenord": "ett-langt-losenord" })
}

fn foretaget(user_id: i64) -> Value {
    json!({ "user_id": user_id, "namn": "Påhittat AB", "orgnr": "559111-2233", "form": "ab", "metod": "faktura",
            "momsregistrerad": true, "momsperiod": "ar" })
}

fn verifikation() -> Value {
    json!({ "datum": "2025-03-01", "text": "Papper", "motpart": "Butiken",
            "rader": [{ "konto": 6110, "ore": 100 }, { "konto": 1930, "ore": -100 }] })
}

#[tokio::test]
async fn forsta_start_till_utloggning() {
    let s = Server::ny(true).await;
    let start = s.hamta(SESSION, "").await.kropp;
    assert_eq!((&start["inloggad"], &start["forsta_start"]), (&json!(false), &json!(true)));

    let ny = s.skicka(SETUP, "", anna()).await;
    assert_eq!(ny.status, StatusCode::OK);
    let huvud = ny.huvuden[header::SET_COOKIE].to_str().unwrap();
    assert!(huvud.contains("HttpOnly") && huvud.contains("SameSite=Strict"), "{huvud}");
    let c = ny.cookie();
    assert_eq!(s.skicka(SETUP, "", anna()).await.status, StatusCode::CONFLICT, "bara den första användaren");

    let f = s.skicka("/api/v1/companies", &c, foretaget(1)).await;
    assert_eq!(f.status, StatusCode::CREATED);
    let adress = format!("/api/v1/companies/{}", f.kropp["id"]);
    assert_eq!(s.skicka(&format!("{adress}/vouchers"), &c, verifikation()).await.status, StatusCode::CREATED);
    assert_eq!(s.hamta(&format!("{adress}/overview"), &c).await.status, StatusCode::OK);
    let logg = s.db.lista_andringar(f.kropp["id"].as_i64().unwrap(), Some("Verifikation"), None, None).await.unwrap();
    assert_eq!((logg[0].anvandare_id, logg[0].via.as_str()), (Some(1), "webb"));

    let nu = s.hamta(SESSION, &c).await.kropp;
    assert_eq!((&nu["anvandare"]["namn"], &nu["foretag"][0]["namn"]), (&json!("Anna"), &json!("Påhittat AB")));

    let ut = s.anropa(Method::DELETE, SESSION, &[("origin", HAR), ("cookie", &c)], None).await;
    assert_eq!(ut.status, StatusCode::NO_CONTENT);
    assert_eq!(s.hamta(&adress, &c).await.status, StatusCode::UNAUTHORIZED, "cookien ska sluta gälla på servern");
    assert_eq!(s.hamta(SESSION, &c).await.kropp["forsta_start"], json!(false));
}

#[tokio::test]
async fn fel_losenord_nekas_och_bromsas() {
    let s = Server::ny(true).await;
    s.skicka(SETUP, "", anna()).await;
    let fel = s.logga_in("anna", "fel-losenord").await;
    let okand = s.logga_in("finns-inte", "fel-losenord").await;
    assert_eq!((fel.status, okand.status), (StatusCode::UNAUTHORIZED, StatusCode::UNAUTHORIZED));
    assert_eq!(fel.kropp, okand.kropp, "svaret får inte avslöja vilka användare som finns");
    assert!(!fel.huvuden.contains_key(header::SET_COOKIE));

    // Ett rätt lösenord nollställer räkningen
    assert_eq!(s.logga_in("anna", "ett-langt-losenord").await.status, StatusCode::OK);
    for _ in 0..5 {
        assert_eq!(s.logga_in("anna", "fel-losenord").await.status, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(s.logga_in("anna", "ett-langt-losenord").await.status, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn andra_webbplatser_nekas() {
    let s = Server::ny(true).await;
    let frammande = ["https://example.com", "http://127.0.0.1:3000", "http://localhost:8100", "null"];
    for o in frammande {
        let svar = s.anropa(Method::POST, SETUP, &[("origin", o)], Some(anna())).await;
        assert_eq!(svar.status, StatusCode::FORBIDDEN, "första start från {o}");
    }
    assert_eq!(s.anropa(Method::POST, SETUP, &[], Some(anna())).await.status, StatusCode::FORBIDDEN, "utan Origin");

    let c = s.skicka(SETUP, "", anna()).await.cookie();
    let inloggning = json!({ "anvandarnamn": "anna", "losenord": "ett-langt-losenord" });
    for o in frammande {
        let huvuden = [("origin", o), ("cookie", c.as_str())];
        for (metod, adress, kropp) in [
            (Method::POST, "/api/v1/companies", Some(foretaget(1))),
            (Method::POST, SESSION, Some(inloggning.clone())),
            (Method::DELETE, SESSION, None),
        ] {
            let svar = s.anropa(metod.clone(), adress, &huvuden, kropp).await;
            assert_eq!(svar.status, StatusCode::FORBIDDEN, "{metod} {adress} från {o}");
        }
    }
    let utan = s.anropa(Method::POST, "/api/v1/companies", &[("cookie", &c)], Some(foretaget(1))).await;
    assert_eq!(utan.status, StatusCode::FORBIDDEN, "utan Origin");
    for plats in ["cross-site", "same-site"] {
        let svar = s.anropa(Method::GET, SESSION, &[("cookie", &c), ("sec-fetch-site", plats)], None).await;
        assert_eq!(svar.status, StatusCode::FORBIDDEN, "{plats}");
    }
    assert_eq!(s.hamta(SESSION, &c).await.kropp["inloggad"], json!(true));
}

#[tokio::test]
async fn sessionen_har_bara_anvandarens_egna_rattigheter() {
    let s = Server::ny(true).await;
    let anna_c = s.skicka(SETUP, "", anna()).await.cookie();
    let ett = s.skicka("/api/v1/companies", &anna_c, foretaget(1)).await.kropp["id"].as_i64().unwrap();
    let tva = s.skicka("/api/v1/companies", &anna_c, foretaget(1)).await.kropp["id"].as_i64().unwrap();
    let bo = foretag::skapa_anvandare(&s.db, "bo", "Bo", "", "ett-annat-losenord").await.unwrap();
    let mut tx = s.db.begin_handelse(&ForetagCtx::new(ett, Actor::new(1, "anna", "test")), "test").await.unwrap();
    sqlx::query("INSERT INTO medlemskap (foretag_id, anvandare_id, admin, ratter) VALUES (?, ?, 0, '[\"las\"]')")
        .bind(ett)
        .bind(bo)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let bo_c = s.logga_in("bo", "ett-annat-losenord").await.cookie();

    assert_eq!(s.hamta(&format!("/api/v1/companies/{ett}"), &bo_c).await.status, StatusCode::OK);
    let ver = format!("/api/v1/companies/{ett}/vouchers");
    assert_eq!(s.skicka(&ver, &bo_c, verifikation()).await.status, StatusCode::UNAUTHORIZED, "saknar skriv");
    assert_eq!(s.hamta(&format!("/api/v1/companies/{tva}"), &bo_c).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(s.skicka("/api/v1/companies", &bo_c, foretaget(bo)).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(s.skicka("/api/v1/companies", &anna_c, foretaget(bo)).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(s.skicka("/api/v1/auth/users", &anna_c, json!({ "anvandarnamn": "x", "namn": "", "epost": "", "losenord": "ett-langt-losenord" })).await.status, StatusCode::UNAUTHORIZED);
    // X-Actor-Id gäller bara med tjänstetoken
    let som_anna = [("origin", HAR), ("cookie", bo_c.as_str()), ("x-actor-id", "1")];
    assert_eq!(s.anropa(Method::POST, &ver, &som_anna, Some(verifikation())).await.status, StatusCode::UNAUTHORIZED);

    let mut tx = s.db.begin_handelse(&ForetagCtx::new(ett, Actor::new(1, "anna", "test")), "test").await.unwrap();
    sqlx::query("UPDATE anvandare SET aktiv = 0 WHERE id = ?").bind(bo).execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(s.hamta(&format!("/api/v1/companies/{ett}"), &bo_c).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(s.logga_in("bo", "ett-annat-losenord").await.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn pa_en_server_kravs_tjanstetoken_for_den_forsta_anvandaren() {
    let s = Server::ny(false).await;
    assert_eq!(s.hamta(SESSION, "").await.kropp["forsta_start"], json!(false));
    assert_eq!(s.skicka(SETUP, "", anna()).await.status, StatusCode::UNAUTHORIZED);
    foretag::skapa_anvandare(&s.db, "anna", "Anna", "", "ett-langt-losenord").await.unwrap();
    let svar = s.logga_in("anna", "ett-langt-losenord").await;
    assert!(svar.huvuden[header::SET_COOKIE].to_str().unwrap().contains("Secure"));
}

#[tokio::test]
async fn sidan_har_strikt_csp_och_uppladdad_html_visas_inte() {
    let s = Server::ny(true).await;
    for adress in ["/", "/webb/app.js", "/webb/api.js", "/webb/dom.js", "/webb/oversikt.js", "/webb/verifikationer.js", "/webb/underlag.js", "/webb/fakturor.js", "/webb/kunder.js", "/webb/foretag.js", "/webb/bank.js", "/webb/rapporter.js", "/webb/granskning.js", "/webb/style.css"] {
        let svar = s.hamta(adress, "").await;
        assert_eq!(svar.status, StatusCode::OK, "{adress}");
        let csp = svar.huvuden[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
        assert!(csp.contains("default-src 'none'") && !csp.contains("unsafe"), "{csp}");
    }
    assert_eq!(s.hamta("/webb/finns-inte.js", "").await.status, StatusCode::NOT_FOUND);

    let c = s.skicka(SETUP, "", anna()).await.cookie();
    let id = s.skicka("/api/v1/companies", &c, foretaget(1)).await.kropp["id"].as_i64().unwrap();
    let ctx = ForetagCtx::new(id, Actor::new(1, "anna", "test"));
    for (namn, typ, satt) in [("a.html", "text/html", "attachment"), ("a.svg", "image/svg+xml", "attachment"), ("a.pdf", "application/pdf", "inline")] {
        // En trasig bild sparas inte, men typen kontrolleras ändå vid nedladdning
        let Ok(u) = underlag::spara(&s.db, &s.store, &ctx, namn, typ, format!("%PDF-1.4 {namn}").as_bytes()).await else {
            assert_eq!(namn, "a.svg");
            continue;
        };
        let svar = s.hamta(&format!("/api/v1/companies/{id}/receipts/{}/download", u.id), &c).await;
        assert_eq!(svar.status, StatusCode::OK, "{namn}");
        assert!(svar.huvuden[header::CONTENT_DISPOSITION].to_str().unwrap().starts_with(satt), "{namn}");
        assert_eq!(svar.huvuden[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    }
}

#[tokio::test]
async fn rattelse_kan_provkoras_och_blir_likadan_nar_den_bokfors() {
    let s = Server::ny(true).await;
    let c = s.skicka(SETUP, "", anna()).await.cookie();
    let id = s.skicka("/api/v1/companies", &c, foretaget(1)).await.kropp["id"].clone();
    let bas = format!("/api/v1/companies/{id}");
    s.skicka(&format!("{bas}/vouchers"), &c, verifikation()).await;
    let antal = || async { s.hamta(&format!("{bas}/vouchers"), &c).await.kropp.as_array().unwrap().len() };

    let ratta = json!({ "command": "ratta_verifikation", "payload": { "verifikation_id": 1, "datum": "2025-03-05",
        "text": "Papper, rätt belopp", "nya_rader": [{ "konto": 6110, "ore": 200 }, { "konto": 1930, "ore": -200 }] } });
    let prov = s.skicka(&format!("{bas}/commands?dry_run=true"), &c, ratta.clone()).await;
    assert_eq!(prov.status, StatusCode::OK, "{}", prov.kropp);
    assert_eq!(antal().await, 1, "provkörningen får inte spara något");

    let gjord = s.skicka(&format!("{bas}/commands"), &c, ratta).await;
    assert_eq!(gjord.status, StatusCode::CREATED);
    assert_eq!(antal().await, 3);
    for (del, vantat) in [("vandning", [-100, 100]), ("ny", [200, -200])] {
        let (p, g) = (&prov.kropp["result"][del], &gjord.kropp["result"][del]);
        assert_eq!((&p["datum"], &p["text"]), (&g["verifikation"]["datum"], &g["verifikation"]["text"]), "{del}");
        let ore = |rader: &Value| rader.as_array().unwrap().iter().map(|r| r["ore"].as_i64().unwrap()).collect::<Vec<_>>();
        assert_eq!((ore(&p["rader"]), ore(&g["rader"])), (vantat.to_vec(), vantat.to_vec()), "{del}");
    }
    assert!(!prov.kropp["result"]["ny"]["rader"][0]["kontonamn"].as_str().unwrap().is_empty());
}

#[tokio::test]
async fn bara_den_inloggade_far_avsluta_och_bara_pa_skrivbordet() {
    const AVSLUTA: &str = "/api/v1/app/quit";
    let s = Server::ny(true).await;
    let post = |huvuden: Vec<(&'static str, String)>| {
        let s = &s;
        async move {
            let huvuden: Vec<(&str, &str)> = huvuden.iter().map(|(n, v)| (*n, v.as_str())).collect();
            s.anropa(Method::POST, AVSLUTA, &huvuden, None).await.status
        }
    };
    assert_eq!(post(vec![("origin", HAR.into())]).await, StatusCode::UNAUTHORIZED);
    assert_eq!(post(vec![("authorization", format!("Bearer {TOKEN}"))]).await, StatusCode::UNAUTHORIZED);
    let inloggad = s
        .anropa(Method::POST, SETUP, &[("origin", HAR)], Some(json!({"anvandarnamn": "anna", "losenord": "ett-langt-losenord"})))
        .await;
    assert_eq!(inloggad.kropp["kan_avslutas"], json!(false));
    let cookie = inloggad.cookie();
    assert_eq!(post(vec![("cookie", cookie.clone()), ("origin", "http://127.0.0.1:9999".into())]).await, StatusCode::FORBIDDEN);
    assert_eq!(post(vec![("cookie", cookie), ("origin", HAR.into())]).await, StatusCode::BAD_REQUEST);
}

const LOSENORD: &str = "/api/v1/auth/password";
const KOD: &str = "/api/v1/auth/recovery";
const ATERSTALL: &str = "/api/v1/auth/recovery/password";

#[tokio::test]
async fn byta_losenord_loggar_ut_andra_webblasare() {
    let s = Server::ny(true).await;
    let har = s.skicka(SETUP, "", anna()).await.cookie();
    let annan = s.logga_in("anna", "ett-langt-losenord").await.cookie();
    let byt = |nuvarande: &str, nytt: &str| json!({ "nuvarande": nuvarande, "nytt": nytt });

    assert_eq!(s.skicka(LOSENORD, "", byt("ett-langt-losenord", "ett-nytt-losenord")).await.status, StatusCode::UNAUTHORIZED);
    for (nuvarande, nytt) in [("fel-losenord", "ett-nytt-losenord"), ("ett-langt-losenord", "kort"), ("ett-langt-losenord", "ett-langt-losenord")] {
        assert_eq!(s.skicka(LOSENORD, &har, byt(nuvarande, nytt)).await.status, StatusCode::BAD_REQUEST, "{nuvarande} {nytt}");
    }
    assert_eq!(s.hamta(SESSION, &annan).await.kropp["inloggad"], json!(true), "inget är bytt än");

    let svar = s.skicka(LOSENORD, &har, byt("ett-langt-losenord", "ett-nytt-losenord")).await;
    assert_eq!(svar.status, StatusCode::OK, "{}", svar.kropp);
    assert_eq!(s.hamta(SESSION, &svar.cookie()).await.kropp["inloggad"], json!(true));
    for gammal in [&har, &annan] {
        assert_eq!(s.hamta(SESSION, gammal).await.kropp["inloggad"], json!(false));
    }
    assert_eq!(s.logga_in("anna", "ett-langt-losenord").await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(s.logga_in("anna", "ett-nytt-losenord").await.status, StatusCode::OK);

    let c = svar.cookie();
    for _ in 0..5 {
        s.skicka(LOSENORD, &c, byt("gissning", "ett-tredje-losenord")).await;
    }
    assert_eq!(s.skicka(LOSENORD, &c, byt("gissning", "ett-tredje-losenord")).await.status, StatusCode::TOO_MANY_REQUESTS);
    inget_losenord_i_loggen(&s, "byt_losenord").await;
}

async fn inget_losenord_i_loggen(s: &Server, kommando: &str) {
    let falt: Vec<String> = sqlx::query_scalar(
        "SELECT a.falt FROM andring a JOIN handelse h ON h.id = a.handelse_id WHERE h.kommando = ? AND h.anvandare_id = 1",
    )
    .bind(kommando)
    .fetch_all(s.db.pool())
    .await
    .unwrap();
    assert_eq!(falt.len(), 1, "ändringen ska synas i loggen");
    assert!(falt[0].contains("dolt") && !falt[0].contains("argon2"), "{}", falt[0]);
}

#[tokio::test]
async fn glomt_losenord_aterstalls_med_koden_i_datakatalogen() {
    let s = Server::ny(true).await;
    let gammal = s.skicka(SETUP, "", anna()).await.cookie();
    let nytt = |kod: &str, namn: &str, losenord: &str| json!({ "kod": kod, "anvandarnamn": namn, "losenord": losenord });
    assert_eq!(s.skicka(ATERSTALL, "", nytt("", "anna", "ett-nytt-losenord")).await.status, StatusCode::UNAUTHORIZED, "ingen kod är begärd");
    let utifran = s.anropa(Method::POST, KOD, &[("origin", "https://example.com")], None).await;
    assert_eq!(utifran.status, StatusCode::FORBIDDEN);

    let svar = s.anropa(Method::POST, KOD, &[("origin", HAR)], None).await;
    assert_eq!(svar.status, StatusCode::OK, "{}", svar.kropp);
    let fil = std::path::PathBuf::from(svar.kropp["fil"].as_str().unwrap());
    let text = std::fs::read_to_string(&fil).unwrap();
    let kod = text.lines().find_map(|r| r.strip_prefix("    ")).unwrap().trim();
    assert!(text.contains("anna") && !svar.kropp.to_string().contains(kod), "koden får bara stå i filen");

    // Ett fel i uppgifterna förbrukar inte koden
    assert_eq!(s.skicka(ATERSTALL, "", nytt(kod, "bo", "ett-nytt-losenord")).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(s.skicka(ATERSTALL, "", nytt(kod, "anna", "kort")).await.status, StatusCode::BAD_REQUEST);
    let klar = s.skicka(ATERSTALL, "", nytt(kod, " anna ", "ett-nytt-losenord")).await;
    assert_eq!(klar.status, StatusCode::OK, "{}", klar.kropp);
    assert_eq!(s.hamta(SESSION, &klar.cookie()).await.kropp["inloggad"], json!(true));
    assert_eq!(s.hamta(SESSION, &gammal).await.kropp["inloggad"], json!(false));
    assert!(!fil.exists());
    assert_eq!(s.logga_in("anna", "ett-nytt-losenord").await.status, StatusCode::OK);
    inget_losenord_i_loggen(&s, "aterstall_losenord").await;

    // Koden gäller en gång, och gissningar bromsas
    for _ in 0..5 {
        assert_eq!(s.skicka(ATERSTALL, "", nytt(kod, "anna", "ett-tredje-losenord")).await.status, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(s.skicka(ATERSTALL, "", nytt(kod, "anna", "ett-tredje-losenord")).await.status, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn den_som_flyttats_utan_losenord_kan_valja_ett() {
    let s = Server::ny(true).await;
    let c = s.skicka(SETUP, "", anna()).await.cookie();
    s.skicka("/api/v1/companies", &c, foretaget(1)).await;
    let mut tx = s.db.begin_handelse(&ForetagCtx::new(1, Actor::new(1, "anna", "test")), "test").await.unwrap();
    sqlx::query("UPDATE anvandare SET losenord_hash = '' WHERE id = 1").execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(s.logga_in("anna", "").await.status, StatusCode::UNAUTHORIZED, "ett tomt lösenord släpper inte in någon");

    let svar = s.anropa(Method::POST, KOD, &[("origin", HAR)], None).await;
    let text = std::fs::read_to_string(svar.kropp["fil"].as_str().unwrap()).unwrap();
    let kod = text.lines().find_map(|r| r.strip_prefix("    ")).unwrap();
    let nytt = json!({ "kod": kod, "anvandarnamn": "anna", "losenord": "ett-nytt-losenord" });
    assert_eq!(s.skicka(ATERSTALL, "", nytt).await.status, StatusCode::OK);
    assert_eq!(s.logga_in("anna", "ett-nytt-losenord").await.status, StatusCode::OK);
}

#[tokio::test]
async fn pa_en_server_gar_losenord_inte_att_aterstalla_over_natet() {
    let s = Server::ny(false).await;
    assert_eq!(s.hamta(SESSION, "").await.kropp["kan_aterstalla"], json!(false));
    assert_eq!(s.anropa(Method::POST, KOD, &[("origin", HAR)], None).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(std::fs::read_dir(s._dir.path()).unwrap().filter(|f| f.as_ref().unwrap().file_name() == "aterstall-losenord.txt").count(), 0);
}

#[tokio::test]
async fn administratoren_valjer_vilka_som_har_tillgang() {
    let s = Server::ny(true).await;
    let anna_c = s.skicka(SETUP, "", anna()).await.cookie();
    let ett = s.skicka("/api/v1/companies", &anna_c, foretaget(1)).await.kropp["id"].as_i64().unwrap();
    let tva = s.skicka("/api/v1/companies", &anna_c, foretaget(1)).await.kropp["id"].as_i64().unwrap();
    let bas = format!("/api/v1/companies/{ett}");
    let medlemmar = format!("{bas}/members");
    let med = async |metod: Method, adress: &str, c: &str, kropp: Option<Value>| {
        s.anropa(metod, adress, &[("origin", HAR), ("cookie", c)], kropp).await
    };

    // Någon som inte finns skapas bara om man ber om det
    let befintlig = json!({ "anvandarnamn": "bo", "roll": "las" });
    assert_eq!(s.skicka(&medlemmar, &anna_c, befintlig.clone()).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(s.skicka(&medlemmar, &anna_c, json!({ "anvandarnamn": "bo", "roll": "kung", "ny": true })).await.status, StatusCode::BAD_REQUEST);
    let svar = s.skicka(&medlemmar, &anna_c, json!({ "anvandarnamn": "bo", "namn": "Bo", "roll": "las", "ny": true })).await;
    assert_eq!(svar.status, StatusCode::CREATED, "{}", svar.kropp);
    let (bo, losenord) = (svar.kropp["anvandare_id"].as_i64().unwrap(), svar.kropp["losenord"].as_str().unwrap());
    for ny in [true, false] {
        let igen = json!({ "anvandarnamn": "bo", "roll": "admin", "ny": ny });
        assert_eq!(s.skicka(&medlemmar, &anna_c, igen).await.status, StatusCode::CONFLICT, "ny={ny}");
    }
    let bos = format!("{medlemmar}/{bo}");

    // Bara läsa, bara i det ena företaget
    let bo_c = s.logga_in("bo", losenord).await.cookie();
    let ver = format!("{bas}/vouchers");
    assert_eq!(s.hamta(&bas, &bo_c).await.status, StatusCode::OK);
    assert_eq!(s.hamta(&format!("/api/v1/companies/{tva}"), &bo_c).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(s.skicka(&ver, &bo_c, verifikation()).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(s.hamta(&medlemmar, &bo_c).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(med(Method::PUT, &bos, &bo_c, Some(json!({ "roll": "admin" }))).await.status, StatusCode::UNAUTHORIZED);

    // Gäller direkt i den session som redan är öppen
    assert_eq!(med(Method::PUT, &bos, &anna_c, Some(json!({ "roll": "skriv" }))).await.kropp["roll"], "skriv");
    assert_eq!(s.skicka(&ver, &bo_c, verifikation()).await.status, StatusCode::CREATED);
    assert_eq!(s.hamta(&medlemmar, &bo_c).await.status, StatusCode::UNAUTHORIZED);

    // En nyckel får aldrig ge mer än användaren har kvar
    let ctx = ForetagCtx::new(ett, Actor::new(bo, "bo", "test"));
    let (_, las) = foretag::skapa_api_nyckel(&s.db, &ctx, "läs", &["las".into()]).await.unwrap();
    let (_, skriv) = foretag::skapa_api_nyckel(&s.db, &ctx, "skriv", &["skriv".into()]).await.unwrap();
    let nyckel = async |n: &str| s.anropa(Method::GET, &bas, &[("authorization", &format!("Bearer {n}"))], None).await.status;
    med(Method::PUT, &bos, &anna_c, Some(json!({ "roll": "las" }))).await;
    assert_eq!((nyckel(&las).await, nyckel(&skriv).await), (StatusCode::OK, StatusCode::UNAUTHORIZED));

    // Den sista administratören går inte att ta bort eller nedgradera
    let annas = format!("{medlemmar}/1");
    assert_eq!(med(Method::DELETE, &annas, &anna_c, None).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(med(Method::PUT, &annas, &anna_c, Some(json!({ "roll": "las" }))).await.status, StatusCode::BAD_REQUEST);
    let lista = s.hamta(&medlemmar, &anna_c).await.kropp;
    assert_eq!(lista, json!([
        { "anvandare_id": 1, "anvandarnamn": "anna", "namn": "Anna", "roll": "admin", "du": true },
        { "anvandare_id": bo, "anvandarnamn": "bo", "namn": "Bo", "roll": "las", "du": false },
    ]));

    assert_eq!(med(Method::DELETE, &bos, &anna_c, None).await.status, StatusCode::NO_CONTENT);
    assert_eq!(med(Method::DELETE, &bos, &anna_c, None).await.status, StatusCode::NOT_FOUND);
    assert_eq!(s.hamta(&bas, &bo_c).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(nyckel(&las).await, StatusCode::UNAUTHORIZED);
    // Användaren finns kvar och kan läggas till igen
    assert_eq!(s.hamta(SESSION, &bo_c).await.kropp["foretag"], json!([]));
    let svar = s.skicka(&medlemmar, &anna_c, befintlig).await;
    assert_eq!((svar.status, svar.kropp.get("losenord")), (StatusCode::CREATED, None));

    let logg: Vec<String> = sqlx::query_scalar("SELECT kommando FROM handelse WHERE foretag_id = ? AND kommando LIKE '%anvandare%' ORDER BY id")
        .bind(ett).fetch_all(s.db.pool()).await.unwrap();
    assert_eq!(logg, ["lagg_till_anvandare", "andra_anvandares_tillgang", "andra_anvandares_tillgang", "ta_bort_anvandares_tillgang", "lagg_till_anvandare"]);
    let hemligt: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM andring WHERE falt LIKE '%argon2%' OR falt LIKE '%' || ? || '%'")
        .bind(losenord).fetch_one(s.db.pool()).await.unwrap();
    assert_eq!(hemligt.0, 0);
}

#[tokio::test]
async fn api_nycklar_skapas_visas_en_gang_och_aterkallas() {
    let s = Server::ny(true).await;
    let c = s.skicka(SETUP, "", anna()).await.cookie();
    let ett = s.skicka("/api/v1/companies", &c, foretaget(1)).await.kropp["id"].as_i64().unwrap();
    let tva = s.skicka("/api/v1/companies", &c, foretaget(1)).await.kropp["id"].as_i64().unwrap();
    let bas = format!("/api/v1/companies/{ett}");
    let nycklar = format!("{bas}/api-keys");
    for fel in [json!({ "namn": " ", "roll": "las" }), json!({ "namn": "x", "roll": "allt" })] {
        assert_eq!(s.skicka(&nycklar, &c, fel).await.status, StatusCode::BAD_REQUEST);
    }
    let ny = s.skicka(&nycklar, &c, json!({ "namn": "Kassan", "roll": "skriv" })).await;
    assert_eq!(ny.status, StatusCode::CREATED, "{}", ny.kropp);
    let nyckel = ny.kropp["nyckel"].as_str().unwrap();
    let auth = format!("Bearer {nyckel}");
    let med = async |metod: Method, adress: &str, kropp: Option<Value>| s.anropa(metod, adress, &[("authorization", &auth)], kropp).await;

    let lista = s.hamta(&nycklar, &c).await.kropp;
    assert_eq!((&lista[0]["namn"], &lista[0]["ratter"], &lista[0]["senast_anvand"]), (&json!("Kassan"), &json!(["las", "forslag", "skriv"]), &Value::Null));
    assert!(nyckel.starts_with(lista[0]["prefix"].as_str().unwrap()));
    assert!(!lista.to_string().contains(nyckel) && !lista.to_string().contains(&hash_token(nyckel)));

    // Bara det valda företaget och de valda rättigheterna
    let fore: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM andring").fetch_one(s.db.pool()).await.unwrap();
    assert_eq!(med(Method::GET, &bas, None).await.status, StatusCode::OK);
    let efter: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM andring").fetch_one(s.db.pool()).await.unwrap();
    assert_eq!(fore, efter, "att nyckeln används är ingen ändring");
    assert_eq!(med(Method::GET, &format!("/api/v1/companies/{tva}"), None).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(med(Method::GET, &nycklar, None).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(med(Method::POST, &format!("{bas}/vouchers"), Some(verifikation())).await.status, StatusCode::CREATED);
    assert!(s.hamta(&nycklar, &c).await.kropp[0]["senast_anvand"].is_string());

    let en = |bas: &str| format!("{bas}/api-keys/{}", ny.kropp["id"]);
    let ta_bort = async |adress: String| s.anropa(Method::DELETE, &adress, &[("origin", HAR), ("cookie", &c)], None).await.status;
    assert_eq!(ta_bort(en(&format!("/api/v1/companies/{tva}"))).await, StatusCode::NOT_FOUND, "ett annat företags nyckel");
    assert_eq!(ta_bort(en(&bas)).await, StatusCode::NO_CONTENT);
    assert_eq!(ta_bort(en(&bas)).await, StatusCode::NOT_FOUND);
    assert_eq!(med(Method::GET, &bas, None).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(s.hamta(&nycklar, &c).await.kropp, json!([]));
    // Resten av nyckeln får inte ändras utanför en händelse
    assert!(sqlx::query("UPDATE api_nyckel SET aktiv = 1").execute(s.db.pool()).await.is_err());
}

#[tokio::test]
async fn en_server_godtar_bara_sitt_eget_namn_och_krypterat() {
    let s = Server::ny(false).await;
    foretag::skapa_anvandare(&s.db, "anna", "Anna", "", "ett-langt-losenord").await.unwrap();
    let prova = async |host: &str, origin: &str, proto: Option<&str>| {
        let mut req = Request::builder().method(Method::POST).uri(SESSION).header(header::HOST, host).header(header::ORIGIN, origin)
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(p) = proto {
            req = req.header("x-forwarded-proto", p);
        }
        let kropp = json!({ "anvandarnamn": "anna", "losenord": "ett-langt-losenord" }).to_string();
        s.app.clone().oneshot(req.body(Body::from(kropp)).unwrap()).await.unwrap().status()
    };
    let https = Some("https");
    assert_eq!(prova("bok.example.se", "https://bok.example.se", https).await, StatusCode::OK);
    assert_eq!(prova("BOK.example.se:8443", "https://bok.example.se:8443", None).await, StatusCode::OK);
    assert_eq!(prova("127.0.0.1:8100", HAR, None).await, StatusCode::OK, "på serverns egen dator");
    for (host, origin, proto) in [
        ("bok.example.se", "https://bok.example.se", Some("http")),
        ("bok.example.se", "http://bok.example.se", https),
        ("bok.example.se", "https://annan.example.se", https),
        ("bok.example.se", HAR, https),
        ("annan.example.se", "https://annan.example.se", https),
        ("bok.example.se.annan.se", "https://bok.example.se.annan.se", https),
        ("192.168.1.10:8100", "http://192.168.1.10:8100", None),
    ] {
        assert_eq!(prova(host, origin, proto).await, StatusCode::FORBIDDEN, "{host} {origin} {proto:?}");
    }
    // Utan inställt namn nås servern inte alls utifrån
    let lokal = Server::ny(true).await;
    let svar = lokal.anropa(Method::GET, "/", &[("host", "bok.example.se")], None).await;
    assert_eq!(svar.status, StatusCode::FORBIDDEN);
}
