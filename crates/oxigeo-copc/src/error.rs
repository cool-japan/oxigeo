//! Error types for oxigeo-copc

use thiserror::Error;

/// Errors that can occur when parsing COPC / LAS files.
#[derive(Debug, Error)]
pub enum CopcError {
    /// The binary data does not conform to the expected format.
    #[error("Invalid format: {0}")]
    InvalidFormat(String),

    /// Unsupported LAS version encountered.
    #[error("Unsupported LAS version: {0}.{1}")]
    UnsupportedVersion(u8, u8),

    /// An I/O error occurred.
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    /// [`crate::laz::decompress_chunk`] was asked for a point format it does not know.
    ///
    /// The readers ([`crate::CopcReader`], [`crate::PointReader`]) decompress every
    /// format.
    #[error("Unsupported LAZ point format: {format_id} (only formats 0 and 1 are supported)")]
    UnsupportedLazFormat {
        /// LAS point data record format ID (0-10) that is not yet supported.
        format_id: u8,
    },

    /// An internal LASzip decoder invariant was violated (malformed compressed stream).
    #[error("LAZ decoder error: {0}")]
    LazDecoderError(String),
}
