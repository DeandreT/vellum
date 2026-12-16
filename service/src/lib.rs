mod administration;
mod agent;
mod analysis;
pub mod api;
pub mod auth;
pub mod database;
mod offline;
mod production;
pub mod recovery;
pub mod release;
pub mod storage;
pub mod telemetry;
pub mod worker;

pub static MIGRATIONS: sqlx::migrate::Migrator = sqlx::migrate!();
