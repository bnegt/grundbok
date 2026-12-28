//! Offerter och följesedlar från utkast till faktura, med påhittade uppgifter.

use chrono::NaiveDate;
use grundbok_core::dokument::{self, Dokument, Dokumenttexter, Kalla, NyttDokument, UppdateraDokument};
use grundbok_core::faktura::{self, FakturaRad, NyFakturaRad, UppdateraKund};
use grundbok_core::foretag::{self, NyttForetag};
use grundbok_core::{Actor, Bolagsform, Db, ForetagCtx, Metod, Result};

fn dag(manad: u32, dag: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2025, manad, dag).unwrap()
}

fn rad(beskrivning: &str) -> NyFakturaRad {
    NyFakturaRad {
        beskrivning: beskrivning.into(),
        antal_tusendelar: 2000,
        enhet: "st".into(),
        apris_ore: 10_000,
        momssats: 25,
        extern_artikel_ref: "A-1".into(),
    }
}

struct Miljo {
    db: Db,
    ctx: ForetagCtx,
    annan: ForetagCtx,
    kund: i64,
}

async fn miljo() -> Miljo {
    let db = Db::connect_memory().await.unwrap();
    let uid = foretag::skapa_anvandare(&db, "eva", "Eva Test", "eva@example.se", "hemligt123").await.unwrap();
    let mut ctx = Vec::new();
    for orgnr in ["559111-2233", "559111-4455"] {
        let nytt = NyttForetag {
            namn: "Dokumentbolaget".into(),
            orgnr: orgnr.into(),
            form: Bolagsform::Ab,
            metod: Metod::Faktura,
            momsregistrerad: true,
            momsperiod: Some("kvartal".into()),
            ar_borjar: Some(1),
        };
        let f = foretag::skapa_foretag(&db, uid, nytt).await.unwrap();
        ctx.push(ForetagCtx::new(f.id, Actor::new(uid, "eva", "test")));
    }
    let kund = faktura::skapa_kund(&db, &ctx[0], "Kund AB", "Gatan 1", "Orten", "").await.unwrap().id;
    let annan = ctx.pop().unwrap();
    Miljo { db, ctx: ctx.pop().unwrap(), annan, kund }
}

impl Miljo {
    async fn utkast(&self, slag: &str) -> Result<Dokument> {
        let ny = NyttDokument {
            slag: slag.into(),
            kund_id: self.kund,
            datum: None,
            giltig_till: None,
            rader: vec![rad("Hylla"), rad("Skruv")],
            texter: Dokumenttexter {
                er_referens: "Kim".into(),
                markning: "Port 3".into(),
                meddelande: "Priserna gäller i en månad".into(),
                ..Default::default()
            },
        };
        dokument::skapa_utkast(&self.db, &self.ctx, &ny).await
    }

    async fn utfarda(&self, id: i64, datum: NaiveDate) -> Dokument {
        dokument::utfarda(&self.db, &self.ctx, id, Some(datum)).await.unwrap().0
    }

    async fn rader(&self, id: i64) -> Vec<String> {
        sqlx::query_scalar("SELECT beskrivning || extern_artikel_ref FROM dokumentrad WHERE dokument_id = ? ORDER BY id")
            .bind(id)
            .fetch_all(self.db.pool())
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn utkast_kan_andras_tills_det_har_ett_nummer() {
    let m = miljo().await;
    let andra = |id, a: UppdateraDokument| {
        let m = &m;
        async move { dokument::uppdatera_utkast(&m.db, &m.ctx, id, &a).await }
    };
    let u = m.utkast("offert").await.unwrap();
    assert_eq!((u.nummer, u.markning.as_str()), (None, "Port 3"));
    let ny = UppdateraDokument {
        datum: Some("2025-05-02".into()),
        giltig_till: Some("2025-05-20".into()),
        kolli: Some("2".into()),
        rader: Some(vec![rad("Bord")]),
        ..Default::default()
    };
    let u = andra(u.id, ny).await.unwrap();
    assert_eq!((u.kolli.as_str(), u.markning.as_str(), u.datum.as_deref()), ("2", "Port 3", Some("2025-05-02")));
    assert_eq!(m.rader(u.id).await, ["BordA-1"]);
    assert!(andra(u.id, UppdateraDokument { rader: Some(vec![]), ..Default::default() }).await.is_err());
    assert!(andra(u.id, UppdateraDokument { datum: Some("2 maj".into()), ..Default::default() }).await.is_err());
    assert_eq!(m.rader(u.id).await.len(), 1, "ett nekat försök ändrar inget");
    assert!(dokument::uppdatera_utkast(&m.db, &m.annan, u.id, &UppdateraDokument::default()).await.is_err());

    // Utkastet tar inget nummer förrän det utfärdas
    let bort = m.utkast("offert").await.unwrap();
    dokument::ta_bort_utkast(&m.db, &m.ctx, bort.id).await.unwrap();
    assert!(dokument::utfarda(&m.db, &m.ctx, u.id, Some(dag(5, 21))).await.is_err(), "giltigheten har gått ut");
    let (klar, _) = dokument::utfarda(&m.db, &m.ctx, u.id, None).await.unwrap();
    assert_eq!((klar.nummer, klar.datum.as_deref(), klar.giltig_till.as_deref()), (Some(1), Some("2025-05-02"), Some("2025-05-20")));
    assert!(klar.kopia.is_some());

    assert!(andra(u.id, UppdateraDokument { kolli: Some("3".into()), ..Default::default() }).await.is_err());
    assert!(dokument::ta_bort_utkast(&m.db, &m.ctx, u.id).await.is_err());
    assert!(dokument::utfarda(&m.db, &m.ctx, u.id, None).await.is_err());

    let f = m.utkast("foljesedel").await.unwrap();
    assert!(andra(f.id, UppdateraDokument { giltig_till: Some("2025-06-01".into()), ..Default::default() }).await.is_err());
    assert_eq!(m.utfarda(f.id, dag(5, 3)).await.giltig_till, None);
}

#[tokio::test]
async fn offert_blir_foljesedel_och_faktura() {
    let m = miljo().await;
    let villkor = UppdateraKund { betalningsvillkor: Some(10), ..Default::default() };
    faktura::uppdatera_kund(&m.db, &m.ctx, m.kund, &villkor).await.unwrap();
    let svara = |id, svar| dokument::svara_pa_offert(&m.db, &m.ctx, id, svar);
    let fakturera = |id| dokument::till_faktura(&m.db, &m.ctx, id, None);
    let foljesedel = |kalla| dokument::gor_foljesedel(&m.db, &m.ctx, kalla);

    let offert = m.utkast("offert").await.unwrap();
    assert!(svara(offert.id, "ja").await.is_err(), "ett utkast har inte skickats");
    assert!(fakturera(offert.id).await.is_err());
    assert!(foljesedel(Kalla::Offert(offert.id)).await.is_err());
    assert_eq!(m.utfarda(offert.id, dag(5, 1)).await.giltig_till.as_deref(), Some("2025-05-31"));
    assert!(svara(offert.id, "kanske").await.is_err());
    assert_eq!(svara(offert.id, "nej").await.unwrap().svar, "nej");
    assert_eq!(svara(offert.id, "oppen").await.unwrap().svar, "");
    assert_eq!(svara(offert.id, "ja").await.unwrap().svar, "ja");

    let kopia = dokument::kopiera(&m.db, &m.ctx, offert.id).await.unwrap();
    assert_eq!((kopia.nummer, kopia.svar.as_str(), kopia.datum.as_deref()), (None, "", None));
    assert_eq!(m.rader(kopia.id).await, m.rader(offert.id).await);

    let f = foljesedel(Kalla::Offert(offert.id)).await.unwrap();
    assert_eq!((f.fran_id, f.markning.as_str(), f.meddelande.as_str()), (Some(offert.id), "Port 3", ""));
    assert!(svara(f.id, "ja").await.is_err());
    m.utfarda(f.id, dag(5, 9)).await;
    let faktura = fakturera(f.id).await.unwrap();
    assert_eq!((faktura.leveransdatum.as_deref(), faktura.betalningsvillkor), (Some("2025-05-09"), 10));
    assert_eq!(faktura.er_referens, "Kim");
    assert!(fakturera(f.id).await.is_err(), "samma leverans faktureras inte två gånger");
    // Tas utkastet bort går det att göra om
    faktura::ta_bort_utkast(&m.db, &m.ctx, faktura.id).await.unwrap();
    let faktura = fakturera(f.id).await.unwrap();
    let rader: Vec<FakturaRad> = sqlx::query_as("SELECT * FROM fakturarad WHERE faktura_id = ? ORDER BY id")
        .bind(faktura.id)
        .fetch_all(m.db.pool())
        .await
        .unwrap();
    assert_eq!((rader.len(), rader[0].extern_artikel_ref.as_str()), (2, "A-1"));

    let av_faktura = foljesedel(Kalla::Faktura(faktura.id)).await.unwrap();
    assert_eq!((av_faktura.faktura_id, m.rader(av_faktura.id).await.len()), (Some(faktura.id), 2));
    m.utfarda(av_faktura.id, dag(5, 10)).await;
    assert!(fakturera(av_faktura.id).await.is_err(), "den kommer från en faktura");
    assert!(dokument::gor_foljesedel(&m.db, &m.annan, Kalla::Faktura(faktura.id)).await.is_err());
    assert!(dokument::kopiera(&m.db, &m.annan, offert.id).await.is_err());
}

#[tokio::test]
async fn offertens_giltighet_foljer_mallen() {
    let m = miljo().await;
    let andring = foretag::UppdateraMall { offert_dagar: Some(10), ..Default::default() };
    foretag::uppdatera_mall(&m.db, &m.ctx, &andring).await.unwrap();
    let offert = m.utkast("offert").await.unwrap();
    assert_eq!(m.utfarda(offert.id, dag(5, 1)).await.giltig_till.as_deref(), Some("2025-05-11"));
}
