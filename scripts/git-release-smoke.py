#!/usr/bin/env python3
"""Check the packaged Linux Git companion and the embedded entry point."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile


def invoke(command, cwd, request):
    result = subprocess.run(
        command, input=request, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        cwd=cwd, timeout=25, check=True, env={},
    )
    return json.loads(result.stdout)


def test_protocol(commands, cwd):
    for command in commands:
        malformed = invoke(command, cwd, b"{")
        assert malformed == {"error": "Invalid Git companion request"}, malformed
        oversized = invoke(command, cwd, b" " * (32 * 1024 + 1))
        assert oversized == {"error": "Git request exceeds the review limit"}, oversized


def git(cwd, *args):
    env = {"GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}
    return subprocess.run(
        ["/usr/bin/git", *args], cwd=cwd, env=env, timeout=10,
        check=True, capture_output=True,
    ).stdout


def request(command, cwd, operation, repository=None):
    payload = {"root": str(cwd), "repository": repository, "operation": operation}
    return invoke(command, cwd, json.dumps(payload).encode())


def test_repository(commands, cwd):
    git(cwd, "init", "--initial-branch=release-smoke")
    git(cwd, "remote", "add", "origin", "https://example.invalid/private-project")
    (cwd / "new.txt").write_text("work in progress\n", encoding="utf-8")
    config = cwd / ".git" / "config"
    original_config = config.read_bytes()

    for command in commands:
        response = request(command, cwd, "status")
        status = response["status"]
        assert status["branch"] == "release-smoke", status
        assert any(file["path"] == list(b"new.txt") and file["untracked"] for file in status["changes"])
        response = request(command, cwd, "remotes")
        assert response["remotes"] == [{
            "name": "origin",
            "fetch": {"destination": {"transport": "https", "host": "example.invalid", "port": 443}},
            "push": [{"destination": {"transport": "https", "host": "example.invalid", "port": 443}}],
        }], response
        assert config.read_bytes() == original_config
        assert not (cwd / ".git" / "index").exists()


def test_stash(commands, root):
    identity = ("-c", "user.name=Release Smoke", "-c", "user.email=release@example.invalid")
    for index, command in enumerate(commands):
        cwd = root / f"stash-{index}"
        cwd.mkdir()
        git(cwd, "init")
        file = cwd / "notes.txt"
        file.write_text("committed\n", encoding="utf-8")
        git(cwd, "add", "--", "notes.txt")
        git(cwd, *identity, "commit", "-m", "base")
        file.write_text("staged\n", encoding="utf-8")
        git(cwd, "add", "--", "notes.txt")
        file.write_text("working\n", encoding="utf-8")
        git(cwd, *identity, "stash", "push", "-m", "two saved states")
        inventory = request(command, cwd, "stashes")["stashes"]
        repository = inventory["repository"]
        [entry] = inventory["items"]
        without_index = {"apply_stash_working_tree": {"id": entry["id"]}}
        missing_key = request(command, cwd, without_index)
        assert "error" in missing_key, missing_key
        assert file.read_bytes() == b"committed\n"
        assert request(command, cwd, without_index, repository) == {"stash_applied": {"conflicted": False}}
        assert file.read_bytes() == b"working\n"
        assert git(cwd, "show", ":notes.txt") == b"committed\n"

        file.write_text("committed\n", encoding="utf-8")
        with_index = {"apply_stash": {"id": entry["id"]}}
        assert request(command, cwd, with_index, repository) == {"stash_applied": {"conflicted": False}}
        assert file.read_bytes() == b"working\n"
        assert git(cwd, "show", ":notes.txt") == b"staged\n"
        assert request(command, cwd, "stashes")["stashes"]["items"] == [entry]

        def drop(stash):
            operation = {"drop_stash": {"id": stash["id"], "selection": stash["drop_key"]}}
            return request(command, cwd, operation, repository)

        git(cwd, *identity, "stash", "push", "-m", "newest")
        file.write_text("local staged\n", encoding="utf-8")
        git(cwd, "add", "--", "notes.txt")
        file.write_text("local working\n", encoding="utf-8")
        newest, older = request(command, cwd, "stashes")["stashes"]["items"]
        assert older["id"] == entry["id"]
        assert "error" in drop(entry)
        assert drop(newest) == "stash_dropped"
        [remaining] = request(command, cwd, "stashes")["stashes"]["items"]
        assert remaining["id"] == older["id"]
        assert drop(remaining) == "stash_dropped"
        assert request(command, cwd, "stashes")["stashes"]["items"] == []
        assert file.read_bytes() == b"local working\n"
        assert git(cwd, "show", ":notes.txt") == b"local staged\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--companion", type=Path, required=True)
    parser.add_argument("--protocol-only", action="store_true", help="skip repository tests on hosts without bubblewrap")
    args = parser.parse_args()
    commands = [[str(args.binary.resolve()), "--drin-internal-git"], [str(args.companion.resolve())]]
    with tempfile.TemporaryDirectory(prefix="drin-git-release-") as temp:
        cwd = Path(temp).resolve()
        test_protocol(commands, cwd)
        if not args.protocol_only:
            review = cwd / "review"
            review.mkdir()
            test_repository(commands, review)
            test_stash(commands, cwd)
    if args.protocol_only:
        print("Git companion protocol passed")
    else:
        print("Git companion protocol, sandboxed repository review, and stash apply and drop passed")


if __name__ == "__main__":
    main()
