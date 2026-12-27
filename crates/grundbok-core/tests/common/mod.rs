//! Gemensamt för testerna.

use grundbok_core::{Actor, Db, ForetagCtx};
use sqlx::sqlite::{SqliteArguments, SqliteQueryResult};
use sqlx::{query::Query, Sqlite};

/// Ändrar databasen direkt, förbi reglerna i koden men i en händelse som loggen kräver.
pub async fn andra<'q>(db: &Db, q: Query<'q, Sqlite, SqliteArguments<'q>>) -> sqlx::Result<SqliteQueryResult> {
    let ctx = ForetagCtx::new(1, Actor::new(1, "test", "test"));
    let mut tx = db.begin_handelse(&ctx, "test").await.unwrap();
    let svar = q.execute(&mut *tx).await?;
    tx.commit().await.unwrap();
    Ok(svar)
}
