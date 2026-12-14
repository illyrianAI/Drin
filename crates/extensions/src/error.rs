use plugin_host::{package::PackageError, PluginError};

/// Why an extension could not be inspected, installed, loaded or run. Every message is shown to the user as is.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ExtError {
    #[error("{0}")]
    Io(String),
    #[error("package: {0}")]
    Package(#[from] PackageError),
    #[error("manifest: {0}")]
    Manifest(String),
    #[error("{0}")]
    Plugin(#[from] PluginError),
    #[error("signature: {0}")]
    Signature(String),
    #[error("policy: {0}")]
    Policy(String),
    #[error("extension `{0}` is not installed")]
    NotInstalled(String),
    #[error("version {offered} is not newer than the installed {installed}")]
    NotNewer { installed: String, offered: String },
    #[error("this update is signed by a different key (or not signed), but the installed version was signed; uninstall first if you trust the new publisher")]
    KeyChanged,
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    Limit(String),
}

impl From<app_io::IoError> for ExtError {
    fn from(e: app_io::IoError) -> Self {
        Self::Io(e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_error_reads_well() {
        let errors = [
            ExtError::Io("disk".into()),
            ExtError::Package(PackageError::NotWasm),
            ExtError::Manifest("bad id".into()),
            ExtError::Plugin(PluginError::Disabled),
            ExtError::Signature("invalid".into()),
            ExtError::Policy("blocked".into()),
            ExtError::NotInstalled("a.b".into()),
            ExtError::NotNewer { installed: "1.0.0".into(), offered: "0.9.0".into() },
            ExtError::KeyChanged,
            ExtError::Conflict("id clash".into()),
            ExtError::Limit("too many".into()),
        ];
        for e in errors {
            assert!(e.to_string().len() > 2, "{e:?}");
        }
        let io: ExtError = app_io::IoError::NoConfigDir.into();
        assert!(io.to_string().contains("config"));
    }
}
