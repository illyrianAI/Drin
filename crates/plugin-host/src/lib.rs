//! Sandboxed WebAssembly extensions (ABI v1: formats, commands, validators, previews, providers).
//!
//! A module can import nothing but the few `drin.*` functions its granted capabilities allow: it cannot read
//! files, use the network, tell the time, or see the environment. It runs under hard limits on CPU (sliced fuel
//! with wall-clock timeout and cancellation), memory, input/output/meta size, and host-call quotas.

pub mod abi;
mod abi_providers;
mod adapter;
mod error;
mod host;
pub mod imports;
pub mod package;
pub mod sha256;
pub mod slot;
pub mod storage;
#[cfg(feature = "testkit")]
#[doc(hidden)]
pub mod testkit;

pub use adapter::{FormatSpec, PluginFormat};
pub use error::PluginError;
pub use host::{check_module, CallStats, Limits, Manifest, ModuleReport, Plugin};
pub use imports::{Grants, HostServices, LogLevel, MemoryServices, Progress};
pub use slot::{CallObserver, ExtensionSlot, Loader, SlotStatus};
pub use storage::KvStore;
