//! Bubblewrap setup for local commands using a sealed synthetic Git configuration.

use super::{
    process,
    repository::{bind, Repository, WorktreeDestination},
    MAX_STATUS,
};
use rustix::{
    fd::{AsRawFd, OwnedFd},
    fs::{fcntl_add_seals, memfd_create, MemfdFlags, SealFlags},
    io::{fcntl_setfd, FdFlags},
};
use std::{
    ffi::{OsStr, OsString},
    io::{Seek, Write},
    path::Path,
    time::Duration,
};

pub(super) const GIT: &str = "/usr/bin/git";
pub(super) const BWRAP: &str = "/usr/bin/bwrap";
const CONFIG: &[u8] = b"[core]\nrepositoryformatversion = 0\nbare = false\n";
pub(super) const TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Clone, Copy)]
enum Access<'a> {
    Read,
    Metadata,
    Inventory,
    InventoryLock(&'a OwnedFd),
    InventoryRemove(&'a OwnedFd),
    CreateWorktree(&'a WorktreeDestination),
    Checkout,
}

pub(super) struct Sandbox<'a> {
    pub(super) repository: &'a Repository,
    config: Vec<OsString>,
    config_fd: std::cell::RefCell<Option<std::fs::File>>,
}

impl<'a> Sandbox<'a> {
    pub(super) fn new(repository: &'a Repository) -> Self {
        Self { repository, config: Vec::new(), config_fd: std::cell::RefCell::new(None) }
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
        metadata: &OwnedFd,
        locked: bool,
    ) -> Result<process::Output, String> {
        let action = if locked { "lock" } else { "unlock" };
        self.run(
            &[OsStr::new("worktree"), OsStr::new(action), OsStr::new("--"), location.as_os_str()],
            &[],
            Access::InventoryLock(metadata),
        )
    }

    pub(super) fn remove_worktree(&self, location: &Path, linked: &OwnedFd) -> Result<process::Output, String> {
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
        self.with_command(&args, Access::Metadata, |args| {
            process::ref_transaction(Path::new(BWRAP), args, &prepare, TIMEOUT, verify)
        })
    }

    fn run(&self, command: &[impl AsRef<OsStr>], input: &[u8], access: Access<'_>) -> Result<process::Output, String> {
        self.with_command(command, access, |args| process::run(Path::new(BWRAP), args, input, MAX_STATUS, TIMEOUT))
    }

    fn with_command<T>(
        &self,
        command: &[impl AsRef<OsStr>],
        access: Access<'_>,
        run: impl FnOnce(&[OsString]) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut guard = self.config_fd.borrow_mut();
        let config = match guard.as_mut() {
            Some(file) => {
                file.rewind().map_err(|e| format!("Cannot isolate Git configuration: {e}"))?;
                file
            }
            None => {
                let file = sealed_data("drin-git-config", CONFIG)
                    .map_err(|e| format!("Cannot isolate Git configuration: {e}"))?;
                guard.insert(file)
            }
        };
        let descriptor = config.as_raw_fd().to_string();
        let head = if matches!(
            access,
            Access::Inventory | Access::InventoryLock(_) | Access::InventoryRemove(_) | Access::Checkout
        ) {
            let data = self.repository.primary_head()?;
            Some(
                sealed_data("drin-git-head", &data)
                    .map_err(|e| format!("Cannot isolate Git worktree metadata: {e}"))?,
            )
        } else {
            None
        };
        let head_descriptor = head.as_ref().map(|file| file.as_raw_fd().to_string());
        let linked_group = if matches!(access, Access::Checkout) { self.repository.linked_group()? } else { None };
        let mut args =
            sandbox_arguments(self.repository, &descriptor, access, head_descriptor.as_deref(), linked_group.as_ref())?;
        args.extend_from_slice(&self.config);
        args.extend(command.iter().map(|arg| arg.as_ref().to_owned()));
        run(&args)
    }
}

fn sealed_data(label: &str, data: &[u8]) -> std::io::Result<std::fs::File> {
    let fd = memfd_create(label, MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING)?;
    let mut file = std::fs::File::from(fd);
    file.write_all(data)?;
    file.rewind()?;
    fcntl_add_seals(&file, SealFlags::WRITE | SealFlags::SHRINK | SealFlags::GROW | SealFlags::SEAL)?;
    fcntl_setfd(&file, FdFlags::empty())?;
    Ok(file)
}

pub(super) fn os_args(values: &[&str]) -> Vec<OsString> {
    values.iter().map(OsString::from).collect()
}

fn sandbox_arguments(
    repository: &Repository,
    config_fd: &str,
    access: Access<'_>,
    head_fd: Option<&str>,
    linked_group: Option<&OwnedFd>,
) -> Result<Vec<OsString>, String> {
    let metadata = match access {
        Access::Inventory | Access::InventoryLock(_) | Access::InventoryRemove(_) => OsString::from("/metadata"),
        Access::Checkout => repository.checkout_metadata(),
        Access::CreateWorktree(destination) => destination.common_path.as_os_str().to_owned(),
        _ => OsString::from(repository.git_mount()),
    };
    let mut args = os_args(&[
        "--unshare-all",
        "--die-with-parent",
        "--new-session",
        "--clearenv",
        "--setenv",
        "LC_ALL",
        "C",
        "--setenv",
        "GIT_CONFIG_NOSYSTEM",
        "1",
        "--setenv",
        "GIT_CONFIG_GLOBAL",
        "/dev/null",
        "--setenv",
        "GIT_EXEC_PATH",
        "/no-helpers",
        "--setenv",
        "GIT_DIR",
    ]);
    args.push(if matches!(access, Access::Inventory | Access::InventoryLock(_) | Access::InventoryRemove(_)) {
        OsString::from("/common")
    } else {
        metadata.clone()
    });
    let common = match access {
        Access::CreateWorktree(destination) => destination.common_path.as_path(),
        _ => Path::new("/common"),
    };
    args.extend(["--setenv".into(), "GIT_COMMON_DIR".into(), common.as_os_str().to_owned()]);
    args.extend(os_args(&[
        "--setenv",
        "GIT_WORK_TREE",
        "/workspace",
        "--setenv",
        "GIT_TERMINAL_PROMPT",
        "0",
        "--setenv",
        "GIT_NO_LAZY_FETCH",
        "1",
        // On merged-/usr systems the loader may search only /usr/lib. Use the
        // read-only mounts below without exposing /usr or inheriting host paths.
        "--setenv",
        "LD_LIBRARY_PATH",
        "/lib:/lib64",
        "--cap-drop",
        "ALL",
        "--ro-bind-try",
        "/lib",
        "/lib",
        "--ro-bind-try",
        "/lib64",
        "/lib64",
        "--ro-bind",
        GIT,
        "/bin/git",
        "--dev",
        "/dev",
    ]));
    if let Access::CreateWorktree(destination) = access {
        repository.mount_worktree_destination(&mut args, destination)?;
    } else {
        args.extend(os_args(&["--dir", "/common"]));
        repository.mount_args(
            &mut args,
            &metadata,
            matches!(access, Access::Metadata | Access::Checkout),
            matches!(access, Access::Checkout),
            linked_group,
        )?;
        for name in ["objects", "refs", "packed-refs", "info", "shallow", "logs"] {
            args.extend(os_args(&[
                "--symlink",
                &format!("{}/{name}", repository.shared_mount()),
                &format!("/common/{name}"),
            ]));
        }
        if matches!(access, Access::Inventory) {
            args.extend(os_args(&[
                "--symlink",
                &format!("{}/worktrees", repository.shared_mount()),
                "/common/worktrees",
            ]));
        }
        if let Access::InventoryLock(entry) = access {
            args.extend(os_args(&["--dir", "/common/worktrees"]));
            bind(&mut args, entry, OsStr::new("/common/worktrees/selected"), true)?;
        }
        if let Access::InventoryRemove(linked) = access {
            bind(&mut args, linked, OsStr::new("/common/worktrees"), true)?;
        }
        if let Some(head_fd) = head_fd {
            args.extend(os_args(&["--ro-bind-data", head_fd, "/common/HEAD"]));
        }
    }
    args.extend(["--ro-bind-data".into(), config_fd.into(), common.join("config").into_os_string()]);
    args.extend(os_args(&[
        "--chdir",
        "/workspace",
        "/bin/git",
        "--no-pager",
        "--no-optional-locks",
        "--literal-pathspecs",
        "-c",
        "safe.directory=/workspace",
        "-c",
        "protocol.allow=never",
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "core.fsmonitor=false",
    ]));
    Ok(args)
}

pub(super) fn check_tools() -> Result<(), String> {
    if !Path::new(BWRAP).is_file() || !Path::new(GIT).is_file() {
        return Err("Git review needs Git and bubblewrap installed in /usr/bin".into());
    }
    Ok(())
}

pub(super) fn protected_path(path: &Path) -> bool {
    ["/workspace", "/common", "/metadata", "/shared", "/lib", "/lib64", "/bin", "/dev", "/no-helpers"]
        .iter()
        .map(Path::new)
        .any(|reserved| path.starts_with(reserved) || reserved.starts_with(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has_bind(args: &[String], flag: &str, mount: &str) -> bool {
        args.windows(3).any(|w| w[0] == flag && w[2] == mount)
    }

    #[test]
    fn bwrap_arguments_enforce_isolation_and_read_vs_checkout_binds() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(root.join(".git/HEAD"), b"ref: refs/heads/main\n").unwrap();
        let repo = Repository::discover(&root).unwrap();

        let to_strings = |args: Vec<OsString>| -> Vec<String> {
            args.into_iter().map(|s| s.to_string_lossy().into_owned()).collect()
        };

        let read_args = to_strings(sandbox_arguments(&repo, "9", Access::Read, None, None).unwrap());
        for flag in ["--unshare-all", "--die-with-parent", "--new-session", "--clearenv"] {
            assert!(read_args.iter().any(|a| a == flag), "missing {flag} in {read_args:?}");
        }
        assert!(read_args.windows(3).any(|w| w == ["--setenv", "LD_LIBRARY_PATH", "/lib:/lib64"]));
        for dir in ["/lib", "/lib64"] {
            assert!(has_bind(&read_args, "--ro-bind-try", dir));
            assert!(protected_path(Path::new(dir)));
        }
        assert!(has_bind(&read_args, "--ro-bind-fd", "/workspace"), "read must mount /workspace ro");
        assert!(has_bind(&read_args, "--ro-bind-fd", "/metadata"), "read must mount /metadata ro");
        assert!(!has_bind(&read_args, "--bind-fd", "/workspace"), "read must not mount /workspace rw");
        assert!(!has_bind(&read_args, "--bind-fd", "/metadata"), "read must not mount /metadata rw");

        let meta_args = to_strings(sandbox_arguments(&repo, "9", Access::Metadata, None, None).unwrap());
        assert!(has_bind(&meta_args, "--ro-bind-fd", "/workspace"), "metadata must mount /workspace ro");
        assert!(has_bind(&meta_args, "--bind-fd", "/metadata"), "metadata must mount /metadata rw");

        let checkout_args = to_strings(sandbox_arguments(&repo, "9", Access::Checkout, Some("10"), None).unwrap());
        assert!(has_bind(&checkout_args, "--bind-fd", "/workspace"), "checkout must mount /workspace rw");
        assert!(has_bind(&checkout_args, "--bind-fd", "/metadata"), "checkout must mount /metadata rw");
    }
}
