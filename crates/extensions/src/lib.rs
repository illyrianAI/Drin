//! Installable extensions: manifest, trust (hash pinning and Ed25519 signatures), admin policy, installation,
//! persistent state and the runtime that loads, runs and unloads them. GUI-free; the app drives it through
//! [`Runtime`]. See `docs/extensions/`.

mod calls;
pub mod declarative;
mod dev;
mod error;
mod inflight;
pub mod install;
pub mod internet;
mod loader;
pub mod locale_font;
pub mod log;
pub mod manifest;
pub mod policy;
pub mod providers;
mod runtime;
mod runtime_ops;
mod services;
pub mod settings;
pub mod shortcut;
pub mod source_control;
pub mod state;
pub mod storage;
mod tables;
pub mod trust;
mod views;

pub use calls::CommandResult;
pub use error::ExtError;
pub use install::InstallAction;
pub use install::{inspect_bytes, inspect_file, PackageInfo};
pub use log::{LogLine, LogRing};
pub use manifest::Manifest;
pub use plugin_host::abi::CodecDecodeOutcome;
pub use policy::{Policy, PolicyState};
pub use providers::{ProviderAnswer, ProviderEntry};
pub use runtime::{CommandEntry, Origin, Runtime, StartOptions};
pub use shortcut::Shortcut;
pub use tables::{CodecEntry, ContextMenuCommand, ExtensionViewContribution, KeyEntry, SnippetEntry, ThemeEntry};
pub use trust::Trust;
pub use views::{ExtensionView, InternetView};

/// Most extensions installed at once (each may contribute formats, which the registry also caps).
pub const MAX_INSTALLED: usize = 32;
