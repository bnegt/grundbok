//! Kundregistret som CSV: export, granskning, import och ångra.

use grundbok_core::command::{execute, Command};
use grundbok_core::faktura::Kund;
use grundbok_core::foretag::{self, NyttForetag};
use grundbok_core::kundfil::{exportera, granska, Kundgranskning};
use grundbok_core::modul::ModulRegistry;
use grundbok_core::{Actor, Bolagsform, Db, ForetagCtx, Metod};
use serde_json::{json, Value};

struct Miljo {
    db: Db,
    ctx: ForetagCtx,
    annat: ForetagCtx,
}

impl Miljo {
    async fn ny() -> Self {
        let db = Db::connect_memory().await.unwrap();
        let uid = foretag::skapa_anvandare(&db, "anna", "Anna", "", "ett-langt-losenord").await.unwrap();
        let mut ctx = Vec::new();
        for namn in ["Ett AB", "Två AB"] {
            let nytt = NyttForetag {
                namn: namn.into(),
                orgnr: String::new(),
                form: Bolagsform::Ab,
                metod: Metod::Faktura,
                momsregistrerad: true,
                momsperiod: None,
                ar_borjar: None,
            };
            let f = foretag::skapa_foretag(&db, uid, nytt).await.unwrap();
            ctx.push(ForetagCtx::new(f.id, Actor::new(uid, "anna", "test")));
        }
        let annat = ctx.pop().unwrap();
        Self { db, ctx: ctx.pop().unwrap(), annat }
    }

    async fn kor(&self, command: &str, payload: Value) -> grundbok_core::Result<(Value, Option<i64>)> {
        let cmd: Command = serde_json::from_value(json!({ "command": command, "payload": payload })).unwrap();
        let svar = execute(&self.db, &ModulRegistry::new(), &self.ctx, cmd, false).await?;
        Ok((svar.result, svar.handelse_id))
    }

    async fn granska(&self, csv: &str) -> Kundgranskning {
        granska(&self.db, self.ctx.id(), csv, None).await.unwrap()
    }

    /// Importerar allt som går, som webbklienten gör.
    async fn importera(&self, g: &Kundgranskning) -> grundbok_core::Result<(Value, Option<i64>)> {
        let kunder: Vec<Value> = g.rader.iter().filter(|r| r.fel.is_none()).map(|r| {
            let mut v = serde_json::to_value(&r.uppgifter).unwrap();
            v["kund_id"] = json!(r.kund_id);
            v
        }).collect();
        self.kor("importera_kunder", json!({ "kunder": kunder })).await
    }

    async fn kunder(&self) -> Vec<Kund> {
        sqlx::query_as("SELECT * FROM kund WHERE foretag_id = ? ORDER BY id").bind(self.ctx.id()).fetch_all(self.db.pool()).await.unwrap()
    }
}

const FIL: &str = "Kundnr;Kundnamn;Org.nr;E-postadress;Postadress;Postnr;Postort;Betalningsvillkor\r\n\
    1;Åkes Bygg AB;556000-0001;ake@example.se;Gatan 1;111 11;Örebro;20 dagar\r\n\
    2;Bo Ek;;;;;;\r\n\
    ;;;;;;;\r\n\
    3;;556000-0003;;;;;\r\n\
    4;Fel villkor;;;;;;snart\r\n\
    5;åkes  bygg ab;5560000001;;;;;\r\n";

#[tokio::test]
async fn en_fil_fran_ett_annat_program_granskas_importeras_och_angras() {
    let m = Miljo::ny().await;
    let g = m.granska(FIL).await;
    let vantat: Vec<(&str, usize)> = vec![("betalningsvillkor", 7), ("adress", 4), ("epost", 3), ("namn", 1), ("orgnr", 2), ("ort", 6), ("postnr", 5)];
    assert_eq!(g.kolumner, vantat.into_iter().map(|(n, i)| (n.to_string(), i)).collect());
    let fel: Vec<(usize, Option<&str>)> = g.rader.iter().map(|r| (r.rad, r.fel.as_deref())).collect();
    assert_eq!(fel, [
        (2, None),
        (3, None),
        (5, Some("Namnet saknas")),
        (6, Some("Betalningsvillkoret ”snart” är inte ett antal dagar")),
        (7, Some("Samma kund som på rad 2")),
    ]);
    assert!(m.kunder().await.is_empty(), "granskningen sparar inget");

    let (svar, handelse) = m.importera(&g).await.unwrap();
    assert_eq!(svar, json!({ "nya": 2, "andrade": 0 }));
    let k = m.kunder().await;
    assert_eq!((k[0].namn.as_str(), k[0].ort.as_str(), k[0].betalningsvillkor, k[0].aktiv), ("Åkes Bygg AB", "Örebro", Some(20), true));

    // Samma fil igen: inget nytt och inget att ändra
    let igen = m.granska(FIL).await;
    assert_eq!((igen.rader[0].kund_id, igen.rader[1].kund_id), (Some(k[0].id), Some(k[1].id)));
    assert!(igen.rader[0].andrar.is_empty() && igen.rader[1].andrar.is_empty());

    // Tomma celler tar inte bort det som finns
    let g = m.granska("Namn;Organisationsnummer;Ort;Adress\nÅke AB;16556000-0001;Kumla;\n").await;
    assert_eq!((g.rader[0].kund_id, g.rader[0].andrar.join(",")), (Some(k[0].id), "namn,ort".into()));
    let (_, andring) = m.importera(&g).await.unwrap();
    let nu = &m.kunder().await[0];
    assert_eq!((nu.namn.as_str(), nu.ort.as_str(), nu.adress.as_str()), ("Åke AB", "Kumla", "Gatan 1"));

    for h in [andring, handelse] {
        m.kor("angra_handelse", json!({ "handelse_id": h })).await.unwrap();
    }
    assert!(m.kunder().await.is_empty());
}

#[tokio::test]
async fn exporten_gar_att_importera_utan_att_nagot_forloras() {
    let m = Miljo::ny().await;
    let kunder = json!([
        { "namn": "=SUMMA(A1)", "orgnr": "556000-0001", "momsregnr": "SE556000000101", "referens": "'+46", "adress": "Gatan 1; uppgång \"B\"\nPlan 2",
          "postnr": "111 11", "ort": "Åre", "land": "Norge", "epost": "a@example.se", "betalningsvillkor": 0, "aktiv": false },
        { "namn": "'Apostrofen", "referens": "-" },
    ]);
    m.kor("importera_kunder", json!({ "kunder": kunder })).await.unwrap();
    let csv = String::from_utf8(exportera(&m.db, m.ctx.id()).await.unwrap()).unwrap();
    assert!(csv.starts_with("\u{feff}Namn;Organisationsnummer;"), "{csv}");
    assert!(csv.contains("'=SUMMA(A1)") && csv.contains(";'-;") && csv.contains("\n'Apostrofen;"), "{csv}");

    let g = m.granska(&csv).await;
    assert!(g.rader.iter().all(|r| r.kund_id.is_some() && r.andrar.is_empty() && r.fel.is_none()), "{:?}", g.rader);
    // Ett annat företags kunder räknas inte, och filen ger samma kunder där
    let dar = granska(&m.db, m.annat.id(), &csv, None).await.unwrap();
    assert!(dar.rader.iter().all(|r| r.kund_id.is_none()));
    let ny = |r: &grundbok_core::kundfil::GranskadKund| serde_json::to_value(&r.uppgifter).unwrap();
    let formeln = dar.rader.iter().map(ny).find(|k| k["namn"] == "=SUMMA(A1)").unwrap();
    for (falt, varde) in kunder[0].as_object().unwrap() {
        assert_eq!(&formeln[falt], varde, "{falt}");
    }
}

#[tokio::test]
async fn ett_fel_stoppar_hela_importen() {
    let m = Miljo::ny().await;
    let annans = grundbok_core::faktura::skapa_kund(&m.db, &m.annat, "Annans kund", "", "", "").await.unwrap().id;
    for trasig in [json!({ "namn": " " }), json!({ "kund_id": annans, "ort": "Ny" }), json!({ "namn": "X", "betalningsvillkor": -1 })] {
        let fel = m.kor("importera_kunder", json!({ "kunder": [{ "namn": "Hel" }, trasig] })).await;
        assert!(fel.is_err(), "{trasig}");
        assert!(m.kunder().await.is_empty(), "{trasig}");
    }
    assert!(m.kor("importera_kunder", json!({ "kunder": [] })).await.is_err());
}

#[tokio::test]
async fn utan_namnkolumn_far_man_valja_den() {
    let m = Miljo::ny().await;
    let fil = "Vem,Var\nBo,Lund\n";
    let g = m.granska(fil).await;
    assert!(g.rader.is_empty() && !g.kolumner.contains_key("namn"));
    assert_eq!((g.rubriker.join("|"), g.prov[0].join("|")), ("Vem|Var".into(), "Bo|Lund".into()));
    let valda = [("namn".to_string(), 0), ("ort".to_string(), 1)].into();
    let g = granska(&m.db, m.ctx.id(), fil, Some(valda)).await.unwrap();
    assert_eq!(g.rader[0].uppgifter.ort.as_deref(), Some("Lund"));
    for (fil, kolumner) in [("", None), (fil, Some([("hemligt".to_string(), 0)].into()))] {
        assert!(granska(&m.db, m.ctx.id(), fil, kolumner).await.is_err());
    }
}
