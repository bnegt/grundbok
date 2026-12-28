//! Hantering av kvitton, leverantörsfakturor och bilagor (`underlag`).

use std::collections::BTreeMap;

use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

use crate::ctx::ForetagCtx;
use crate::db::{Db, SkrivTx};
use crate::filstore::{validera_bild, FileStore};
use crate::kontoplan;
use crate::foretag::{alla_konton, Foretag, Konto};
use crate::tjanst::{self, NyRad, NyVerifikation, ProvkorResultat, Verifikation, VerifikationMedRader, VerifikationRad};
use crate::types::{avrunda_kvot, idag, Bolagsform, Fel, Metod, Ore, Result};

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Underlag {
    pub id: i64,
    pub foretag_id: i64,
    pub fil: String,
    pub visning: String,
    pub filnamn: String,
    pub mime: String,
    pub sha256: String,
    pub skapad: String,
    pub skapad_av_id: i64,
    pub status: String,
    pub forsok: i64,
    pub leverantor: String,
    pub datum: Option<String>,
    pub forfallodatum: Option<String>,
    pub total_ore: Option<i64>,
    pub moms_ore: i64,
    pub valuta: String,
    pub konto_id: Option<i64>,
    pub betalt_med: String,
    pub bankkonto_id: Option<i64>,
    pub delagare_id: Option<i64>,
    pub utlagg_av_id: Option<i64>,
    pub omvand: String,
    pub beskrivning: String,
    pub egna_rader: Option<String>,
    pub tolkning: Option<String>,
    pub varningar: String,
}

/// Laddar upp ett nytt underlag (kvitto eller leverantörsfaktura) med SHA-256-kontroll.
pub async fn spara(
    db: &Db,
    store: &FileStore,
    ctx: &ForetagCtx,
    filnamn: &str,
    mime: &str,
    data: &[u8],
) -> Result<Underlag> {
    if data.is_empty() {
        return Err(Fel::regel("Filen är tom"));
    }
    if mime.starts_with("image/") {
        validera_bild(data)?;
    }

    let sha = FileStore::sha256_hex(data);
    let finns: Option<(i64,)> =
        sqlx::query_as("SELECT id FROM underlag WHERE foretag_id = ? AND sha256 = ? LIMIT 1")
            .bind(ctx.id())
            .bind(&sha)
            .fetch_optional(db.pool())
            .await?;
    if finns.is_some() {
        return Err(Fel::konflikt("Den här filen är redan uppladdad"));
    }

    let nu = crate::types::idag();
    let safe_name = FileStore::sanitize_filename(filnamn);
    let rel_path = format!(
        "{}/underlag/{}/{:02}/{}_{}",
        ctx.id(),
        nu.year(),
        nu.month(),
        &sha[..12],
        safe_name
    );
    let sparad = store.write_atomic(&rel_path, data)?;

    let mut tx = db.begin_handelse(ctx, "ladda_upp_underlag").await?;
    let res = sqlx::query(
        "INSERT INTO underlag (foretag_id, fil, filnamn, mime, sha256, skapad_av_id, status) \
         VALUES (?, ?, ?, ?, ?, ?, 'ny')",
    )
    .bind(ctx.id())
    .bind(&sparad.rel_path)
    .bind(filnamn.chars().take(200).collect::<String>())
    .bind(mime.chars().take(40).collect::<String>())
    .bind(&sparad.sha256)
    .bind(ctx.actor.user_id)
    .execute(&mut *tx)
    .await?;
    let id = res.last_insert_rowid();

    let u: Underlag = sqlx::query_as("SELECT * FROM underlag WHERE id = ?")
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(u)
}

/// Annars skulle den omvända momsen falla bort utan att det syns.
const EGNA_OCH_OMVAND: &str =
    "Omvänd moms kan inte användas med egna rader. Välj ett kostnadskonto, eller ta bort valet omvänd moms och kontera momsen själv.";

/// Hur ett köp ska konteras: med egna rader, eller med ett kostnadskonto och eventuell omvänd moms.
pub(crate) struct Kontering<'a> {
    pub total: Ore,
    pub egna: Option<Vec<(u16, i64)>>,
    pub kostnadskonto: Option<u16>,
    pub omvand: &'a str,
}

impl Underlag {
    /// Den egna konteringen, om underlaget har en. Sparas som `[[konto, ören], …]`.
    pub(crate) fn egen_kontering(&self) -> Result<Option<Vec<(u16, i64)>>> {
        match self.egna_rader.as_deref().map(str::trim) {
            None | Some("" | "null" | "[]") => Ok(None),
            Some(t) => Ok(Some(serde_json::from_str(t)?)),
        }
    }

    /// Den sparade konteringen. Ett angivet `kostnadskonto` går före den.
    pub(crate) fn kontering(&self, total: Ore, kostnadskonto: Option<u16>) -> Result<Kontering<'_>> {
        let egna = if kostnadskonto.is_some() { None } else { self.egen_kontering()? };
        let kostnadskonto = kostnadskonto.or(self.konto_id.map(|k| k as u16));
        Ok(Kontering { total, egna, kostnadskonto, omvand: &self.omvand })
    }
}

/// Raderna för ett köp, utom betalningen. `belopp` är den del av fakturan som bokförs nu, `fore` det som redan är
/// bokfört (så att delbetalningar tillsammans blir rätt på öret) och `moms_ore` den avlästa momsen på delen.
///
/// Egna rader innehåller redan momsen, och delas efter hur stor del av fakturan som bokförs.
///
/// Vid omvänd moms räknas momsen ut här. Beloppet förs till inköpskontot för rätt momsruta och tillbaka på 4598, så
/// att kostnaden ligger på valt konto. Är valt konto redan ett konto för rutan behövs inte det.
pub(crate) fn kopsrader(
    konton: &BTreeMap<u16, Konto>,
    momsregistrerad: bool,
    kontering: &Kontering<'_>,
    fore: Ore,
    belopp: Ore,
    moms_ore: Ore,
) -> Result<Vec<NyRad>> {
    let rad = |konto, ore| NyRad { konto, ore: Ore(ore) };
    if let Some(egna) = &kontering.egna {
        if !kontering.omvand.is_empty() {
            return Err(Fel::regel(EGNA_OCH_OMVAND));
        }
        let total = i128::from(kontering.total.raw());
        if total == 0 || egna.iter().map(|(_, o)| o).sum::<i64>() != kontering.total.raw() {
            return Err(Fel::regel("Kvittots egna kontering stämmer inte med beloppet. Spara den på nytt."));
        }
        let andel = |ore: i64, till: Ore| avrunda_kvot(i128::from(ore) * i128::from(till.raw()), total);
        let mut rader: Vec<NyRad> =
            egna.iter().map(|&(k, o)| rad(k, andel(o, fore + belopp) - andel(o, fore))).collect();
        let summa: i64 = rader.iter().map(|r| r.ore.raw()).sum();
        if let Some(storst) = (0..egna.len()).max_by_key(|&i| egna[i].1.abs()) {
            rader[storst].ore += Ore(belopp.raw() - summa);
        }
        rader.retain(|r| !r.ore.is_zero());
        return Ok(rader);
    }
    let kostnadskonto = kontering.kostnadskonto.ok_or_else(|| Fel::regel("Ange kostnadskonto för köpet"))?;
    let omvand = kontering.omvand;
    if omvand.is_empty() {
        let mut rader = vec![rad(kostnadskonto, belopp.raw() - moms_ore.raw())];
        if !moms_ore.is_zero() {
            rader.push(rad(kontoplan::INGAENDE_MOMS, moms_ore.raw()));
        }
        return Ok(rader);
    }
    let (inkopskonto, ingaende) =
        kontoplan::omvand_moms(omvand).ok_or_else(|| Fel::regel(format!("Okänd typ av omvänd moms: {omvand}")))?;
    if !moms_ore.is_zero() {
        return Err(Fel::regel("Ett köp med omvänd moms har ingen moms på fakturan. Sätt momsen till 0."));
    }
    let mut rader = vec![rad(kostnadskonto, belopp.raw())];
    if !momsregistrerad {
        return Ok(rader);
    }
    let ruta = |k: u16| konton.get(&k).map(|k| k.momskod.as_str()).unwrap_or_default();
    match ruta(kostnadskonto) {
        r if r == ruta(inkopskonto) => {}
        "20" | "21" | "22" | "23" | "24" => {
            return Err(Fel::regel(format!(
                "Konto {kostnadskonto} hör till en annan sorts omvänd moms. Välj ett annat konto eller ändra typen."
            )));
        }
        _ => {
            rader.push(rad(inkopskonto, belopp.raw()));
            rader.push(rad(kontoplan::JUSTERING_OMVAND, -belopp.raw()));
        }
    }
    let moms_pa = |ore: i64| avrunda_kvot(i128::from(ore) * 25, 100);
    let moms = moms_pa(fore.raw() + belopp.raw()) - moms_pa(fore.raw());
    if moms != 0 {
        rader.push(rad(kontoplan::UTGAENDE_MOMS_OMVAND, -moms));
        rader.push(rad(ingaende, moms));
    }
    Ok(rader)
}

/// Kontrollerar en egen kontering mot kvittots belopp. Betalningen väljs för sig och får inte ingå.
fn validera_egna_rader(konton: &BTreeMap<u16, Konto>, form: Bolagsform, rader: &[NyRad], total: Ore) -> Result<()> {
    for r in rader {
        let betalkonto = matches!(r.konto, 1510 | 1900..=1999 | 2440 | 2018 | 2028 | 2038 | 2048)
            || (r.konto == kontoplan::AGARSKULD && form == Bolagsform::Ab);
        if betalkonto {
            return Err(Fel::regel(format!("Konto {} hör till betalningen och kan inte ingå i konteringen", r.konto)));
        }
        if !konton.get(&r.konto).is_some_and(|k| k.aktiv) {
            return Err(Fel::regel(format!("Kontot {} finns inte eller är inaktivt", r.konto)));
        }
        if r.ore.is_zero() {
            return Err(Fel::regel("En rad i konteringen saknar belopp"));
        }
    }
    let summa = Ore(rader.iter().map(|r| r.ore.raw()).sum());
    if summa != total {
        return Err(Fel::regel(format!(
            "Konteringens summa är {} kr men kvittot är på {} kr",
            summa.decimal_str(),
            total.decimal_str()
        )));
    }
    Ok(())
}

/// Momsen ska ha samma tecken som beloppet och vara mindre. En retur har minus på båda.
fn validera_moms(total: Ore, moms: Ore) -> Result<()> {
    if moms.is_zero() {
        return Ok(());
    }
    if (moms.raw() > 0) != (total.raw() > 0) || moms.raw().abs() >= total.raw().abs() {
        return Err(Fel::regel("Ogiltigt momsbelopp"));
    }
    Ok(())
}

/// Uppgifterna för att bokföra ett kvitto.
#[derive(Debug, Clone, Default)]
pub struct KvittoBokforing {
    pub datum: NaiveDate,
    pub leverantor: String,
    pub text: String,
    /// Går före en sparad egen kontering. Utelämnas det används kvittots sparade kontering eller konto.
    pub kostnadskonto: Option<u16>,
    /// Minus för en retur.
    pub total_ore: Ore,
    pub moms_ore: Ore,
    pub motkonto: Option<u16>,
    /// Bankraden som är betalningen. Beloppet, datumet och kontot måste stämma med den.
    pub bankrad_id: Option<i64>,
    /// Egen kontering inklusive moms, utom betalningen.
    pub rader: Option<Vec<NyRad>>,
    /// `foretag` (standard) eller `privat`.
    pub betalt_med: Option<String>,
    /// Vem som betalade privat i ett aktiebolag.
    pub person_id: Option<i64>,
    /// Vem som betalade privat i ett handels- eller kommanditbolag.
    pub delagare_id: Option<i64>,
}

/// Kontot och personen när någon betalat med privata pengar.
pub(crate) struct PrivatBetalare {
    pub konto: u16,
    pub delagare_id: Option<i64>,
    /// Aktiebolag: personen som har pengar att få på 2893.
    pub utlagg_av: Option<(i64, String)>,
}

pub(crate) async fn privat_betalare(
    conn: &mut sqlx::SqliteConnection,
    ctx: &ForetagCtx,
    form: Bolagsform,
    person_id: Option<i64>,
    delagare_id: Option<i64>,
) -> Result<PrivatBetalare> {
    if form != Bolagsform::Ab && person_id.is_some() {
        return Err(Fel::regel("person_id gäller bara privata utlägg i ett aktiebolag"));
    }
    if !matches!(form, Bolagsform::Hb | Bolagsform::Kb) && delagare_id.is_some() {
        return Err(Fel::regel("delagare_id gäller bara privata köp i ett handels- eller kommanditbolag"));
    }
    match form {
        Bolagsform::Enskild => Ok(PrivatBetalare { konto: 2018, delagare_id: None, utlagg_av: None }),
        Bolagsform::Ab => {
            let id = person_id.ok_or_else(|| Fel::regel("Ange vem som gjorde utlägget (person_id)"))?;
            let (namn,): (String,) = sqlx::query_as(
                "SELECT COALESCE(NULLIF(TRIM(a.namn), ''), a.anvandarnamn) FROM anvandare a \
                 JOIN medlemskap m ON m.anvandare_id = a.id WHERE a.id = ? AND m.foretag_id = ?",
            )
            .bind(id)
            .bind(ctx.id())
            .fetch_optional(conn)
            .await?
            .ok_or_else(|| Fel::regel("Personen är inte med i företaget"))?;
            Ok(PrivatBetalare { konto: kontoplan::AGARSKULD, delagare_id: None, utlagg_av: Some((id, namn)) })
        }
        Bolagsform::Hb | Bolagsform::Kb => {
            let id = delagare_id.ok_or_else(|| Fel::regel("Ange vilken delägare som betalade (delagare_id)"))?;
            let (plats,): (i64,) = sqlx::query_as("SELECT plats FROM delagare WHERE id = ? AND foretag_id = ?")
                .bind(id)
                .bind(ctx.id())
                .fetch_optional(conn)
                .await?
                .ok_or_else(|| Fel::saknas("Delägaren finns inte"))?;
            let konto = kontoplan::delagarkonto(plats as u8, "insattning")
                .ok_or_else(|| Fel::regel("Ogiltig delägarplats"))?;
            Ok(PrivatBetalare { konto, delagare_id: Some(id), utlagg_av: None })
        }
    }
}

/// Registrerar bolagets skuld till den som lagt ut pengar. `ore` är beloppet på 2893, minus när bolaget är skyldigt.
pub(crate) async fn registrera_utlagg_tx(
    tx: &mut SkrivTx<'_>,
    ctx: &ForetagCtx,
    verifikation_id: i64,
    person: &(i64, String),
    ore: Ore,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO agarskuld (foretag_id, verifikation_id, person_id, namn, slag, ore) VALUES (?, ?, ?, ?, 'utlagg', ?)",
    )
    .bind(ctx.id())
    .bind(verifikation_id)
    .bind(person.0)
    .bind(&person.1)
    .bind(ore.raw())
    .execute(&mut **tx)
    .await?;
    Ok(())
}

struct Forberedd {
    ver: NyVerifikation,
    konto_id: Option<i64>,
    egna_rader: Option<String>,
    betalt_med: &'static str,
    bankkonto_id: Option<i64>,
    delagare_id: Option<i64>,
    /// Aktiebolag: personen som har pengar att få på 2893.
    utlagg_av: Option<(i64, String)>,
}

/// Kontrollerar uppgifterna och bygger verifikationen. Sparar inget.
async fn forbered(
    conn: &mut sqlx::SqliteConnection,
    konton: &BTreeMap<u16, Konto>,
    ctx: &ForetagCtx,
    u: &Underlag,
    k: &KvittoBokforing,
) -> Result<Forberedd> {
    let foretag: Foretag =
        sqlx::query_as("SELECT * FROM foretag WHERE id = ?").bind(ctx.id()).fetch_one(&mut *conn).await?;
    let form = foretag.bolagsform();
    if k.total_ore.is_zero() {
        return Err(Fel::regel("Beloppet får inte vara noll"));
    }
    validera_moms(k.total_ore, k.moms_ore)?;
    if u.status == "bokford" {
        return Err(Fel::konflikt("Underlaget är redan bokfört"));
    }

    if k.rader.is_some() && k.kostnadskonto.is_some() {
        return Err(Fel::regel("Ange antingen kostnadskonto eller rader, inte båda"));
    }
    let mut kontering = u.kontering(k.total_ore, k.kostnadskonto)?;
    if let Some(rader) = &k.rader {
        kontering.egna = Some(rader.iter().map(|r| (r.konto, r.ore.raw())).collect());
    }
    if let Some(egna) = &kontering.egna {
        let rader: Vec<NyRad> = egna.iter().map(|&(konto, ore)| NyRad { konto, ore: Ore(ore) }).collect();
        validera_egna_rader(konton, form, &rader, k.total_ore)?;
    }

    let privat = match k.betalt_med.as_deref() {
        None => k.motkonto == Some(2018) && form == Bolagsform::Enskild,
        Some("foretag") => false,
        Some("privat") if k.bankrad_id.is_some() => {
            return Err(Fel::regel("Ett köp från en bankrad är inte betalt privat"));
        }
        Some("privat") if k.motkonto.is_some() => {
            return Err(Fel::regel("Motkontot väljs automatiskt när köpet är betalt privat"));
        }
        Some("privat") => true,
        Some(annat) => return Err(Fel::regel(format!("Okänt betalsätt: {annat}. Välj foretag eller privat."))),
    };
    if !privat && (k.person_id.is_some() || k.delagare_id.is_some()) {
        return Err(Fel::regel("person_id och delagare_id gäller bara när köpet är betalt privat"));
    }
    let betalare = if privat {
        privat_betalare(&mut *conn, ctx, form, k.person_id, k.delagare_id).await?
    } else {
        let konto = match k.bankrad_id {
            Some(_) => {
                crate::betalning::valj_bankkonto_tx(conn, ctx.id(), k.bankrad_id, k.motkonto, k.datum, -k.total_ore).await?
            }
            None => k.motkonto.unwrap_or(kontoplan::BANK),
        };
        PrivatBetalare { konto, delagare_id: None, utlagg_av: None }
    };
    let PrivatBetalare { konto: mot, delagare_id, utlagg_av } = betalare;
    if k.total_ore.raw() < 0 && mot == kontoplan::LEVSKULD {
        return Err(Fel::regel("En retur kan bara bokföras mot pengar som kommit tillbaka, inte mot leverantörsskulden"));
    }

    let mut rader = kopsrader(konton, foretag.momsregistrerad, &kontering, Ore(0), k.total_ore, k.moms_ore)?;
    rader.push(NyRad { konto: mot, ore: -k.total_ore });
    let egna_rader = kontering.egna.as_ref().map(serde_json::to_string).transpose()?;
    Ok(Forberedd {
        ver: NyVerifikation {
            datum: k.datum,
            text: k.text.clone(),
            motpart: k.leverantor.clone(),
            hanvisning: u.filnamn.clone(),
            kalla: "kvitto".to_string(),
            rader,
            rattar_id: None,
            i_last_period: false,
        },
        konto_id: kontering.kostnadskonto.map(i64::from),
        egna_rader,
        betalt_med: match mot {
            _ if privat => "privat",
            kontoplan::LEVSKULD => "obetald",
            _ => "foretag",
        },
        bankkonto_id: k.motkonto.or(k.bankrad_id.map(|_| mot)).filter(|m| (1900..=1999).contains(m)).map(i64::from),
        delagare_id,
        utlagg_av,
    })
}

pub(crate) async fn hamta_underlag(conn: &mut sqlx::SqliteConnection, ctx: &ForetagCtx, id: i64) -> Result<Underlag> {
    sqlx::query_as("SELECT * FROM underlag WHERE id = ? AND foretag_id = ?")
        .bind(id)
        .bind(ctx.id())
        .fetch_optional(conn)
        .await?
        .ok_or_else(|| Fel::saknas("Underlaget finns inte"))
}

/// En leverantörsskuld är bokförd men `obetald`, så statusen räcker inte för att hindra dubbel bokföring.
pub(crate) async fn kontrollera_ej_kopplat(anslutning: &mut sqlx::SqliteConnection, underlag_id: i64) -> Result<()> {
    let kopplat: Option<(i64,)> =
        sqlx::query_as("SELECT id FROM koppling WHERE underlag_id = ? AND makulerad = 0 LIMIT 1")
            .bind(underlag_id)
            .fetch_optional(&mut *anslutning)
            .await?;
    if kopplat.is_some() {
        return Err(Fel::konflikt("Underlaget är redan bokfört"));
    }
    Ok(())
}

/// Provkör bokföring av ett underlag utan att spara något i databasen.
pub async fn provkor_bokfor_kvitto(
    db: &Db,
    ctx: &ForetagCtx,
    underlag_id: i64,
    k: &KvittoBokforing,
) -> Result<ProvkorResultat> {
    let konton = alla_konton(db, ctx.id()).await?;
    let f = {
        let mut conn = db.pool().acquire().await?;
        let u = hamta_underlag(&mut conn, ctx, underlag_id).await?;
        let f = forbered(&mut conn, &konton, ctx, &u, k).await?;
        kontrollera_ej_kopplat(&mut conn, u.id).await?;
        f
    };
    tjanst::provkor(db, ctx, &f.ver).await
}

/// Bokför ett underlag och kopplar verifikationen till underlaget i `koppling`.
pub async fn bokfor_kvitto(
    db: &Db,
    ctx: &ForetagCtx,
    underlag_id: i64,
    k: &KvittoBokforing,
) -> Result<VerifikationMedRader> {
    let konton = crate::foretag::alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "bokfor_underlag").await?;
    let ut = bokfor_kvitto_tx(&mut tx, &konton, ctx, underlag_id, k).await?;
    tx.commit().await?;
    Ok(ut)
}

/// Som [`bokfor_kvitto`], i en pågående transaktion.
pub(crate) async fn bokfor_kvitto_tx(
    tx: &mut crate::db::SkrivTx<'_>,
    konton: &std::collections::BTreeMap<u16, crate::foretag::Konto>,
    ctx: &ForetagCtx,
    underlag_id: i64,
    k: &KvittoBokforing,
) -> Result<VerifikationMedRader> {
    let u = hamta_underlag(tx, ctx, underlag_id).await?;
    let f = forbered(tx, konton, ctx, &u, k).await?;
    kontrollera_ej_kopplat(tx, u.id).await?;
    let ver = tjanst::bokfor_tx(tx, konton, ctx, &f.ver).await?;
    koppla_tx(tx, ctx, ver.verifikation.id, u.id).await?;

    if let Some(bankrad_id) = k.bankrad_id {
        sqlx::query("UPDATE banktransaktion SET status = 'bokford', verifikation_id = ? WHERE id = ?")
            .bind(ver.verifikation.id)
            .bind(bankrad_id)
            .execute(&mut **tx)
            .await?;
    }
    let datum = k.datum.format("%Y-%m-%d").to_string();
    if let Some(person) = &f.utlagg_av {
        registrera_utlagg_tx(tx, ctx, ver.verifikation.id, person, -k.total_ore).await?;
    }
    sqlx::query(
        // Kvittots eget datum behålls när det bokförs på bankradens datum
        "UPDATE underlag SET status = 'bokford', leverantor = ?, datum = COALESCE(?, datum, ?), total_ore = ?, moms_ore = ?, konto_id = ?, \
         egna_rader = ?, betalt_med = ?, bankkonto_id = ?, delagare_id = ?, utlagg_av_id = ? WHERE id = ?",
    )
    .bind(k.leverantor.trim())
    .bind(k.bankrad_id.is_none().then(|| datum.clone()))
    .bind(&datum)
    .bind(k.total_ore.raw())
    .bind(k.moms_ore.raw())
    .bind(f.konto_id)
    .bind(&f.egna_rader)
    .bind(f.betalt_med)
    .bind(f.bankkonto_id)
    .bind(f.delagare_id)
    .bind(f.utlagg_av.as_ref().map(|p| p.0))
    .bind(u.id)
    .execute(&mut **tx)
    .await?;
    crate::betalning::uppdatera_betalstatus_tx(tx, ctx.id(), u.id).await?;
    Ok(ver)
}

/// Som [`provkor_bokfor_kvitto`], med ett kostnadskonto.
#[allow(clippy::too_many_arguments)]
pub async fn provkor_bokfor_underlag(
    db: &Db,
    ctx: &ForetagCtx,
    underlag_id: i64,
    datum: NaiveDate,
    leverantor: &str,
    text: &str,
    kostnadskonto: u16,
    total_ore: Ore,
    moms_ore: Ore,
    motkonto: Option<u16>,
) -> Result<ProvkorResultat> {
    let k = KvittoBokforing {
        datum,
        leverantor: leverantor.to_string(),
        text: text.to_string(),
        kostnadskonto: Some(kostnadskonto),
        total_ore,
        moms_ore,
        motkonto,
        ..Default::default()
    };
    provkor_bokfor_kvitto(db, ctx, underlag_id, &k).await
}

/// Som [`bokfor_kvitto`], med ett kostnadskonto.
#[allow(clippy::too_many_arguments)]
pub async fn bokfor_underlag(
    db: &Db,
    ctx: &ForetagCtx,
    underlag_id: i64,
    datum: NaiveDate,
    leverantor: &str,
    text: &str,
    kostnadskonto: u16,
    total_ore: Ore,
    moms_ore: Ore,
    motkonto: Option<u16>,
) -> Result<VerifikationMedRader> {
    let k = KvittoBokforing {
        datum,
        leverantor: leverantor.to_string(),
        text: text.to_string(),
        kostnadskonto: Some(kostnadskonto),
        total_ore,
        moms_ore,
        motkonto,
        ..Default::default()
    };
    bokfor_kvitto(db, ctx, underlag_id, &k).await
}

/// Kopplar ett uppladdat underlag till en befintlig verifikation (låst av BFL-trigger i `koppling`).
pub async fn koppla_till_verifikation(
    db: &Db,
    ctx: &ForetagCtx,
    verifikation_id: i64,
    underlag_id: i64,
) -> Result<i64> {
    let mut tx = db.begin_handelse(ctx, "koppla_underlag").await?;
    let id = koppla_underlag_tx(&mut tx, ctx, verifikation_id, underlag_id).await?;
    tx.commit().await?;
    Ok(id)
}

/// Kopplar underlaget inom en pågående transaktion och loggar det.
pub(crate) async fn koppla_underlag_tx(
    tx: &mut SkrivTx<'_>,
    ctx: &ForetagCtx,
    verifikation_id: i64,
    underlag_id: i64,
) -> Result<i64> {
    // Verifiera att både verifikationen och underlaget tillhör företaget
    let ver_ok: Option<(i64,)> = sqlx::query_as(
        "SELECT v.id FROM verifikation v \
         JOIN rakenskapsar a ON a.id = v.ar_id \
         WHERE v.id = ? AND a.foretag_id = ?",
    )
    .bind(verifikation_id)
    .bind(ctx.id())
    .fetch_optional(&mut **tx)
    .await?;
    if ver_ok.is_none() {
        return Err(Fel::saknas("Verifikationen finns inte"));
    }

    let u: Underlag = sqlx::query_as("SELECT * FROM underlag WHERE id = ? AND foretag_id = ?")
        .bind(underlag_id)
        .bind(ctx.id())
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| Fel::saknas("Underlaget finns inte"))?;

    let res = sqlx::query(
        "INSERT INTO koppling (verifikation_id, underlag_id, skapad_av_id) VALUES (?, ?, ?)",
    )
    .bind(verifikation_id)
    .bind(u.id)
    .bind(ctx.actor.user_id)
    .execute(&mut **tx)
    .await?;
    let kid = res.last_insert_rowid();

    if matches!(u.status.as_str(), "ny" | "klar") {
        sqlx::query("UPDATE underlag SET status = 'bokford' WHERE id = ?")
            .bind(u.id)
            .execute(&mut **tx)
            .await?;
    }
    Ok(kid)
}

/// Uppgifter att spara på ett underlag. Fält som utelämnas lämnas orörda.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UnderlagUppgifter {
    #[serde(default)]
    pub leverantor: Option<String>,
    #[serde(default)]
    pub datum: Option<NaiveDate>,
    #[serde(default)]
    pub forfallodatum: Option<NaiveDate>,
    #[serde(default)]
    pub total_ore: Option<Ore>,
    #[serde(default)]
    pub moms_ore: Option<Ore>,
    #[serde(default)]
    pub konto: Option<u16>,
    #[serde(default)]
    pub beskrivning: Option<String>,
    /// Omvänd moms: `eu_tjanst`, `utanfor_eu_tjanst`, `eu_vara` eller `bygg`. Tom sträng tar bort valet.
    #[serde(default)]
    pub omvand: Option<String>,
    /// Egen kontering inklusive moms, utom betalningen. Tom lista tar bort den, liksom ett nytt `konto`.
    #[serde(default)]
    pub rader: Option<Vec<NyRad>>,
    /// `true` godkänner underlaget som obetald leverantörsfaktura (kontantmetoden), `false` tar tillbaka godkännandet.
    #[serde(default)]
    pub obetald: Option<bool>,
}

async fn hamta_obokfort(tx: &mut SkrivTx<'_>, ctx: &ForetagCtx, id: i64) -> Result<Underlag> {
    let u: Underlag = sqlx::query_as("SELECT * FROM underlag WHERE id = ? AND foretag_id = ?")
        .bind(id)
        .bind(ctx.id())
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| Fel::saknas("Underlaget finns inte"))?;
    if u.status == "bokford" {
        return Err(Fel::konflikt("Underlaget är redan bokfört"));
    }
    kontrollera_ej_kopplat(&mut *tx, u.id).await?;
    Ok(u)
}

/// En avläsning som pågår får inte skriva över det en person just har bestämt.
async fn avbryt_avlasning(tx: &mut SkrivTx<'_>, underlag_id: i64) -> Result<()> {
    sqlx::query(
        "UPDATE avlasning SET status = 'fel', fel = 'Underlaget ändrades av en person under avläsningen' \
         WHERE underlag_id = ? AND status = 'vantar'",
    )
    .bind(underlag_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Sparar uppgifter på ett obokfört underlag utan att bokföra det. Bilagor blir åter underlag som ska bokföras.
pub async fn spara_uppgifter(
    db: &Db,
    ctx: &ForetagCtx,
    underlag_id: i64,
    nya: &UnderlagUppgifter,
) -> Result<Underlag> {
    let konton = crate::foretag::alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "spara_underlag_uppgifter").await?;
    let ut = spara_uppgifter_tx(&mut tx, &konton, ctx, underlag_id, nya).await?;
    tx.commit().await?;
    Ok(ut)
}

/// Som [`spara_uppgifter`], i en pågående transaktion.
pub(crate) async fn spara_uppgifter_tx(
    tx: &mut crate::db::SkrivTx<'_>,
    konton: &std::collections::BTreeMap<u16, crate::foretag::Konto>,
    ctx: &ForetagCtx,
    underlag_id: i64,
    nya: &UnderlagUppgifter,
) -> Result<Underlag> {
    let gammalt = hamta_obokfort(tx, ctx, underlag_id).await?;
    let foretag: Foretag = sqlx::query_as("SELECT * FROM foretag WHERE id = ?")
        .bind(ctx.id())
        .fetch_one(&mut **tx)
        .await?;

    let mut u = gammalt.clone();
    if let Some(v) = &nya.leverantor {
        u.leverantor = v.trim().to_string();
    }
    if let Some(v) = nya.datum {
        u.datum = Some(v.format("%Y-%m-%d").to_string());
    }
    if let Some(v) = nya.forfallodatum {
        u.forfallodatum = Some(v.format("%Y-%m-%d").to_string());
    }
    if let Some(v) = nya.total_ore {
        u.total_ore = Some(v.raw());
    }
    if let Some(v) = nya.moms_ore {
        u.moms_ore = v.raw();
    }
    if let Some(v) = nya.konto {
        if !konton.get(&v).is_some_and(|k| k.aktiv) {
            return Err(Fel::regel(format!("Kontot {v} finns inte eller är inaktivt")));
        }
        u.konto_id = Some(i64::from(v));
        u.egna_rader = None;
    }
    if let Some(rader) = &nya.rader {
        let par: Vec<(u16, i64)> = rader.iter().map(|r| (r.konto, r.ore.raw())).collect();
        u.egna_rader = if par.is_empty() { None } else { Some(serde_json::to_string(&par)?) };
    }
    if let Some(v) = &nya.beskrivning {
        u.beskrivning = v.trim().to_string();
    }
    if let Some(v) = &nya.omvand {
        let v = v.trim();
        if !v.is_empty() && kontoplan::omvand_moms(v).is_none() {
            return Err(Fel::regel(format!("Okänd typ av omvänd moms: {v}")));
        }
        u.omvand = v.to_string();
    }

    if !u.omvand.is_empty() && u.moms_ore != 0 {
        return Err(Fel::regel("Ett köp med omvänd moms har ingen moms på fakturan. Sätt momsen till 0."));
    }
    if u.total_ore == Some(0) {
        return Err(Fel::regel("Beloppet får inte vara noll"));
    }
    validera_moms(Ore(u.total_ore.unwrap_or(0)), Ore(u.moms_ore))?;
    if let Some(egna) = u.egen_kontering()? {
        if !u.omvand.is_empty() {
            return Err(Fel::regel(EGNA_OCH_OMVAND));
        }
        let total = u.total_ore.ok_or_else(|| Fel::regel("Ange kvittots belopp tillsammans med konteringen"))?;
        let rader: Vec<NyRad> = egna.into_iter().map(|(konto, ore)| NyRad { konto, ore: Ore(ore) }).collect();
        validera_egna_rader(konton, foretag.bolagsform(), &rader, Ore(total))?;
    }
    if u.moms_ore != 0 && !foretag.momsregistrerad {
        return Err(Fel::regel("Företaget är inte momsregistrerat och kan inte dra av moms"));
    }

    let obetald = nya.obetald.unwrap_or(gammalt.status == "obetald");
    if obetald {
        if foretag.bokforingsmetod() == Metod::Faktura {
            return Err(Fel::regel(
                "Vid faktureringsmetoden bokförs en obetald faktura direkt: använd bokfor_underlag med motkonto 2440",
            ));
        }
        if u.leverantor.is_empty() || u.datum.is_none() || u.total_ore.is_none() || (u.konto_id.is_none() && u.egna_rader.is_none()) {
            return Err(Fel::regel(
                "En obetald leverantörsfaktura måste ha leverantör, datum, belopp och konto",
            ));
        }
    }
    if obetald && u.total_ore.is_some_and(|t| t < 0) {
        return Err(Fel::regel("En retur kan inte vara en obetald leverantörsfaktura. Bokför den när pengarna kommit."));
    }
    u.status = if obetald { "obetald" } else { "klar" }.to_string();

    avbryt_avlasning(tx, u.id).await?;
    // Varningarna gällde de avlästa uppgifterna, som en person nu har gått igenom
    sqlx::query(
        "UPDATE underlag SET status = ?, leverantor = ?, datum = ?, forfallodatum = ?, total_ore = ?, moms_ore = ?, \
         konto_id = ?, beskrivning = ?, omvand = ?, egna_rader = ?, varningar = '[]' WHERE id = ?",
    )
    .bind(&u.status)
    .bind(&u.leverantor)
    .bind(&u.datum)
    .bind(&u.forfallodatum)
    .bind(u.total_ore)
    .bind(u.moms_ore)
    .bind(u.konto_id)
    .bind(&u.beskrivning)
    .bind(&u.omvand)
    .bind(&u.egna_rader)
    .bind(u.id)
    .execute(&mut **tx)
    .await?;
    u.varningar = "[]".to_string();
    Ok(u)
}

/// Markerar ett obokfört underlag som bilaga, till exempel ett avtal. En bilaga ska inte bokföras.
pub async fn markera_bilaga(
    db: &Db,
    ctx: &ForetagCtx,
    underlag_id: i64,
    beskrivning: Option<&str>,
) -> Result<Underlag> {
    let mut tx = db.begin_handelse(ctx, "markera_bilaga").await?;
    let u = markera_bilaga_tx(&mut tx, ctx, underlag_id, beskrivning).await?;
    tx.commit().await?;
    Ok(u)
}

pub(crate) async fn markera_bilaga_tx(
    tx: &mut SkrivTx<'_>,
    ctx: &ForetagCtx,
    underlag_id: i64,
    beskrivning: Option<&str>,
) -> Result<Underlag> {
    let gammalt = hamta_obokfort(tx, ctx, underlag_id).await?;
    let mut u = gammalt.clone();
    u.status = "bilaga".to_string();
    if let Some(b) = beskrivning {
        u.beskrivning = b.trim().to_string();
    }
    avbryt_avlasning(tx, u.id).await?;
    sqlx::query("UPDATE underlag SET status = ?, beskrivning = ? WHERE id = ?")
        .bind(&u.status)
        .bind(&u.beskrivning)
        .bind(u.id)
        .execute(&mut **tx)
        .await?;
    Ok(u)
}

/// Tar bort ett underlag som laddats upp av misstag, och dess fil. Det som har varit bokfört måste sparas enligt
/// bokföringslagen, även om kopplingen är makulerad.
pub async fn ta_bort(db: &Db, store: &FileStore, ctx: &ForetagCtx, underlag_id: i64) -> Result<()> {
    let mut tx = db.begin_handelse(ctx, "ta_bort_underlag").await?;
    let u = hamta_obokfort(&mut tx, ctx, underlag_id).await?;
    match u.status.as_str() {
        "bilaga" => return Err(Fel::regel("Underlaget är sparat som bilaga och kan inte tas bort")),
        "obetald" => {
            return Err(Fel::regel("Underlaget är godkänt som obetald faktura. Ta tillbaka godkännandet innan du tar bort det."));
        }
        _ => {}
    }
    let (har_anvants, lases_av, delad_fil): (bool, bool, bool) = sqlx::query_as(
        "SELECT EXISTS (SELECT 1 FROM koppling WHERE underlag_id = ?1) \
                OR EXISTS (SELECT 1 FROM inventarie WHERE underlag_id = ?1), \
                EXISTS (SELECT 1 FROM avlasning WHERE underlag_id = ?1 AND status = 'vantar' \
                        AND skapad >= strftime('%Y-%m-%dT%H:%M:%fZ', 'now', ?2)), \
                EXISTS (SELECT 1 FROM underlag WHERE fil = ?3 AND id <> ?1)",
    )
    .bind(u.id)
    .bind(format!("-{} minutes", crate::avlasning::SPARR_MINUTER))
    .bind(&u.fil)
    .fetch_one(&mut *tx)
    .await?;
    if har_anvants {
        return Err(Fel::regel("Underlaget har varit kopplat till bokföringen och måste sparas. Markera det som bilaga i stället."));
    }
    if lases_av {
        return Err(Fel::konflikt("Underlaget läses av just nu. Vänta tills det är klart."));
    }
    sqlx::query("DELETE FROM underlag WHERE id = ?").bind(u.id).execute(&mut *tx).await?;

    // Filen döps om medan databasen är låst, så att en ny uppladdning av samma fil inte tas bort
    let fil = if delad_fil { None } else { store.lagg_undan(&u.fil)? };
    let sparat = tx.commit().await;
    if let Some(fil) = fil {
        let resultat = if sparat.is_ok() { fil.ta_bort() } else { fil.lagg_tillbaka() };
        if let Err(e) = resultat {
            tracing::error!(underlag = u.id, fil = %u.fil, "Filen till ett borttaget underlag kunde inte hanteras: {e}");
        }
    }
    sparat
}

/// Resultatet när ett kvitto kompletterar ett köp som redan bokförts från banken.
#[derive(Debug, Serialize)]
pub struct Komplettering {
    pub underlag_id: i64,
    pub verifikation_id: i64,
    /// Verifikationen som flyttar momsen (och kostnaden, om kvittot har ett annat konto). `None` om allt redan stämde.
    pub ny: Option<VerifikationMedRader>,
}

/// Kvittot kom efter att köpet bokförts från banken: kopplar ihop dem och bokför momsen.
pub async fn komplettera(
    db: &Db,
    ctx: &ForetagCtx,
    underlag_id: i64,
    verifikation_id: i64,
    datum: Option<NaiveDate>,
) -> Result<Komplettering> {
    let konton = alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "komplettera_kvitto").await?;
    let ut = komplettera_tx(&mut tx, &konton, ctx, underlag_id, verifikation_id, datum).await?;
    tx.commit().await?;
    Ok(ut)
}

/// Provkör `komplettera` utan att spara något. `None` om ingen ny verifikation behövs.
pub async fn provkor_komplettera(
    db: &Db,
    ctx: &ForetagCtx,
    underlag_id: i64,
    verifikation_id: i64,
    datum: Option<NaiveDate>,
) -> Result<Option<ProvkorResultat>> {
    let konton = alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "komplettera_kvitto").await?;
    let ut = komplettera_tx(&mut tx, &konton, ctx, underlag_id, verifikation_id, datum).await?;
    tx.rollback().await?;
    ut.ny
        .map(|v| {
            let datum = NaiveDate::parse_from_str(&v.verifikation.datum, "%Y-%m-%d")
                .map_err(|_| Fel::regel("Ogiltigt verifikationsdatum"))?;
            Ok(ProvkorResultat::fran(datum, v, &konton))
        })
        .transpose()
}

pub(crate) async fn komplettera_tx(
    tx: &mut SkrivTx<'_>,
    konton: &BTreeMap<u16, crate::foretag::Konto>,
    ctx: &ForetagCtx,
    underlag_id: i64,
    verifikation_id: i64,
    datum: Option<NaiveDate>,
) -> Result<Komplettering> {
    let u: Underlag = sqlx::query_as("SELECT * FROM underlag WHERE id = ? AND foretag_id = ?")
        .bind(underlag_id)
        .bind(ctx.id())
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| Fel::saknas("Underlaget finns inte"))?;
    let ver: Verifikation = sqlx::query_as(
        "SELECT v.* FROM verifikation v JOIN rakenskapsar a ON a.id = v.ar_id WHERE v.id = ? AND a.foretag_id = ?",
    )
    .bind(verifikation_id)
    .bind(ctx.id())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| Fel::saknas("Verifikationen finns inte"))?;

    // Kvittot får redan vara kopplat till just den här verifikationen (koppla_underlag), men inte till någon annan
    let kopplingar: Vec<(i64, Option<i64>)> = sqlx::query_as(
        "SELECT k.verifikation_id, k.underlag_id FROM koppling k LEFT JOIN underlag x ON x.id = k.underlag_id \
         WHERE k.makulerad = 0 AND (k.underlag_id = ?1 OR k.verifikation_id = ?2) \
           AND (x.id IS NULL OR x.id = ?1 OR x.status <> 'bilaga')",
    )
    .bind(u.id)
    .bind(ver.id)
    .fetch_all(&mut **tx)
    .await?;
    let paret = (ver.id, Some(u.id));
    if kopplingar.iter().any(|k| k.1 == Some(u.id) && *k != paret) {
        return Err(Fel::konflikt("Underlaget är redan bokfört"));
    }
    if kopplingar.iter().any(|k| *k != paret) {
        return Err(Fel::konflikt("Verifikationen har redan ett annat underlag"));
    }
    if u.status == "bilaga" {
        return Err(Fel::regel("Underlaget är markerat som bilaga. Spara uppgifterna först."));
    }
    if !u.omvand.is_empty() {
        return Err(Fel::regel("Ett köp med omvänd moms kan inte kompletteras här. Rätta verifikationen i stället."));
    }
    let (rattad,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM verifikation WHERE rattar_id = ?")
        .bind(ver.id)
        .fetch_one(&mut **tx)
        .await?;
    if rattad > 0 || ver.rattar_id.is_some() {
        return Err(Fel::regel("Verifikationen är rättad eller en rättelse"));
    }

    let rader: Vec<VerifikationRad> = sqlx::query_as("SELECT * FROM verifikationrad WHERE verifikation_id = ?")
        .bind(ver.id)
        .fetch_all(&mut **tx)
        .await?;
    let ar_bank = |k: i64| (1900..=1999).contains(&k);
    let bank: i64 = rader.iter().filter(|r| ar_bank(r.konto_id)).map(|r| r.ore).sum();
    let total = u.total_ore.ok_or_else(|| Fel::regel("Spara kvittots belopp först"))?;
    if total <= 0 || bank != -total {
        return Err(Fel::regel(format!(
            "Beloppen skiljer sig: kvittot är på {} kr men {} kr gick från banken",
            Ore(total).decimal_str(),
            Ore(-bank).decimal_str()
        )));
    }
    // Bara rena köp. Skulder, fordringar och redovisad moms hör till andra poster som inte får flyttas härifrån.
    let mut bokfort: BTreeMap<u16, i64> = BTreeMap::new();
    for r in rader.iter().filter(|r| !ar_bank(r.konto_id)) {
        if matches!(r.konto_id, 1510 | 2440 | 2610..=2639 | 2650 | 2893) {
            return Err(Fel::regel(format!("Verifikationen är inte ett köp (konto {})", r.konto_id)));
        }
        *bokfort.entry(r.konto_id as u16).or_insert(0) += r.ore;
    }

    let ar_moms = |k: u16| (2640..=2649).contains(&k);
    let egna = u.egen_kontering()?;
    let storst = egna.iter().flatten().filter(|(k, _)| !ar_moms(*k)).max_by_key(|(_, o)| o.abs()).map(|(k, _)| i64::from(*k));
    let kostnadskonto = match u.konto_id.or(storst) {
        Some(k) => k as u16,
        None => {
            let mut kostnader = bokfort.keys().copied().filter(|&k| !ar_moms(k));
            match (kostnader.next(), kostnader.next()) {
                (Some(k), None) => k,
                _ => return Err(Fel::regel("Köpet är delat på flera konton. Spara kvittots konto först.")),
            }
        }
    };
    let mut skillnad: BTreeMap<u16, i64> = bokfort.into_iter().map(|(k, o)| (k, -o)).collect();
    let onskat = egna.unwrap_or_else(|| {
        vec![(kostnadskonto, total - u.moms_ore), (kontoplan::INGAENDE_MOMS, u.moms_ore)]
    });
    for (k, o) in onskat {
        *skillnad.entry(k).or_insert(0) += o;
    }
    skillnad.retain(|_, o| *o != 0);

    if kopplingar.is_empty() {
        koppla_tx(tx, ctx, ver.id, u.id).await?;
    }
    let ny = if skillnad.is_empty() {
        None
    } else {
        let ver_datum = NaiveDate::parse_from_str(&ver.datum, "%Y-%m-%d")
            .map_err(|_| Fel::regel("Ogiltigt verifikationsdatum"))?;
        let datum = match datum {
            Some(d) if d < ver_datum => {
                return Err(Fel::regel("Kompletteringen kan inte ha tidigare datum än köpet"));
            }
            Some(d) => d,
            None => {
                let ar: crate::foretag::Rakenskapsar = sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ?")
                    .bind(ver.ar_id)
                    .fetch_one(&mut **tx)
                    .await?;
                if ar.stangt || ar.last_till.as_deref().is_some_and(|l| ver.datum.as_str() <= l) {
                    idag()
                } else {
                    ver_datum
                }
            }
        };
        let motpart = [&u.leverantor, &ver.motpart, &u.filnamn]
            .into_iter()
            .find(|s| !s.trim().is_empty())
            .cloned()
            .unwrap_or_default();
        let ny = tjanst::bokfor_tx(
            tx,
            konton,
            ctx,
            &NyVerifikation {
                datum,
                text: format!("Kvitto till {}{}: {motpart}", ver.serie, ver.nummer),
                motpart: motpart.clone(),
                hanvisning: u.filnamn.clone(),
                kalla: "kvitto".to_string(),
                rader: skillnad.into_iter().map(|(konto, o)| NyRad { konto, ore: Ore(o) }).collect(),
                rattar_id: None,
                i_last_period: false,
            },
        )
        .await?;
        koppla_tx(tx, ctx, ny.verifikation.id, u.id).await?;
        Some(ny)
    };
    avbryt_avlasning(tx, u.id).await?;
    sqlx::query("UPDATE underlag SET status = 'bokford', konto_id = ?, datum = COALESCE(datum, ?) WHERE id = ?")
        .bind(i64::from(kostnadskonto))
        .bind(&ver.datum)
        .bind(u.id)
        .execute(&mut **tx)
        .await?;
    Ok(Komplettering { underlag_id: u.id, verifikation_id: ver.id, ny })
}

async fn koppla_tx(
    tx: &mut SkrivTx<'_>,
    ctx: &ForetagCtx,
    verifikation_id: i64,
    underlag_id: i64,
) -> Result<()> {
    sqlx::query("INSERT INTO koppling (verifikation_id, underlag_id, skapad_av_id) VALUES (?, ?, ?)")
        .bind(verifikation_id)
        .bind(underlag_id)
        .bind(ctx.actor.user_id)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// Listar alla underlag för ett företag (nyast först).
pub async fn lista(db: &Db, foretag_id: i64) -> Result<Vec<Underlag>> {
    let rows: Vec<Underlag> =
        sqlx::query_as("SELECT * FROM underlag WHERE foretag_id = ? ORDER BY id DESC")
            .bind(foretag_id)
            .fetch_all(db.pool())
            .await?;
    Ok(rows)
}

/// En koppling mellan en verifikation och ett underlag (inklusive makulerade kopplingar för spårbarhet).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KopplingInfo {
    pub id: i64,
    pub underlag_id: i64,
    pub filnamn: String,
    pub makulerad: bool,
    pub makulerad_orsak: String,
    pub makulerad_av: Option<String>,
    pub makulerad_tid: Option<String>,
    pub kan_makuleras: bool,
}

async fn makuleringshinder(
    conn: &mut sqlx::SqliteConnection,
    koppling_id: i64,
    verifikation_id: i64,
    ver_kalla: &str,
    faktura_id: Option<i64>,
    underlag_id: Option<i64>,
    ar_stangt: bool,
) -> Result<Option<&'static str>> {
    if ar_stangt {
        return Ok(Some("Räkenskapsåret är stängt. Kopplingar i ett stängt år kan inte ändras."));
    }
    if faktura_id.is_some() {
        return Ok(Some("Kopplingen hör till en faktura. Använd Rätta på verifikationen i stället."));
    }
    let Some(uid) = underlag_id else {
        return Ok(Some("Kopplingen saknar underlag och kan inte markeras som felaktig."));
    };
    if ver_kalla == "kvitto" {
        return Ok(Some("Verifikationen skapades från kvittot. Använd Rätta på verifikationen i stället."));
    }
    if matches!(ver_kalla, "utfardad" | "bokslut" | "arsavslut" | "moms") {
        return Ok(Some("Kopplingen hör till en faktura eller bokslutspost. Använd Rätta på verifikationen i stället."));
    }
    let (har_levskuld, har_kvitto_moms, bokford_med_koppling): (bool, bool, bool) = sqlx::query_as(
        "SELECT \
           EXISTS (SELECT 1 FROM verifikationrad WHERE verifikation_id = ?1 AND konto_id = 2440), \
           EXISTS (SELECT 1 FROM koppling k2 JOIN verifikation v2 ON v2.id = k2.verifikation_id \
                   WHERE k2.underlag_id = ?2 AND k2.makulerad = 0 AND v2.kalla = 'kvitto'), \
           EXISTS (SELECT 1 FROM andring a JOIN handelse h ON h.id = a.handelse_id \
                   WHERE a.slag = 'Koppling' AND a.objekt = ?3 AND a.handling = 'ny' \
                     AND h.kommando IN ('betala_leverantorsfaktura', 'bokfor_underlag', 'komplettera_kvitto', \
                                        'utfarda_faktura', 'kreditera_faktura', 'bokfor_inbetalning'))",
    )
    .bind(verifikation_id)
    .bind(uid)
    .bind(koppling_id)
    .fetch_one(&mut *conn)
    .await?;
    if har_levskuld || bokford_med_koppling {
        return Ok(Some(
            "Kopplingen hör till bokföringen av kvittot, en faktura eller en betalning. Använd Rätta på verifikationen i stället.",
        ));
    }
    if har_kvitto_moms {
        return Ok(Some(
            "Kopplingen hör till bokförd moms från kvittot. Använd Rätta på verifikationen i stället.",
        ));
    }
    Ok(None)
}

/// Markerar en felaktig tilläggskoppling mellan underlag och verifikation som makulerad.
/// Filen och kopplingen ligger kvar i historiken, verifikationens rader ändras aldrig,
/// och underlaget återgår till obokförda om det inte har någon annan giltig koppling.
/// Tillåts i låst momsperiod (påverkar inte bokföringen), men nekas i stängt räkenskapsår.
pub async fn makulera_koppling(
    db: &Db,
    ctx: &ForetagCtx,
    koppling_id: i64,
    orsak: &str,
) -> Result<KopplingInfo> {
    let orsak = orsak.trim();
    if orsak.is_empty() {
        return Err(Fel::regel("Ange en orsak till att kopplingen markeras som felaktig"));
    }

    let mut tx = db.begin_handelse(ctx, "makulera_koppling").await?;
    #[allow(clippy::type_complexity)]
    let rad: Option<(i64, i64, Option<i64>, Option<i64>, i64, String, i64)> = sqlx::query_as(
        "SELECT k.id, k.verifikation_id, k.faktura_id, k.underlag_id, k.makulerad, v.kalla, a.stangt \
         FROM koppling k \
         JOIN verifikation v ON v.id = k.verifikation_id \
         JOIN rakenskapsar a ON a.id = v.ar_id \
         WHERE k.id = ? AND a.foretag_id = ?",
    )
    .bind(koppling_id)
    .bind(ctx.id())
    .fetch_optional(&mut *tx)
    .await?;
    let Some((id, ver_id, faktura_id, underlag_id, makulerad, ver_kalla, ar_stangt)) = rad else {
        return Err(Fel::saknas("Kopplingen finns inte"));
    };
    if makulerad != 0 {
        return Err(Fel::konflikt("Kopplingen är redan markerad som felaktig"));
    }
    if let Some(hinder) =
        makuleringshinder(&mut tx, id, ver_id, &ver_kalla, faktura_id, underlag_id, ar_stangt != 0).await?
    {
        return Err(Fel::regel(hinder));
    }
    let uid = underlag_id.ok_or_else(|| Fel::regel("Kopplingen saknar underlag"))?;
    let nu = chrono::Utc::now().to_rfc3339();
    sqlx::query(
        "UPDATE koppling SET makulerad = 1, makulerad_orsak = ?, makulerad_av_id = ?, makulerad_tid = ? WHERE id = ?",
    )
    .bind(orsak)
    .bind(ctx.actor.user_id)
    .bind(&nu)
    .bind(id)
    .execute(&mut *tx)
    .await?;

    let (har_annan,): (bool,) = sqlx::query_as(
        "SELECT EXISTS (SELECT 1 FROM koppling WHERE underlag_id = ? AND makulerad = 0)",
    )
    .bind(uid)
    .fetch_one(&mut *tx)
    .await?;
    if !har_annan {
        sqlx::query(
            "UPDATE underlag SET status = CASE \
               WHEN total_ore IS NOT NULL OR datum IS NOT NULL OR leverantor != '' THEN 'klar' \
               ELSE 'ny' END \
             WHERE id = ? AND foretag_id = ? AND status = 'bokford'",
        )
        .bind(uid)
        .bind(ctx.id())
        .execute(&mut *tx)
        .await?;
    }

    let (filnamn,): (String,) = sqlx::query_as("SELECT filnamn FROM underlag WHERE id = ?")
        .bind(uid)
        .fetch_one(&mut *tx)
        .await?;
    let av_namn: Option<String> = sqlx::query_scalar(
        "SELECT COALESCE(NULLIF(namn, ''), anvandarnamn) FROM anvandare WHERE id = ?",
    )
    .bind(ctx.actor.user_id)
    .fetch_optional(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(KopplingInfo {
        id,
        underlag_id: uid,
        filnamn,
        makulerad: true,
        makulerad_orsak: orsak.to_string(),
        makulerad_av: av_namn.or_else(|| Some(ctx.actor.username.clone())),
        makulerad_tid: Some(nu),
        kan_makuleras: false,
    })
}

/// Listar alla underlagskopplingar (både aktiva och makulerade) för en verifikation.
pub async fn kopplingar_for_verifikation(
    db: &Db,
    foretag_id: i64,
    verifikation_id: i64,
) -> Result<Vec<KopplingInfo>> {
    let mut conn = db.pool().acquire().await?;
    #[allow(clippy::type_complexity)]
    let rader: Vec<(i64, i64, String, Option<i64>, i64, String, Option<String>, Option<String>, String, i64)> =
        sqlx::query_as(
            "SELECT k.id, u.id, u.filnamn, k.faktura_id, k.makulerad, k.makulerad_orsak, \
                    COALESCE(NULLIF(anv.namn, ''), anv.anvandarnamn), k.makulerad_tid, v.kalla, a.stangt \
             FROM koppling k \
             JOIN underlag u ON u.id = k.underlag_id \
             JOIN verifikation v ON v.id = k.verifikation_id \
             JOIN rakenskapsar a ON a.id = v.ar_id \
             LEFT JOIN anvandare anv ON anv.id = k.makulerad_av_id \
             WHERE k.verifikation_id = ? AND u.foretag_id = ? \
             ORDER BY k.id",
        )
        .bind(verifikation_id)
        .bind(foretag_id)
        .fetch_all(&mut *conn)
        .await?;

    let mut ut = Vec::with_capacity(rader.len());
    for (id, uid, filnamn, faktura_id, makulerad, orsak, av, tid, ver_kalla, ar_stangt) in rader {
        let kan_makuleras = if makulerad != 0 {
            false
        } else {
            makuleringshinder(&mut conn, id, verifikation_id, &ver_kalla, faktura_id, Some(uid), ar_stangt != 0)
                .await?
                .is_none()
        };
        ut.push(KopplingInfo {
            id,
            underlag_id: uid,
            filnamn,
            makulerad: makulerad != 0,
            makulerad_orsak: orsak,
            makulerad_av: av,
            makulerad_tid: tid,
            kan_makuleras,
        });
    }
    Ok(ut)
}

/// Listar alla aktivt kopplade underlag för en verifikation.
pub async fn for_verifikation(
    db: &Db,
    foretag_id: i64,
    verifikation_id: i64,
) -> Result<Vec<Underlag>> {
    let rows: Vec<Underlag> = sqlx::query_as(
        "SELECT u.* FROM underlag u \
         JOIN koppling k ON k.underlag_id = u.id \
         WHERE k.verifikation_id = ? AND k.makulerad = 0 AND u.foretag_id = ? \
         ORDER BY k.id",
    )
    .bind(verifikation_id)
    .bind(foretag_id)
    .fetch_all(db.pool())
    .await?;
    Ok(rows)
}

/// Hämtar ett underlags filbytes från `FileStore` och verifierar dess SHA-256 mot databasen.
pub async fn hamta_fil(
    db: &Db,
    store: &FileStore,
    foretag_id: i64,
    underlag_id: i64,
) -> Result<(Underlag, Vec<u8>)> {
    let u: Underlag = sqlx::query_as("SELECT * FROM underlag WHERE id = ? AND foretag_id = ?")
        .bind(underlag_id)
        .bind(foretag_id)
        .fetch_optional(db.pool())
        .await?
        .ok_or_else(|| Fel::saknas("Underlaget finns inte"))?;
    let bytes = store.read_verified(&u.fil, Some(&u.sha256))?;
    Ok((u, bytes))
}
