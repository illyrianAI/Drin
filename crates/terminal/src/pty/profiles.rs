//! OS shell profile discovery (checks executable presence on disk, never spawns processes).

use std::{
    env,
    path::{Path, PathBuf},
};

/// A launchable shell profile shown in the terminal profile picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellProfile {
    pub id: String,
    pub label: String,
    pub program: PathBuf,
    pub args: Vec<String>,
}

/// Discovers available shells on the host OS, ordered by preference.
pub fn discover_profiles() -> Vec<ShellProfile> {
    #[cfg(windows)]
    {
        discover_windows()
    }
    #[cfg(unix)]
    {
        discover_unix()
    }
    #[cfg(not(any(windows, unix)))]
    {
        Vec::new()
    }
}

/// Resolves a profile id (`"auto"` or a specific id) to a launchable shell profile.
pub fn resolve_profile(profile_id: &str) -> Option<ShellProfile> {
    let profiles = discover_profiles();
    if profile_id.is_empty() || profile_id == "auto" {
        return profiles.into_iter().next();
    }
    profiles.iter().find(|p| p.id == profile_id).cloned().or_else(|| profiles.into_iter().next())
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(windows)]
fn discover_windows() -> Vec<ShellProfile> {
    let mut out = Vec::new();
    if let Some(pwsh) = find_in_path("pwsh.exe") {
        out.push(ShellProfile {
            id: "pwsh".into(),
            label: "PowerShell 7".into(),
            program: pwsh,
            args: vec!["-NoLogo".into()],
        });
    }
    if let Some(ps) = find_in_path("powershell.exe") {
        out.push(ShellProfile {
            id: "powershell".into(),
            label: "Windows PowerShell".into(),
            program: ps,
            args: vec!["-NoLogo".into()],
        });
    }
    let comspec = env::var_os("COMSPEC").map(PathBuf::from).filter(|p| p.is_file()).or_else(|| find_in_path("cmd.exe"));
    if let Some(cmd) = comspec {
        out.push(ShellProfile { id: "cmd".into(), label: "Command Prompt".into(), program: cmd, args: Vec::new() });
    }
    let git_bash_candidates =
        [Path::new(r"C:\Program Files\Git\bin\bash.exe"), Path::new(r"C:\Program Files (x86)\Git\bin\bash.exe")];
    if let Some(bash) = git_bash_candidates.iter().find(|p| p.is_file()) {
        out.push(ShellProfile {
            id: "git-bash".into(),
            label: "Git Bash".into(),
            program: (*bash).to_path_buf(),
            args: vec!["--login".into(), "-i".into()],
        });
    }
    if let Some(wsl) = find_in_path("wsl.exe") {
        out.push(ShellProfile { id: "wsl".into(), label: "WSL".into(), program: wsl, args: Vec::new() });
    }
    out
}

#[cfg(unix)]
fn discover_unix() -> Vec<ShellProfile> {
    let mut out = Vec::new();
    let mut seen = Vec::<PathBuf>::new();
    let mut push_shell = |id: &str, label: &str, path: PathBuf| {
        if path.is_file() && !seen.contains(&path) {
            seen.push(path.clone());
            out.push(ShellProfile { id: id.into(), label: label.into(), program: path, args: Vec::new() });
        }
    };
    if let Some(shell) = env::var_os("SHELL").map(PathBuf::from).filter(|p| p.is_file()) {
        let name = shell.file_name().and_then(|n| n.to_str()).unwrap_or("shell").to_owned();
        push_shell(&name, &name, shell);
    }
    for (id, label, candidates) in [
        ("zsh", "Zsh", ["/bin/zsh", "/usr/bin/zsh"].as_slice()),
        ("bash", "Bash", ["/bin/bash", "/usr/bin/bash"].as_slice()),
        ("fish", "Fish", ["/usr/bin/fish", "/usr/local/bin/fish", "/opt/homebrew/bin/fish"].as_slice()),
        ("sh", "POSIX sh", ["/bin/sh"].as_slice()),
    ] {
        if let Some(p) = candidates.iter().map(Path::new).find(|p| p.is_file()) {
            push_shell(id, label, p.to_path_buf());
        } else if let Some(p) = find_in_path(id) {
            push_shell(id, label, p);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_at_least_one_profile_on_desktop() {
        let profiles = discover_profiles();
        assert!(!profiles.is_empty(), "desktop host should discover at least one shell");
        assert!(resolve_profile("auto").is_some());
        assert!(resolve_profile("nonexistent-shell-id").is_some(), "unknown id falls back to default");
    }
}
