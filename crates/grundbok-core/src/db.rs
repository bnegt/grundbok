//! Databaslager för Grundbok (SQLite inbäddad med WAL & foreign_keys, samt förberett för PostgreSQL).

use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Utc;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{Sqlite, SqliteConnection, SqlitePool, Transaction};

use crate::ctx::{Actor, ForetagCtx, Kommando};
use crate::demo;
use crate::kontoplan::KONTON;
use crate::loggning;
use crate::nyckelskydd::Nyckelskydd;
use crate::types::{Fel, Result};
use crate::uppgradering::{self, BokforingsAvtryck, UppgraderingsInfo};

/// Schemats versioner i ordning. `PRAGMA user_version` anger hur många som har körts.
/// En migrering som har släppts ändras aldrig. Lägg till en ny sist i stället.
const MIGRERINGAR: &[&str] = &[
    include_str!("../migrations/sqlite/0001_initial.sql"),
    include_str!("../migrations/sqlite/0002_handelselogg.sql"),
    include_str!("../migrations/sqlite/0003_logga_allt.sql"),
    include_str!("../migrations/sqlite/0004_nekade_och_rensning.sql"),
    include_str!("../migrations/sqlite/0005_bfl_bilagor_och_dokument.sql"),
    include_str!("../migrations/sqlite/0006_fil_sha256.sql"),
    include_str!("../migrations/sqlite/0007_privat_uttag.sql"),
    include_str!("../migrations/sqlite/0008_ai_installning.sql"),
    include_str!("../migrations/sqlite/0009_koppling_makulering.sql"),
    include_str!("../migrations/sqlite/0010_egen_lon.sql"),
    include_str!("../migrations/sqlite/0011_plugin_aktivering.sql"),
    include_str!("../migrations/sqlite/0012_konteringsmall.sql"),
    include_str!("../migrations/sqlite/0013_periodisering.sql"),
];

/// Huvudpool för Grundbok-motorn.
#[derive(Debug, Clone)]
pub struct Db {
    pool: SqlitePool,
    nyckelskydd: Arc<Nyckelskydd>,
    db_path: Option<PathBuf>,
    uppgraderingsnotis: Arc<Mutex<Option<UppgraderingsInfo>>>,
}

/// Returnerar sant om ett SQLx-fel är SQLite `SQLITE_BUSY` (kod 5) eller `SQLITE_LOCKED` (kod 6).
fn ar_sqlite_busy(err: &sqlx::Error) -> bool {
    matches!(
        err,
        sqlx::Error::Database(db_err)
            if matches!(db_err.code().as_deref(), Some("5" | "6" | "261" | "517"))
    )
}

impl Db {
    /// Öppnar eller skapar en SQLite-databas på fil, kör migrering och laddar BAS-kontoplanen.
    pub async fn connect_sqlite(path: impl AsRef<Path>) -> Result<Self> {
        Self::connect_sqlite_med_nyckel(path, Nyckelskydd::standard()).await
    }

    /// Som [`Db::connect_sqlite`], men med ett givet nyckelskydd för krypterade AI-nycklar.
    pub async fn connect_sqlite_med_nyckel(path: impl AsRef<Path>, nyckelskydd: Nyckelskydd) -> Result<Self> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let opts = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .foreign_keys(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Full)
            .busy_timeout(Duration::from_secs(10));
        let mut forsok = 0u32;
        let pool = loop {
            match SqlitePoolOptions::new()
                .max_connections(8)
                .connect_with(opts.clone())
                .await
            {
                Ok(p) => break p,
                Err(e) if ar_sqlite_busy(&e) && forsok < 20 => {
                    // Två processer som samtidigt byter en äldre databas från DELETE till WAL
                    // kan få SQLITE_BUSY direkt utan att SQLite väntar på busy_timeout.
                    forsok += 1;
                    tokio::time::sleep(Duration::from_millis(25 * u64::from(forsok))).await;
                }
                Err(e) => return Err(e.into()),
            }
        };
        let db = Self {
            pool,
            nyckelskydd: Arc::new(nyckelskydd),
            db_path: Some(path.to_path_buf()),
            uppgraderingsnotis: Arc::new(Mutex::new(None)),
        };
        db.init_schema().await?;
        Ok(db)
    }

    /// Skapar en in-memory SQLite-databas för tester (med alla triggers & kontoplan).
    pub async fn connect_memory() -> Result<Self> {
        let opts = SqliteConnectOptions::from_str("sqlite::memory:")?
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(10));
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await?;
        let db = Self {
            pool,
            nyckelskydd: Arc::new(Nyckelskydd::slumpad()),
            db_path: None,
            uppgraderingsnotis: Arc::new(Mutex::new(None)),
        };
        db.init_schema().await?;
        Ok(db)
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// Nyckelskyddet som används för krypterade API-nycklar till AI-tjänster.
    pub fn nyckelskydd(&self) -> &Nyckelskydd {
        &self.nyckelskydd
    }

    /// Information om databasen uppgraderades vid denna start (visas en gång i webbklienten).
    pub fn uppgraderingsnotis(&self) -> Option<UppgraderingsInfo> {
        self.uppgraderingsnotis.lock().ok().and_then(|g| g.clone())
    }

    /// Kvitterar uppgraderingsnotisen så att den inte visas igen.
    pub fn kvittera_uppgraderingsnotis(&self) {
        if let Ok(mut g) = self.uppgraderingsnotis.lock() {
            *g = None;
        }
    }

    /// Nuvarande schemaversion som den här binären stöder.
    pub fn aktuell_schemaversion() -> usize {
        MIGRERINGAR.len()
    }

    /// Skapar eller uppgraderar schemat och fyller på BAS-kontoplanen (idempotent).
    async fn init_schema(&self) -> Result<()> {
        let (version,): (i64,) = sqlx::query_as("PRAGMA user_version").fetch_one(&self.pool).await?;
        if version != MIGRERINGAR.len() as i64 {
            self.uppgradera_schema().await?;
        }
        {
            let mut tx = self.begin_write().await?;
            loggning::installera(&mut tx, loggning::TABELLER).await?;
            tx.commit().await?;
        }
        self.seed_kontoplan().await?;
        self.kryptera_klartext_ai_nycklar().await?;
        Ok(())
    }

    /// Krypterar eventuella äldre AI-nycklar som ligger i klartext i `ai_installning` och rensar
    /// klartextspår ur databasfilen och WAL-filen via `VACUUM` + `wal_checkpoint(TRUNCATE)`.
    async fn kryptera_klartext_ai_nycklar(&self) -> Result<()> {
        let (finns_klartext,): (bool,) = sqlx::query_as(
            "SELECT EXISTS (SELECT 1 FROM ai_installning \
             WHERE api_nyckel != '' AND api_nyckel NOT LIKE 'enc:v1:%')",
        )
        .fetch_one(&self.pool)
        .await?;
        if !finns_klartext {
            return Ok(());
        }
        if let Err(e) = self.nyckelskydd.forbered() {
            // Bokföringen ska gå att öppna ändå. Nycklarna krypteras vid nästa start där det går.
            tracing::error!("Sparade AI-nycklar ligger kvar okrypterade i databasen. {e}");
            return Ok(());
        }
        let mut tx = self.begin_write().await?;
        // Läs om under skrivlåset så att inte två samtidiga starter krypterar/kör VACUUM båda två.
        let klartext_rader: Vec<(i64, String, String)> = sqlx::query_as(
            "SELECT foretag_id, leverantor, api_nyckel FROM ai_installning \
             WHERE api_nyckel != '' AND api_nyckel NOT LIKE 'enc:v1:%'",
        )
        .fetch_all(&mut *tx)
        .await?;
        if klartext_rader.is_empty() {
            tx.rollback().await?;
            return Ok(());
        }
        let antal = klartext_rader.len();
        loggning::avinstallera(&mut tx).await?;
        for (foretag_id, leverantor, klartext) in klartext_rader {
            let krypterad = self.nyckelskydd.kryptera(foretag_id, &leverantor, &klartext)?;
            sqlx::query("UPDATE ai_installning SET api_nyckel = ? WHERE foretag_id = ? AND leverantor = ?")
                .bind(&krypterad)
                .bind(foretag_id)
                .bind(&leverantor)
                .execute(&mut *tx)
                .await?;
        }
        loggning::installera(&mut tx, loggning::TABELLER).await?;
        tx.commit().await?;
        // Skriv om databasfilen och töm WAL-filen så att klartexten inte ligger kvar i gamla sidor.
        for forsok in 0u32..20 {
            match sqlx::query("VACUUM").execute(&self.pool).await {
                Ok(_) => break,
                Err(e) if ar_sqlite_busy(&e) && forsok + 1 < 20 => {
                    tokio::time::sleep(Duration::from_millis(50 * u64::from(forsok + 1))).await;
                }
                Err(e) => return Err(e.into()),
            }
        }
        let _ = sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)").execute(&self.pool).await;
        tracing::info!("Krypterade {antal} befintliga AI-nycklar i databasen");
        Ok(())
    }

    /// Kör de migreringar som saknas med säkerhetskopia och bokföringskontroll före och efter.
    /// Går något fel rullas allt tillbaka och databasen är orörd.
    async fn uppgradera_schema(&self) -> Result<()> {
        self.uppgradera_schema_med(MIGRERINGAR).await
    }

    /// Intern och testbar version som tar en egen migreringslista (t.ex. för fel- och rullningstester).
    #[doc(hidden)]
    pub async fn uppgradera_schema_med(&self, migreringar: &[&str]) -> Result<()> {
        let mal_version = migreringar.len();
        // Läs aktuell version innan skrivlåset för att avgöra om en säkerhetskopia behövs.
        let for_version = self.las_schemaversion().await?;
        if for_version > mal_version as i64 {
            return Err(Fel::regel(format!(
                "Databasen har schemaversion {for_version}, men det här programmet känner bara till {mal_version}. Uppgradera Grundbok."
            )));
        }
        if for_version as usize == mal_version {
            return Ok(());
        }

        // Skapa en kontrollerad säkerhetskopia före uppgradering av en befintlig, icke-demo databas.
        let behov_kopia = for_version > 0
            && self
                .db_path
                .as_deref()
                .is_some_and(|p| !p.parent().is_some_and(demo::ar_demokatalog));

        let skapad_kopia = if behov_kopia {
            let db_path = self.db_path.as_deref().unwrap();
            Some(
                uppgradering::skapa_och_kontrollera_kopia(
                    &self.pool,
                    db_path,
                    for_version as usize,
                    mal_version,
                )
                .await?,
            )
        } else {
            None
        };

        let mut tx = self.begin_write().await?;
        // Läs om versionen under skrivlåset ifall en annan process redan hann uppgradera.
        let (mut version,): (i64,) = sqlx::query_as("PRAGMA user_version").fetch_one(&mut *tx).await?;
        if version == 0 {
            // Databaser från tiden före versionsnumret har redan det första schemat
            let (finns,): (bool,) = sqlx::query_as(
                "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'verifikation')",
            )
            .fetch_one(&mut *tx)
            .await?;
            version = i64::from(finns);
        }
        let korda = usize::try_from(version).ok().filter(|v| *v <= mal_version).ok_or_else(|| {
            Fel::regel(format!(
                "Databasen har schemaversion {version}, men det här programmet känner bara till {mal_version}. Uppgradera Grundbok."
            ))
        })?;
        if korda == mal_version {
            tx.rollback().await?;
            // En annan process hann före – ta bort den överflödiga kopia som just denna process skapade.
            if let Some(kopia) = skapad_kopia {
                let _ = std::fs::remove_file(kopia);
            }
            return Ok(());
        }

        let avtryck_fore = if korda > 0 {
            Some(BokforingsAvtryck::las(&mut tx).await?)
        } else {
            None
        };

        loggning::avinstallera(&mut tx).await?;
        for sql in &migreringar[korda..] {
            sqlx::raw_sql(sql).execute(&mut *tx).await?;
        }
        sqlx::raw_sql(&format!("PRAGMA user_version = {mal_version}")).execute(&mut *tx).await?;
        loggning::installera(&mut tx, loggning::TABELLER).await?;

        if let Some(fore) = avtryck_fore {
            let efter = BokforingsAvtryck::las(&mut tx).await?;
            fore.jamfor(&efter)?;
            uppgradering::kontrollera_integritet(&mut tx).await?;
        }

        tx.commit().await?;

        if korda > 0 && korda < mal_version {
            if let Some(kopia) = skapad_kopia {
                let sokvag = kopia.display().to_string();
                tracing::info!(
                    "Databasens schema uppgraderat från version {korda} till {mal_version}. Säkerhetskopia: {sokvag}"
                );
                if let Ok(mut g) = self.uppgraderingsnotis.lock() {
                    *g = Some(UppgraderingsInfo {
                        fran_version: korda,
                        till_version: mal_version,
                        kopia_sokvag: sokvag,
                        tid: Utc::now().to_rfc3339(),
                    });
                }
            } else {
                tracing::info!("Databasens schema uppgraderat från version {korda} till {mal_version}");
            }
        }
        Ok(())
    }

    async fn las_schemaversion(&self) -> Result<i64> {
        let (mut version,): (i64,) = sqlx::query_as("PRAGMA user_version").fetch_one(&self.pool).await?;
        if version == 0 {
            let (finns,): (bool,) = sqlx::query_as(
                "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'verifikation')",
            )
            .fetch_one(&self.pool)
            .await?;
            version = i64::from(finns);
        }
        Ok(version)
    }

    /// Lägger in BAS-kontoplanen om den saknas.
    pub async fn seed_kontoplan(&self) -> Result<()> {
        let mut tx = self.begin_write().await?;
        for k in KONTON {
            sqlx::query(
                "INSERT OR IGNORE INTO konto (nummer, namn, momskod, kategori, aktiv, egen) VALUES (?, ?, ?, ?, 1, ?)",
            )
            .bind(i64::from(k.nummer))
            .bind(k.namn)
            .bind(k.momskod)
            .bind(k.kategori)
            .bind(i64::from(k.egen))
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Startar en skrivtransaktion med SQLites omedelbara skrivlås (`BEGIN IMMEDIATE`)
    /// så att nummerserier aldrig kan krocka.
    ///
    /// Bara för tabeller som inte hör till bokföringen, som `idempotency_post`.
    /// Allt annat skrivs med [`Db::begin_handelse`].
    pub async fn begin_write(&self) -> Result<Transaction<'_, Sqlite>> {
        let tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        Ok(tx)
    }

    /// Startar en skrivtransaktion som hör till en rad i händelseloggen.
    ///
    /// Körs den inom ett kommando gäller kommandots namn och händelse, annars blir det en egen
    /// händelse med `namn`. Rullas transaktionen tillbaka blir det ingen händelse.
    pub async fn begin_handelse(&self, ctx: &ForetagCtx, namn: &str) -> Result<SkrivTx<'_>> {
        SkrivTx::starta(self.begin_write().await?, ctx, namn).await
    }

    /// Som [`Db::begin_handelse`], för det som inte behöver höra till ett företag.
    pub(crate) async fn begin_handelse_utan_foretag(
        &self,
        foretag_id: Option<i64>,
        actor: &Actor,
        namn: &str,
    ) -> Result<SkrivTx<'_>> {
        let mut tx = self.begin_write().await?;
        let handelse_id = skapa_handelse(&mut tx, foretag_id, actor, namn, None, None).await?;
        SkrivTx::med_handelse(tx, handelse_id, None).await
    }

    /// Listar poster i ändringsloggen för ett företag (senaste först).
    pub async fn lista_andringar(
        &self,
        foretag_id: i64,
        slag: Option<&str>,
        limit: Option<i64>,
        offset: Option<i64>,
    ) -> Result<Vec<Andring>> {
        let mut qb: sqlx::QueryBuilder<Sqlite> =
            sqlx::QueryBuilder::new("SELECT * FROM andring WHERE foretag_id = ");
        qb.push_bind(foretag_id);
        if let Some(s) = slag.map(str::trim).filter(|s| !s.is_empty()) {
            qb.push(" AND slag = ");
            qb.push_bind(s.to_string());
        }
        qb.push(" ORDER BY id DESC");
        match (limit, offset) {
            (Some(lim), Some(off)) => {
                qb.push(" LIMIT ");
                qb.push_bind(lim.max(0));
                qb.push(" OFFSET ");
                qb.push_bind(off.max(0));
            }
            (Some(lim), None) => {
                qb.push(" LIMIT ");
                qb.push_bind(lim.max(0));
            }
            (None, Some(off)) => {
                qb.push(" LIMIT -1 OFFSET ");
                qb.push_bind(off.max(0));
            }
            (None, None) => {}
        }
        let rows: Vec<Andring> = qb.build_query_as().fetch_all(self.pool()).await?;
        Ok(rows)
    }

    /// Hämtar en enskild rad ur ändringsloggen för ett företag.
    pub async fn hamta_andring(&self, foretag_id: i64, id: i64) -> Result<Andring> {
        sqlx::query_as("SELECT * FROM andring WHERE id = ? AND foretag_id = ?")
            .bind(id)
            .bind(foretag_id)
            .fetch_optional(self.pool())
            .await?
            .ok_or_else(|| Fel::saknas(format!("Ändringspost {id} hittades inte")))
    }
}

/// En skrivtransaktion som hör till en rad i `handelse`. Skapas med [`Db::begin_handelse`].
///
/// Funktioner som skriver tar en `&mut SkrivTx`, så att ingen ändring kan göras utan händelse.
pub struct SkrivTx<'a> {
    tx: Transaction<'a, Sqlite>,
    handelse_id: i64,
    kommando: Option<Arc<Kommando>>,
}

impl<'a> SkrivTx<'a> {
    pub(crate) async fn starta(mut tx: Transaction<'a, Sqlite>, ctx: &ForetagCtx, namn: &str) -> Result<Self> {
        let kommando = ctx.kommando.clone();
        let handelse_id = match ctx.handelse_id() {
            Some(id) => id,
            None => {
                let namn = kommando.as_ref().map_or(namn, |k| &k.namn);
                let orsakad_av = kommando.as_ref().and_then(|k| k.orsakad_av);
                let angrar = kommando.as_ref().and_then(|k| k.angrar);
                skapa_handelse(&mut tx, Some(ctx.id()), &ctx.actor, namn, orsakad_av, angrar).await?
            }
        };
        Self::med_handelse(tx, handelse_id, kommando).await
    }

    /// Anger händelsen för loggtriggrarna. Utan den stoppar de varje ändring.
    async fn med_handelse(
        mut tx: Transaction<'a, Sqlite>,
        handelse_id: i64,
        kommando: Option<Arc<Kommando>>,
    ) -> Result<Self> {
        sqlx::query("INSERT INTO pagaende_handelse (id, handelse_id) VALUES (1, ?)")
            .bind(handelse_id)
            .execute(&mut *tx)
            .await?;
        Ok(Self { tx, handelse_id, kommando })
    }

    pub(crate) fn handelse_id(&self) -> i64 {
        self.handelse_id
    }

    /// Sparar ändringarna. Vid en provkörning rullas de tillbaka.
    pub async fn commit(mut self) -> Result<()> {
        if self.kommando.as_ref().is_some_and(|k| k.prov) {
            return self.rollback().await;
        }
        sqlx::query("DELETE FROM pagaende_handelse").execute(&mut *self.tx).await?;
        self.tx.commit().await?;
        if let Some(k) = self.kommando {
            // Redan satt om kommandot har fler transaktioner. Då är det samma id.
            let _ = k.handelse_id.set(self.handelse_id);
        }
        Ok(())
    }

    pub async fn rollback(self) -> Result<()> {
        Ok(self.tx.rollback().await?)
    }
}

impl Deref for SkrivTx<'_> {
    type Target = SqliteConnection;

    fn deref(&self) -> &SqliteConnection {
        &self.tx
    }
}

impl DerefMut for SkrivTx<'_> {
    fn deref_mut(&mut self) -> &mut SqliteConnection {
        &mut self.tx
    }
}

async fn skapa_handelse(
    conn: &mut SqliteConnection,
    foretag_id: Option<i64>,
    actor: &Actor,
    kommando: &str,
    orsakad_av: Option<i64>,
    angrar: Option<i64>,
) -> Result<i64> {
    // Användare 0 är systemet självt, innan någon användare finns
    let res = sqlx::query(
        "INSERT INTO handelse (foretag_id, anvandare_id, via, kommando, orsakad_av_id, angrar_id) \
         VALUES (?, NULLIF(?, 0), ?, ?, ?, ?)",
    )
    .bind(foretag_id)
    .bind(actor.user_id)
    .bind(&actor.via)
    .bind(kommando)
    .bind(orsakad_av)
    .bind(angrar)
    .execute(conn)
    .await?;
    Ok(res.last_insert_rowid())
}

/// En post i företagets ändringslogg (`andring`).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, sqlx::FromRow)]
pub struct Andring {
    pub id: i64,
    /// Händelsen ändringen hör till. Tomt för rader från tiden före händelseloggen.
    pub handelse_id: Option<i64>,
    pub foretag_id: Option<i64>,
    pub tid: String,
    pub anvandare_id: Option<i64>,
    pub via: String,
    pub slag: String,
    pub objekt: i64,
    pub handling: String,
    pub namn: String,
    pub falt: String,
    pub anrop: String,
    pub efterhand: i64,
    /// `bokfort`, `regler` eller `fritt`, se [`loggning::Klass`].
    pub klass: Option<String>,
}
