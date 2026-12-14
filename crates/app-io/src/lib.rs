//! Disk access: file reading/writing, external-change detection, settings and session storage.

pub mod editor_settings;
pub mod error;
pub mod files;
#[cfg(any(target_os = "android", test))]
pub mod import;
pub mod instance;
pub mod paths;
pub mod recovery;
pub mod session;
pub mod settings;
pub mod stamp;
pub mod store;

pub use error::{IoError, IoResult};
pub use session::{Session, WindowState};
pub use settings::Settings;
pub use stamp::{ExternalChange, FileStamp};

/// Units used by Linux procfs. Resolve the OS values once, including on large-page systems.
#[cfg(target_os = "linux")]
pub fn proc_units() -> (u64, u64) {
    static UNITS: std::sync::OnceLock<(u64, u64)> = std::sync::OnceLock::new();
    *UNITS.get_or_init(|| (rustix::param::page_size() as u64, rustix::param::clock_ticks_per_second()))
}
#[cfg(all(test, target_os = "linux"))]
#[test]
fn proc_units_are_positive() {
    let (size, hz) = proc_units();
    assert!(size.is_power_of_two() && hz > 0);
}
