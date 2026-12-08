//! Error types for the `cutcore` domain crate.

use std::path::{Path, PathBuf};

/// Convenient result alias using [`CutError`].
pub type Result<T> = std::result::Result<T, CutError>;

/// Domain and persistence errors produced by `cutcore`.
#[derive(Debug, thiserror::Error)]
pub enum CutError {
    /// Filesystem I/O failure associated with a specific path.
    #[error("I/O error at '{}': {source}", path.display())]
    Io {
        /// Path that caused the I/O failure.
        path: PathBuf,
        /// Underlying OS I/O error.
        #[source]
        source: std::io::Error,
    },

    /// JSON serialization or deserialization failure.
    #[error("JSON serialization error ({context}): {source}")]
    Serialization {
        /// Human-readable context describing what was being serialized or parsed.
        context: String,
        /// Underlying `serde_json` error.
        #[source]
        source: serde_json::Error,
    },

    /// No `project.json` was found in the requested directory.
    #[error("Project file not found at '{}'", .0.display())]
    ProjectNotFound(PathBuf),

    /// A `project.json` already exists in the target directory.
    #[error("Project already exists at '{}'", .0.display())]
    ProjectAlreadyExists(PathBuf),

    /// Project file schema version is not supported by this version of `cutcore`.
    #[error("Unsupported project schema version {found} (supported: {supported})")]
    UnsupportedSchemaVersion {
        /// Schema version found in the file.
        found: u32,
        /// Schema version supported by this build.
        supported: u32,
    },

    /// Project name failed validation (e.g. empty or whitespace-only).
    #[error("Invalid project name: {0}")]
    InvalidProjectName(String),

    /// Generic invalid domain input.
    #[error("Invalid input: {0}")]
    InvalidInput(String),

    /// Failed to parse an FCPXML document.
    #[error("FCPXML parse error: {0}")]
    FcpxmlParse(String),

    /// Failed to export an FCPXML document.
    #[error("FCPXML export error: {0}")]
    FcpxmlExport(String),

    /// Invalid rational time value or string representation.
    #[error("Invalid time: {0}")]
    InvalidTime(String),

    /// Invalid `file://` URL or filesystem path for URL conversion.
    #[error("Invalid URL: {0}")]
    InvalidUrl(String),

    /// Failed to probe media metadata via `ffprobe`.
    #[error("Failed to probe media '{}': {reason}", path.display())]
    ProbeFailed {
        /// Media file path that failed probing.
        path: PathBuf,
        /// Human-readable failure reason.
        reason: String,
    },

    /// Failed to generate thumbnails via `ffmpeg`.
    #[error("Failed to generate thumbnails for '{}': {reason}", path.display())]
    ThumbnailFailed {
        /// Media file path that failed thumbnail generation.
        path: PathBuf,
        /// Human-readable failure reason.
        reason: String,
    },

    /// Operation was cooperatively cancelled by the caller.
    #[error("Operation cancelled")]
    Cancelled,
}

impl CutError {
    /// Constructs a [`CutError::Io`] from a path and `std::io::Error`.
    pub fn io(path: impl AsRef<Path>, source: std::io::Error) -> Self {
        Self::Io {
            path: path.as_ref().to_path_buf(),
            source,
        }
    }

    /// Constructs a [`CutError::Serialization`] from context and `serde_json::Error`.
    pub fn serialization(context: impl Into<String>, source: serde_json::Error) -> Self {
        Self::Serialization {
            context: context.into(),
            source,
        }
    }

    /// Constructs a [`CutError::ProbeFailed`] from a path and reason string.
    pub fn probe_failed(path: impl AsRef<Path>, reason: impl Into<String>) -> Self {
        Self::ProbeFailed {
            path: path.as_ref().to_path_buf(),
            reason: reason.into(),
        }
    }

    /// Constructs a [`CutError::ThumbnailFailed`] from a path and reason string.
    pub fn thumbnail_failed(path: impl AsRef<Path>, reason: impl Into<String>) -> Self {
        Self::ThumbnailFailed {
            path: path.as_ref().to_path_buf(),
            reason: reason.into(),
        }
    }
}
