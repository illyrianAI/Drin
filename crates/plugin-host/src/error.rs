/// Why a plugin could not be loaded or a call failed. After any call error the plugin is disabled.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PluginError {
    #[error("invalid plugin module: {0}")]
    Invalid(String),
    #[error("plugin requests capabilities it is not allowed (imports `{0}`)")]
    ForbiddenImport(String),
    #[error("plugin does not export `{0}`")]
    MissingExport(&'static str),
    #[error("plugin trapped or ran out of its CPU budget: {0}")]
    Trap(String),
    #[error("input of {0} bytes exceeds the plugin limit")]
    InputTooLarge(usize),
    #[error("plugin returned an invalid result: {0}")]
    BadOutput(&'static str),
    #[error("plugin is disabled after an earlier failure")]
    Disabled,
    #[error("extension uses ABI version {0}; this Drin supports version 1")]
    AbiVersion(i32),
    #[error("extension call was cancelled")]
    Cancelled,
    #[error("extension exceeded its wall-clock time limit")]
    TimedOut,
    #[error("extension code may not run on the UI thread")]
    RefusedOnUiThread,
    #[error("extension could not be loaded: {0}")]
    Load(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_error_has_a_readable_message() {
        for (e, needle) in [
            (PluginError::Invalid("x".into()), "invalid plugin"),
            (PluginError::ForbiddenImport("env.f".into()), "env.f"),
            (PluginError::MissingExport("run"), "`run`"),
            (PluginError::Trap("t".into()), "CPU budget"),
            (PluginError::InputTooLarge(9), "9 bytes"),
            (PluginError::BadOutput("oops"), "oops"),
            (PluginError::Disabled, "disabled"),
            (PluginError::AbiVersion(3), "version 3"),
            (PluginError::Cancelled, "cancelled"),
            (PluginError::TimedOut, "wall-clock"),
            (PluginError::RefusedOnUiThread, "UI thread"),
            (PluginError::Load("hash".into()), "hash"),
        ] {
            assert!(e.to_string().contains(needle), "{e}");
        }
    }
}
