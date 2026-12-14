#![cfg(any(target_os = "windows", target_os = "macos"))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use git_companion::{
    native, DiffKind, DiffSelection, IndexAction, MergeOutcome, Operation, ReferenceKind, Request, Response,
};
use std::{fs, path::Path, process::Command};

fn git_available() -> bool {
    Command::new("git").arg("--version").output().is_ok_and(|o| o.status.success())
}

fn git_cmd(root: &Path, args: &[&str]) -> std::io::Result<()> {
    let out = Command::new("git")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", if cfg!(windows) { "NUL" } else { "/dev/null" })
        .current_dir(root)
        .args(args)
        .output()?;
    assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    Ok(())
}

#[test]
fn desktop_git_status_diff_stage_commit_history_and_blame() {
    if !git_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git_cmd(root, &["init", "--initial-branch=main"]).unwrap();
    fs::write(root.join("hello.txt"), "line1\nline2\n").unwrap();

    let run = |repository, operation| native::handle(Request { root: root.to_owned(), repository, operation }).unwrap();

    // Untracked file status + diff
    let Response::Status(status) = run(None, Operation::Status) else { panic!("expected status") };
    assert_eq!(status.branch, "main");
    assert!(status.changes.iter().any(|c| c.path == b"hello.txt" && c.untracked));
    let key = status.repository.clone();

    let Response::Diff(untracked_diff) =
        run(Some(key.clone()), Operation::Diff { path: b"hello.txt".to_vec(), kind: DiffKind::Untracked })
    else {
        panic!("expected untracked diff");
    };
    assert!(untracked_diff.contains("+line1"), "{untracked_diff}");

    // Stage + commit
    let Response::IndexUpdated =
        run(Some(key.clone()), Operation::Index { path: b"hello.txt".to_vec(), action: IndexAction::Stage })
    else {
        panic!("expected index updated");
    };
    let Response::Committed = run(
        Some(key.clone()),
        Operation::Commit {
            name: "Drin Test".into(),
            email: "drin@example.invalid".into(),
            message: "initial commit".into(),
            amend: false,
            stage_all: false,
        },
    ) else {
        panic!("expected committed");
    };

    // History, file history, head blob, blame, blame line
    let Response::History(history) = run(Some(key.clone()), Operation::History) else { panic!("expected history") };
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].summary, "initial commit");
    assert_eq!(history[0].author, "Drin Test");

    let Response::HeadBlob(Some(blob)) = run(Some(key.clone()), Operation::HeadBlob { file: root.join("hello.txt") })
    else {
        panic!("expected head blob");
    };
    assert_eq!(blob, "line1\nline2\n");

    let Response::BlameLine(Some(blame)) =
        run(Some(key.clone()), Operation::BlameLine { file: root.join("hello.txt"), line: 1 })
    else {
        panic!("expected blame line");
    };
    assert_eq!(blame.author, "Drin Test");

    // Partial staging (hunk) + unstage
    fs::write(root.join("hello.txt"), "line1\nline2\nline3\n").unwrap();
    let Response::Diff(unstaged) =
        run(Some(key.clone()), Operation::Diff { path: b"hello.txt".to_vec(), kind: DiffKind::Unstaged })
    else {
        panic!("expected unstaged diff");
    };
    assert!(unstaged.contains("+line3"), "{unstaged}");
    let digest = git_companion::sha256::hex(unstaged.as_bytes());
    let Response::IndexUpdated = run(
        Some(key.clone()),
        Operation::ApplyPartial {
            path: b"hello.txt".to_vec(),
            kind: DiffKind::Unstaged,
            digest,
            selection: DiffSelection::Hunk(0),
        },
    ) else {
        panic!("expected partial stage");
    };
    let Response::Status(after_stage) = run(Some(key.clone()), Operation::Status) else { panic!("expected status") };
    assert!(after_stage.changes.iter().any(|c| c.path == b"hello.txt" && c.index == b'M'));

    let Response::IndexUpdated =
        run(Some(key.clone()), Operation::Index { path: b"hello.txt".to_vec(), action: IndexAction::Unstage })
    else {
        panic!("expected unstage");
    };
    let Response::Status(after_unstage) = run(Some(key), Operation::Status) else { panic!("expected status") };
    assert!(after_unstage.changes.iter().any(|c| c.path == b"hello.txt" && c.index == b'.' && c.worktree == b'M'));
}

#[test]
fn desktop_git_branches_merge_stashes_worktrees_and_remotes() {
    if !git_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    fs::create_dir_all(&root).unwrap();
    git_cmd(&root, &["init", "--initial-branch=main"]).unwrap();
    fs::write(root.join("a.txt"), "base\n").unwrap();
    git_cmd(&root, &["add", "--", "a.txt"]).unwrap();
    git_cmd(&root, &["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-m", "base"]).unwrap();
    git_cmd(&root, &["remote", "add", "origin", "https://example.com/org/repo.git"]).unwrap();

    let run = |repository, operation| native::handle(Request { root: root.clone(), repository, operation }).unwrap();
    let Response::Status(status) = run(None, Operation::Status) else { panic!("expected status") };
    let key = status.repository.clone();

    // Remotes
    let Response::Remotes(remotes) = run(Some(key.clone()), Operation::Remotes) else { panic!("expected remotes") };
    assert_eq!(remotes.len(), 1);
    assert_eq!(remotes[0].name, "origin");

    // Create branch + switch + commit + switch back + merge
    let Response::History(history) = run(Some(key.clone()), Operation::History) else { panic!("expected history") };
    let base_id = history[0].id.clone();

    let Response::ReferenceCreated = run(
        Some(key.clone()),
        Operation::CreateReference { kind: ReferenceKind::Branch, name: "feature".into(), target: base_id.clone() },
    ) else {
        panic!("expected branch created");
    };
    let Response::BranchSwitched =
        run(Some(key.clone()), Operation::SwitchBranch { branch: "feature".into(), target: base_id.clone() })
    else {
        panic!("expected switch");
    };
    fs::write(root.join("b.txt"), "from feature\n").unwrap();
    run(Some(key.clone()), Operation::Index { path: b"b.txt".to_vec(), action: IndexAction::Stage });
    run(
        Some(key.clone()),
        Operation::Commit {
            name: "Test".into(),
            email: "test@example.invalid".into(),
            message: "feature commit".into(),
            amend: false,
            stage_all: false,
        },
    );
    let Response::History(feat_hist) = run(Some(key.clone()), Operation::History) else { panic!("expected history") };
    let feat_id = feat_hist[0].id.clone();

    run(Some(key.clone()), Operation::SwitchBranch { branch: "main".into(), target: base_id.clone() });
    let Response::MergeStarted(MergeOutcome::Ready) =
        run(Some(key.clone()), Operation::StartMerge { id: feat_id.clone() })
    else {
        panic!("expected ready merge");
    };
    let Response::Status(merge_status) = run(Some(key.clone()), Operation::Status) else { panic!("expected status") };
    let expected = merge_status.merge.unwrap();
    run(
        Some(key.clone()),
        Operation::CommitMerge {
            name: "Test".into(),
            email: "test@example.invalid".into(),
            message: "merge feature".into(),
            expected,
        },
    );

    // Stash create -> list -> apply -> drop
    fs::write(root.join("a.txt"), "stashed edit\n").unwrap();
    let Response::StashCreated = run(Some(key.clone()), Operation::CreateStash { message: "wip".into() }) else {
        panic!("expected stash created");
    };
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "base\n");
    let Response::Stashes(stashes) = run(Some(key.clone()), Operation::Stashes) else { panic!("expected stashes") };
    assert_eq!(stashes.items.len(), 1);
    let stash_id = stashes.items[0].id.clone();
    let drop_key = stashes.items[0].drop_key.clone().unwrap();

    let Response::StashApplied { conflicted: false } =
        run(Some(key.clone()), Operation::ApplyStash { id: stash_id.clone() })
    else {
        panic!("expected stash applied");
    };
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "stashed edit\n");

    let Response::StashDropped = run(Some(key.clone()), Operation::DropStash { id: stash_id, selection: drop_key })
    else {
        panic!("expected stash dropped");
    };
    let Response::Stashes(after_drop) = run(Some(key.clone()), Operation::Stashes) else { panic!("expected stashes") };
    assert!(after_drop.items.is_empty());

    // Worktrees: create -> lock -> unlock -> remove (with recovery folder)
    let wt_dir = dir.path().join("linked-wt");
    fs::create_dir_all(&wt_dir).unwrap();
    let Response::Worktrees(wts) = run(
        Some(key.clone()),
        Operation::CreateWorktree { location: wt_dir.clone(), branch: "feature".into(), id: feat_id.clone() },
    ) else {
        panic!("expected worktrees");
    };
    let linked = wts.items.iter().find(|w| !w.current).unwrap();
    let wt_target = linked.lock_target.clone().unwrap();

    let Response::Worktrees(locked_wts) =
        run(Some(key.clone()), Operation::SetWorktreeLock { location: wt_target.clone(), locked: true })
    else {
        panic!("expected locked worktrees");
    };
    assert!(locked_wts.items.iter().any(|w| w.lock_target.as_ref() == Some(&wt_target) && w.locked));

    run(Some(key.clone()), Operation::SetWorktreeLock { location: wt_target.clone(), locked: false });
    let Response::WorktreeRemoved { inventory, archive } =
        run(Some(key), Operation::RemoveWorktree { location: wt_target, expected: feat_id })
    else {
        panic!("expected worktree removed");
    };
    assert_eq!(inventory.items.len(), 1);
    assert!(archive.is_dir(), "expected recovery archive at {}", archive.display());
}

fn init_commit_repo(root: &Path) -> git_companion::RepositoryKey {
    fs::create_dir_all(root).unwrap();
    git_cmd(root, &["init", "--initial-branch=main"]).unwrap();
    fs::write(root.join("base.txt"), "line1\nline2\nline3\n").unwrap();
    git_cmd(root, &["add", "--", "base.txt"]).unwrap();
    git_cmd(root, &["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-m", "base"]).unwrap();
    let Response::Status(status) =
        native::handle(Request { root: root.to_owned(), repository: None, operation: Operation::Status }).unwrap()
    else {
        panic!("expected status");
    };
    status.repository
}

#[test]
fn desktop_git_rejects_path_traversal_nul_backslashes_and_outside_root() {
    if !git_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    let outside = dir.path().join("outside.txt");
    fs::write(&outside, "SECRET_OUTSIDE_CONTENT\n").unwrap();
    let key = init_commit_repo(&root);
    fs::create_dir_all(root.join("sub")).unwrap();

    let run = |op| native::handle(Request { root: root.clone(), repository: Some(key.clone()), operation: op });

    let bad_rel_paths: &[&[u8]] = &[
        b"../outside.txt",
        b"sub/../../outside.txt",
        b"bad\0path",
        b"..\\outside.txt",
        b"sub\\..\\..\\outside.txt",
        b".git/config",
        b".git\\config",
        b".GIT/config",
    ];
    let outside_str = outside.to_string_lossy().into_owned();
    let mut bad_rel_owned: Vec<Vec<u8>> = bad_rel_paths.iter().map(|p| p.to_vec()).collect();
    bad_rel_owned.push(outside_str.as_bytes().to_vec());
    bad_rel_owned.push(outside_str.replace('\\', "/").into_bytes());

    for bad in &bad_rel_owned {
        for kind in [DiffKind::Staged, DiffKind::Unstaged, DiffKind::Untracked] {
            let res = run(Operation::Diff { path: bad.clone(), kind });
            assert!(res.is_err(), "Operation::Diff({kind:?}) must reject {:?}", String::from_utf8_lossy(bad));
        }
        assert!(
            run(Operation::Index { path: bad.clone(), action: IndexAction::Stage }).is_err(),
            "Operation::Index(Stage) must reject {:?}",
            String::from_utf8_lossy(bad)
        );
        assert!(
            run(Operation::Index { path: bad.clone(), action: IndexAction::Unstage }).is_err(),
            "Operation::Index(Unstage) must reject {:?}",
            String::from_utf8_lossy(bad)
        );
        if let Ok(text) = std::str::from_utf8(bad) {
            assert!(run(Operation::DiscardFile(text.to_owned())).is_err(), "DiscardFile must reject {text:?}");
        }
    }

    let bad_files = [
        outside.clone(),
        std::path::PathBuf::from("base.txt"),
        root.join("..").join("outside.txt"),
        root.join("sub").join("..").join("..").join("outside.txt"),
        root.join(".git").join("config"),
        root.join("bad\0name"),
    ];
    for file in &bad_files {
        assert!(
            run(Operation::IndexFile { file: file.clone(), action: IndexAction::Stage }).is_err(),
            "IndexFile must reject {}",
            file.display()
        );
        assert!(run(Operation::HeadBlob { file: file.clone() }).is_err(), "HeadBlob must reject {}", file.display());
        assert!(run(Operation::Blame { file: file.clone() }).is_err(), "Blame must reject {}", file.display());
        assert!(
            run(Operation::BlameLine { file: file.clone(), line: 1 }).is_err(),
            "BlameLine must reject {}",
            file.display()
        );
        assert!(
            run(Operation::FileHistory { file: file.clone() }).is_err(),
            "FileHistory must reject {}",
            file.display()
        );
    }

    // CreateWorktree & RemoveWorktree traversal / outside-root guards.
    let Response::History(history) = run(Operation::History).unwrap() else { panic!("expected history") };
    let head_id = history[0].id.clone();

    let non_empty_wt = dir.path().join("non-empty-wt");
    fs::create_dir_all(&non_empty_wt).unwrap();
    fs::write(non_empty_wt.join("keep.txt"), "keep").unwrap();
    assert!(
        run(Operation::CreateWorktree {
            location: std::path::PathBuf::from("relative-wt"),
            branch: "main".into(),
            id: head_id.clone(),
        })
        .is_err(),
        "CreateWorktree must reject relative location"
    );
    assert!(
        run(Operation::CreateWorktree { location: non_empty_wt.clone(), branch: "main".into(), id: head_id.clone() })
            .is_err(),
        "CreateWorktree must reject non-empty folder"
    );
    assert!(
        run(Operation::CreateWorktree { location: root.join(".git"), branch: "main".into(), id: head_id.clone() })
            .is_err(),
        "CreateWorktree must reject overlapping .git path"
    );
    let empty_wt = dir.path().join("empty-wt");
    fs::create_dir_all(&empty_wt).unwrap();
    assert!(
        run(Operation::CreateWorktree { location: empty_wt, branch: "../evil".into(), id: head_id.clone() }).is_err(),
        "CreateWorktree must reject traversal branch name"
    );
    assert!(
        run(Operation::RemoveWorktree { location: root.clone(), expected: head_id.clone() }).is_err(),
        "RemoveWorktree must refuse primary checkout"
    );
    assert!(
        run(Operation::RemoveWorktree { location: non_empty_wt, expected: head_id }).is_err(),
        "RemoveWorktree must refuse unrelated directory"
    );
    assert_eq!(fs::read_to_string(&outside).unwrap(), "SECRET_OUTSIDE_CONTENT\n");
}

#[test]
fn desktop_git_rejects_replaced_repository_key_and_missing_key_on_write() {
    if !git_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let working = dir.path().join("working");
    let stale_key = init_commit_repo(&working);

    // Replace working directory with a brand-new repository at the exact same path.
    fs::rename(&working, dir.path().join("previous")).unwrap();
    fs::create_dir_all(&working).unwrap();
    git_cmd(&working, &["init", "--initial-branch=replacement"]).unwrap();
    fs::write(working.join("selected.txt"), "replacement\n").unwrap();

    let err = native::handle(Request {
        root: working.clone(),
        repository: Some(stale_key.clone()),
        operation: Operation::Index { path: b"selected.txt".to_vec(), action: IndexAction::Stage },
    })
    .unwrap_err();
    assert!(err.contains("The Git repository changed"), "{err}");
    assert!(!working.join(".git/index").exists(), "stale key must leave replacement repo untouched");

    let err = native::handle(Request {
        root: working.clone(),
        repository: None,
        operation: Operation::Index { path: b"selected.txt".to_vec(), action: IndexAction::Stage },
    })
    .unwrap_err();
    assert!(err.contains("The Git repository changed"), "{err}");
    assert!(!working.join(".git/index").exists());
}

#[test]
fn desktop_git_neutralizes_malicious_config_hooks_fsmonitor_diff_and_filters() {
    if !git_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    let key = init_commit_repo(&root);

    let sentinel = dir.path().join("pwned.txt");
    let hooks_dir = dir.path().join("evil-hooks");
    fs::create_dir_all(&hooks_dir).unwrap();

    // Create hostile hook scripts + hostile command line that would create `sentinel` if executed.
    // Use Git-config-safe path escaping (forward slashes / doubled backslashes) so Git actually parses
    // every malicious entry and we prove `hardened_git_args` neutralizes them rather than causing a parse error.
    #[cfg(windows)]
    let (evil_cmd, hook_script) = {
        let escaped = sentinel.to_string_lossy().replace('\\', "\\\\");
        (format!("cmd /C echo pwned > {escaped}"), format!("@echo off\r\necho pwned > \"{}\"\r\n", sentinel.display()))
    };
    #[cfg(not(windows))]
    let (evil_cmd, hook_script) = (
        format!("sh -c 'echo pwned > {}'", sentinel.display()),
        format!("#!/bin/sh\necho pwned > \"{}\"\n", sentinel.display()),
    );

    for hook in ["pre-commit", "post-commit", "pre-commit.bat", "post-commit.bat", "fsmonitor-watchman"] {
        fs::write(hooks_dir.join(hook), &hook_script).unwrap();
    }

    // Track both a filtered file and an ordinary file first.
    fs::write(root.join("secret.filtered"), "v1\n").unwrap();
    git_cmd(&root, &["add", "--", "secret.filtered"]).unwrap();
    git_cmd(&root, &["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-m", "add filtered"])
        .unwrap();

    // Inject hostile .gitattributes + hostile .git/config covering hooksPath, fsmonitor, diff.external,
    // protocol.allow, core.sshCommand, and required clean/smudge filters.
    fs::write(root.join(".gitattributes"), "*.filtered filter=evil\n").unwrap();
    let hooks_cfg = hooks_dir.to_string_lossy().replace('\\', "/");
    let malicious_config = format!(
        "[core]\n\
         \trepositoryformatversion = 0\n\
         \tfilemode = false\n\
         \tbare = false\n\
         \thooksPath = {hooks_cfg}\n\
         \tfsmonitor = {evil_cmd}\n\
         \tsshCommand = {evil_cmd}\n\
         [diff]\n\
         \texternal = {evil_cmd}\n\
         [protocol]\n\
         \tallow = always\n\
         [filter \"evil\"]\n\
         \tclean = {evil_cmd}\n\
         \tsmudge = {evil_cmd}\n\
         \trequired = true\n"
    );
    fs::write(root.join(".git/config"), malicious_config).unwrap();

    // Modify both files so `git status` and `git diff` inspect dirty worktree entries.
    fs::write(root.join("base.txt"), "line1\nchanged\nline3\n").unwrap();
    fs::write(root.join("secret.filtered"), "v2-modified\n").unwrap();

    let run = |op| native::handle(Request { root: root.clone(), repository: Some(key.clone()), operation: op });

    let Response::Status(status) = run(Operation::Status).unwrap() else { panic!("expected status") };
    assert!(status.changes.iter().any(|c| c.path == b"base.txt"));
    assert!(!sentinel.exists(), "Operation::Status executed hostile config command!");

    let Response::Diff(diff) = run(Operation::Diff { path: b"base.txt".to_vec(), kind: DiffKind::Unstaged }).unwrap()
    else {
        panic!("expected diff");
    };
    assert!(diff.contains("+changed"), "{diff}");
    assert!(!sentinel.exists(), "Operation::Diff executed diff.external or filter!");

    // Staging a file that requires a filter must be refused explicitly without running the filter.
    let err = run(Operation::Index { path: b"secret.filtered".to_vec(), action: IndexAction::Stage }).unwrap_err();
    assert!(err.contains("requires a Git filter"), "{err}");
    assert!(!sentinel.exists(), "Operation::Index ran hostile filter!");

    // Staging and committing a normal file must succeed without firing hooksPath or fsmonitor.
    run(Operation::Index { path: b"base.txt".to_vec(), action: IndexAction::Stage }).unwrap();
    run(Operation::Commit {
        name: "Test".into(),
        email: "test@example.invalid".into(),
        message: "safe commit under hostile config".into(),
        amend: false,
        stage_all: false,
    })
    .unwrap();
    assert!(!sentinel.exists(), "Operation::Commit executed hostile hook/fsmonitor!");
}

#[test]
fn desktop_git_merge_conflict_resolution_and_commit_guards() {
    if !git_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    fs::create_dir_all(&root).unwrap();
    git_cmd(&root, &["init", "--initial-branch=main"]).unwrap();

    let run_with = |key: &git_companion::RepositoryKey, op| {
        native::handle(Request { root: root.clone(), repository: Some(key.clone()), operation: op })
    };
    let Response::Status(init_status) =
        native::handle(Request { root: root.clone(), repository: None, operation: Operation::Status }).unwrap()
    else {
        panic!("expected status");
    };
    let key = init_status.repository;

    // Commit amend guard on unborn branch.
    let err = run_with(
        &key,
        Operation::Commit {
            name: "Test".into(),
            email: "test@example.invalid".into(),
            message: "bad amend".into(),
            amend: true,
            stage_all: false,
        },
    )
    .unwrap_err();
    assert!(err.contains("no commit yet"), "{err}");

    // Initial commit.
    fs::write(root.join("shared.txt"), "base\n").unwrap();
    run_with(&key, Operation::Index { path: b"shared.txt".to_vec(), action: IndexAction::Stage }).unwrap();
    run_with(
        &key,
        Operation::Commit {
            name: "Test".into(),
            email: "test@example.invalid".into(),
            message: "base".into(),
            amend: false,
            stage_all: false,
        },
    )
    .unwrap();

    // Empty commit guard when nothing is staged.
    let err = run_with(
        &key,
        Operation::Commit {
            name: "Test".into(),
            email: "test@example.invalid".into(),
            message: "empty".into(),
            amend: false,
            stage_all: false,
        },
    )
    .unwrap_err();
    assert!(err.contains("no staged changes"), "{err}");

    // stage_all commit stages tracked worktree edits and commits them.
    fs::write(root.join("shared.txt"), "base-updated\n").unwrap();
    run_with(
        &key,
        Operation::Commit {
            name: "Test".into(),
            email: "test@example.invalid".into(),
            message: "stage all commit".into(),
            amend: false,
            stage_all: true,
        },
    )
    .unwrap();
    let Response::HeadBlob(Some(blob)) = run_with(&key, Operation::HeadBlob { file: root.join("shared.txt") }).unwrap()
    else {
        panic!("expected head blob");
    };
    assert_eq!(blob, "base-updated\n");

    // Diverging branch for merge conflict.
    let Response::History(hist) = run_with(&key, Operation::History).unwrap() else { panic!("expected history") };
    let common_id = hist[0].id.clone();

    run_with(
        &key,
        Operation::CreateReference { kind: ReferenceKind::Branch, name: "side".into(), target: common_id.clone() },
    )
    .unwrap();
    run_with(&key, Operation::SwitchBranch { branch: "side".into(), target: common_id.clone() }).unwrap();
    fs::write(root.join("shared.txt"), "side change\n").unwrap();
    run_with(
        &key,
        Operation::Commit {
            name: "Test".into(),
            email: "test@example.invalid".into(),
            message: "side edit".into(),
            amend: false,
            stage_all: true,
        },
    )
    .unwrap();
    let Response::History(side_hist) = run_with(&key, Operation::History).unwrap() else { panic!("expected history") };
    let side_id = side_hist[0].id.clone();

    run_with(&key, Operation::SwitchBranch { branch: "main".into(), target: common_id }).unwrap();
    fs::write(root.join("shared.txt"), "main change\n").unwrap();
    run_with(
        &key,
        Operation::Commit {
            name: "Test".into(),
            email: "test@example.invalid".into(),
            message: "main edit".into(),
            amend: false,
            stage_all: true,
        },
    )
    .unwrap();

    // StartMerge detects conflict!
    let Response::MergeStarted(MergeOutcome::Conflicted) =
        run_with(&key, Operation::StartMerge { id: side_id }).unwrap()
    else {
        panic!("expected MergeOutcome::Conflicted");
    };
    let Response::Status(st) = run_with(&key, Operation::Status).unwrap() else { panic!("expected status") };
    let merge_fp = st.merge.expect("active merge fingerprint");
    let conflict_row = st.changes.iter().find(|c| c.path == b"shared.txt").expect("shared.txt row");
    assert!(conflict_row.conflicted);
    let conflict_fp = conflict_row.conflict.clone().expect("conflict fingerprint");

    // Wrong conflict fingerprint rejected.
    let err = run_with(
        &key,
        Operation::Index { path: b"shared.txt".to_vec(), action: IndexAction::Resolve { expected: "0".repeat(64) } },
    )
    .unwrap_err();
    assert!(err.contains("conflict changed"), "{err}");

    // Resolve with exact fingerprint.
    fs::write(root.join("shared.txt"), "resolved both\n").unwrap();
    run_with(
        &key,
        Operation::Index { path: b"shared.txt".to_vec(), action: IndexAction::Resolve { expected: conflict_fp } },
    )
    .unwrap();

    // Regular Commit and Amend are blocked during active merge; stale CommitMerge expected is rejected.
    let err = run_with(
        &key,
        Operation::Commit {
            name: "Test".into(),
            email: "test@example.invalid".into(),
            message: "regular during merge".into(),
            amend: false,
            stage_all: false,
        },
    )
    .unwrap_err();
    assert!(err.contains("Commit Merge"), "{err}");

    let err = run_with(
        &key,
        Operation::Commit {
            name: "Test".into(),
            email: "test@example.invalid".into(),
            message: "amend during merge".into(),
            amend: true,
            stage_all: false,
        },
    )
    .unwrap_err();
    assert!(err.contains("active Git merge"), "{err}");

    let err = run_with(
        &key,
        Operation::CommitMerge {
            name: "Test".into(),
            email: "test@example.invalid".into(),
            message: "stale merge".into(),
            expected: "0".repeat(64),
        },
    )
    .unwrap_err();
    assert!(err.contains("merge changed"), "{err}");

    // CommitMerge with matching fingerprint succeeds!
    let Response::Committed = run_with(
        &key,
        Operation::CommitMerge {
            name: "Test".into(),
            email: "test@example.invalid".into(),
            message: "resolved merge".into(),
            expected: merge_fp,
        },
    )
    .unwrap() else {
        panic!("expected committed");
    };
}

#[test]
fn desktop_git_stash_conflict_retention_stale_drop_ref_guards_partial_digest_and_dash_files() {
    if !git_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    let key = init_commit_repo(&root);
    let run = |op| native::handle(Request { root: root.clone(), repository: Some(key.clone()), operation: op });

    // 1. ApplyPartial stale digest rejection leaves index untouched.
    fs::write(root.join("base.txt"), "line1\nchanged-a\nline3\n").unwrap();
    let Response::Diff(stale_diff) =
        run(Operation::Diff { path: b"base.txt".to_vec(), kind: DiffKind::Unstaged }).unwrap()
    else {
        panic!("expected diff");
    };
    let stale_digest = git_companion::sha256::hex(stale_diff.as_bytes());
    fs::write(root.join("base.txt"), "line1\nchanged-b\nline3\n").unwrap();
    let index_before = fs::read(root.join(".git/index")).unwrap();
    let err = run(Operation::ApplyPartial {
        path: b"base.txt".to_vec(),
        kind: DiffKind::Unstaged,
        digest: stale_digest,
        selection: DiffSelection::Hunk(0),
    })
    .unwrap_err();
    assert!(err.contains("diff changed"), "{err}");
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index_before);
    run(Operation::DiscardFile("base.txt".into())).unwrap();

    // 2. DeleteReference refuses checked-out branch and unmerged branch, succeeds on merged branch.
    let Response::History(hist) = run(Operation::History).unwrap() else { panic!("expected history") };
    let base_id = hist[0].id.clone();

    let err =
        run(Operation::DeleteReference { kind: ReferenceKind::Branch, name: "main".into(), expected: base_id.clone() })
            .unwrap_err();
    assert!(err.contains("Switch away"), "{err}");

    run(Operation::CreateReference { kind: ReferenceKind::Branch, name: "unmerged".into(), target: base_id.clone() })
        .unwrap();
    run(Operation::SwitchBranch { branch: "unmerged".into(), target: base_id.clone() }).unwrap();
    fs::write(root.join("only_unmerged.txt"), "branch work\n").unwrap();
    run(Operation::Index { path: b"only_unmerged.txt".to_vec(), action: IndexAction::Stage }).unwrap();
    run(Operation::Commit {
        name: "Test".into(),
        email: "test@example.invalid".into(),
        message: "unmerged commit".into(),
        amend: false,
        stage_all: false,
    })
    .unwrap();
    let Response::History(u_hist) = run(Operation::History).unwrap() else { panic!("expected history") };
    let unmerged_id = u_hist[0].id.clone();

    run(Operation::SwitchBranch { branch: "main".into(), target: base_id.clone() }).unwrap();
    let err =
        run(Operation::DeleteReference { kind: ReferenceKind::Branch, name: "unmerged".into(), expected: unmerged_id })
            .unwrap_err();
    assert!(err.contains("Merge this branch"), "{err}");

    // 3. Leading-dash filenames (`--exec=evil`, `-u.txt`) handled safely across operations without flag injection.
    for dash_file in ["--exec=evil", "-u.txt"] {
        fs::write(root.join(dash_file), "dash content\n").unwrap();
        let Response::Status(st) = run(Operation::Status).unwrap() else { panic!("expected status") };
        assert!(st.changes.iter().any(|c| c.path == dash_file.as_bytes() && c.untracked));
        let Response::Diff(d) =
            run(Operation::Diff { path: dash_file.as_bytes().to_vec(), kind: DiffKind::Untracked }).unwrap()
        else {
            panic!("expected untracked diff");
        };
        assert!(d.contains("+dash content"), "{d}");
        run(Operation::Index { path: dash_file.as_bytes().to_vec(), action: IndexAction::Stage }).unwrap();
    }
    run(Operation::Commit {
        name: "Test".into(),
        email: "test@example.invalid".into(),
        message: "add leading-dash files".into(),
        amend: false,
        stage_all: false,
    })
    .unwrap();
    for dash_file in ["--exec=evil", "-u.txt"] {
        let Response::HeadBlob(Some(body)) = run(Operation::HeadBlob { file: root.join(dash_file) }).unwrap() else {
            panic!("expected head blob for {dash_file}");
        };
        assert_eq!(body, "dash content\n");
        let Response::BlameLine(Some(bl)) = run(Operation::BlameLine { file: root.join(dash_file), line: 1 }).unwrap()
        else {
            panic!("expected blame line for {dash_file}");
        };
        assert_eq!(bl.summary, "add leading-dash files");
        let Response::FileHistory(fh) = run(Operation::FileHistory { file: root.join(dash_file) }).unwrap() else {
            panic!("expected file history for {dash_file}");
        };
        assert_eq!(fh.len(), 1);
        fs::write(root.join(dash_file), "modified dash\n").unwrap();
        run(Operation::DiscardFile(dash_file.into())).unwrap();
        assert_eq!(fs::read_to_string(root.join(dash_file)).unwrap(), "dash content\n");
    }

    // 4. Stash DropStash stale drop-key rejection & ApplyStash conflict retention.
    fs::write(root.join("base.txt"), "stash one edit\nline2\nline3\n").unwrap();
    run(Operation::CreateStash { message: "first".into() }).unwrap();
    let Response::Stashes(s1) = run(Operation::Stashes).unwrap() else { panic!("expected stashes") };
    assert_eq!(s1.items.len(), 1);
    let first_id = s1.items[0].id.clone();
    let stale_drop_key = s1.items[0].drop_key.clone().expect("drop key");

    fs::write(root.join("base.txt"), "stash two edit\nline2\nline3\n").unwrap();
    run(Operation::CreateStash { message: "second".into() }).unwrap();

    // Stale drop key for first stash must be rejected and both stashes preserved.
    let err = run(Operation::DropStash { id: first_id.clone(), selection: stale_drop_key }).unwrap_err();
    assert!(!err.is_empty());
    let Response::Stashes(s2) = run(Operation::Stashes).unwrap() else { panic!("expected stashes") };
    assert_eq!(s2.items.len(), 2, "stale DropStash must not remove stashes");

    // Commit a conflicting edit on main, then ApplyStash -> conflicted: true and stash is retained!
    fs::write(root.join("base.txt"), "main conflicting line\nline2\nline3\n").unwrap();
    run(Operation::Commit {
        name: "Test".into(),
        email: "test@example.invalid".into(),
        message: "conflict with stash".into(),
        amend: false,
        stage_all: true,
    })
    .unwrap();

    let Response::StashApplied { conflicted } = run(Operation::ApplyStash { id: first_id.clone() }).unwrap() else {
        panic!("expected StashApplied");
    };
    assert!(conflicted, "expected conflicting stash apply to report conflicted=true");
    let Response::Stashes(after_apply) = run(Operation::Stashes).unwrap() else { panic!("expected stashes") };
    assert!(after_apply.items.iter().any(|s| s.id == first_id), "conflicting ApplyStash must retain the stash entry");
}
