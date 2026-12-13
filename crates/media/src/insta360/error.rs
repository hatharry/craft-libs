use std::io;

/// Errors from reading a container's Insta360 recording metadata.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// Reading the source failed.
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    /// A record ended before all required fields were read.
    #[error("truncated data while reading {0}")]
    Truncated(&'static str),
    /// Structurally invalid data.
    #[error("invalid data: {0}")]
    Invalid(String),
    /// A count or size exceeds the caller's limits.
    #[error("size limit exceeded: {0}")]
    TooLarge(&'static str),
    /// The trailer is laid out differently from every layout this reader knows. An `.insv` or
    /// `.lrv` from firmware that dropped the trailer, or a plain MP4, reads as the absence of a
    /// trailer rather than as this.
    #[error("unsupported Insta360 trailer layout: {0}")]
    Unsupported(String),
    /// The file holds no trailer at all.
    #[error("no Insta360 recording trailer found")]
    NoTrailer,
}

/// Result type for this module, with [`Error`] as the error.
pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn invalid<T>(msg: impl Into<String>) -> Result<T> {
    Err(Error::Invalid(msg.into()))
}

pub(crate) fn too_large<T>(what: &'static str) -> Result<T> {
    Err(Error::TooLarge(what))
}
