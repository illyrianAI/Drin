#!/usr/bin/env python3
"""Exercise single-instance opens and tab transfers on an isolated X11 desktop.

Requires Xvfb and xdotool on PATH. No user settings or documents are touched.
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time


def wait_for(predicate, message, timeout=10):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        value = predicate()
        if value:
            return value
        time.sleep(0.1)
    raise AssertionError(message)


def smoke(binary, root, display, check_clipboard):
    env = dict(os.environ, DISPLAY=display, XDG_CONFIG_HOME=str(root))
    env.pop("WAYLAND_DISPLAY", None)
    alpha, beta, gamma = (root / name for name in ("alpha.txt", "beta.txt", "gammaë.txt"))
    for file in (alpha, beta, gamma):
        file.write_text(file.stem + " original\n", encoding="utf-8")
    with (root / "app.log").open("w") as log:
        process = subprocess.Popen([binary, str(alpha), str(beta)], env=env, stdout=log, stderr=log)
        try:
            def x(*args, optional=False):
                result = subprocess.run(["xdotool", *map(str, args)], env=env, capture_output=True, text=True, timeout=5)
                if result.returncode and not optional:
                    raise AssertionError(result.stderr)
                return result.stdout.strip()

            def windows():
                return x("search", "--onlyvisible", "--pid", process.pid, optional=True).splitlines()

            def drag(start, intermediate, end, cancel=False, live=False):
                x("mousemove", *start)
                x("mousedown", 1)
                time.sleep(0.15)
                x("mousemove", *intermediate)
                time.sleep(0.2)
                x("mousemove", *end)
                time.sleep(0.2)
                if live:
                    assert len(windows()) == 1, "only the tab proxy should follow the pointer before release"
                    oracle = str(Path(__file__).resolve().parent.parent / "target/debug/examples/x11-cursor")
                    first_cursor = json.loads(subprocess.check_output([oracle],env=env))
                    x("mousemove", 1300, 780)
                    time.sleep(.2)
                    assert len(windows()) == 1, "drag must not expose a full editor window"
                    second_cursor = json.loads(subprocess.check_output([oracle],env=env))
                    assert (first_cursor["x"],first_cursor["y"]) != (second_cursor["x"],second_cursor["y"])
                    print("PASS: tab-only native X11 cursor, alpha 128",first_cursor,second_cursor)
                if cancel:
                    x("key", "Escape")
                x("mouseup", 1)

            first = wait_for(windows, "editor did not open")[0]
            time.sleep(0.5)
            x("windowfocus", first)
            x("mousemove", 145, 118)
            x("click", 1)
            x("key", "ctrl+a")
            if check_clipboard:
                x("key", "ctrl+c")

                def copied():
                    result = subprocess.run(["xclip", "-selection", "clipboard", "-o"], env=env, capture_output=True,
                                            timeout=3)
                    return result.returncode == 0 and result.stdout in (alpha.read_bytes(), beta.read_bytes())

                wait_for(copied, "first clipboard copy did not reach the X11 selection")
            x("type", "--clearmodifiers", "--delay", 25, "transferred unsaved text")
            # The activity rail occupies the first 44 px. The second tab begins
            # around x=160. Grab its label, away from the close button.
            drag((205, 50), (400, 50), (1500, 850), live=True)
            wait_for(lambda: len(windows()) == 2, "tab did not detach")
            wait_for(lambda: all(".txt" in x("getwindowname", w) for w in windows()), "detached document not ready")
            for window in windows():
                is_beta = "beta.txt" in x("getwindowname", window)
                x("windowsize", window, 850, 700)
                x("windowmove", window, 900 if is_beta else 0, 0)
            time.sleep(0.4)
            drag((975, 50), (1200, 80), (300, 50))
            wait_for(lambda: len(windows()) == 1, "source window did not close after merge")
            x("windowfocus", windows()[0])
            x("key", "ctrl+s")
            wait_for(lambda: beta.read_text() == "transferred unsaved text", "moved document did not save its exact text")
            drag((205, 50), (230, 50), (75, 50))
            time.sleep(0.3)
            drag((75, 50), (300, 50), (1500, 850), cancel=True)
            time.sleep(0.3)
            assert len(windows()) == 1, "Escape must cancel detachment"
            # File manager/CLI forwarding retains the primary process, including native Unicode paths.
            result = subprocess.run([binary, gamma.name], cwd=root, env=env, capture_output=True, text=True, timeout=12)
            assert result.returncode == 0, result.stderr
            assert len(windows()) == 1
            result = subprocess.run([binary, "--safe-mode"], env=env, capture_output=True, text=True, timeout=12)
            assert result.returncode != 0 and "extensions enabled" in result.stderr
            session_path = root / "drin/session.json"

            def all_files():
                if not session_path.exists():
                    return False
                session = json.loads(session_path.read_text())
                return (len(session["windows"]) == 1
                        and session["windows"][0]["files"] == [str(beta), str(alpha), str(gamma)])

            wait_for(all_files, "expected reordered tabs followed by the forwarded Unicode path")
            original = windows()[0]
            x("windowfocus", original)
            x("key", "ctrl+shift+n")
            wait_for(lambda: len(windows()) == 2, "new empty window did not stay open")
            x("windowfocus", original)
            for _ in range(3):
                title = x("getwindowname", original)
                x("key", "ctrl+w")
                wait_for(lambda: original not in windows() or x("getwindowname", original) != title,
                         "close command did not finish")
            wait_for(lambda: len(windows()) == 1 and original not in windows(),
                     "closing the last document must close its window when another is open")
            assert process.poll() is None, "closing the original window must preserve the process"
            survivor = windows()[0]
            result = subprocess.run([binary, str(gamma)], env=env, capture_output=True, text=True, timeout=12)
            assert result.returncode == 0, result.stderr
            time.sleep(0.5)
            x("windowfocus", survivor)
            x("key", "ctrl+w")
            time.sleep(0.3)
            x("key", "ctrl+w")
            time.sleep(0.3)
            assert windows() == [survivor] and process.poll() is None, "the sole window must retain Welcome"
            print("PASS: native detach/merge, unsaved text, source closure, single-instance Unicode open, safe-mode refusal, last-document window close and final Welcome")
        except Exception:
            print((root / "app.log").read_text())
            print("DOCUMENTS",alpha.read_text(),beta.read_text(),"TITLES",[x("getwindowname",w) for w in windows()])
            raise
        finally:
            process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", default="target/release/drin")
    parser.add_argument("--check-clipboard", action="store_true")
    args = parser.parse_args()
    binary = str(Path(args.binary).resolve())
    if not Path(binary).is_file():
        parser.error("build Drin first or pass --binary")
    for tool in ("Xvfb", "xdotool", *(("xclip",) if args.check_clipboard else ())):
        if not shutil.which(tool):
            parser.error(f"{tool} must be on PATH")
    with tempfile.TemporaryDirectory(prefix="drin-window-smoke-") as temp:
        read_fd, write_fd = os.pipe()
        server = subprocess.Popen(["Xvfb", "-displayfd", str(write_fd), "-screen", "0", "1800x1000x24", "-nolisten", "tcp", "-ac", "-noreset"], pass_fds=(write_fd,))
        os.close(write_fd)
        try:
            with os.fdopen(read_fd) as pipe:
                display = ":" + pipe.readline().strip()
            assert display != ":", "Xvfb did not allocate a display"
            smoke(binary, Path(temp), display, args.check_clipboard)
        finally:
            server.terminate()
            server.wait(timeout=5)


if __name__ == "__main__":
    main()
