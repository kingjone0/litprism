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

pub fn browser_port_allowed(port: u16) -> bool {
    !matches!(
        port,
        0..=1023 | 1719 | 1720 | 1723 | 2049 | 3659 | 4045 | 5060 | 5061 | 6000 | 6566
            | 6665..=6669 | 6697 | 10080
    )
}
