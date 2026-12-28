//! Ångrar händelser ur händelseloggen.
//!
//! Bara det som inte är bokfört återställs. Bokförda poster rättas i stället, och svaret är då ett
//! förslag på rätt kommando. Ångrat blir en ny händelse, så inget försvinner ur loggen, och den
//! kan i sin tur ångras. BFL-triggrarna gäller som vanligt och är sista skyddet.

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{FromRow, SqliteConnection};

use crate::command::Command;
use crate::ctx::ForetagCtx;
use crate::db::{Db, SkrivTx};
use crate::foretag;
use crate::loggning::{LoggTabell, TABELLER};
use crate::types::{idag, Bolagsform, Fel, Metod, Ore, Result};

/// Hur ett kommando ångras.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "satt", content = "orsak", rename_all = "snake_case")]
pub enum Angra {
    /// Raderna läggs tillbaka som de var, ur loggen.
    Aterstall,
    /// Kommandot körs igen med de gamla värdena, så att dess regler prövas på nytt.
    Kommando,
    /// Bokfört. Ångras inte, men kan rättas med ett annat kommando.
    Rattelse,
    /// Kan inte ångras, och varför.
    Nej(&'static str),
}

/// Händelser som inte är kommandon i katalogen, med behörigheten som krävs för att ångra dem.
const OVRIGA: &[(&str, &str, Angra)] = &[
    ("importera_bank", "skriv", Angra::Aterstall),
    ("spara_kolumnval", "skriv", Angra::Aterstall),
    ("ladda_upp_underlag", "skriv", Angra::Nej("En uppladdad fil tas inte bort. Markera den som bilaga i stället.")),
    ("skapa_foretag", "admin", Angra::Nej("Ett företag kan inte tas bort.")),
    ("skapa_anvandare", "admin", Angra::Nej("En användare kan inte tas bort.")),
    ("lagg_till_anvandare", "admin", Angra::Nej("Ta bort användarens tillgång i stället.")),
    ("andra_anvandares_tillgang", "admin", Angra::Nej("Ändra användarens tillgång igen i stället.")),
    ("ta_bort_anvandares_tillgang", "admin", Angra::Nej("Lägg till användaren igen i stället.")),
    ("byt_losenord", "admin", Angra::Nej("Ett lösenord kan inte återställas från loggen. Välj ett nytt.")),
    ("aterstall_losenord", "admin", Angra::Nej("Ett lösenord kan inte återställas från loggen. Välj ett nytt.")),
    ("aterkalla_api_nyckel", "admin", Angra::Nej("En återkallad nyckel kan inte användas igen. Skapa en ny.")),
    ("skapa_api_nyckel", "admin", Angra::Aterstall),
];

const ANVANDS: &str = "Posten hör ihop med något annat som har lagts till eller tagits bort.";

fn regel_for(kommando: &str) -> (&'static str, Angra) {
    if let Some(k) = Command::katalog().iter().find(|k| k.command == kommando) {
        return (k.kravd_ratt, k.angra);
    }
    OVRIGA
        .iter()
        .find(|(namn, ..)| *namn == kommando)
        .map_or(("skriv", Angra::Nej("Den här sortens händelse kan inte ångras.")), |(_, ratt, a)| (ratt, *a))
}

/// Om och hur en händelse kan ångras.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Bedomning {
    pub mojligt: bool,
    /// `aterstall`, `kommando`, `rattelse` eller `nej`.
    pub satt: String,
    /// Varför den inte kan ångras.
    pub orsak: Option<String>,
    /// Kommandon att köra i stället, eller det som körs när inställningen ångras.
    pub forslag: Vec<Value>,
}

impl Bedomning {
    fn ja(satt: &str, forslag: Vec<Value>) -> Self {
        Self { mojligt: true, satt: satt.into(), orsak: None, forslag }
    }

    fn nej(orsak: impl Into<String>) -> Self {
        Self { mojligt: false, satt: "nej".into(), orsak: Some(orsak.into()), forslag: Vec::new() }
    }

    fn rattelse(orsak: impl Into<String>, forslag: Vec<Value>) -> Self {
        Self { mojligt: false, satt: "rattelse".into(), orsak: Some(orsak.into()), forslag }
    }
}

#[derive(Debug, Clone, FromRow)]
struct Rad {
    id: i64,
    slag: String,
    objekt: i64,
    handling: String,
    falt: String,
    klass: Option<String>,
}

impl Rad {
    fn falt(&self) -> Result<Map<String, Value>> {
        Ok(serde_json::from_str(&self.falt)?)
    }

    fn tabell(&self) -> Result<&'static LoggTabell> {
        TABELLER
            .iter()
            .find(|t| t.slag == self.slag)
            .ok_or_else(|| Fel::konflikt(format!("{} kan inte ångras", self.slag)))
    }
}

/// Händelsen som ångrade `id`, om någon.
async fn angrad_av(conn: &mut SqliteConnection, id: i64) -> Result<Option<i64>> {
    let rad: Option<(i64,)> =
        sqlx::query_as("SELECT id FROM handelse WHERE angrar_id = ?").bind(id).fetch_optional(conn).await?;
    Ok(rad.map(|(id,)| id))
}

/// Den ursprungliga händelsen, när `id` är ett ångrande (av ett ångrande …).
async fn ursprung(conn: &mut SqliteConnection, mut id: i64) -> Result<i64> {
    loop {
        let (angrar,): (Option<i64>,) =
            sqlx::query_as("SELECT angrar_id FROM handelse WHERE id = ?").bind(id).fetch_one(&mut *conn).await?;
        match angrar {
            Some(foregaende) => id = foregaende,
            None => return Ok(id),
        }
    }
}

/// Den sista händelsen i kedjan av ångranden, och om `id` gäller efter den.
async fn kedjans_slut(conn: &mut SqliteConnection, mut id: i64) -> Result<(i64, bool)> {
    let mut galler = true;
    while let Some(nasta) = angrad_av(conn, id).await? {
        id = nasta;
        galler = !galler;
    }
    Ok((id, galler))
}

async fn kommando_for(conn: &mut SqliteConnection, foretag_id: i64, handelse_id: i64) -> Result<Option<String>> {
    let finns: Option<(i64,)> = sqlx::query_as("SELECT id FROM handelse WHERE id = ? AND foretag_id = ?")
        .bind(handelse_id)
        .bind(foretag_id)
        .fetch_optional(&mut *conn)
        .await?;
    if finns.is_none() {
        return Ok(None);
    }
    let forsta = ursprung(conn, handelse_id).await?;
    let (kommando,): (String,) =
        sqlx::query_as("SELECT kommando FROM handelse WHERE id = ?").bind(forsta).fetch_one(conn).await?;
    Ok(Some(kommando))
}

/// Behörigheten som krävs för att ångra händelsen: samma som för kommandot som ångras.
pub async fn kravd_ratt(db: &Db, foretag_id: i64, handelse_id: i64) -> Result<&'static str> {
    let mut conn = db.pool().acquire().await?;
    let kommando = kommando_for(&mut conn, foretag_id, handelse_id).await?;
    Ok(kommando.map_or("skriv", |k| regel_for(&k).0))
}

/// Avgör om händelsen kan ångras. För `aterstall` provas själva raderna först i [`angra`].
async fn bedom(conn: &mut SqliteConnection, foretag_id: i64, handelse_id: i64) -> Result<Bedomning> {
    let kommando = kommando_for(conn, foretag_id, handelse_id)
        .await?
        .ok_or_else(|| Fel::saknas(format!("Händelse {handelse_id} finns inte")))?;
    let (status,): (String,) =
        sqlx::query_as("SELECT status FROM handelse WHERE id = ?").bind(handelse_id).fetch_one(&mut *conn).await?;
    if status != "ok" {
        return Ok(Bedomning::nej("Kommandot genomfördes inte, så det finns inget att ångra."));
    }
    let (sista, galler) = kedjans_slut(conn, handelse_id).await?;
    if sista != handelse_id {
        return Ok(Bedomning::nej(if galler {
            format!("Händelsen har ångrats och gjorts om. Ångra händelse {sista} i stället.")
        } else {
            format!("Händelsen är redan ångrad, av händelse {sista}.")
        }));
    }
    let rader = rader(conn, handelse_id).await?;
    if rader.is_empty() {
        return Ok(Bedomning::nej("Händelsen ändrade inget."));
    }
    let (_, satt) = regel_for(&kommando);
    let bokfort = rader.iter().any(|r| r.klass.as_deref() == Some("bokfort"));
    match satt {
        Angra::Nej(orsak) => Ok(Bedomning::nej(orsak)),
        Angra::Rattelse => rattelse(conn, &kommando, &rader).await,
        _ if bokfort => Ok(Bedomning::nej("Händelsen innehåller bokförda poster.")),
        Angra::Aterstall => {
            if let Some(r) = rader.iter().find(|r| r.handling != "ny" && ej_aterstallbar(r)) {
                return Ok(Bedomning::nej(format!(
                    "{} går inte att återställa, eftersom det gamla värdet inte finns kvar i loggen.",
                    r.slag
                )));
            }
            Ok(Bedomning::ja("aterstall", Vec::new()))
        }
        Angra::Kommando => {
            for r in &rader {
                krav_oandrad(conn, r).await?;
            }
            if kommando == "satt_ingaende_balans" {
                // Hela balansen byts ut varje gång, så raderna går inte att jämföra en och en
                let sql = "SELECT DISTINCT handelse_id FROM andring WHERE slag = 'IngaendeBalans' AND foretag_id = ? AND handelse_id > ?";
                let senare = sqlx::query_as(sql).bind(foretag_id).bind(handelse_id).fetch_all(&mut *conn).await?;
                if let Some(id) = galler_fortfarande(conn, handelse_id, senare).await? {
                    let text = format!("Den ingående balansen har ändrats senare, av händelse {id}. Ångra den ändringen först.");
                    return Ok(Bedomning::nej(text));
                }
            }
            let forslag = json!({ "command": kommando, "payload": gamla_varden(&kommando, &rader)? });
            Ok(Bedomning::ja("kommando", vec![forslag]))
        }
    }
}

async fn rader(conn: &mut SqliteConnection, handelse_id: i64) -> Result<Vec<Rad>> {
    let sql = "SELECT id, slag, objekt, handling, falt, klass FROM andring WHERE handelse_id = ? ORDER BY id DESC";
    Ok(sqlx::query_as(sql).bind(handelse_id).fetch_all(conn).await?)
}

/// Hemligheter och rensade värden finns inte i loggen. De visas som objekt eller saknas helt.
fn ej_aterstallbar(r: &Rad) -> bool {
    let Ok(falt) = r.falt() else { return true };
    let dolt = |v: &Value| match v {
        Value::Array(par) => par.iter().any(Value::is_object),
        v => v.is_object(),
    };
    falt.is_empty() || falt.values().any(dolt)
}

/// Kommandona som rättar det händelsen bokförde.
async fn rattelse(conn: &mut SqliteConnection, kommando: &str, rader: &[Rad]) -> Result<Bedomning> {
    let objekt = |slag: &str| rader.iter().find(|r| r.slag == slag).map(|r| r.objekt);
    let kommandot = |namn: &str, payload: Value| vec![json!({ "command": namn, "payload": payload })];
    let bokford = "Händelsen är bokförd och kan inte ångras. Rätta den i stället.";
    let sarskilt = match kommando {
        "utfarda_faktura" => objekt("Faktura")
            .map(|id| kommandot("kreditera_faktura", json!({ "faktura_id": id, "datum": idag() }))),
        "bokfor_momsperiod" => {
            objekt("Momsperiod").map(|id| kommandot("aterkalla_momsperiod", json!({ "momsperiod_id": id })))
        }
        "avyttra_inventarie" => {
            objekt("Inventarie").map(|id| kommandot("angra_avyttring", json!({ "inventarie_id": id })))
        }
        // Avskrivningen ska vändas i samma år, inte i dag
        "bokfor_avskrivning_ef" | "bokfor_avskrivning_planenlig" => {
            let ar: Option<(i64,)> = sqlx::query_as(
                "SELECT v.ar_id FROM verifikation v WHERE v.id = ? \
                 AND NOT EXISTS (SELECT 1 FROM verifikation x WHERE x.rattar_id = v.id)",
            )
            .bind(objekt("Verifikation"))
            .fetch_optional(&mut *conn)
            .await?;
            ar.map(|(id,)| kommandot("angra_avskrivning", json!({ "ar_id": id })))
        }
        "bokfor_periodisering" => {
            let mut forslag = Vec::new();
            for r in rader.iter().filter(|r| r.slag == "Periodiseringsbokning" && r.handling == "ny") {
                let (kan,): (bool,) = sqlx::query_as(
                    "SELECT EXISTS (SELECT 1 FROM periodiseringsbokning b JOIN rakenskapsar a ON a.id = b.ar_id \
                     WHERE b.id = ? AND b.angrad = 0 AND a.stangt = 0)",
                )
                .bind(r.objekt)
                .fetch_one(&mut *conn)
                .await?;
                if kan {
                    forslag.extend(kommandot("angra_periodisering", json!({ "bokning_id": r.objekt })));
                }
            }
            (!forslag.is_empty()).then_some(forslag)
        }
        "ab_bokfor_bolagsskatt" => {
            let ar: Option<(i64,)> = sqlx::query_as(
                "SELECT v.ar_id FROM verifikation v JOIN rakenskapsar a ON a.id = v.ar_id WHERE v.id = ? AND a.stangt = 0 \
                 AND NOT EXISTS (SELECT 1 FROM verifikation x WHERE x.rattar_id = v.id)",
            )
            .bind(objekt("Verifikation"))
            .fetch_optional(&mut *conn)
            .await?;
            ar.map(|(id,)| kommandot("ab_ta_bort_bolagsskatt", json!({ "ar_id": id })))
        }
        _ => None,
    };
    if let Some(forslag) = sarskilt {
        return Ok(Bedomning::rattelse(bokford, forslag));
    }
    let mut forslag = Vec::new();
    let mut hinder = None;
    // Raderna kommer med den senaste först. Den ska också rättas först.
    for r in rader.iter().filter(|r| r.slag == "Verifikation" && r.handling == "ny") {
        let ver: crate::tjanst::Verifikation =
            sqlx::query_as("SELECT * FROM verifikation WHERE id = ?").bind(r.objekt).fetch_one(&mut *conn).await?;
        match crate::tjanst::kan_rattas_i(conn, &ver).await? {
            None => forslag.extend(kommandot("ratta_verifikation", json!({ "verifikation_id": ver.id }))),
            Some(orsak) => hinder = Some(orsak),
        }
    }
    Ok(match (forslag.is_empty(), hinder) {
        (false, _) => Bedomning::rattelse(bokford, forslag),
        (true, Some(orsak)) => Bedomning::nej(orsak),
        (true, None) => Bedomning::nej("Händelsen bokförde ingen verifikation som kan rättas."),
    })
}

/// Uppgifterna till kommandot som ställer tillbaka de gamla värdena.
fn gamla_varden(kommando: &str, rader: &[Rad]) -> Result<Value> {
    if kommando == "satt_ingaende_balans" {
        let mut ar_id = Value::Null;
        let mut poster = Vec::new();
        for r in rader {
            let falt = r.falt()?;
            ar_id = falt["ar_id"].clone();
            if r.handling == "bort" {
                poster.push(json!({ "konto": falt["konto_id"], "ore": falt["ore"] }));
            }
        }
        return Ok(json!({ "ar_id": ar_id, "rader": poster }));
    }
    const JA_NEJ: &[&str] = &["i_likvidation", "f_skatt", "momsregistrerad"];
    let mut ut = Map::new();
    for r in rader.iter().filter(|r| r.slag == "Foretag") {
        for (namn, par) in r.falt()? {
            let fore = &par[0];
            let fore = if JA_NEJ.contains(&namn.as_str()) { json!(fore.as_i64() == Some(1)) } else { fore.clone() };
            ut.insert(namn, fore);
        }
    }
    Ok(ut.into())
}

/// Ångrar en händelse. Vid en provkörning sparas inget, och svaret är en [`Bedomning`].
pub async fn angra(db: &Db, ctx: &ForetagCtx, handelse_id: i64, dry_run: bool) -> Result<Value> {
    let bedomning = {
        let mut conn = db.pool().acquire().await?;
        match bedom(&mut conn, ctx.id(), handelse_id).await {
            Err(Fel::Konflikt(orsak)) => Bedomning::nej(orsak),
            svar => svar?,
        }
    };
    if !bedomning.mojligt {
        if dry_run {
            return Ok(serde_json::to_value(bedomning)?);
        }
        let i_stallet: Vec<String> =
            bedomning.forslag.iter().map(|f| format!("{} {}", f["command"].as_str().unwrap_or(""), f["payload"])).collect();
        let mut text = bedomning.orsak.unwrap_or_default();
        if !i_stallet.is_empty() {
            text = format!("{text} Kör {}", i_stallet.join(", "));
        }
        return Err(Fel::konflikt(text));
    }

    // Händelsen som skapas nu pekar på den som ångras. Två kan inte peka på samma.
    let kommandot = ctx;
    let ctx = &ctx.for_angra(handelse_id);
    if bedomning.satt == "kommando" {
        if !dry_run {
            kor_kommando(db, ctx, &bedomning.forslag[0]).await.map_err(begripligt)?;
        }
    } else {
        let svar = async {
            let mut tx = db.begin_handelse(ctx, "angra_handelse").await?;
            aterstall(&mut tx, ctx.id(), handelse_id).await?;
            if dry_run {
                // Görs annars vid commit
                if sqlx::query("PRAGMA foreign_key_check").fetch_optional(&mut *tx).await?.is_some() {
                    return Err(Fel::konflikt(ANVANDS));
                }
                tx.rollback().await
            } else {
                tx.commit().await
            }
        }
        .await
        .map_err(begripligt);
        match svar {
            Err(Fel::Konflikt(orsak)) if dry_run => return Ok(serde_json::to_value(Bedomning::nej(orsak))?),
            svar => svar?,
        }
    }
    if dry_run {
        return Ok(serde_json::to_value(bedomning)?);
    }
    // Den som körde kommandot ska få veta vilken händelse det blev
    if let (Some(k), Some(id)) = (&kommandot.kommando, ctx.handelse_id()) {
        let _ = k.handelse_id.set(id);
    }
    Ok(json!({ "angrad_handelse_id": handelse_id, "satt": bedomning.satt }))
}

async fn kor_kommando(db: &Db, ctx: &ForetagCtx, kommando: &Value) -> Result<()> {
    match serde_json::from_value(kommando.clone())? {
        Command::UppdateraForetag { andring } => foretag::uppdatera_foretag(db, ctx, &andring).await.map(drop),
        Command::BytBokforingsmetod { metod } => {
            foretag::byt_bokforingsmetod(db, ctx, Metod::parse(&metod)?).await.map(drop)
        }
        Command::BytMomsperiod { momsperiod } => foretag::byt_momsperiod(db, ctx, &momsperiod).await.map(drop),
        Command::BytBolagsform { form } => foretag::byt_bolagsform(db, ctx, Bolagsform::parse(&form)?).await.map(drop),
        Command::SattIngaendeBalans { ar_id, rader } => {
            let poster: Vec<(u16, Ore)> = rader.iter().map(|r| (r.konto, r.ore)).collect();
            foretag::satt_ingaende_balans(db, ctx, ar_id, &poster).await.map(drop)
        }
        k => Err(Fel::konflikt(format!("{} kan inte ångras", k.namn()))),
    }
}

/// Lägger tillbaka raderna baklänges, med den senaste ändringen först.
async fn aterstall(tx: &mut SkrivTx<'_>, foretag_id: i64, handelse_id: i64) -> Result<()> {
    // En fakturarad läggs tillbaka före sin faktura. Hänvisningarna kontrolleras i stället vid commit.
    sqlx::query("PRAGMA defer_foreign_keys = ON").execute(&mut **tx).await?;
    let rader = rader(tx, handelse_id).await?;
    for r in &rader {
        krav_fri(tx, foretag_id, handelse_id, r).await?;
        let t = r.tabell()?;
        match r.handling.as_str() {
            "ny" => {
                let res = sqlx::query(&format!("DELETE FROM {} WHERE id = ?", t.tabell))
                    .bind(r.objekt)
                    .execute(&mut **tx)
                    .await?;
                if res.rows_affected() != 1 {
                    return Err(andrad_senare(tx, r).await?);
                }
            }
            "andrad" => {
                krav_oandrad(tx, r).await?;
                let satt: Vec<String> = r
                    .falt()?
                    .keys()
                    .map(|k| format!("\"{k}\" = (SELECT falt ->> '$.\"{k}\"[0]' FROM andring WHERE id = ?1)"))
                    .collect();
                sqlx::query(&format!("UPDATE {} SET {} WHERE id = ?2", t.tabell, satt.join(", ")))
                    .bind(r.id)
                    .bind(r.objekt)
                    .execute(&mut **tx)
                    .await?;
            }
            _ => {
                let falt = r.falt()?;
                let kolumner: Vec<String> = falt.keys().map(|k| format!("\"{k}\"")).collect();
                let varden: Vec<String> = falt.keys().map(|k| format!("falt ->> '$.\"{k}\"'")).collect();
                sqlx::query(&format!(
                    "INSERT INTO {} ({}) SELECT {} FROM andring WHERE id = ?",
                    t.tabell,
                    kolumner.join(", "),
                    varden.join(", ")
                ))
                .bind(r.id)
                .execute(&mut **tx)
                .await?;
            }
        }
    }
    Ok(())
}

/// Misslyckas om fälten har fått andra värden sedan händelsen.
async fn krav_oandrad(conn: &mut SqliteConnection, r: &Rad) -> Result<()> {
    if r.handling != "andrad" {
        return Ok(());
    }
    let lika: Vec<String> =
        r.falt()?.keys().map(|k| format!("t.\"{k}\" IS (a.falt ->> '$.\"{k}\"[1]')")).collect();
    let sql = format!(
        "SELECT EXISTS (SELECT 1 FROM {} t, andring a WHERE a.id = ? AND t.id = a.objekt AND {})",
        r.tabell()?.tabell,
        lika.join(" AND ")
    );
    let (oandrad,): (bool,) = sqlx::query_as(&sql).bind(r.id).fetch_one(&mut *conn).await?;
    if oandrad { Ok(()) } else { Err(andrad_senare(conn, r).await?) }
}

async fn andrad_senare(conn: &mut SqliteConnection, r: &Rad) -> Result<Fel> {
    let (senare,): (Option<i64>,) = sqlx::query_as(
        "SELECT MAX(handelse_id) FROM andring WHERE slag = ?1 AND objekt = ?2 AND id > ?3 \
         AND handelse_id <> (SELECT handelse_id FROM andring WHERE id = ?3)",
    )
    .bind(&r.slag)
    .bind(r.objekt)
    .bind(r.id)
    .fetch_one(conn)
    .await?;
    let av = senare.map(|id| format!(", av händelse {id}")).unwrap_or_default();
    Ok(Fel::konflikt(format!("{} {} har ändrats senare{av}. Ångra den ändringen först.", r.slag, r.objekt)))
}

/// Det som databasen inte själv kan neka.
async fn krav_fri(tx: &mut SkrivTx<'_>, foretag_id: i64, handelse_id: i64, r: &Rad) -> Result<()> {
    if r.slag == "Underlag" {
        let bokfort: Option<(i64,)> = sqlx::query_as(
            "SELECT 1 FROM underlag u WHERE u.id = ?1 AND (u.status = 'bokford' \
             OR EXISTS (SELECT 1 FROM koppling k WHERE k.underlag_id = u.id))",
        )
        .bind(r.objekt)
        .fetch_optional(&mut **tx)
        .await?;
        if bokfort.is_some() {
            return Err(Fel::konflikt("Underlaget är bokfört."));
        }
    }
    // Ett avslutat år visar hur det var när det avslutades, till exempel resultatfördelningen
    if r.slag == "Rakenskapsar" {
        let stangt: Option<(bool,)> = sqlx::query_as("SELECT stangt FROM rakenskapsar WHERE id = ?")
            .bind(r.objekt)
            .fetch_optional(&mut **tx)
            .await?;
        if stangt == Some((true,)) {
            return Err(Fel::konflikt("Räkenskapsåret är avslutat."));
        }
    }
    if r.handling != "ny" {
        return Ok(());
    }
    // En ändring efter att posten skapades skulle försvinna. En ändring som själv är ångrad räknas inte.
    let senare: Vec<(i64,)> = sqlx::query_as(
        "SELECT DISTINCT handelse_id FROM andring WHERE slag = ? AND objekt = ? AND id > ? AND handelse_id NOT IN (?, ?)",
    )
    .bind(&r.slag)
    .bind(r.objekt)
    .bind(r.id)
    .bind(handelse_id)
    .bind(tx.handelse_id())
    .fetch_all(&mut **tx)
    .await?;
    if galler_fortfarande(tx, handelse_id, senare).await?.is_some() {
        return Err(andrad_senare(tx, r).await?);
    }
    let hinder: Option<(String,)> = match r.slag.as_str() {
        "Konto" => {
            sqlx::query_as(
                "SELECT 'Konto ' || k.nummer || ' har använts i bokföringen.' FROM kontoval kv \
                 JOIN konto k ON k.nummer = kv.konto_id AND k.egen = 1 WHERE kv.id = ?1 AND EXISTS ( \
                 SELECT 1 FROM verifikationrad vr JOIN verifikation v ON v.id = vr.verifikation_id \
                 JOIN rakenskapsar a ON a.id = v.ar_id WHERE vr.konto_id = k.nummer AND a.foretag_id = ?2)",
            )
            .bind(r.objekt)
            .bind(foretag_id)
            .fetch_optional(&mut **tx)
            .await?
        }
        "Delagare" => {
            let d: Option<crate::foretag::Delagare> =
                sqlx::query_as("SELECT * FROM delagare WHERE id = ?").bind(r.objekt).fetch_optional(&mut **tx).await?;
            match d {
                Some(d) => crate::delagare::anvand(tx, &d).await?.map(|orsak| (orsak,)),
                None => None,
            }
        }
        "Inventarie" => {
            sqlx::query_as(
                "SELECT 'En avskrivning har bokförts sedan inventarien lades till.' FROM verifikation v \
                 JOIN rakenskapsar a ON a.id = v.ar_id WHERE a.foretag_id = ? AND v.kalla = 'avskrivning' \
                 AND v.skapad >= (SELECT tid FROM handelse WHERE id = ?) LIMIT 1",
            )
            .bind(foretag_id)
            .bind(handelse_id)
            .fetch_optional(&mut **tx)
            .await?
        }
        _ => None,
    };
    match hinder {
        Some((orsak,)) => Err(Fel::konflikt(orsak)),
        None => Ok(()),
    }
}

/// Den första av de senare händelserna som inte själv är ångrad.
async fn galler_fortfarande(conn: &mut SqliteConnection, handelse_id: i64, senare: Vec<(i64,)>) -> Result<Option<i64>> {
    for (id,) in senare {
        let forsta = ursprung(conn, id).await?;
        if forsta < handelse_id || kedjans_slut(conn, forsta).await?.1 {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

/// Gör databasens nej till en förklaring.
fn begripligt(fel: Fel) -> Fel {
    let Fel::Databas(sqlx::Error::Database(ref d)) = fel else { return fel };
    let text = d.message();
    if text.contains("angrar_id") {
        Fel::konflikt("Händelsen har redan ångrats.")
    } else if text.contains("FOREIGN KEY") {
        Fel::konflikt(ANVANDS)
    } else if text.contains("UNIQUE") {
        Fel::konflikt("Det finns redan en likadan post, som har lagts till senare.")
    } else if d.code().as_deref() == Some("1811") {
        // En trigger, till exempel för en utfärdad faktura
        Fel::konflikt(text.to_string())
    } else {
        fel
    }
}
