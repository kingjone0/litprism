pub mod backup;
pub mod config;
pub mod db;
pub mod paths;
pub mod schema;
pub mod secrets;

pub use config::{load_config, patch_config, Config, ConfigError};
pub use db::{KnowledgeBase, KbError};
pub use paths::{resolve_roots, Roots};
pub use schema::{init_schema, schema_report, SCHEMA_VERSION};
pub use secrets::SecretStore;
