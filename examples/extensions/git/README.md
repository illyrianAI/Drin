# Drin Git

Drin for Linux, Windows, and macOS ships with Git Source Control enabled. Open a repository folder and select **Source Control** in the
activity rail. On Linux, Git and bubblewrap must be available at `/usr/bin/git` and `/usr/bin/bwrap` (requiring a
Linux kernel with `openat2` and a bubblewrap build with `--ro-bind-fd`). On Windows and macOS, system `git` must be installed and available on `PATH` (or in standard install locations); macOS additionally isolates local Git commands under Seatbelt (`sandbox-exec`).

On first open, choose **Allow** or **Deny** for internet access. Drin saves your choice. Local Git works either way.
You can change your choice in the Drin Git details under **Extensions**. Administrator policy takes precedence.

Use **Remotes** to review the HTTPS and SSH destinations for each remote's fetch and push URLs. Drin shows the
transport, host, and port, with credentials and URL paths omitted. This offline review reads the repository's
shared Git configuration and its URL rewrite rules. Global settings, included files, per-worktree overrides,
and SSH client configuration are outside the review.
After allowing internet access, use **Allow** or **Revoke** on a destination to manage its exact transport,
host, and port. These choices are saved for future remote operations. The **Remotes** view works offline.

The panel groups staged, unstaged, untracked and conflicting files. Select a file to open a side-by-side diff in an editor tab. You can keep multiple diffs open. Stage
or unstage the entire file from its row, a hunk from the diff header, or specific added and removed lines within a
hunk. Partial staging checks the diff again before updating the index. Files that require a Git filter are refused.

Enter a message to commit staged changes. The commit identity fields are available beneath the commit button.
The **Commit Graph** shows recent commits and their parents. Choose a commit to open its patch. Use **History** for
recent commits, **Current file** for file history through renames, and **Blame on disk** for line attribution.

Use **Branches and tags** to switch local branches, list remote-tracking refs, and create local branches and
lightweight tags. Right-click a branch or tag to delete it after confirmation. A branch must be merged into the
current checkout and unused by every worktree. Drin asks you to save affected editor tabs before a branch switch and reloads clean affected
tabs after the switch. Use **Worktrees** to inspect the primary and linked checkouts. **Lock** protects
a linked checkout from automatic pruning. **Unlock** removes that protection. To create a linked checkout,
right-click an unused local branch in **Branches and tags**, choose **Create linked worktree**, and select an
existing empty folder. Drin opens the **Worktrees** view after creation. Use **Remove** on a clean,
unlocked linked checkout to move its files to a sibling recovery folder and remove the Git registration.
Drin refuses removal while the checkout contains tracked changes, untracked files, or ignored files.

To prepare a merge, choose **Merge** next to the target branch in **Branches and tags**. Confirm the operation, review the staged changes, then choose **Commit Merge**.
Drin protects overlapping untracked and ignored files. Renames can surface as conflicts, and a
file and directory collision needs to be resolved before Drin can prepare the merge.

Under **Merge Changes**, select a conflicted file to edit it. Save the resolution, then select the checkmark
on the file row and confirm to stage the saved file or its deletion. When all conflicts are staged,
**Commit Merge** records the merge with its original parents. Rebases, reverts and cherry-picks still
require their respective Git workflows.

Use **Stashes** to review saved patches and stash tracked changes. Drin asks you to save affected tabs
before stashing. Git stores the index and working changes separately and clears the tracked changes
from the working tree. Untracked and ignored paths stay on disk. The date in a stash row’s tooltip comes
from its reflog entry, so saving the same snapshot again can show a different date.

Choose **Apply** next to a stash to restore its staged and working changes. The stash remains listed
after applying. Right-click **Apply** and choose **Apply without restoring staged changes** to apply
the stash without reinstating its index. Drin checks affected paths for local changes before applying. If Git reports conflicts,
resolve the files under **Merge Changes** and commit them as ordinary staged changes. Paths renamed after
the stash was created can surface as conflicts.

Right-click an entry and choose **Drop stash**, then confirm. Drin checks that the reflog still matches
the list you reviewed and leaves the working tree intact. If dropping the newest entry is interrupted,
refresh **Stashes** and retry the original entry to finish the operation.
Remote actions are pending.

## Packaging and release checks

Linux CI packages the first-party manifest as `drin-git.dpx` and bundles it with `drin` and the standalone
`drin-git` companion. Ordinary Drin launches use the companion entry point built into `drin`.
On Linux with a working Git sandbox, the smoke test exercises repository status, remote review, and stash
apply and drop through each companion entry point. To reproduce the package and run the smoke test, use

```sh
cargo build --locked --release -p drin -p git-companion -p extkit --bins
target/release/extkit pack examples/extensions/git/extension.json --data-only -o target/drin-git.dpx
target/release/extkit check target/drin-git.dpx
python3 scripts/git-release-smoke.py --binary target/release/drin --companion target/release/drin-git
```
