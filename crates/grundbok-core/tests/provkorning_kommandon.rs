//! En provkörning får aldrig spara något, oavsett kommando.

use grundbok_core::command::{execute, Command};
use grundbok_core::foretag::{self, NyttForetag};
use grundbok_core::modul::ModulRegistry;
use grundbok_core::{Actor, Bolagsform, Db, ForetagCtx, Metod};

#[tokio::test]
async fn kommando_utan_stod_for_provkorning_nekas_och_sparar_inget() {
    let db = Db::connect_memory().await.unwrap();
    let uid = foretag::skapa_anvandare(&db, "anna", "Anna Test", "anna@example.se", "hemligt123")
        .await
        .unwrap();
    let f = foretag::skapa_foretag(
        &db,
        uid,
        NyttForetag {
            namn: "Testfirma AB".to_string(),
            orgnr: "559123-4567".to_string(),
            form: Bolagsform::Ab,
            metod: Metod::Faktura,
            momsregistrerad: true,
            momsperiod: Some("ar".to_string()),
            ar_borjar: Some(1),
        },
    )
    .await
    .unwrap();
    let ctx = ForetagCtx::new(f.id, Actor::new(uid, "anna", "test"));
    let moduler = ModulRegistry::new();
    let antal = async || -> (i64,) {
        sqlx::query_as("SELECT (SELECT COUNT(*) FROM kund) + (SELECT COUNT(*) FROM webhook)")
            .fetch_one(db.pool())
            .await
            .unwrap()
    };

    let kommandon = [
        r#"{"command":"skapa_kund","payload":{"namn":"Kund AB","adress":"","ort":"","orgnr":""}}"#,
        r#"{"command":"registrera_webhook","payload":{"url":"https://example.com/h","handelser":["faktura.utfardad"],"hemlighet":"x"}}"#,
    ];
    for k in kommandon {
        let cmd: Command = serde_json::from_str(k).unwrap();
        let r = execute(&db, &moduler, &ctx, cmd, true).await;
        assert_eq!(antal().await.0, 0, "provkörningen sparade något: {k}");
        assert!(r.is_err(), "provkörning utan stöd ska nekas: {k}");
    }
    let cmd: Command = serde_json::from_str(kommandon[0]).unwrap();
    execute(&db, &moduler, &ctx, cmd, false).await.unwrap();
    assert_eq!(antal().await.0, 1);
}
