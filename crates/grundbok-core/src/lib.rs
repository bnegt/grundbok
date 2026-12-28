//! Grundbok – fristående, typsäker bokföringsmotor i ren Rust.
//!
//! Innehåller inga beroenden till webbramverk (ingen Axum, ingen Django).

pub mod ab;
pub mod ab_bokslut;
pub mod ai_providers;
pub mod angra;
pub mod arsbokslut;
pub mod auth;
pub mod avlasning;
pub mod bank;
pub mod bankfil;
pub mod bankforslag;
pub mod betalning;
pub mod bokslut;
pub mod command;
pub mod ctx;
pub mod db;
pub mod delagare;
pub mod demo;
pub mod dokument;
pub mod egen_lon;
pub mod faktura;
pub mod filstore;
pub mod foretag;
pub mod forslag;
pub mod handelselogg;
pub mod ink2;
pub mod ink2_rutor;
pub mod ink4;
pub mod inventarier;
pub mod k2_ab;
pub mod kontroll;
pub mod kontoplan;
pub mod konteringsmall;
pub mod kundfil;
pub mod loggning;
pub mod mall;
pub mod medlemmar;
pub mod modul;
pub mod moms;
pub mod nyckelskydd;
pub mod oversikt;
pub mod paket;
pub mod pdf;
pub mod planenlig;
pub mod rapporter;
pub mod reskontra;
pub mod sie;
pub mod tjanst;
pub mod types;
pub mod underlag;
pub mod webhooks;

pub use ctx::{Actor, ForetagCtx};
pub use db::{Db, SkrivTx};
pub use filstore::FileStore;
pub use types::{Bolagsform, Fel, ForetagId, KontoNr, Metod, Ore, Result};
