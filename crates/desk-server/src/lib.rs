pub mod api;
pub mod mailer;
pub mod sqlite_store;
pub mod store;
pub mod supabase_store;

pub const SCHEMA_SQL: &str = include_str!("../../../supabase/migrations/001_init.sql");
