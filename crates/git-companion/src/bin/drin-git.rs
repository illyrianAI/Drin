#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
fn main() -> std::io::Result<()> {
    git_companion::run_companion()
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
fn main() -> std::io::Result<()> {
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "The Git companion is supported on desktop platforms"))
}
