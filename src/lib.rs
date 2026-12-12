//! NaveMix — live sound console and mix assistant for church teams.

pub mod actions;
pub mod ai;
pub mod app;
pub mod audio;
pub mod audio_input;
pub mod backends;
pub mod eq;
pub mod error;
pub mod evals;
pub mod mcp;
pub mod midi;
pub mod models;
pub mod parts;
pub mod server;
pub mod storage;

/// Honor existing installations until the operator switches to NAVEMIX_*.
pub fn config_var(key: &str) -> Result<String, std::env::VarError> {
    match std::env::var(format!("NAVEMIX_{key}")) {
        Err(std::env::VarError::NotPresent) => std::env::var(format!("HOLYSOUND_{key}")),
        value => value,
    }
}
