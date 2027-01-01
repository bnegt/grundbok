//! Tester för plugininstallation, uppdatering och borttagning mot lokal låtsasserver för GitHub (#313).

use std::collections::HashMap;
use std::io::{Cursor, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use grundbok_core::auth::hash_token;
use grundbok_core::foretag::{self, NyttForetag};
use grundbok_core::modul::ModulRegistry;
use grundbok_core::{Bolagsform, Db, FileStore, Metod};
use grundbok_server::events::EventBus;
use grundbok_server::losenord::Aterstallning;
use grundbok_server::plugin::installera::{self, GitHubKalla};
use grundbok_server::start::Avslut;
use grundbok_server::{build_router, AppState};
use serde_json::json;
use sha2::{Digest, Sha256};
use tower::ServiceExt;
use zip::write::SimpleFileOptions;

enum MockSvar {
    Ok(Vec<u8>),
    Redirect(String),
    Avbruten,
}

/// Startar en lokal låtsas-GitHub-server på `127.0.0.1:0`.
fn mock_github(svar: HashMap<String, MockSvar>) -> (String, Arc<Mutex<HashMap<String, MockSvar>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let delad = Arc::new(Mutex::new(svar));
    let k = delad.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut s = stream;
            let mut buf = [0u8; 4096];
            let Ok(n) = s.read(&mut buf) else { continue };
            let req = String::from_utf8_lossy(&buf[..n]);
            let path = req.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/");
            let map = k.lock().unwrap();
            match map.get(path) {
                Some(MockSvar::Ok(body)) => {
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = s.write_all(head.as_bytes());
                    let _ = s.write_all(body);
                }
                Some(MockSvar::Redirect(loc)) => {
                    let head = format!("HTTP/1.1 302 Found\r\nLocation: {loc}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    let _ = s.write_all(head.as_bytes());
                }
                Some(MockSvar::Avbruten) => {
                    // Anger Content-Length: 1000 men stänger anslutningen efter 5 byte
                    let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\nConnection: close\r\n\r\n12345");
                }
                None => {
                    let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                }
            }
        }
    });
    (format!("http://{addr}"), delad)
}

fn bygg_zip(filer: &[(&str, &[u8], Option<u32>)]) -> Vec<u8> {
    let mut cur = Cursor::new(Vec::new());
    {
        let mut w = zip::ZipWriter::new(&mut cur);
        for (namn, innehall, mode) in filer {
            let mut opts = SimpleFileOptions::default();
            if let Some(m) = mode {
                opts = opts.unix_permissions(*m);
            }
            w.start_file(*namn, opts).unwrap();
            w.write_all(innehall).unwrap();
        }
        w.finish().unwrap();
    }
    cur.into_inner()
}

fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

fn kalla_for(bas: &str) -> GitHubKalla {
    GitHubKalla {
        api_bas: bas.to_string(),
        tillatna_vardar: vec!["127.0.0.1".to_string()],
        kraver_https: false,
        max_zip_bytes: 1024 * 1024,
        max_uppackad_bytes: 2 * 1024 * 1024,
        grundbok_version: "0.1.2".to_string(),
        system: "linux-x86_64".to_string(),
        github_token: None,
    }
}

fn manifest_json(namn: &str, version: &str, ratter: &[&str], minst_grundbok: &str, sha: &str) -> Vec<u8> {
    json!({
        "namn": namn,
        "titel": "Grundbok Lön",
        "version": version,
        "protokoll": 1,
        "minst_grundbok": minst_grundbok,
        "ratter": ratter,
        "former": ["ab"],
        "system": {
            "linux-x86_64": {
                "fil": "plugin-linux.zip",
                "startprogram": "run.sh",
                "sha256": sha
            }
        }
    })
    .to_string()
    .into_bytes()
}

#[allow(clippy::too_many_arguments)]
fn satt_release(
    svar: &mut HashMap<String, MockSvar>,
    bas: &str,
    agare: &str,
    projekt: &str,
    repo_id: u64,
    manifest: Vec<u8>,
    zip_svar: MockSvar,
    zip_size: u64,
) {
    svar.insert(format!("/repos/{agare}/{projekt}"), MockSvar::Ok(json!({ "id": repo_id }).to_string().into_bytes()));
    svar.insert(
        format!("/repos/{agare}/{projekt}/releases/latest"),
        MockSvar::Ok(
            json!({
                "assets": [
                    { "name": "grundbok-plugin.json", "browser_download_url": format!("{bas}/dl/manifest.json"), "size": manifest.len() },
                    { "name": "plugin-linux.zip", "browser_download_url": format!("{bas}/dl/plugin.zip"), "size": zip_size }
                ]
            })
            .to_string()
            .into_bytes(),
        ),
    );
    svar.insert("/dl/manifest.json".to_string(), MockSvar::Ok(manifest));
    svar.insert("/dl/plugin.zip".to_string(), zip_svar);
}

#[tokio::test]
async fn installera_uppdatera_med_databackup_och_ta_bort_fungerar() {
    let zip1 = bygg_zip(&[("run.sh", b"#!/bin/sh\necho v1\n", Some(0o755))]);
    let sha1 = sha256_hex(&zip1);
    let (bas, delad) = mock_github(HashMap::new());
    {
        let mut m = delad.lock().unwrap();
        satt_release(
            &mut m,
            &bas,
            "bnegt",
            "grundbok_lon",
            4242,
            manifest_json("grundbok_lon", "1.0.0", &["las", "skriv"], "0.1.0", &sha1),
            MockSvar::Ok(zip1.clone()),
            zip1.len() as u64,
        );
    }

    let tmp = tempfile::tempdir().unwrap();
    let kalla = kalla_for(&bas);

    // 1. Förhandsvisning (laddar inte ner zip)
    let forhand = installera::granska_release(&kalla, "https://github.com/bnegt/grundbok_lon").await.unwrap();
    assert!(forhand.officiell);
    assert_eq!(forhand.github_repo_id, 4242);
    assert!(forhand.varning.contains("läsa dina filer"));

    // 2. Installera officiellt plugin utan extra tredjepartsbekräftelse
    let inst = installera::installera(tmp.path(), &kalla, "bnegt/grundbok_lon", false).await.unwrap();
    assert_eq!(inst.version, "1.0.0");
    assert!(tmp.path().join("plugins/grundbok_lon/1.0.0/run.sh").is_file());
    let data_fil = tmp.path().join("plugins/grundbok_lon/data/lon.db");
    std::fs::write(&data_fil, b"viktig data").unwrap();

    // 3. Uppdatera till 1.1.0 -> data säkerhetskopieras före uppdatering
    let zip2 = bygg_zip(&[("run.sh", b"#!/bin/sh\necho v2\n", Some(0o755))]);
    let sha2 = sha256_hex(&zip2);
    {
        let mut m = delad.lock().unwrap();
        satt_release(
            &mut m,
            &bas,
            "bnegt",
            "grundbok_lon",
            4242,
            manifest_json("grundbok_lon", "1.1.0", &["las", "skriv"], "0.1.0", &sha2),
            MockSvar::Ok(zip2.clone()),
            zip2.len() as u64,
        );
    }
    let uppd = installera::uppdatera(tmp.path(), &kalla, "grundbok_lon").await.unwrap();
    assert_eq!(uppd.version, "1.1.0");
    assert_eq!(uppd.tidigare_version.as_deref(), Some("1.0.0"));
    assert_eq!(std::fs::read(tmp.path().join("plugins/grundbok_lon/data-backup-1.0.0/lon.db")).unwrap(), b"viktig data");

    // 4. Övertaget projektnamn (nytt github_repo_id) nekas vid uppdatering
    {
        let mut m = delad.lock().unwrap();
        satt_release(
            &mut m,
            &bas,
            "bnegt",
            "grundbok_lon",
            9999,
            manifest_json("grundbok_lon", "1.2.0", &["las", "skriv"], "0.1.0", &sha2),
            MockSvar::Ok(zip2.clone()),
            zip2.len() as u64,
        );
    }
    let fel_id = installera::uppdatera(tmp.path(), &kalla, "grundbok_lon").await.unwrap_err().to_string();
    assert!(fel_id.contains("bytt id"), "{fel_id}");

    // 5. Ta bort utan ta_bort_data behåller data/
    installera::ta_bort(tmp.path(), "grundbok_lon", false).unwrap();
    assert!(installera::lista(tmp.path()).unwrap().is_empty());
    assert!(data_fil.is_file(), "data ska finnas kvar efter borttagning");
}

#[tokio::test]
async fn sakerhetskontroller_nekar_fel_sha_skadlig_zip_omdirigering_admin_och_gammal_grundbok() {
    let (bas, delad) = mock_github(HashMap::new());
    let tmp = tempfile::tempdir().unwrap();
    let mut kalla = kalla_for(&bas);

    // 1. Tredjepartsplugin utan bekräftelse nekas
    let ok_zip = bygg_zip(&[("run.sh", b"ok", Some(0o755))]);
    let ok_sha = sha256_hex(&ok_zip);
    {
        let mut m = delad.lock().unwrap();
        satt_release(&mut m, &bas, "annan", "mitt_plugin", 101, manifest_json("mitt_plugin", "1.0.0", &["las"], "0.1.0", &ok_sha), MockSvar::Ok(ok_zip.clone()), ok_zip.len() as u64);
    }
    assert!(installera::installera(tmp.path(), &kalla, "annan/mitt_plugin", false).await.is_err());

    // 2. Fel kontrollsumma nekas
    {
        let mut m = delad.lock().unwrap();
        satt_release(&mut m, &bas, "bnegt", "fel_sha", 102, manifest_json("fel_sha", "1.0.0", &["las"], "0.1.0", &"0".repeat(64)), MockSvar::Ok(ok_zip.clone()), ok_zip.len() as u64);
    }
    assert!(installera::installera(tmp.path(), &kalla, "bnegt/fel_sha", false).await.unwrap_err().to_string().contains("SHA-256"));

    // 3. Skadlig zip med ../ sökväg nekas
    let ond_zip = bygg_zip(&[("../evil.txt", b"nej", None), ("run.sh", b"ok", Some(0o755))]);
    {
        let mut m = delad.lock().unwrap();
        satt_release(&mut m, &bas, "bnegt", "ond_zip", 103, manifest_json("ond_zip", "1.0.0", &["las"], "0.1.0", &sha256_hex(&ond_zip)), MockSvar::Ok(ond_zip.clone()), ond_zip.len() as u64);
    }
    assert!(installera::installera(tmp.path(), &kalla, "bnegt/ond_zip", false).await.unwrap_err().to_string().contains("otillåten sökväg"));

    // 4. Symlink i zip nekas
    let sym_zip = {
        let mut cur = Cursor::new(Vec::new());
        {
            let mut w = zip::ZipWriter::new(&mut cur);
            w.add_symlink("lank", "/etc/passwd", SimpleFileOptions::default()).unwrap();
            w.start_file("run.sh", SimpleFileOptions::default().unix_permissions(0o755)).unwrap();
            w.write_all(b"ok").unwrap();
            w.finish().unwrap();
        }
        cur.into_inner()
    };
    {
        let mut m = delad.lock().unwrap();
        satt_release(&mut m, &bas, "bnegt", "sym_zip", 104, manifest_json("sym_zip", "1.0.0", &["las"], "0.1.0", &sha256_hex(&sym_zip)), MockSvar::Ok(sym_zip.clone()), sym_zip.len() as u64);
    }
    assert!(installera::installera(tmp.path(), &kalla, "bnegt/sym_zip", false).await.unwrap_err().to_string().contains("symbolisk länk"));

    // 5. Omdirigering till annan webbplats nekas
    {
        let mut m = delad.lock().unwrap();
        satt_release(&mut m, &bas, "bnegt", "redir", 105, manifest_json("redir", "1.0.0", &["las"], "0.1.0", &ok_sha), MockSvar::Redirect("https://ond.example.com/p.zip".into()), ok_zip.len() as u64);
    }
    assert!(installera::installera(tmp.path(), &kalla, "bnegt/redir", false).await.unwrap_err().to_string().contains("bara GitHubs adresser"));

    // 6. Avbruten hämtning nekas och lämnar inget installerat
    {
        let mut m = delad.lock().unwrap();
        satt_release(&mut m, &bas, "bnegt", "avbruten", 106, manifest_json("avbruten", "1.0.0", &["las"], "0.1.0", &ok_sha), MockSvar::Avbruten, 1000);
    }
    assert!(installera::installera(tmp.path(), &kalla, "bnegt/avbruten", false).await.is_err());
    assert!(!tmp.path().join("plugins/avbruten/installerat.json").exists());

    // 7. admin i manifestet nekas
    {
        let mut m = delad.lock().unwrap();
        satt_release(&mut m, &bas, "bnegt", "admin_p", 107, manifest_json("admin_p", "1.0.0", &["las", "admin"], "0.1.0", &ok_sha), MockSvar::Ok(ok_zip.clone()), ok_zip.len() as u64);
    }
    assert!(installera::installera(tmp.path(), &kalla, "bnegt/admin_p", false).await.unwrap_err().to_string().contains("admin"));

    // 8. För gammalt Grundbok nekas
    {
        let mut m = delad.lock().unwrap();
        satt_release(&mut m, &bas, "bnegt", "ny_krav", 108, manifest_json("ny_krav", "1.0.0", &["las"], "9.0.0", &ok_sha), MockSvar::Ok(ok_zip.clone()), ok_zip.len() as u64);
    }
    assert!(installera::installera(tmp.path(), &kalla, "bnegt/ny_krav", false).await.unwrap_err().to_string().contains("minst Grundbok"));

    // 9. För stor fil nekas
    kalla.max_zip_bytes = 50;
    {
        let mut m = delad.lock().unwrap();
        satt_release(&mut m, &bas, "bnegt", "stor_fil", 109, manifest_json("stor_fil", "1.0.0", &["las"], "0.1.0", &ok_sha), MockSvar::Ok(ok_zip.clone()), ok_zip.len() as u64);
    }
    assert!(installera::installera(tmp.path(), &kalla, "bnegt/stor_fil", false).await.unwrap_err().to_string().contains("för stor"));
}

#[tokio::test]
async fn foretagsadmin_pa_server_nekas_installera_plugin_via_http() {
    let db = Db::connect_memory().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::new(dir.path().join("filer")).unwrap();
    let uid = foretag::skapa_anvandare(&db, "admin", "Admin", "a@example.se", "hemligt123").await.unwrap();
    let f = foretag::skapa_foretag(
        &db,
        uid,
        NyttForetag {
            namn: "Server AB".into(),
            orgnr: "559111-3130".into(),
            form: Bolagsform::Ab,
            metod: Metod::Faktura,
            momsregistrerad: true,
            momsperiod: Some("kvartal".into()),
            ar_borjar: Some(1),
        },
    )
    .await
    .unwrap();
    let ctx = grundbok_core::ForetagCtx::new(f.id, grundbok_core::Actor::new(uid, "admin", "test"));
    let (_, nyckel) = foretag::skapa_api_nyckel(&db, &ctx, "test", &["admin".to_string()]).await.unwrap();

    // Serverläge: Avslut::default() (avslut.gar() == false)
    let app = build_router(Arc::new(AppState {
        db,
        store,
        moduler: ModulRegistry::new(),
        events: EventBus::new(),
        service_token_hash: hash_token("srv"),
        local_mode: true,
        servernamn: Vec::new(),
        sessioner: Default::default(),
        avslut: Avslut::default(),
        aterstallning: Aterstallning::i_katalog(dir.path()),
        plugins: Default::default(),
    }));

    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/plugins/preview")
                .header("Authorization", format!("Bearer {nyckel}"))
                .header("Content-Type", "application/json")
                .body(Body::from(r#"{"repo":"bnegt/grundbok_lon"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}
