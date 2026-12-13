mod agent;
pub mod api;
pub mod auth;
pub mod database;
mod production;
pub mod recovery;
pub mod release;
pub mod storage;
pub mod worker;

pub static MIGRATIONS: sqlx::migrate::Migrator = sqlx::migrate!();
