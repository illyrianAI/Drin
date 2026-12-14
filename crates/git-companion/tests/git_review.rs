#![cfg(target_os = "linux")]

use git_companion::{native, DiffKind, IndexAction, Operation, Request, Response};
use std::{
    fs,
    path::Path,
    process::{Command, Stdio},
    sync::OnceLock,
};

fn sandbox_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        let present = probe_sandbox();
        let required = std::env::var_os("DRIN_REQUIRE_GIT_SANDBOX").is_some_and(|flag| flag == "1");
        assert!(present || !required, "Git integration requires /usr/bin/git and working bwrap --ro-bind-fd");
        if !present {
            eprintln!("Git review integration requires Linux Git and a working bubblewrap sandbox");
        }
        present
    })
}

fn probe_sandbox() -> bool {
    let supports_fd_mounts = Command::new("/usr/bin/bwrap").arg("--help").output().is_ok_and(|output| {
        output.status.success() && String::from_utf8_lossy(&output.stdout).contains("--ro-bind-fd")
    });
    if !supports_fd_mounts {
        return false;
    }
    Command::new("/usr/bin/bwrap")
        .args([
            "--unshare-all",
            "--ro-bind",
            "/usr",
            "/usr",
            "--symlink",
            "usr/lib",
            "/lib",
            "--symlink",
            "usr/lib64",
            "/lib64",
            "--dev",
            "/dev",
            "/usr/bin/git",
            "--version",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn command(root: &Path, args: &[&str]) -> std::io::Result<()> {
    let output = Command::new("/usr/bin/git")
        .env_clear()
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .current_dir(root)
        .args(args)
        .output()?;
    assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
    Ok(())
}

#[test]
fn reports_real_repository_changes_and_diffs_without_writing() {
    if !sandbox_available() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let path = root.path();
    command(path, &["init", "--initial-branch=review"]).unwrap();
    fs::write(path.join("test.txt"), "original\n").unwrap();
    command(path, &["add", "--", "test.txt"]).unwrap();
    command(path, &["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-m", "initial"])
        .unwrap();
    fs::write(path.join("test.txt"), "staged\n").unwrap();
    command(path, &["add", "--", "test.txt"]).unwrap();
    fs::write(path.join("test.txt"), "unstaged\n").unwrap();
    fs::write(path.join("path\nnew"), "local\n").unwrap();
    let index = fs::read(path.join(".git/index")).unwrap();
    let run = |operation| native::handle(Request { root: path.to_owned(), repository: None, operation }).unwrap();
    let Response::Status(status) = run(Operation::Status) else { panic!("expected status") };
    assert_eq!(status.branch, "review");
    assert!(status.changes.iter().any(|row| row.path == b"test.txt" && (row.index, row.worktree) == (b'M', b'M')));
    assert!(status.changes.iter().any(|row| row.path == b"path\nnew" && row.untracked));
    for (kind, path, expected) in [
        (DiffKind::Staged, &b"test.txt"[..], "-original\n+staged"),
        (DiffKind::Unstaged, &b"test.txt"[..], "-staged\n+unstaged"),
        (DiffKind::Untracked, &b"path\nnew"[..], "+local"),
    ] {
        let Response::Diff(diff) = run(Operation::Diff { path: path.to_vec(), kind }) else { panic!("expected diff") };
        assert!(diff.contains(expected), "{diff}");
    }
    let Response::History(commits) = run(Operation::History) else { panic!("expected history") };
    let [commit] = commits.as_slice() else { panic!("expected one commit") };
    assert_eq!(commit.summary, "initial");
    assert_eq!(commit.author, "Test");
    let Response::Diff(commit_diff) = run(Operation::ShowCommit { id: commit.id.clone() }) else {
        panic!("expected a commit diff")
    };
    assert!(commit_diff.contains("+original"));
    assert_eq!(fs::read(path.join(".git/index")).unwrap(), index);
    assert!(!path.join(".git/index.lock").exists());
    assert_eq!(fs::read(path.join("test.txt")).unwrap(), b"unstaged\n");
}

#[test]
fn projects_a_synthetic_config_and_rejects_paths_that_escape() {
    if !sandbox_available() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let path = root.path();
    command(path, &["init", "--initial-branch=safe"]).unwrap();
    fs::write(path.join("ordinary"), "present\n").unwrap();
    let outside = tempfile::tempdir().unwrap();
    let outside_config = outside.path().join("config");
    fs::write(&outside_config, "[core]\nrepositoryformatversion = 9999\n").unwrap();
    let config = format!(
        "[core]\nrepositoryformatversion = 9999\nfsmonitor = /dev/shm/unsafe\n[include]\npath = {}\n",
        outside_config.display()
    );
    fs::write(path.join(".git/config"), &config).unwrap();
    let run = |operation| native::handle(Request { root: path.to_owned(), repository: None, operation });
    assert!(matches!(run(Operation::Status).unwrap(), Response::Status(status) if status.branch == "safe"));
    for path in [b"../ordinary".as_slice(), b"/etc/passwd", b".git/config", b"a//b", b"file\0name"] {
        assert!(run(Operation::Diff { path: path.to_vec(), kind: DiffKind::Untracked }).is_err());
    }
    assert_eq!(fs::read(path.join(".git/config")).unwrap(), config.into_bytes());
}

#[test]
fn linked_worktree_reads_its_index_and_shared_history() {
    if !sandbox_available() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let main = root.path().join("main");
    let linked = root.path().join("linked");
    let alias = root.path().join("alias");
    fs::create_dir(&main).unwrap();
    fs::create_dir(&alias).unwrap();
    command(&main, &["init", "--initial-branch=main"]).unwrap();
    fs::write(main.join("file.txt"), "original\n").unwrap();
    command(&main, &["add", "--", "file.txt"]).unwrap();
    command(&main, &["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-m", "initial"])
        .unwrap();
    command(&main, &["worktree", "add", "-b", "linked", linked.to_str().unwrap()]).unwrap();
    fs::write(linked.join("file.txt"), "changed\n").unwrap();
    command(&linked, &["add", "--", "file.txt"]).unwrap();

    let run = |root: &Path, operation| native::handle(Request { root: root.to_owned(), repository: None, operation });
    let Response::Status(status) = run(&linked, Operation::Status).unwrap() else { panic!("expected status") };
    assert_eq!(status.branch, "linked");
    assert!(
        status.changes.iter().any(|row| row.path == b"file.txt" && (row.index, row.worktree) == (b'M', b'.')),
        "{status:?}"
    );
    assert!(matches!(run(&main, Operation::Status).unwrap(), Response::Status(main) if main.changes.is_empty()));
    assert!(matches!(run(&linked, Operation::History).unwrap(), Response::History(items) if items.len() == 1));
    fs::copy(linked.join(".git"), alias.join(".git")).unwrap();
    assert!(run(&alias, Operation::Status).unwrap_err().contains("a different worktree"));
}

#[test]
fn stages_and_unstages_exact_files_and_refuses_required_filters() {
    if !sandbox_available() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let path = root.path();
    command(path, &["init", "--initial-branch=main"]).unwrap();
    let Response::Status(initial) =
        native::handle(Request { root: path.to_owned(), repository: None, operation: Operation::Status }).unwrap()
    else {
        panic!("expected status")
    };
    let report = |operation| {
        native::handle(Request { root: path.to_owned(), repository: Some(initial.repository.clone()), operation })
    };
    let change = |p: &[u8], action| report(Operation::Index { path: p.to_vec(), action });
    fs::write(path.join("file.txt"), "original\n").unwrap();
    fs::write(path.join("same-prefix.txt"), "should remain untracked\n").unwrap();
    assert!(matches!(change(b"file.txt", IndexAction::Stage).unwrap(), Response::IndexUpdated));
    assert!(matches!(change(b"file.txt", IndexAction::Unstage).unwrap(), Response::IndexUpdated));
    let Response::Status(status) = report(Operation::Status).unwrap() else { panic!("expected status") };
    assert!(status.changes.iter().all(|row| row.untracked));
    command(path, &["add", "--", "file.txt"]).unwrap();
    command(path, &["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-m", "initial"])
        .unwrap();

    fs::write(path.join("file.txt"), "new\n").unwrap();
    change(b"file.txt", IndexAction::Stage).unwrap();
    let Response::Diff(staged) =
        report(Operation::Diff { path: b"file.txt".to_vec(), kind: DiffKind::Staged }).unwrap()
    else {
        panic!("expected diff")
    };
    assert!(staged.contains("+new"));
    change(b"file.txt", IndexAction::Unstage).unwrap();
    let Response::Diff(staged) =
        report(Operation::Diff { path: b"file.txt".to_vec(), kind: DiffKind::Staged }).unwrap()
    else {
        panic!("expected diff")
    };
    assert!(staged.is_empty());
    assert_eq!(fs::read(path.join("file.txt")).unwrap(), b"new\n");

    fs::write(path.join(".gitattributes"), "*.txt filter=lfs\n").unwrap();
    let index = fs::read(path.join(".git/index")).unwrap();
    assert!(change(b"file.txt", IndexAction::Stage).unwrap_err().contains("requires a Git filter"));
    assert_eq!(fs::read(path.join(".git/index")).unwrap(), index);
}

#[test]
fn commits_the_staged_snapshot_and_records_reflogs() {
    if !sandbox_available() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let path = root.path();
    command(path, &["init", "--initial-branch=main"]).unwrap();
    let Response::Status(initial) =
        native::handle(Request { root: path.to_owned(), repository: None, operation: Operation::Status }).unwrap()
    else {
        panic!("expected status")
    };
    let run = |operation| {
        native::handle(Request { root: path.to_owned(), repository: Some(initial.repository.clone()), operation })
    };
    let commit = |message: &str, amend: bool| {
        run(Operation::Commit {
            name: "Test Committer".into(),
            email: "test@example.invalid".into(),
            message: message.into(),
            amend,
            stage_all: false,
        })
    };
    fs::write(path.join("file.txt"), "staged\n").unwrap();
    assert!(commit("Empty amend", true).unwrap_err().contains("no commit yet"));
    run(Operation::Index { path: b"file.txt".to_vec(), action: IndexAction::Stage }).unwrap();
    fs::write(path.join("file.txt"), "unstaged\n").unwrap();
    assert!(matches!(commit("Initial commit", false).unwrap(), Response::Committed));
    let current_ref = path.join(".git/refs/heads/main");
    let id = fs::read_to_string(&current_ref).unwrap();
    assert!(fs::read_to_string(path.join(".git/logs/HEAD")).unwrap().contains(id.trim()));
    assert!(fs::read_to_string(path.join(".git/logs/refs/heads/main")).unwrap().contains(id.trim()));
    assert_eq!(fs::read(path.join("file.txt")).unwrap(), b"unstaged\n");
    assert!(commit("Nothing staged", false).unwrap_err().contains("no staged changes"));

    assert!(matches!(commit("Amended commit", true).unwrap(), Response::Committed));
    let amended_id = fs::read_to_string(&current_ref).unwrap();
    assert_ne!(amended_id, id);

    run(Operation::Index { path: b"file.txt".to_vec(), action: IndexAction::Stage }).unwrap();
    fs::write(path.join(".git/MERGE_HEAD"), &amended_id).unwrap();
    assert!(commit("Unsupported merge", false).unwrap_err().contains("Finish the Git merge"));
    assert!(commit("Amend during merge", true).unwrap_err().contains("during an active Git merge"));
    assert_eq!(fs::read_to_string(&current_ref).unwrap(), amended_id);
    fs::remove_file(path.join(".git/MERGE_HEAD")).unwrap();
    assert!(matches!(commit("Second commit", false).unwrap(), Response::Committed));
    assert_ne!(fs::read_to_string(&current_ref).unwrap(), amended_id);

    // IndexFile, HeadBlob, and BlameLine integration checks.
    fs::write(path.join("new.txt"), "hello\n").unwrap();
    assert!(matches!(run(Operation::HeadBlob { file: path.join("new.txt") }).unwrap(), Response::HeadBlob(None)));
    assert!(matches!(
        run(Operation::HeadBlob { file: path.join("file.txt") }).unwrap(),
        Response::HeadBlob(Some(ref body)) if body == "unstaged\n"
    ));
    assert!(matches!(
        run(Operation::BlameLine { file: path.join("file.txt"), line: 1 }).unwrap(),
        Response::BlameLine(Some(ref b)) if b.commit.is_some() && b.summary == "Second commit"
    ));
    assert!(matches!(
        run(Operation::BlameLine { file: path.join("file.txt"), line: 99 }).unwrap(),
        Response::BlameLine(None)
    ));
    assert!(matches!(
        run(Operation::IndexFile { file: path.join("new.txt"), action: IndexAction::Stage }).unwrap(),
        Response::IndexUpdated
    ));
    assert!(matches!(
        run(Operation::IndexFile { file: path.join("new.txt"), action: IndexAction::Unstage }).unwrap(),
        Response::IndexUpdated
    ));
}

#[test]
fn an_index_action_cannot_move_to_a_replaced_repository() {
    if !sandbox_available() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("working");
    fs::create_dir(&path).unwrap();
    command(&path, &["init", "--initial-branch=first"]).unwrap();
    let status =
        native::handle(Request { root: path.clone(), repository: None, operation: Operation::Status }).unwrap();
    let Response::Status(status) = status else { panic!("expected status") };
    fs::rename(&path, root.path().join("previous")).unwrap();
    fs::create_dir(&path).unwrap();
    command(&path, &["init", "--initial-branch=replacement"]).unwrap();
    fs::write(path.join("selected"), "replacement\n").unwrap();
    let action = Operation::Index { path: b"selected".to_vec(), action: IndexAction::Stage };
    let error = native::handle(Request { root: path.clone(), repository: Some(status.repository), operation: action })
        .unwrap_err();
    assert!(error.contains("The Git repository changed"));
    assert!(!path.join(".git/index").exists());
}

#[test]
fn partial_staging_and_unstaging_keep_the_other_hunks_and_lines() {
    if !sandbox_available() {
        return;
    }
    use git_companion::{DiffLine, DiffSelection};

    let root = tempfile::tempdir().unwrap();
    let path = root.path();
    command(path, &["init", "--initial-branch=main"]).unwrap();
    let base = (1..=30).map(|n| format!("line{n}\n")).collect::<String>();
    let new = base.replace("line2\n", "two\nextra\n").replace("line25\n", "twenty-five\n");
    fs::write(path.join("file.txt"), &base).unwrap();
    command(path, &["add", "--", "file.txt"]).unwrap();
    command(path, &["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-m", "base"]).unwrap();
    fs::write(path.join("file.txt"), &new).unwrap();
    let bare = |operation| native::handle(Request { root: path.to_owned(), repository: None, operation }).unwrap();
    let Response::Status(status) = bare(Operation::Status) else { panic!("expected status") };
    let run = |operation| {
        native::handle(Request { root: path.to_owned(), repository: Some(status.repository.clone()), operation })
    };
    let diff = |kind| {
        let Response::Diff(diff) = bare(Operation::Diff { path: b"file.txt".to_vec(), kind }) else {
            panic!("expected diff")
        };
        diff
    };
    let apply = |kind, patch: &str, selection| {
        run(Operation::ApplyPartial {
            path: b"file.txt".to_vec(),
            kind,
            digest: git_companion::sha256::hex(patch.as_bytes()),
            selection,
        })
    };
    let current = diff(DiffKind::Unstaged);
    assert_eq!(git_companion::hunk_count(&current), Some(2));
    let lock = path.join(".git/index.lock");
    fs::write(&lock, "reserved by another process").unwrap();
    let before = fs::read(path.join(".git/index")).unwrap();
    assert!(apply(DiffKind::Unstaged, &current, DiffSelection::Hunk(1)).is_err());
    assert_eq!(fs::read(path.join(".git/index")).unwrap(), before);
    assert_eq!(fs::read(&lock).unwrap(), b"reserved by another process");
    fs::remove_file(lock).unwrap();
    apply(DiffKind::Unstaged, &current, DiffSelection::Hunk(1)).unwrap();
    let staged = diff(DiffKind::Staged);
    assert!(staged.contains("+twenty-five") && !staged.contains("+two\n"));

    let current = diff(DiffKind::Unstaged);
    apply(DiffKind::Unstaged, &current, DiffSelection::Lines(vec![DiffLine::New(3)])).unwrap();
    let staged = diff(DiffKind::Staged);
    assert!(staged.contains("+extra") && staged.contains("+twenty-five") && !staged.contains("-line2\n"));
    apply(DiffKind::Staged, &staged, DiffSelection::Hunk(1)).unwrap();
    let staged = diff(DiffKind::Staged);
    assert!(staged.contains("+extra") && !staged.contains("+twenty-five"));
    apply(DiffKind::Staged, &staged, DiffSelection::Lines(vec![DiffLine::New(3)])).unwrap();
    assert!(diff(DiffKind::Staged).is_empty());
    assert_eq!(fs::read_to_string(path.join("file.txt")).unwrap(), new);

    let stale = diff(DiffKind::Unstaged);
    fs::write(path.join("file.txt"), format!("first\n{new}")).unwrap();
    let index = fs::read(path.join(".git/index")).unwrap();
    assert!(apply(DiffKind::Unstaged, &stale, DiffSelection::Hunk(0)).unwrap_err().contains("diff changed"));
    assert_eq!(fs::read(path.join(".git/index")).unwrap(), index);
}

#[test]
fn partial_staging_handles_new_and_deleted_regular_files() {
    if !sandbox_available() {
        return;
    }
    use git_companion::{DiffLine, DiffSelection};

    let root = tempfile::tempdir().unwrap();
    let path = root.path();
    command(path, &["init", "--initial-branch=main"]).unwrap();
    fs::write(path.join("deleted"), "keep\nremove\nkeep too\n").unwrap();
    command(path, &["add", "--", "deleted"]).unwrap();
    command(path, &["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-m", "base"]).unwrap();
    fs::remove_file(path.join("deleted")).unwrap();
    fs::write(path.join("new file"), "one\ntwo\nthree").unwrap();
    let bare = |operation| native::handle(Request { root: path.to_owned(), repository: None, operation }).unwrap();
    let Response::Status(status) = bare(Operation::Status) else { panic!("expected status") };
    let diff = |file: &[u8], kind| {
        let Response::Diff(diff) = bare(Operation::Diff { path: file.to_vec(), kind }) else { panic!("expected diff") };
        diff
    };
    let apply = |file: &[u8], kind, selection| {
        let patch = diff(file, kind);
        assert_eq!(git_companion::hunk_count(&patch), Some(1), "{patch}");
        native::handle(Request {
            root: path.to_owned(),
            repository: Some(status.repository.clone()),
            operation: Operation::ApplyPartial {
                path: file.to_vec(),
                kind,
                digest: git_companion::sha256::hex(patch.as_bytes()),
                selection,
            },
        })
        .unwrap();
    };
    apply(b"new file", DiffKind::Untracked, DiffSelection::Lines(vec![DiffLine::New(3)]));
    let staged = diff(b"new file", DiffKind::Staged);
    assert!(staged.contains("+three\n\\ No newline at end of file") && !staged.contains("+one"));
    apply(b"new file", DiffKind::Staged, DiffSelection::Hunk(0));
    assert!(diff(b"new file", DiffKind::Staged).is_empty());
    assert_eq!(fs::read(path.join("new file")).unwrap(), b"one\ntwo\nthree");

    apply(b"deleted", DiffKind::Unstaged, DiffSelection::Lines(vec![DiffLine::Old(2)]));
    let staged = diff(b"deleted", DiffKind::Staged);
    assert!(staged.contains("-remove") && !staged.contains("deleted file mode") && !path.join("deleted").exists());
}

#[test]
fn branches_and_tags_use_explicit_commits_and_never_overwrite_packed_refs() {
    use git_companion::ReferenceKind::{Branch, RemoteTracking, Tag};

    if !sandbox_available() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let main = root.path().join("main");
    let linked = root.path().join("linked");
    fs::create_dir(&main).unwrap();
    command(&main, &["init", "--initial-branch=main"]).unwrap();
    let list = |root: &Path| {
        let request = Request { root: root.to_owned(), repository: None, operation: Operation::References };
        let Response::References(refs) = native::handle(request).unwrap() else { panic!("expected references") };
        refs
    };
    let empty = list(&main);
    assert!(empty.head.is_none() && empty.items.is_empty());
    fs::write(main.join("file.txt"), "base\n").unwrap();
    command(&main, &["add", "--", "file.txt"]).unwrap();
    command(&main, &["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-m", "base"]).unwrap();
    command(&main, &["worktree", "add", "-b", "linked", linked.to_str().unwrap()]).unwrap();
    let refs = list(&linked);
    let base = refs.head.unwrap();
    command(&main, &["update-ref", "refs/remotes/origin/main", &base]).unwrap();
    command(&main, &["tag", "existing", &base]).unwrap();
    command(&main, &["pack-refs", "--all"]).unwrap();
    fs::write(main.join("file.txt"), "new base\n").unwrap();
    command(&main, &["add", "--", "file.txt"]).unwrap();
    command(&main, &["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-m", "new"]).unwrap();
    let next = list(&main).head.unwrap();
    let create = |kind, name: &str, target: &str| {
        native::handle(Request {
            root: linked.clone(),
            repository: Some(refs.repository.clone()),
            operation: Operation::CreateReference { kind, name: name.to_owned(), target: target.to_owned() },
        })
    };
    let linked_metadata = main.join(".git/worktrees/linked");
    let index = fs::read(linked_metadata.join("index")).unwrap();
    let packed = fs::read(main.join(".git/packed-refs")).unwrap();
    assert!(matches!(create(Branch, "topic/work", &next).unwrap(), Response::ReferenceCreated));
    assert!(matches!(create(Tag, "v1.0.0", &base).unwrap(), Response::ReferenceCreated));
    assert!(create(Tag, "existing", &next).is_err());
    assert!(create(Branch, "linked", &next).is_err());
    assert!(create(Branch, "../outside", &next).is_err());
    assert!(create(Branch, "--help", &next).is_err());
    assert!(create(Branch, "branch", "--help").is_err());
    assert!(create(RemoteTracking, "origin/new", &next).is_err());

    let observed = list(&main);
    for (kind, name, id) in [
        (Branch, "topic/work", next.as_str()),
        (Branch, "linked", base.as_str()),
        (Tag, "v1.0.0", base.as_str()),
        (Tag, "existing", base.as_str()),
        (RemoteTracking, "origin/main", base.as_str()),
    ] {
        assert!(
            observed.items.iter().any(|item| item.kind == kind && item.name == name && item.id == id),
            "{observed:?}"
        );
    }
    assert_eq!(fs::read(linked_metadata.join("index")).unwrap(), index);
    assert_eq!(fs::read(main.join(".git/packed-refs")).unwrap(), packed);
    assert_eq!(fs::read_to_string(linked_metadata.join("HEAD")).unwrap(), "ref: refs/heads/linked\n");
    assert_eq!(fs::read(linked.join("file.txt")).unwrap(), b"base\n");
}

#[test]
fn follows_file_renames_and_blames_only_the_selected_worktree() {
    if !sandbox_available() {
        return;
    }
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path().join("repo");
    fs::create_dir(&root).unwrap();
    command(&root, &["init", "--initial-branch=main"]).unwrap();
    fs::write(root.join("old name.txt"), "first line\nsecond line\n").unwrap();
    command(&root, &["add", "--", "old name.txt"]).unwrap();
    command(&root, &["-c", "user.name=Alice", "-c", "user.email=alice@example.invalid", "commit", "-m", "first"])
        .unwrap();
    command(&root, &["mv", "--", "old name.txt", "new name.txt"]).unwrap();
    command(&root, &["-c", "user.name=Bob", "-c", "user.email=bob@example.invalid", "commit", "-m", "rename"]).unwrap();
    fs::write(root.join("other"), "unrelated\n").unwrap();
    command(&root, &["add", "--", "other"]).unwrap();
    command(&root, &["-c", "user.name=Bob", "-c", "user.email=bob@example.invalid", "commit", "-m", "unrelated"])
        .unwrap();

    let file = root.join("new name.txt");
    let run = |operation| native::handle(Request { root: root.clone(), repository: None, operation });
    let Response::FileHistory(commits) = run(Operation::FileHistory { file: file.clone() }).unwrap() else {
        panic!("expected file history");
    };
    assert_eq!(commits.iter().map(|commit| commit.summary.as_str()).collect::<Vec<_>>(), ["rename", "first"]);
    fs::write(&file, "first line\nworking edit\n").unwrap();
    let index = fs::read(root.join(".git/index")).unwrap();
    let Response::Diff(blame) = run(Operation::Blame { file: file.clone() }).unwrap() else { panic!("expected blame") };
    assert!(blame.contains("Alice") && blame.contains("first line") && blame.contains("working edit"));
    assert_eq!(fs::read(&file).unwrap(), b"first line\nworking edit\n");
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);

    let outside = scratch.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("file"), "outside\n").unwrap();
    std::os::unix::fs::symlink(&outside, root.join("alias")).unwrap();
    assert!(run(Operation::Blame { file: root.join("alias/file") }).unwrap_err().contains("outside this Git worktree"));
    assert!(run(Operation::FileHistory { file: outside.join("file") })
        .unwrap_err()
        .contains("outside this Git worktree"));
}

#[test]
fn worktree_inventory_includes_the_primary_linked_and_locked_checkouts() {
    if !sandbox_available() {
        return;
    }
    let scratch = tempfile::tempdir().unwrap();
    let main = scratch.path().join("primary");
    let first = scratch.path().join("linked with spaces");
    let second = scratch.path().join("detached");
    fs::create_dir(&main).unwrap();
    command(&main, &["init", "--initial-branch=main"]).unwrap();
    command(
        &main,
        &["-c", "user.name=Alice", "-c", "user.email=alice@example.invalid", "commit", "--allow-empty", "-m", "base"],
    )
    .unwrap();
    command(&main, &["worktree", "add", "-b", "feature", first.to_str().unwrap()]).unwrap();
    command(&main, &["worktree", "add", "--detach", second.to_str().unwrap()]).unwrap();
    command(&main, &["worktree", "lock", "--reason", "multi\nline", second.to_str().unwrap()]).unwrap();
    let run = |path: &Path| {
        let Response::Worktrees(inventory) =
            native::handle(Request { root: path.to_owned(), repository: None, operation: Operation::Worktrees })
                .unwrap()
        else {
            panic!("expected a worktree inventory")
        };
        assert_eq!(inventory.items.len(), 3, "{inventory:?}");
        inventory
    };
    let inventory = run(&first);
    let items = &inventory.items;
    let primary = &items[0];
    assert_eq!(primary.location, main.to_string_lossy());
    assert_eq!(primary.branch.as_deref(), Some("main"));
    assert!(!primary.current);
    assert!(items.iter().any(|item| item.current
        && item.location == first.to_string_lossy()
        && item.branch.as_deref() == Some("feature")));
    assert!(items.iter().any(|item| item.locked && item.location == second.to_string_lossy() && item.branch.is_none()));
    assert!(run(&main).items[0].current);
    assert!(primary.lock_target.is_none());
    let locked = |location: &Path, locked: bool| {
        native::handle(Request {
            root: first.clone(),
            repository: Some(inventory.repository.clone()),
            operation: Operation::SetWorktreeLock { location: location.into(), locked },
        })
    };
    assert!(locked(&main, true).is_err());
    assert!(locked(Path::new("detached"), false).is_err());
    let Response::Worktrees(unlocked) = locked(&second, false).unwrap() else { panic!("expected worktree list") };
    assert!(unlocked.items.iter().any(|item| item.lock_target.as_deref() == Some(&second) && !item.locked));
    assert!(!main.join(".git/worktrees/detached/locked").exists());
    let Response::Worktrees(relocked) = locked(&second, true).unwrap() else { panic!("expected worktree list") };
    assert!(relocked.items.iter().any(|item| item.lock_target.as_deref() == Some(&second) && item.locked));
    assert!(main.join(".git/worktrees/detached/locked").is_file());
    assert!(!main.join(".git/worktrees/linked-with-spaces/locked").exists());
    assert!(second.join(".git").is_file());
    let metadata = main.join(".git/worktrees/detached");
    let marker = metadata.join("locked");
    let head = fs::read(metadata.join("HEAD")).unwrap();
    fs::remove_file(&marker).unwrap();
    std::os::unix::fs::symlink("HEAD", &marker).unwrap();
    assert!(locked(&second, false).unwrap_err().contains("not a regular file"));
    assert!(fs::symlink_metadata(marker).unwrap().is_symlink());
    assert_eq!(fs::read(metadata.join("HEAD")).unwrap(), head);
}

#[test]
fn switches_a_linked_checkout_and_keeps_other_worktrees_and_ignored_files_safe() {
    if !sandbox_available() {
        return;
    }
    let scratch = tempfile::tempdir().unwrap();
    let main = scratch.path().join("primary");
    let linked = scratch.path().join("linked content");
    fs::create_dir(&main).unwrap();
    command(&main, &["init", "--initial-branch=main"]).unwrap();
    fs::write(main.join(".gitignore"), "ignored.txt\n").unwrap();
    fs::write(main.join("tracked.txt"), "original\n").unwrap();
    command(&main, &["add", "--", ".gitignore", "tracked.txt"]).unwrap();
    command(&main, &["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-m", "base"]).unwrap();
    command(&main, &["switch", "-c", "target"]).unwrap();
    fs::write(main.join("tracked.txt"), "target\n").unwrap();
    fs::write(main.join("ignored.txt"), "target tracked\n").unwrap();
    command(&main, &["add", "-f", "--", "tracked.txt", "ignored.txt"]).unwrap();
    command(&main, &["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-m", "target"])
        .unwrap();
    command(&main, &["switch", "main"]).unwrap();
    command(&main, &["worktree", "add", "-b", "linked", linked.to_str().unwrap()]).unwrap();

    let request = Request { root: linked.clone(), repository: None, operation: Operation::References };
    let Response::References(refs) = native::handle(request).unwrap() else { panic!("expected refs") };
    let switch = |branch: &str| {
        let id = refs.items.iter().find(|item| item.name == branch).expect("fixture branch").id.clone();
        native::handle(Request {
            root: linked.clone(),
            repository: Some(refs.repository.clone()),
            operation: Operation::SwitchBranch { branch: branch.to_owned(), target: id },
        })
    };
    assert!(switch("main").is_err(), "main is checked out in a different worktree");
    fs::write(linked.join("ignored.txt"), "keep ignored\n").unwrap();
    assert!(switch("target").is_err());
    assert_eq!(fs::read(linked.join("ignored.txt")).unwrap(), b"keep ignored\n");
    assert_eq!(fs::read(linked.join("tracked.txt")).unwrap(), b"original\n");
    fs::remove_file(linked.join("ignored.txt")).unwrap();
    fs::write(linked.join("tracked.txt"), "keep working edits\n").unwrap();
    assert!(switch("target").is_err());
    assert_eq!(fs::read(linked.join("tracked.txt")).unwrap(), b"keep working edits\n");
    fs::write(linked.join("tracked.txt"), "original\n").unwrap();
    assert!(matches!(switch("target").unwrap(), Response::BranchSwitched));
    assert_eq!(fs::read(linked.join("tracked.txt")).unwrap(), b"target\n");
    assert_eq!(fs::read(main.join("tracked.txt")).unwrap(), b"original\n");
    let Response::Status(status) =
        native::handle(Request { root: linked, repository: None, operation: Operation::Status }).unwrap()
    else {
        panic!("expected status")
    };
    assert_eq!(status.branch, "target");
}

#[test]
fn deletes_only_confirmed_local_tags_and_merged_unused_branches() {
    use git_companion::ReferenceKind::{Branch, RemoteTracking, Tag};

    if !sandbox_available() {
        return;
    }
    let scratch = tempfile::tempdir().unwrap();
    let main = scratch.path().join("main");
    let linked = scratch.path().join("linked");
    fs::create_dir(&main).unwrap();
    command(&main, &["init", "-b", "main"]).unwrap();
    fs::write(main.join("file.txt"), "base\n").unwrap();
    command(&main, &["add", "--", "file.txt"]).unwrap();
    let commit = |root, label| {
        command(root, &["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-m", label])
            .unwrap()
    };
    commit(&main, "base");
    command(&main, &["branch", "merged"]).unwrap();
    command(&main, &["branch", "moved"]).unwrap();
    command(&main, &["worktree", "add", "-b", "linked", linked.to_str().unwrap()]).unwrap();
    command(&main, &["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "tag", "-am", "release", "v1"])
        .unwrap();
    command(&main, &["pack-refs", "--all"]).unwrap();
    let list = |root: &Path| {
        let request = Request { root: root.to_owned(), repository: None, operation: Operation::References };
        let Response::References(refs) = native::handle(request).unwrap() else { panic!("expected references") };
        refs
    };
    let original = list(&main);
    let base = original.head.unwrap();
    let tag = original.items.iter().find(|item| item.name == "v1").unwrap().id.clone();
    assert_ne!(base, tag);
    fs::write(main.join("file.txt"), "main\n").unwrap();
    command(&main, &["add", "--", "file.txt"]).unwrap();
    commit(&main, "main advance");
    command(&main, &["branch", "-f", "moved", "main"]).unwrap();
    let main_tip = list(&main).head.unwrap();
    fs::write(linked.join("file.txt"), "linked\n").unwrap();
    command(&linked, &["add", "--", "file.txt"]).unwrap();
    commit(&linked, "unmerged advance");
    command(&linked, &["branch", "unmerged"]).unwrap();
    let linked_refs = list(&linked);
    let linked_tip = linked_refs.head.unwrap();
    let delete = |root: &Path, kind, name: &str, expected: &str| {
        native::handle(Request {
            root: root.to_owned(),
            repository: Some(list(root).repository),
            operation: Operation::DeleteReference { kind, name: name.into(), expected: expected.into() },
        })
    };
    let index = fs::read(main.join(".git/index")).unwrap();
    let linked_index = fs::read(main.join(".git/worktrees/linked/index")).unwrap();
    assert!(delete(&main, Branch, "main", &main_tip).unwrap_err().contains("every worktree"));
    assert!(delete(&linked, Branch, "main", &main_tip).unwrap_err().contains("every worktree"));
    assert!(delete(&main, Branch, "linked", &linked_tip).unwrap_err().contains("every worktree"));
    let unmerged = delete(&main, Branch, "unmerged", &linked_tip).unwrap_err();
    assert!(unmerged.contains("Merge this branch"), "{unmerged}");
    assert!(delete(&main, Branch, "moved", &base).is_err());
    assert!(delete(&main, Tag, "v1", &base).is_err());
    assert!(delete(&main, RemoteTracking, "origin/main", &base).is_err());
    assert!(delete(&main, Branch, "../outside", &base).is_err());
    assert!(delete(&main, Tag, "v1", &"0".repeat(40)).is_err());
    let marker = main.join(".git/worktrees/linked/BISECT_START");
    fs::write(&marker, "linked\n").unwrap();
    assert!(delete(&main, Branch, "merged", &base).unwrap_err().contains("bisect"));
    fs::remove_file(marker).unwrap();

    assert!(matches!(delete(&linked, Tag, "v1", &tag).unwrap(), Response::ReferenceDeleted));
    assert!(matches!(delete(&main, Branch, "merged", &base).unwrap(), Response::ReferenceDeleted));
    let remaining = list(&main);
    assert!(remaining.items.iter().all(|item| !matches!(item.name.as_str(), "merged" | "v1")));
    assert!(remaining.items.iter().any(|item| item.name == "moved" && item.id == main_tip));
    assert!(remaining.items.iter().any(|item| item.name == "unmerged" && item.id == linked_tip));
    assert_eq!(fs::read(main.join(".git/index")).unwrap(), index);
    assert_eq!(fs::read(main.join(".git/worktrees/linked/index")).unwrap(), linked_index);
    assert_eq!(fs::read(main.join("file.txt")).unwrap(), b"main\n");
    assert_eq!(fs::read(linked.join("file.txt")).unwrap(), b"linked\n");
}

#[test]
fn resolves_saved_files_and_deletions_then_commits_a_linked_worktree_merge() {
    if !sandbox_available() {
        return;
    }
    let scratch = tempfile::tempdir().unwrap();
    let main = scratch.path().join("main");
    let linked = scratch.path().join("linked");
    fs::create_dir(&main).unwrap();
    command(&main, &["init", "-b", "main"]).unwrap();
    fs::write(main.join("file.txt"), "base\n").unwrap();
    fs::write(main.join("removed.txt"), "base\n").unwrap();
    command(&main, &["add", "file.txt", "removed.txt"]).unwrap();
    let commit = |root, label| {
        command(root, &["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-m", label])
            .unwrap()
    };
    commit(&main, "base");
    command(&main, &["worktree", "add", "-b", "topic", linked.to_str().unwrap()]).unwrap();
    fs::write(main.join("file.txt"), "main side\n").unwrap();
    fs::write(main.join("removed.txt"), "main edit\n").unwrap();
    command(&main, &["add", "-u"]).unwrap();
    commit(&main, "main side");
    fs::write(linked.join("file.txt"), "topic side\n").unwrap();
    fs::remove_file(linked.join("removed.txt")).unwrap();
    command(&linked, &["add", "-u"]).unwrap();
    commit(&linked, "topic side");

    let status = |root: &Path| {
        let Response::Status(status) =
            native::handle(Request { root: root.to_owned(), repository: None, operation: Operation::Status }).unwrap()
        else {
            panic!("expected status");
        };
        status
    };
    let main_tip = status(&main).head.unwrap();
    let topic_tip = status(&linked).head.unwrap();
    let prepared = native::handle(Request {
        root: linked.clone(),
        repository: Some(status(&linked).repository),
        operation: Operation::StartMerge { id: main_tip.clone() },
    })
    .unwrap();
    assert!(matches!(prepared, Response::MergeStarted(git_companion::MergeOutcome::Conflicted)));

    let active = status(&linked);
    let expected = active.merge.unwrap();
    assert_eq!(active.changes.iter().filter(|change| change.conflicted).count(), 2);
    let run = |operation| {
        native::handle(Request { root: linked.clone(), repository: Some(active.repository.clone()), operation })
    };
    let finish = |expected: &str| {
        run(Operation::CommitMerge {
            name: "Drin Test".into(),
            email: "test@example.invalid".into(),
            message: "resolve merge".into(),
            expected: expected.into(),
        })
    };
    assert!(finish(&expected).is_err());
    assert_eq!(status(&linked).head.as_deref(), Some(topic_tip.as_str()));
    fs::write(linked.join("file.txt"), "topic side\n").unwrap();
    fs::remove_file(linked.join("removed.txt")).unwrap();
    let resolve = |path: &[u8], expected: &str| {
        run(Operation::Index { path: path.to_vec(), action: IndexAction::Resolve { expected: expected.into() } })
    };
    for path in [b"file.txt".as_slice(), b"removed.txt"] {
        let conflict = active.changes.iter().find(|change| change.path == path).unwrap();
        let fingerprint = conflict.conflict.as_deref().unwrap();
        assert!(resolve(path, &"0".repeat(64)).unwrap_err().contains("conflict changed"));
        assert!(matches!(resolve(path, fingerprint).unwrap(), Response::IndexUpdated));
        assert!(resolve(path, fingerprint).unwrap_err().contains("no longer conflicted"));
    }
    let resolved = status(&linked);
    assert_eq!(resolved.merge.as_deref(), Some(expected.as_str()));
    assert!(resolved.changes.is_empty(), "the chosen resolutions match the first parent's tree");
    assert!(finish(&"0".repeat(64)).unwrap_err().contains("merge changed"));
    fs::write(linked.join("file.txt"), "unsaved to the index\n").unwrap();
    assert!(matches!(finish(&expected).unwrap(), Response::Committed));
    assert_eq!(fs::read(linked.join("file.txt")).unwrap(), b"unsaved to the index\n");
    assert!(!linked.join("removed.txt").exists());
    assert!(status(&linked).merge.is_none());
    assert_eq!(status(&main).head.as_deref(), Some(main_tip.as_str()));
    assert!(!main.join(".git/worktrees/linked/MERGE_HEAD").exists());
    let Response::History(history) = run(Operation::History).unwrap() else { panic!("expected history") };
    let merge = history.iter().find(|commit| commit.summary == "resolve merge").unwrap();
    assert_eq!(merge.parents, [topic_tip, main_tip]);
}

#[test]
fn creates_and_reviews_a_stash_with_separate_index_and_worktree_snapshots() {
    if !sandbox_available() {
        return;
    }
    let scratch = tempfile::tempdir().unwrap();
    let main = scratch.path().join("main");
    let linked = scratch.path().join("linked");
    fs::create_dir(&main).unwrap();
    command(&main, &["init", "-b", "main"]).unwrap();
    fs::write(main.join("file.txt"), "original\n").unwrap();
    fs::write(main.join("blocked"), "tracked\n").unwrap();
    fs::write(main.join(".gitignore"), "*.ignored\n").unwrap();
    fs::write(main.join("gone.txt"), "tracked staged deletion\n").unwrap();
    command(&main, &["add", "file.txt", "blocked", "gone.txt", ".gitignore"]).unwrap();
    command(&main, &["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-m", "base"]).unwrap();
    command(&main, &["worktree", "add", "-b", "topic", linked.to_str().unwrap()]).unwrap();
    let list = |root: &Path| {
        let Response::Stashes(stashes) =
            native::handle(Request { root: root.to_owned(), repository: None, operation: Operation::Stashes }).unwrap()
        else {
            panic!("expected stashes");
        };
        stashes
    };
    let initial = list(&linked);
    assert!(initial.items.is_empty());
    assert_eq!(initial.worktree_root, linked);
    let run = |operation| {
        native::handle(Request { root: linked.clone(), repository: Some(initial.repository.clone()), operation })
    };
    let create = |message: &str| run(Operation::CreateStash { message: message.into() });
    assert!(create("Nothing").unwrap_err().contains("no tracked"));
    fs::remove_file(linked.join("blocked")).unwrap();
    fs::create_dir(linked.join("blocked")).unwrap();
    fs::write(linked.join("blocked/keep.ignored"), "important\n").unwrap();
    let blocked = create("Blocked").unwrap_err();
    assert!(blocked.contains("overlap"), "{blocked}");
    assert_eq!(fs::read(linked.join("blocked/keep.ignored")).unwrap(), b"important\n");
    assert!(list(&main).items.is_empty());
    fs::remove_file(linked.join("blocked/keep.ignored")).unwrap();
    fs::remove_dir(linked.join("blocked")).unwrap();

    fs::write(linked.join("file.txt"), "staged\n").unwrap();
    fs::write(linked.join("new file.txt"), "new staged file\n").unwrap();
    command(&linked, &["add", "file.txt", "new file.txt"]).unwrap();
    command(&linked, &["rm", "gone.txt"]).unwrap();
    fs::write(linked.join("file.txt"), "unstaged\n").unwrap();
    fs::write(linked.join("local-only.txt"), "untracked\n").unwrap();
    fs::write(linked.join("secret.ignored"), "ignored\n").unwrap();
    assert!(create("bad\nmessage").is_err());
    assert!(matches!(create("WIP from Drin").unwrap(), Response::StashCreated));
    let inventory = list(&main);
    let [item] = inventory.items.as_slice() else { panic!("expected one shared stash") };
    assert!(item.summary.contains("WIP from Drin"));
    assert!(!item.date.is_empty());
    assert!(run(Operation::ShowStash { id: "a".repeat(40) }).is_err());
    let Response::Diff(patch) = run(Operation::ShowStash { id: item.id.clone() }).unwrap() else {
        panic!("expected a stash patch");
    };
    assert!(patch.contains("+unstaged") && patch.contains("+new staged file"));
    assert!(!patch.contains("local-only.txt") && !patch.contains("secret.ignored"));
    for (name, expected) in [
        ("file.txt", b"original\n".as_slice()),
        ("blocked", b"tracked\n"),
        ("local-only.txt", b"untracked\n"),
        ("secret.ignored", b"ignored\n"),
    ] {
        assert_eq!(fs::read(linked.join(name)).unwrap(), expected);
    }
    assert!(!linked.join("new file.txt").exists());
    assert_eq!(fs::read(linked.join("gone.txt")).unwrap(), b"tracked staged deletion\n");
    assert_eq!(fs::read(main.join("file.txt")).unwrap(), b"original\n");
    let index_tree = format!("{}^2:file.txt", item.id);
    let working_tree = format!("{}:file.txt", item.id);
    for (spec, expected) in [(index_tree, b"staged\n".as_slice()), (working_tree, b"unstaged\n")] {
        let object =
            Command::new("/usr/bin/git").env_clear().current_dir(&main).args(["show", &spec]).output().unwrap();
        assert!(object.status.success());
        assert_eq!(object.stdout, expected);
    }
}

#[test]
fn stash_list_uses_each_reflog_entry_date_for_reused_snapshots() {
    if !sandbox_available() {
        return;
    }
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    command(root, &["init", "-b", "main"]).unwrap();
    fs::write(root.join("file.txt"), "base").unwrap();
    command(root, &["add", "--", "file.txt"]).unwrap();
    command(root, &["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-m", "base"]).unwrap();

    let dated = |args: &[&str], date: &str| {
        let output = Command::new("/usr/bin/git")
            .env_clear()
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_DATE", "2000-01-01T01:02:03Z")
            .env("GIT_COMMITTER_DATE", date)
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.invalid"])
            .args(args)
            .current_dir(root)
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    fs::write(root.join("file.txt"), "first snapshot").unwrap();
    let first = dated(&["stash", "create"], "2000-01-01T01:02:03Z");
    fs::write(root.join("file.txt"), "second snapshot").unwrap();
    let second = dated(&["stash", "create"], "2000-01-01T01:02:03Z");
    assert_ne!(first, second);

    for (id, date, summary) in [
        (&first, "2020-01-01T01:02:03Z", "original entry"),
        (&second, "2020-01-02T01:02:03Z", "separate entry"),
        (&first, "2020-01-03T01:02:03Z", "reused snapshot"),
    ] {
        dated(&["stash", "store", "-m", summary, id], date);
    }
    let response =
        native::handle(Request { root: root.to_owned(), repository: None, operation: Operation::Stashes }).unwrap();
    let Response::Stashes(inventory) = response else { panic!("expected stash inventory") };
    let [reused, separate, original] = inventory.items.as_slice() else { panic!("expected three entries") };
    assert_eq!((&reused.id, &separate.id, &original.id), (&first, &second, &first));
    assert_eq!(reused.date, "2020-01-03T01:02:03Z");
    assert_eq!(original.date, "2020-01-01T01:02:03Z");
    assert_eq!(reused.summary, "reused snapshot");
    assert_eq!(original.summary, "original entry");
    assert!(reused.drop_key.is_some());
    let selection = original.drop_key.as_ref().unwrap().clone();
    let list = || {
        let result =
            native::handle(Request { root: root.to_owned(), repository: None, operation: Operation::Stashes }).unwrap();
        let Response::Stashes(inventory) = result else { panic!("expected stash inventory") };
        inventory
    };
    let drop = |selection| {
        native::handle(Request {
            root: root.to_owned(),
            repository: Some(inventory.repository.clone()),
            operation: Operation::DropStash { id: first.clone(), selection },
        })
    };
    let lock = root.join(".git/refs/stash.lock");
    fs::write(&lock, b"concurrent owner").unwrap();
    assert!(drop(selection.clone()).is_err());
    assert_eq!(fs::read(&lock).unwrap(), b"concurrent owner");
    assert_eq!(list().items.len(), 3);
    fs::remove_file(lock).unwrap();
    dated(&["stash", "store", "-m", "concurrent entry", &second], "2020-01-04T01:02:03Z");
    assert!(drop(selection).unwrap_err().contains("changed"));
    let updated = list();
    let reviewed = updated.items.iter().find(|entry| entry.summary == "original entry").unwrap();
    assert!(matches!(drop(reviewed.drop_key.clone().unwrap()).unwrap(), Response::StashDropped));
    let after = list();
    assert_eq!(
        after.items.iter().map(|entry| entry.summary.as_str()).collect::<Vec<_>>(),
        ["concurrent entry", "reused snapshot", "separate entry"]
    );
    assert_eq!(after.items[1].id, first);
    assert_eq!(fs::read(root.join("file.txt")).unwrap(), b"second snapshot");
}

#[test]
fn drops_the_only_stash_and_rejects_a_reflog_change_with_the_same_tip() {
    if !sandbox_available() {
        return;
    }
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    command(root, &["init", "-b", "main"]).unwrap();
    fs::write(root.join("notes"), "base").unwrap();
    command(root, &["add", "--", "notes"]).unwrap();
    command(root, &["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-m", "base"]).unwrap();
    fs::write(root.join("notes"), "first").unwrap();
    command(root, &["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "stash", "push", "-m", "first"])
        .unwrap();
    let list = || {
        let response =
            native::handle(Request { root: root.to_owned(), repository: None, operation: Operation::Stashes }).unwrap();
        let Response::Stashes(stashes) = response else { panic!("expected stash inventory") };
        stashes
    };
    let original = list();
    let [entry] = original.items.as_slice() else { panic!("expected one stash") };
    let key = entry.drop_key.clone().unwrap();
    let drop_entry = |id, selection| {
        native::handle(Request {
            root: root.to_owned(),
            repository: Some(original.repository.clone()),
            operation: Operation::DropStash { id, selection },
        })
    };

    fs::write(root.join("notes"), "other stash").unwrap();
    command(root, &["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "stash", "push", "-m", "other"])
        .unwrap();
    command(
        root,
        &["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "stash", "store", "-m", "reused", &entry.id],
    )
    .unwrap();
    let before = list();
    assert_eq!(before.items.len(), 3);
    assert_eq!(before.items[0].id, entry.id);
    assert!(drop_entry(entry.id.clone(), key).unwrap_err().contains("changed"));
    assert_eq!(list().items.len(), 3);
    assert!(!root.join(".git/refs/stash.lock").exists());

    let newest = &before.items[0];
    assert!(matches!(drop_entry(newest.id.clone(), newest.drop_key.clone().unwrap()).unwrap(), Response::StashDropped));
    assert_eq!(
        list().items.iter().map(|entry| entry.summary.as_str()).collect::<Vec<_>>(),
        ["On main: other", "On main: first"]
    );
    command(root, &["stash", "drop", "stash@{1}"]).unwrap();
    let current = list();
    let [entry] = current.items.as_slice() else { panic!("expected one remaining stash") };
    assert!(matches!(drop_entry(entry.id.clone(), entry.drop_key.clone().unwrap()).unwrap(), Response::StashDropped));
    assert!(list().items.is_empty());
    assert!(!root.join(".git/refs/stash").exists());
    assert!(!root.join(".git/logs/refs/stash").exists());
    assert_eq!(fs::read(root.join("notes")).unwrap(), b"base");
}

#[test]
fn resumes_an_interrupted_tip_drop_and_preserves_concurrent_stashes() {
    if !sandbox_available() {
        return;
    }
    for ref_committed in [true, false] {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        command(root, &["init", "-b", "main"]).unwrap();
        fs::write(root.join("notes"), "base").unwrap();
        command(root, &["add", "--", "notes"]).unwrap();
        command(root, &["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-m", "base"])
            .unwrap();
        let save = |label: &str| {
            fs::write(root.join("notes"), label).unwrap();
            command(
                root,
                &["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "stash", "push", "-m", label],
            )
            .unwrap();
        };
        save("keep older");
        save("drop me");
        let list = || {
            let response =
                native::handle(Request { root: root.to_owned(), repository: None, operation: Operation::Stashes })
                    .unwrap();
            let Response::Stashes(stashes) = response else { panic!("expected stash inventory") };
            stashes
        };
        let original = list();
        let [selected, older] = original.items.as_slice() else { panic!("expected two stashes") };
        let reflog = root.join(".git/logs/refs/stash");
        let digest = git_companion::sha256::hex(&fs::read(&reflog).unwrap());
        let marker = format!("Drin stash drop {digest}");
        command(
            root,
            &[
                "-c",
                "user.name=Drin",
                "-c",
                "user.email=drin@localhost",
                "update-ref",
                "--create-reflog",
                "-m",
                &marker,
                "refs/stash",
                &older.id,
                &selected.id,
            ],
        )
        .unwrap();
        if ref_committed {
            save("concurrent");
        } else {
            // Reproduce a crash after Git appended the marker and before the ref was published.
            fs::write(root.join(".git/refs/stash"), format!("{}\n", selected.id)).unwrap();
        }
        let pending = list();
        assert_eq!(
            pending.items.iter().map(|entry| entry.summary.as_str()).collect::<Vec<_>>(),
            if ref_committed {
                vec!["On main: concurrent", "On main: drop me", "On main: keep older"]
            } else {
                vec!["On main: drop me", "On main: keep older"]
            }
        );
        let reviewed = pending.items.iter().find(|item| item.id == selected.id).unwrap();
        let result = native::handle(Request {
            root: root.to_owned(),
            repository: Some(pending.repository),
            operation: Operation::DropStash { id: reviewed.id.clone(), selection: reviewed.drop_key.clone().unwrap() },
        })
        .unwrap();
        assert!(matches!(result, Response::StashDropped));
        assert_eq!(
            list().items.iter().map(|entry| entry.summary.as_str()).collect::<Vec<_>>(),
            if ref_committed {
                vec!["On main: concurrent", "On main: keep older"]
            } else {
                vec!["On main: keep older"]
            }
        );
        assert!(!String::from_utf8_lossy(&fs::read(&reflog).unwrap()).contains(&marker));
        assert_eq!(fs::read(root.join("notes")).unwrap(), b"base");
    }
}

#[test]
fn applies_a_stash_with_index_state_and_preserves_overlapping_local_files() {
    if !sandbox_available() {
        return;
    }
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    command(root, &["init", "-b", "main"]).unwrap();
    fs::write(root.join(".gitignore"), "*.local\n").unwrap();
    fs::write(root.join("first.txt"), "old\n").unwrap();
    fs::write(root.join("second.txt"), "other\n").unwrap();
    command(root, &["add", ".gitignore", "first.txt", "second.txt"]).unwrap();
    command(root, &["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-m", "base"]).unwrap();
    fs::write(root.join("first.txt"), "staged\n").unwrap();
    command(root, &["add", "first.txt"]).unwrap();
    fs::write(root.join("first.txt"), "unstaged\n").unwrap();
    fs::write(root.join("addition.txt"), "from stash\n").unwrap();
    fs::write(root.join("archived.local"), "ignored in stash\n").unwrap();
    command(
        root,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "stash",
            "push",
            "-a",
            "-m",
            "external stash",
        ],
    )
    .unwrap();
    let list = || {
        let Response::Stashes(result) =
            native::handle(Request { root: root.to_owned(), repository: None, operation: Operation::Stashes }).unwrap()
        else {
            panic!("expected stash list")
        };
        result
    };
    let info = list();
    let selected = &info.items[0].id;
    command(root, &["replace", selected, "HEAD"]).unwrap();
    let run = |operation| {
        native::handle(Request { root: root.to_owned(), repository: Some(info.repository.clone()), operation })
    };
    let apply = |id: &str| run(Operation::ApplyStash { id: id.into() });
    assert!(apply("fake").unwrap_err().contains("unavailable"));
    let Response::Diff(patch) = run(Operation::ShowStash { id: selected.clone() }).unwrap() else {
        panic!("expected stash diff")
    };
    assert!(patch.contains("+from stash") && patch.contains("+ignored in stash"));
    fs::write(root.join("addition.txt"), "protect untracked\n").unwrap();
    assert!(apply(selected).unwrap_err().contains("overlap"));
    assert_eq!(fs::read(root.join("addition.txt")).unwrap(), b"protect untracked\n");
    fs::remove_file(root.join("addition.txt")).unwrap();
    fs::write(root.join("archived.local"), "protect ignored\n").unwrap();
    assert!(apply(selected).unwrap_err().contains("overlap"));
    assert_eq!(fs::read(root.join("archived.local")).unwrap(), b"protect ignored\n");
    fs::remove_file(root.join("archived.local")).unwrap();
    fs::write(root.join("first.txt"), "protect tracked\n").unwrap();
    assert!(apply(selected).unwrap_err().contains("tracked changes"));
    assert_eq!(fs::read(root.join("first.txt")).unwrap(), b"protect tracked\n");
    fs::write(root.join("first.txt"), "old\n").unwrap();
    fs::write(root.join("second.txt"), "unrelated saved edit\n").unwrap();
    fs::write(root.join("private.local"), "ignore me\n").unwrap();

    let read_index = || {
        let index =
            Command::new("/usr/bin/git").env_clear().current_dir(root).args(["show", ":first.txt"]).output().unwrap();
        assert!(index.status.success());
        index.stdout
    };
    assert!(matches!(
        run(Operation::ApplyStashWorkingTree { id: selected.clone() }).unwrap(),
        Response::StashApplied { conflicted: false }
    ));
    assert_eq!(fs::read(root.join("first.txt")).unwrap(), b"unstaged\n");
    assert_eq!(read_index(), b"old\n");
    assert_eq!(list().items[0].id, *selected);
    fs::remove_file(root.join("addition.txt")).unwrap();
    fs::remove_file(root.join("archived.local")).unwrap();
    fs::write(root.join("first.txt"), "old\n").unwrap();
    assert!(matches!(apply(selected).unwrap(), Response::StashApplied { conflicted: false }));
    assert_eq!(fs::read(root.join("first.txt")).unwrap(), b"unstaged\n");
    assert_eq!(fs::read(root.join("second.txt")).unwrap(), b"unrelated saved edit\n");
    assert_eq!(fs::read(root.join("addition.txt")).unwrap(), b"from stash\n");
    assert_eq!(fs::read(root.join("archived.local")).unwrap(), b"ignored in stash\n");
    assert_eq!(fs::read(root.join("private.local")).unwrap(), b"ignore me\n");
    assert_eq!(read_index(), b"staged\n");
    assert_eq!(list().items[0].id, *selected);
}

#[test]
fn stash_apply_reports_conflicts_and_retains_the_original_entry() {
    if !sandbox_available() {
        return;
    }
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    command(root, &["init", "-b", "main"]).unwrap();
    let commit = |text: &str| {
        fs::write(root.join("file.txt"), text).unwrap();
        command(root, &["add", "file.txt"]).unwrap();
        command(root, &["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-m", "update"])
            .unwrap();
    };
    commit("base\n");
    fs::write(root.join("file.txt"), "stashed side\n").unwrap();
    command(
        root,
        &["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "stash", "push", "-m", "stash side"],
    )
    .unwrap();
    commit("current side\n");
    let run = |repository, operation| native::handle(Request { root: root.to_owned(), repository, operation }).unwrap();
    let Response::Stashes(inventory) = run(None, Operation::Stashes) else { panic!("expected stashes") };
    let id = inventory.items[0].id.clone();
    let result = run(Some(inventory.repository), Operation::ApplyStash { id: id.clone() });
    assert!(matches!(result, Response::StashApplied { conflicted: true }));
    let contents = fs::read_to_string(root.join("file.txt")).unwrap();
    assert!(contents.contains("<<<<<<<") && contents.contains("current side") && contents.contains("stashed side"));
    let Response::Status(status) = run(None, Operation::Status) else { panic!("expected status") };
    assert_eq!(status.changes.len(), 1);
    assert!(status.changes[0].conflict.is_some());
    let Response::Stashes(remaining) = run(None, Operation::Stashes) else { panic!("expected stashes") };
    assert_eq!(remaining.items[0].id, id);
}

#[test]
fn prepares_a_merge_without_advancing_head_and_protects_ignored_and_filtered_paths() {
    use git_companion::MergeOutcome;

    if !sandbox_available() {
        return;
    }
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    command(root, &["init", "-b", "main"]).unwrap();
    fs::write(root.join(".gitignore"), "protected.txt\n").unwrap();
    fs::write(root.join("original.txt"), "base\n").unwrap();
    command(root, &["add", ".gitignore", "original.txt"]).unwrap();
    let commit = |label| {
        command(root, &["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-m", label])
            .unwrap()
    };
    let status = || {
        let result =
            native::handle(Request { root: root.to_owned(), repository: None, operation: Operation::Status }).unwrap();
        let Response::Status(status) = result else { panic!("expected status") };
        status
    };
    commit("base");
    let base = status().head.unwrap();
    command(root, &["switch", "-c", "topic"]).unwrap();
    fs::write(root.join("protected.txt"), "from topic\n").unwrap();
    command(root, &["add", "-f", "--", "protected.txt"]).unwrap();
    commit("topic");
    let topic = status().head.unwrap();
    command(root, &["switch", "-c", "filtered", "main"]).unwrap();
    fs::write(root.join(".gitattributes"), "original.txt filter=example\n").unwrap();
    fs::write(root.join("original.txt"), "filtered change\n").unwrap();
    command(root, &["add", ".gitattributes", "original.txt"]).unwrap();
    commit("filtered");
    let filtered = status().head.unwrap();
    command(root, &["switch", "main"]).unwrap();
    let repository = status().repository;
    let run =
        |operation| native::handle(Request { root: root.to_owned(), repository: Some(repository.clone()), operation });
    let merge = |id: &str| run(Operation::StartMerge { id: id.into() });
    assert!(merge("--help").unwrap_err().contains("Invalid"));
    assert!(matches!(merge(&base).unwrap(), Response::MergeStarted(MergeOutcome::AlreadyUpToDate)));
    assert!(merge(&filtered).unwrap_err().contains("Git filter"));
    assert_eq!(fs::read(root.join("original.txt")).unwrap(), b"base\n");
    assert!(status().merge.is_none());

    fs::write(root.join("protected.txt"), "keep ignored\n").unwrap();
    let denied = merge(&topic);
    assert!(denied.is_err(), "{denied:?}");
    assert_eq!(fs::read(root.join("protected.txt")).unwrap(), b"keep ignored\n");
    assert_eq!(status().head.as_deref(), Some(base.as_str()));
    assert!(status().merge.is_none());
    fs::remove_file(root.join("protected.txt")).unwrap();

    assert!(matches!(merge(&topic).unwrap(), Response::MergeStarted(MergeOutcome::Ready)));
    let pending = status();
    assert_eq!(pending.head.as_deref(), Some(base.as_str()));
    assert_eq!(pending.changes.len(), 1);
    assert_eq!(pending.changes[0].index, b'A');
    assert!(merge(&topic).unwrap_err().contains("current merge"));
    let expected = pending.merge.unwrap();
    assert!(matches!(
        run(Operation::CommitMerge {
            name: "Test".into(),
            email: "test@example.invalid".into(),
            message: "reviewed merge".into(),
            expected,
        })
        .unwrap(),
        Response::Committed
    ));
    let Response::History(history) = run(Operation::History).unwrap() else { panic!("expected history") };
    let reviewed = history.iter().find(|commit| commit.summary == "reviewed merge").unwrap();
    assert_eq!(reviewed.parents, [base, topic]);
}

#[test]
fn creates_a_linked_worktree_with_valid_host_backpointers_and_a_populated_checkout() {
    if !sandbox_available() {
        return;
    }
    let scratch = tempfile::tempdir().unwrap();
    let main = scratch.path().join("main");
    let existing = scratch.path().join("existing");
    let destination = scratch.path().join("new checkout");
    let occupied = scratch.path().join("occupied");
    for path in [&main, &destination, &occupied] {
        fs::create_dir(path).unwrap();
    }
    fs::write(occupied.join("notes.txt"), "keep\n").unwrap();
    command(&main, &["init", "-b", "main"]).unwrap();
    fs::write(main.join("file.txt"), "original\n").unwrap();
    command(&main, &["add", "file.txt"]).unwrap();
    command(&main, &["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-m", "base"]).unwrap();
    command(&main, &["branch", "topic"]).unwrap();
    command(&main, &["switch", "-c", "filtered"]).unwrap();
    fs::write(main.join(".gitattributes"), "file.txt filter=requires-helper\n").unwrap();
    command(&main, &["add", ".gitattributes"]).unwrap();
    command(&main, &["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-m", "protected"])
        .unwrap();
    let filtered = fs::read_to_string(main.join(".git/refs/heads/filtered")).unwrap();
    command(&main, &["switch", "main"]).unwrap();
    command(&main, &["worktree", "add", "-b", "existing", existing.to_str().unwrap()]).unwrap();
    let Response::Status(source) =
        native::handle(Request { root: existing.clone(), repository: None, operation: Operation::Status }).unwrap()
    else {
        panic!("expected source worktree status");
    };
    let head = source.head.unwrap();
    let config_path = main.join(".git/config");
    let config = fs::read(&config_path).unwrap();
    let create = |location: &Path, branch: &str, id: &str| {
        native::handle(Request {
            root: existing.clone(),
            repository: Some(source.repository.clone()),
            operation: Operation::CreateWorktree { location: location.into(), branch: branch.into(), id: id.into() },
        })
    };
    assert!(create(&destination, "topic", &"a".repeat(40)).unwrap_err().contains("branch changed"));
    assert!(create(&occupied, "topic", &head).unwrap_err().contains("empty folder"));
    assert!(create(&destination, "main", &head).is_err());
    assert!(create(&destination, "filtered", filtered.trim()).unwrap_err().contains("Git filter"));
    assert_eq!(fs::read(occupied.join("notes.txt")).unwrap(), b"keep\n");
    assert!(fs::read_dir(&destination).unwrap().next().is_none());

    let Response::Worktrees(inventory) = create(&destination, "topic", &head).unwrap() else {
        panic!("expected refreshed worktree inventory");
    };
    assert_eq!(inventory.repository, source.repository);
    assert!(inventory.items.iter().any(|item| {
        item.lock_target.as_deref() == Some(destination.as_path()) && item.branch.as_deref() == Some("topic")
    }));
    assert_eq!(fs::read(&config_path).unwrap(), config);
    assert_eq!(fs::read(destination.join("file.txt")).unwrap(), b"original\n");
    let expected = main.join(".git/worktrees");
    let gitfile = fs::read_to_string(destination.join(".git")).unwrap();
    let linked = Path::new(gitfile.trim_end().strip_prefix("gitdir: ").unwrap());
    assert!(linked.is_absolute() && linked.starts_with(&expected) && linked.is_dir());
    assert_eq!(
        fs::read_to_string(linked.join("gitdir")).unwrap().trim_end(),
        destination.join(".git").to_str().unwrap()
    );
    command(&destination, &["status", "--porcelain"]).unwrap();
    let Response::Status(opened) =
        native::handle(Request { root: destination, repository: None, operation: Operation::Status }).unwrap()
    else {
        panic!("expected the new checkout to open in Drin");
    };
    assert_eq!(opened.branch, "topic");
    assert!(opened.changes.is_empty());
}

#[test]
fn removes_only_a_clean_linked_worktree_and_preserves_its_files_in_recovery() {
    if !sandbox_available() {
        return;
    }
    let scratch = tempfile::tempdir().unwrap();
    let main = scratch.path().join("main");
    let target = scratch.path().join("linked checkout");
    let occupied = scratch.path().join("linked checkout.drin-removed");
    fs::create_dir(&main).unwrap();
    fs::create_dir(&occupied).unwrap();
    fs::write(occupied.join("keep"), "unrelated\n").unwrap();
    command(&main, &["init", "-b", "main"]).unwrap();
    fs::write(main.join(".gitignore"), "*.local\n").unwrap();
    fs::write(main.join("file.txt"), "tracked\n").unwrap();
    command(&main, &["add", ".gitignore", "file.txt"]).unwrap();
    command(&main, &["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-m", "base"]).unwrap();
    command(&main, &["worktree", "add", "-b", "topic", target.to_str().unwrap()]).unwrap();

    let inventory = |root: &Path| {
        let Response::Worktrees(inventory) =
            native::handle(Request { root: root.to_owned(), repository: None, operation: Operation::Worktrees })
                .unwrap()
        else {
            panic!("expected inventory");
        };
        inventory
    };
    let before = inventory(&main);
    let expected = before.items.iter().find(|row| row.lock_target.as_deref() == Some(target.as_path())).unwrap();
    let head = expected.head.as_deref().unwrap();
    let remove = |root: &Path, location: &Path, expected: &str| {
        native::handle(Request {
            root: root.to_owned(),
            repository: Some(inventory(root).repository),
            operation: Operation::RemoveWorktree { location: location.into(), expected: expected.into() },
        })
    };
    assert!(remove(&main, &main, head).is_err());
    assert!(remove(&target, &target, head).is_err());
    assert!(remove(&main, &target, &"0".repeat(40)).unwrap_err().contains("commit changed"));
    command(&main, &["worktree", "lock", target.to_str().unwrap()]).unwrap();
    assert!(remove(&main, &target, head).is_err());
    command(&main, &["worktree", "unlock", target.to_str().unwrap()]).unwrap();
    fs::write(target.join("private.local"), "ignored user data\n").unwrap();
    assert!(remove(&main, &target, head).unwrap_err().contains("ignored files"));
    assert_eq!(fs::read(target.join("private.local")).unwrap(), b"ignored user data\n");
    fs::remove_file(target.join("private.local")).unwrap();
    fs::write(target.join("file.txt"), "unsaved to Git\n").unwrap();
    assert!(remove(&main, &target, head).unwrap_err().contains("contains changes"));
    fs::write(target.join("file.txt"), "tracked\n").unwrap();

    let Response::WorktreeRemoved { inventory: remaining, archive } = remove(&main, &target, head).unwrap() else {
        panic!("expected recovery path and refreshed inventory");
    };
    assert_eq!(remaining.items.len(), 1);
    assert_eq!(archive, scratch.path().join("linked checkout.drin-removed-1"));
    assert!(!target.exists());
    assert_eq!(fs::read(archive.join("file.txt")).unwrap(), b"tracked\n");
    assert_eq!(fs::read(occupied.join("keep")).unwrap(), b"unrelated\n");
    assert_eq!(fs::read(main.join("file.txt")).unwrap(), b"tracked\n");
    command(&main, &["switch", "topic"]).unwrap();
}

#[test]
fn remote_review_matches_git_rewrites_and_redacts_full_urls() {
    if !sandbox_available() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let path = root.path();
    command(path, &["init"]).unwrap();
    let run = || native::handle(Request { root: path.to_owned(), repository: None, operation: Operation::Remotes });
    assert!(matches!(run().unwrap(), Response::Remotes(remotes) if remotes.is_empty()));

    let outside = tempfile::tempdir().unwrap();
    let config = outside.path().join("config");
    fs::write(&config, "[remote \"included\"]\nurl = https://excluded.example/repo\n").unwrap();
    command(path, &["config", "include.path", config.to_str().unwrap()]).unwrap();
    for (key, value) in [
        ("url.https://fallback.example/.insteadOf", "short:"),
        ("url.https://review:secret@FETCH.example:8443/.insteadOf", "short:team/"),
        ("url.ssh://git@push.example/.pushInsteadOf", "short:"),
        ("url.https://wrong.example/.insteadOf", "ssh://git@push.example/"),
        ("remote.Implicit.url", "short:team/private-project"),
        ("remote.Implicit.url", "https://untouched.example/ignored-for-push"),
        ("remote.Explicit.url", "https://reset.example/sensitive"),
        ("remote.Explicit.url", ""),
        ("remote.Explicit.url", "short:team/private-project"),
        ("remote.Explicit.pushurl", "https://reset.example/sensitive"),
        ("remote.Explicit.pushurl", ""),
        ("remote.Explicit.pushurl", "short:private-project"),
        ("remote.Explicit.pushurl", "git@[2001:db8::1]:private-project"),
        ("remote.Blocked.url", "ext::unsafe never-run"),
        ("remote.Blocked.pushurl", "file:///private-project"),
        ("remote.Empty.fetch", "+refs/heads/*:refs/remotes/Empty/*"),
    ] {
        command(path, &["config", "--add", key, value]).unwrap();
    }
    let native_urls = |args: &[&str]| {
        let output = Command::new("/usr/bin/git")
            .env_clear()
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .current_dir(path)
            .args(["remote", "get-url"])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap()
    };
    assert_eq!(native_urls(&["Implicit"]), "https://review:secret@FETCH.example:8443/private-project\n");
    assert_eq!(native_urls(&["--push", "--all", "Implicit"]), "ssh://git@push.example/team/private-project\n");
    let native_push_urls = native_urls(&["--push", "--all", "Explicit"]);
    let modern_push_urls = "https://fallback.example/private-project\ngit@[2001:db8::1]:private-project\n";
    let clears_empty_urls = native_push_urls == modern_push_urls;
    if !clears_empty_urls {
        assert_eq!(native_push_urls, format!("https://reset.example/sensitive\n\n{modern_push_urls}"));
    }

    let config_before = fs::read(path.join(".git/config")).unwrap();
    let response = run().unwrap();
    let wire = serde_json::to_string(&response).unwrap();
    for secret in ["secret", "private-project", "excluded.example", "never-run", "untouched.example", "sensitive"] {
        assert!(!wire.contains(secret));
    }
    let Response::Remotes(remotes) = response else { panic!("expected remotes") };
    let [blocked, empty, explicit, implicit] = remotes.as_slice() else { panic!("expected four remotes") };
    assert_eq!(blocked.name, "Blocked");
    assert!(blocked.fetch.as_ref().is_some_and(|endpoint| endpoint.destination.is_none()));
    assert!(blocked.push[0].destination.is_none());
    assert_eq!(empty.name, "Empty");
    assert!(empty.fetch.is_none() && empty.push.is_empty());
    for (remote, fetch) in [
        (explicit, if clears_empty_urls { "https://fetch.example:8443" } else { "https://reset.example:443" }),
        (implicit, "https://fetch.example:8443"),
    ] {
        assert_eq!(remote.fetch.as_ref().unwrap().destination.as_ref().unwrap().to_string(), fetch);
    }
    let push = |remote: &git_companion::Remote| {
        remote.push.iter().map(|endpoint| endpoint.destination.as_ref().map(ToString::to_string)).collect::<Vec<_>>()
    };
    let mut expected = vec![Some("https://fallback.example:443".into()), Some("ssh://[2001:db8::1]:22".into())];
    if !clears_empty_urls {
        expected.splice(..0, [Some("https://reset.example:443".into()), None]);
    }
    assert_eq!(push(explicit), expected);
    assert_eq!(push(implicit), [Some("ssh://push.example:22".into())]);
    assert_eq!(fs::read(path.join(".git/config")).unwrap(), config_before);

    // Git distinguishes a bare variable from an explicitly empty rewrite prefix.
    let config_path = path.join(".git/config");
    for record in [
        b"\n[url \"https://private-token@bad.example/\"]\n\tinsteadOf\n".as_slice(),
        b"\n[remote \"Implicit\"]\n\turl\n",
    ] {
        let mut invalid = config_before.clone();
        invalid.extend_from_slice(record);
        fs::write(&config_path, invalid).unwrap();
        let error = run().unwrap_err();
        assert!(error.contains("missing a value"), "{error}");
        assert!(!error.contains("private-token") && !error.contains("bad.example"), "{error}");
    }
}
