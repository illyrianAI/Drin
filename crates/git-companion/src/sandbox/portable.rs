//! Hardened local Git execution for Windows and macOS (with Seatbelt `sandbox-exec` on macOS).

use super::{
    process,
    repository::{DirHandle, Repository, WorktreeDestination},
    MAX_STATUS,
};
use std::{
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    time::Duration,
};

pub(super) const TIMEOUT: Duration = Duration::from_secs(8);

#[cfg(windows)]
const NULL_DEVICE: &str = "NUL";
#[cfg(not(windows))]
const NULL_DEVICE: &str = "/dev/null";

#[cfg(target_os = "macos")]
const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

#[derive(Clone, Copy)]
enum Access<'a> {
    Read,
    Metadata,
    Inventory,
    InventoryLock(#[cfg_attr(not(target_os = "macos"), allow(dead_code))] &'a DirHandle),
    InventoryRemove(#[cfg_attr(not(target_os = "macos"), allow(dead_code))] &'a DirHandle),
    CreateWorktree(&'a WorktreeDestination),
    Checkout,
}

pub(super) struct Sandbox<'a> {
    pub(super) repository: &'a Repository,
    config: Vec<OsString>,
}

impl<'a> Sandbox<'a> {
    pub(super) fn new(repository: &'a Repository) -> Self {
        Self { repository, config: Vec::new() }
    }

    pub(super) fn extend_config(&mut self, values: &[OsString]) {
        self.config.extend_from_slice(values);
    }

    pub(super) fn git(
        &self,
        command: &[impl AsRef<OsStr>],
        input: &[u8],
        index_write: bool,
    ) -> Result<process::Output, String> {
        self.run(command, input, if index_write { Access::Metadata } else { Access::Read })
    }

    pub(super) fn worktrees(&self) -> Result<process::Output, String> {
        self.run(&["worktree", "list", "--porcelain", "-z"], &[], Access::Inventory)
    }

    pub(super) fn set_worktree_lock(
        &self,
        location: &Path,
        metadata: &DirHandle,
        locked: bool,
    ) -> Result<process::Output, String> {
        let action = if locked { "lock" } else { "unlock" };
        self.run(
            &[OsStr::new("worktree"), OsStr::new(action), OsStr::new("--"), location.as_os_str()],
            &[],
            Access::InventoryLock(metadata),
        )
    }

    pub(super) fn remove_worktree(&self, location: &Path, linked: &DirHandle) -> Result<process::Output, String> {
        self.run(
            &[OsStr::new("worktree"), OsStr::new("remove"), OsStr::new("--"), location.as_os_str()],
            &[],
            Access::InventoryRemove(linked),
        )
    }

    pub(super) fn create_worktree(
        &self,
        destination: &WorktreeDestination,
        branch: &str,
    ) -> Result<process::Output, String> {
        self.run(
            &[
                OsStr::new("--no-replace-objects"),
                OsStr::new("worktree"),
                OsStr::new("add"),
                OsStr::new("--no-guess-remote"),
                OsStr::new("--"),
                destination.location.as_os_str(),
                OsStr::new(branch),
            ],
            &[],
            Access::CreateWorktree(destination),
        )
    }

    pub(super) fn checkout(&self, branch: &str) -> Result<process::Output, String> {
        self.write_worktree(
            &["switch", "--no-guess", "--no-overwrite-ignore", "--no-recurse-submodules", "--", branch],
            &[],
        )
    }

    pub(super) fn write_worktree(&self, command: &[&str], input: &[u8]) -> Result<process::Output, String> {
        self.run(command, input, Access::Checkout)
    }

    pub(super) fn change_stash_ref(
        &self,
        expected: &str,
        next: Option<(&str, &str)>,
        verify: impl FnOnce() -> Result<(), String> + Send,
    ) -> Result<(), String> {
        if !super::valid_id(expected) {
            return Err("Invalid Git stash identity.".into());
        }
        let command = ["-c", "user.name=Drin", "-c", "user.email=drin@localhost", "update-ref"];
        let mut args = command.to_vec();
        let change = if let Some((next, message)) = next {
            if !super::valid_id(next) || message.len() > 100 || message.chars().any(char::is_control) {
                return Err("Invalid Git stash transition.".into());
            }
            args.extend(["--create-reflog", "-m", message]);
            format!("update refs/stash {next} {expected}")
        } else {
            format!("delete refs/stash {expected}")
        };
        args.push("--stdin");
        let prepare = format!("start\noption no-deref\n{change}\nprepare\n");
        self.with_command(&args, Access::Metadata, |program, args, env| {
            process::ref_transaction_with_env(program, args, env, &self.repository.root, &prepare, TIMEOUT, verify)
        })
    }

    fn run(&self, command: &[impl AsRef<OsStr>], input: &[u8], access: Access<'_>) -> Result<process::Output, String> {
        self.with_command(command, access, |program, args, env| {
            process::run_with_env(program, args, env, &self.repository.root, input, MAX_STATUS, TIMEOUT)
        })
    }

    fn with_command<T>(
        &self,
        command: &[impl AsRef<OsStr>],
        access: Access<'_>,
        run: impl FnOnce(&Path, &[OsString], &[(OsString, OsString)]) -> Result<T, String>,
    ) -> Result<T, String> {
        let git = find_git()?;
        let env = build_env(self.repository, access);
        let mut git_args = hardened_git_args(self.repository, access);
        git_args.extend_from_slice(&self.config);
        git_args.extend(command.iter().map(|arg| arg.as_ref().to_owned()));

        #[cfg(target_os = "macos")]
        if Path::new(SANDBOX_EXEC).is_file() {
            let profile = macos_seatbelt_profile(self.repository, access)?;
            let mut wrapped = Vec::with_capacity(git_args.len() + 3);
            wrapped.push(OsString::from("-p"));
            wrapped.push(OsString::from(profile));
            wrapped.push(git.into_os_string());
            wrapped.extend(git_args);
            return run(Path::new(SANDBOX_EXEC), &wrapped, &env);
        }

        run(&git, &git_args, &env)
    }
}

pub(super) fn check_tools() -> Result<(), String> {
    let _ = find_git()?;
    Ok(())
}

pub(super) fn os_args(values: &[&str]) -> Vec<OsString> {
    values.iter().map(OsString::from).collect()
}

pub(super) fn protected_path(_path: &Path) -> bool {
    false
}

fn find_git() -> Result<PathBuf, String> {
    static CACHED_GIT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    if let Some(cached) = CACHED_GIT.get() {
        if cached.is_file() {
            return Ok(cached.clone());
        }
    }

    #[cfg(windows)]
    let binary_name = "git.exe";
    #[cfg(not(windows))]
    let binary_name = "git";

    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let candidate = dir.join(binary_name);
            if candidate.is_file() {
                let _ = CACHED_GIT.set(candidate.clone());
                return Ok(candidate);
            }
        }
    }

    #[cfg(windows)]
    let fallbacks: &[&str] = &[
        r"C:\Program Files\Git\cmd\git.exe",
        r"C:\Program Files\Git\mingw64\bin\git.exe",
        r"C:\Program Files (x86)\Git\cmd\git.exe",
    ];
    #[cfg(target_os = "macos")]
    let fallbacks: &[&str] = &["/usr/bin/git", "/opt/homebrew/bin/git", "/usr/local/bin/git"];

    for candidate in fallbacks {
        let path = Path::new(candidate);
        if path.is_file() {
            let owned = path.to_owned();
            let _ = CACHED_GIT.set(owned.clone());
            return Ok(owned);
        }
    }
    Err("Git was not found. Install Git and ensure it is available on PATH.".into())
}

fn build_env(repository: &Repository, access: Access<'_>) -> Vec<(OsString, OsString)> {
    let git_dir = match access {
        Access::Inventory | Access::InventoryLock(_) | Access::InventoryRemove(_) => repository.common_dir(),
        Access::CreateWorktree(destination) => destination.common_path.as_path(),
        _ => repository.git_dir(),
    };
    let common_dir = match access {
        Access::CreateWorktree(destination) => destination.common_path.as_path(),
        _ => repository.common_dir(),
    };

    let env = vec![
        (OsString::from("LC_ALL"), OsString::from("C")),
        (OsString::from("GIT_CONFIG_NOSYSTEM"), OsString::from("1")),
        (OsString::from("GIT_CONFIG_GLOBAL"), OsString::from(NULL_DEVICE)),
        (OsString::from("GIT_DIR"), git_dir.as_os_str().to_owned()),
        (OsString::from("GIT_COMMON_DIR"), common_dir.as_os_str().to_owned()),
        (OsString::from("GIT_WORK_TREE"), repository.root.as_os_str().to_owned()),
        (OsString::from("GIT_TERMINAL_PROMPT"), OsString::from("0")),
        (OsString::from("GIT_NO_LAZY_FETCH"), OsString::from("1")),
        (OsString::from("GIT_ATTR_NOSYSTEM"), OsString::from("1")),
        (OsString::from("GIT_ASKPASS"), OsString::new()),
    ];

    #[cfg(windows)]
    let env = {
        let mut env = env;
        if let Some(sysroot) = std::env::var_os("SYSTEMROOT") {
            env.push((OsString::from("SYSTEMROOT"), sysroot));
        }
        let temp = std::env::temp_dir().into_os_string();
        env.push((OsString::from("TEMP"), temp.clone()));
        env.push((OsString::from("TMP"), temp));
        env
    };

    env
}

fn hardened_git_args(repository: &Repository, access: Access<'_>) -> Vec<OsString> {
    let mut args = os_args(&[
        "--no-pager",
        "--no-optional-locks",
        "--literal-pathspecs",
        "-c",
        "protocol.allow=never",
        "-c",
        &format!("core.hooksPath={NULL_DEVICE}"),
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.sshCommand=false",
        "-c",
        "credential.helper=",
        "-c",
        "diff.external=",
        "-c",
        "core.pager=cat",
        "-c",
        "core.editor=false",
        "-c",
        "core.askPass=",
        "-c",
        &format!("core.attributesFile={NULL_DEVICE}"),
    ]);
    if let Some(config_text) = repository.read_shared_config(256 * 1024) {
        args.extend(neutralize_config_drivers(&config_text));
    }
    args.push(OsString::from("-c"));
    args.push(safe_directory_arg(&repository.root));
    if let Access::CreateWorktree(destination) = access {
        args.push(OsString::from("-c"));
        args.push(safe_directory_arg(&destination.location));
    }
    args
}

fn neutralize_config_drivers(config_text: &str) -> Vec<OsString> {
    let mut args = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for raw_line in config_text.lines() {
        let line = raw_line.trim();
        let Some(rest) = line.strip_prefix('[') else { continue };
        let Some(close) = rest.find(']') else { continue };
        let header = rest[..close].trim();
        let (section, sub) = if let Some(q) = header.find('"') {
            let sec = header[..q].trim().to_ascii_lowercase();
            let Some(inner) = header[q + 1..].strip_suffix('"') else { continue };
            let mut unescaped = String::with_capacity(inner.len());
            let mut chars = inner.chars();
            while let Some(ch) = chars.next() {
                if ch == '\\' {
                    let Some(next) = chars.next() else { break };
                    unescaped.push(next);
                } else {
                    unescaped.push(ch);
                }
            }
            (sec, unescaped)
        } else if let Some((sec, sub)) = header.split_once('.') {
            (sec.trim().to_ascii_lowercase(), sub.trim().to_ascii_lowercase())
        } else {
            continue;
        };
        if sub.is_empty() || sub.contains('=') || sub.chars().any(char::is_control) {
            continue;
        }
        if !matches!(section.as_str(), "filter" | "diff" | "merge") {
            continue;
        }
        if seen.len() >= 64 || !seen.insert((section.clone(), sub.clone())) {
            continue;
        }
        match section.as_str() {
            "filter" => {
                for key in ["clean", "smudge", "process"] {
                    args.push(OsString::from("-c"));
                    args.push(OsString::from(format!("filter.{sub}.{key}=")));
                }
                args.push(OsString::from("-c"));
                args.push(OsString::from(format!("filter.{sub}.required=false")));
            }
            "diff" => {
                for key in ["textconv", "command"] {
                    args.push(OsString::from("-c"));
                    args.push(OsString::from(format!("diff.{sub}.{key}=")));
                }
            }
            "merge" => {
                args.push(OsString::from("-c"));
                args.push(OsString::from(format!("merge.{sub}.driver=")));
            }
            _ => {}
        }
    }
    args
}

fn safe_directory_arg(path: &Path) -> OsString {
    #[cfg(windows)]
    {
        let normalized = path.to_string_lossy().replace('\\', "/");
        OsString::from(format!("safe.directory={normalized}"))
    }
    #[cfg(not(windows))]
    {
        let mut arg = OsString::from("safe.directory=");
        arg.push(path.as_os_str());
        arg
    }
}

#[cfg(any(target_os = "macos", test))]
fn macos_seatbelt_profile(repository: &Repository, access: Access<'_>) -> Result<String, String> {
    let mut writable: Vec<PathBuf> =
        vec![PathBuf::from("/dev/null"), PathBuf::from("/private/tmp"), PathBuf::from("/tmp")];
    let temp = std::env::temp_dir();
    if temp.is_absolute() {
        writable.push(temp);
    }
    match access {
        Access::Read | Access::Inventory => {}
        Access::Metadata => {
            writable.push(repository.git_dir().to_owned());
            writable.push(repository.common_dir().to_owned());
        }
        Access::InventoryLock(entry) => {
            writable.push((*entry).clone());
        }
        Access::InventoryRemove(linked) => {
            writable.push((*linked).clone());
        }
        Access::CreateWorktree(destination) => {
            writable.push(destination.common_path.clone());
            writable.push(destination.location.clone());
        }
        Access::Checkout => {
            writable.push(repository.root.clone());
            writable.push(repository.git_dir().to_owned());
            writable.push(repository.common_dir().to_owned());
        }
    }

    let mut profile = String::from("(version 1)\n(allow default)\n(deny network*)\n(deny file-write*)\n");
    for path in writable {
        let escaped = escape_sbpl_path(&path)?;
        profile.push_str(&format!("(allow file-write* (subpath \"{escaped}\"))\n"));
    }
    Ok(profile)
}

#[cfg(any(target_os = "macos", test))]
fn escape_sbpl_path(path: &Path) -> Result<String, String> {
    let text = path.to_str().ok_or("Sandbox path is not valid UTF-8")?;
    if text.chars().any(char::is_control) {
        return Err("Sandbox path contains control characters".into());
    }
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if matches!(ch, '\\' | '"') {
            out.push('\\');
        }
        out.push(ch);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seatbelt_profile_denies_network_and_restricts_writes_by_access() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        let git_dir = root.join(".git");
        std::fs::create_dir_all(&git_dir).unwrap();
        let repo = Repository::discover(&root).unwrap();

        let read = macos_seatbelt_profile(&repo, Access::Read).unwrap();
        assert!(read.contains("(deny network*)"));
        assert!(read.contains("(deny file-write*)"));
        assert!(!read.contains(&escape_sbpl_path(&repo.root).unwrap()));

        let meta = macos_seatbelt_profile(&repo, Access::Metadata).unwrap();
        assert!(meta.contains(&escape_sbpl_path(repo.git_dir()).unwrap()));

        let checkout = macos_seatbelt_profile(&repo, Access::Checkout).unwrap();
        assert!(checkout.contains(&escape_sbpl_path(&repo.root).unwrap()));
    }

    #[test]
    fn escape_sbpl_path_handles_quotes_backslashes_and_rejects_control_chars() {
        assert_eq!(escape_sbpl_path(Path::new("/tmp/plain_dir")).unwrap(), "/tmp/plain_dir");
        assert_eq!(escape_sbpl_path(Path::new(r#"/tmp/dir"with\chars"#)).unwrap(), r#"/tmp/dir\"with\\chars"#);
        assert_eq!(escape_sbpl_path(Path::new(r#"C:\Users\o"b"#)).unwrap(), r#"C:\\Users\\o\"b"#);
        assert!(escape_sbpl_path(Path::new("/tmp/bad\nline")).is_err());
        assert!(escape_sbpl_path(Path::new("/tmp/bad\rline")).is_err());
        assert!(escape_sbpl_path(Path::new("/tmp/bad\0nul")).is_err());
        assert!(escape_sbpl_path(Path::new("/tmp/bad\x07bell")).is_err());
    }

    #[test]
    fn neutralize_config_drivers_clears_filter_diff_and_merge_commands() {
        let cfg = r#"
[core]
    fsmonitor = evil
[filter "evil"]
    clean = touch pwned
    smudge = touch pwned
    process = touch pwned
    required = true
[diff "secret"]
    textconv = evil-conv
[merge.custom]
    driver = evil-merge
"#;
        let args: Vec<String> =
            neutralize_config_drivers(cfg).into_iter().map(|s| s.to_string_lossy().into_owned()).collect();
        assert!(args.contains(&"filter.evil.clean=".to_owned()), "{args:?}");
        assert!(args.contains(&"filter.evil.smudge=".to_owned()), "{args:?}");
        assert!(args.contains(&"filter.evil.process=".to_owned()), "{args:?}");
        assert!(args.contains(&"filter.evil.required=false".to_owned()), "{args:?}");
        assert!(args.contains(&"diff.secret.textconv=".to_owned()), "{args:?}");
        assert!(args.contains(&"diff.secret.command=".to_owned()), "{args:?}");
        assert!(args.contains(&"merge.custom.driver=".to_owned()), "{args:?}");
    }
}
