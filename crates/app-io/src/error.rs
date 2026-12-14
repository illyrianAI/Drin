use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum IoError {
    #[error("{path}: {source}")]
    Io { path: PathBuf, source: std::io::Error },
    #[error("{path}: {source}")]
    Json { path: PathBuf, source: serde_json::Error },
    #[error("{path}: not a regular file (devices, pipes and sockets are refused)")]
    NotRegular { path: PathBuf },
    #[error("{path}: file is {len} bytes, over the {limit} byte limit")]
    TooLarge { path: PathBuf, len: u64, limit: u64 },
    #[error("{path}: file changed during the operation")]
    Changed { path: PathBuf },
    #[error("no config directory available on this system")]
    NoConfigDir,
    #[error("settings use unsupported schema version {0}")]
    SettingsVersion(u64),
}

pub type IoResult<T> = Result<T, IoError>;

impl IoError {
    pub fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::Io { path: path.into(), source }
    }
}
