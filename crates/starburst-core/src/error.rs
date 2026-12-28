use thiserror::Error;

/// Errors produced by the StarBurst Technologies core library.
#[derive(Debug, Error)]
pub enum CoreError {
    #[error("invalid relay channel {0}; expected 1, 2, or 3")]
    InvalidChannel(u8),

    #[error("invalid pulse duration {0}ms; expected 100..=300000")]
    InvalidDuration(u32),

    #[error("missing Particle Cloud credentials (PARTICLE_ACCESS_TOKEN)")]
    MissingCredentials,

    #[error("HTTP request failed: {0}")]
    Http(String),

    #[error("Particle Cloud API error (HTTP {status}): {message}")]
    ParticleApi { status: u16, message: String },

    #[error("protocol error: {0}")]
    Protocol(String),
}
