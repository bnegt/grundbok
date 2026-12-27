use std::sync::Arc;

use grundbok_core::foretag::{self, NyttForetag};
use grundbok_core::modul::{self, DomanHandelse, HandelseArtikelRad, ModulRegistry};
use grundbok_core::{Actor, Bolagsform, Db, ForetagCtx, Metod};
use grundbok_mod_lager::{self as lager, LagerModul};

#[tokio::test]
async fn lagermodul_reagerar_pa_utfardad_och_krediterad_faktura() {
    let db = Db::connect_memory().await.unwrap();
    let uid = foretag::skapa_anvandare(&db, "olle", "Olle", "o@example.se", "hemligt123")
        .await
        .unwrap();
    let f = foretag::skapa_foretag(
        &db,
        uid,
        NyttForetag {
            namn: "Lager Test AB".into(),
            orgnr: "559333-4455".into(),
            form: Bolagsform::Ab,
            metod: Metod::Faktura,
            momsregistrerad: true,
            momsperiod: Some("ar".into()),
            ar_borjar: Some(1),
        },
    )
    .await
    .unwrap();
    let ctx = ForetagCtx::new(f.id, Actor::new(uid, "olle", "test"));

    // Registrera inbyggd lagermodul + en extern modul
    let mut reg = ModulRegistry::new();
    reg.registrera(Arc::new(LagerModul));
    reg.init_alla(&db).await.unwrap();

    modul::registrera_extern(
        &db,
        &ctx,
        "tidrapport",
        "1.0.0",
        "Extern tidrapportering",
        "http://127.0.0.1:8200",
    )
    .await
    .unwrap();

    let lista = reg.lista_for_foretag(&db, ctx.id()).await.unwrap();
    assert_eq!(lista.len(), 2);
    assert!(lista.iter().any(|m| m.namn == "lager" && m.slag == "inbyggd"));
    assert!(lista.iter().any(|m| m.namn == "tidrapport" && m.slag == "extern"));

    // Skapa lagerartikel med saldo 10
    let art = lager::skapa_artikel(&db, &ctx, "SKRUV-10", "Träskruv 10-pack", "st", 10, 2500)
        .await
        .unwrap();
    assert_eq!(art.saldo, 10);

    // Publicera faktura.utfardad med 3 st -> saldot dras automatiskt till 7
    reg.publicera(
        &db,
        &ctx,
        &DomanHandelse::FakturaUtfardad {
            faktura_id: 1,
            nummer: 1001,
            kredit: false,
            rader: vec![HandelseArtikelRad {
                extern_artikel_ref: "SKRUV-10".into(),
                stock_location: "".into(),
                antal_tusendelar: 3000,
            }],
        },
    )
    .await;

    let artiklar = lager::lista_artiklar(&db, ctx.id()).await.unwrap();
    assert_eq!(artiklar[0].saldo, 7);

    // Både artikeln och saldoändringen syns i ändringsloggen
    let logg: Vec<(String, String)> =
        sqlx::query_as("SELECT handling, falt FROM andring WHERE slag = 'LagerArtikel' ORDER BY id")
            .fetch_all(db.pool())
            .await
            .unwrap();
    assert_eq!(logg.len(), 2);
    assert_eq!(logg[0].0, "ny");
    assert!(logg[1].0 == "andrad" && logg[1].1.contains("[10,7]"), "{logg:?}");

    // Kreditfaktura på 1 st -> saldot återförs till 8
    reg.publicera(
        &db,
        &ctx,
        &DomanHandelse::FakturaUtfardad {
            faktura_id: 2,
            nummer: 1002,
            kredit: true,
            rader: vec![HandelseArtikelRad {
                extern_artikel_ref: "SKRUV-10".into(),
                stock_location: "".into(),
                antal_tusendelar: 1000,
            }],
        },
    )
    .await;

    let artiklar = lager::lista_artiklar(&db, ctx.id()).await.unwrap();
    assert_eq!(artiklar[0].saldo, 8);
}
