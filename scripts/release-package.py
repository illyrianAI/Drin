#!/usr/bin/env python3
"""Build and independently verify deterministic Drin release packages (Python 3.11+)."""

import argparse
import gzip
import hashlib
import io
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[1]
SEMVER_RE = re.compile(
    r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)"
    r"(?:-((?:0|[1-9]\d*|\d*[a-zA-Z-][0-9a-zA-Z-]*)(?:\.(?:0|[1-9]\d*|\d*[a-zA-Z-][0-9a-zA-Z-]*))*))?"
    r"(?:\+([0-9a-zA-Z-]+(?:\.[0-9a-zA-Z-]+)*))?$"
)
DEV_TOOLS_MARKERS = (b"DRIN_DEV_CONFIG_HOME", b"drin first frame presented")
REQUIRED_NOTICE_FILES = (
    "notices/LICENSE",
    "notices/THIRD_PARTY_NOTICES.md",
    "notices/SBOM.txt",
    "notices/COMPONENTS.tsv",
    "notices/THIRD_PARTY_LICENSES.txt",
    "SOURCE_REVISION",
)


def sha256_file(path: Path) -> str:
    with path.open("rb") as fh:
        return hashlib.file_digest(fh, "sha256").hexdigest()


def git_output(*args: str) -> str:
    return subprocess.check_output(["git", *args], cwd=ROOT, text=True).strip()


def tool_version(cmd: list[str]) -> str:
    return subprocess.check_output(cmd, cwd=ROOT, text=True).strip()


def default_target_label() -> tuple[str, str]:
    sys_name = platform.system().lower()
    machine = platform.machine().lower()
    arch = "x86_64" if machine in ("amd64", "x86_64") else ("aarch64" if machine in ("arm64", "aarch64") else machine)
    if sys_name == "windows":
        return f"windows-{arch}", f"{arch}-pc-windows-msvc"
    if sys_name == "darwin":
        return f"macos-{arch}", f"{arch}-apple-darwin"
    if sys_name == "linux":
        return f"linux-{arch}", f"{arch}-unknown-linux-gnu"
    return f"{sys_name}-{arch}", f"{arch}-unknown-{sys_name}"


def assert_production_binary(binary: Path) -> None:
    if not binary.is_file():
        raise SystemExit(f"Release binary not found: {binary}")
    data = binary.read_bytes()
    for marker in DEV_TOOLS_MARKERS:
        if marker in data:
            raise SystemExit(
                f"Refusing to package {binary}: detected dev-tools marker {marker!r}. "
                "Build without --features dev-tools."
            )


def write_deterministic_zip(stage: Path, out_zip: Path, mtime: int) -> None:
    import time

    dt = time.gmtime(mtime)
    zip_time = (max(dt.tm_year, 1980), dt.tm_mon, dt.tm_mday, dt.tm_hour, dt.tm_min, dt.tm_sec)
    files = sorted(p for p in stage.rglob("*") if p.is_file())
    with zipfile.ZipFile(out_zip, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=9) as zf:
        for file_path in files:
            rel = file_path.relative_to(stage).as_posix()
            info = zipfile.ZipInfo(filename=rel, date_time=zip_time)
            info.compress_type = zipfile.ZIP_DEFLATED
            # Preserve executable bit for Unix tools; standard 0644/0755 permissions.
            mode = 0o755 if file_path.suffix in ("", ".exe", ".sh") and file_path.parent == stage else 0o644
            info.external_attr = (mode & 0xFFFF) << 16
            zf.writestr(info, file_path.read_bytes())


def write_deterministic_targz(stage: Path, out_targz: Path, mtime: int) -> None:
    files = sorted(p for p in stage.rglob("*") if p.is_file())
    with out_targz.open("wb") as raw:
        with gzip.GzipFile(filename="", mode="wb", fileobj=raw, mtime=0) as gz:
            with tarfile.open(fileobj=gz, mode="w", format=tarfile.GNU_FORMAT) as tf:
                for file_path in files:
                    rel = file_path.relative_to(stage).as_posix()
                    data = file_path.read_bytes()
                    ti = tarfile.TarInfo(name=rel)
                    ti.size = len(data)
                    ti.mtime = mtime
                    ti.uid = 0
                    ti.gid = 0
                    ti.uname = ""
                    ti.gname = ""
                    ti.mode = 0o755 if file_path.parent == stage and file_path.suffix == "" else 0o644
                    tf.addfile(ti, io.BytesIO(data))


def create_source_archive(out_path: Path, version: str, commit: str, mtime: int) -> None:
    raw_tar = subprocess.check_output(
        ["git", "archive", "--format=tar", f"--prefix=drin-{version}/", commit],
        cwd=ROOT,
    )
    with out_path.open("wb") as raw:
        with gzip.GzipFile(filename="", mode="wb", fileobj=raw, mtime=0) as gz:
            gz.write(raw_tar)


def archive_members(archive: Path) -> set[str]:
    if archive.suffix == ".zip":
        with zipfile.ZipFile(archive, "r") as zf:
            return set(zf.namelist())
    if archive.name.endswith(".tar.gz"):
        with tarfile.open(archive, "r:gz") as tf:
            return {m.name.lstrip("./") for m in tf.getmembers() if m.isfile()}
    return set()


def package_release(args: argparse.Namespace) -> None:
    if not SEMVER_RE.fullmatch(args.version):
        raise SystemExit(f"Invalid SemVer version: {args.version!r}")

    assert_production_binary(args.binary)
    if args.companion:
        assert_production_binary(args.companion)

    commit = git_output("rev-parse", "--verify", "HEAD")
    mtime = int(git_output("log", "-1", "--format=%ct", commit))
    default_plat, default_triple = default_target_label()
    plat = args.platform or default_plat
    triple = args.target or default_triple

    out_dir = args.out_dir.resolve()
    out_dir.mkdir(parents=True, exist_ok=True)

    with tempfile.TemporaryDirectory(prefix="drin-release-stage-") as tmp:
        stage = Path(tmp)
        notices_dir = stage / "notices"
        subprocess.check_call(
            [sys.executable, str(ROOT / "scripts" / "distribution-notices.py"), str(notices_dir)],
            cwd=ROOT,
        )
        (stage / "SOURCE_REVISION").write_text(f"{commit}\n", encoding="utf-8", newline="\n")
        shutil.copy2(args.binary, stage / args.binary.name)
        if args.companion:
            shutil.copy2(args.companion, stage / args.companion.name)
        if args.git_dpx:
            if not args.git_dpx.is_file():
                raise SystemExit(f"Git extension package not found: {args.git_dpx}")
            shutil.copy2(args.git_dpx, stage / args.git_dpx.name)

        archive_ext = "zip" if plat.startswith("windows-") else "tar.gz"
        archive_name = f"drin-{args.version}-{plat}.{archive_ext}"
        archive_path = out_dir / archive_name
        if archive_ext == "zip":
            write_deterministic_zip(stage, archive_path, mtime)
        else:
            write_deterministic_targz(stage, archive_path, mtime)

        artifacts = [
            {
                "name": archive_name,
                "kind": "binary-archive",
                "platform": plat,
                "target": triple,
                "bytes": archive_path.stat().st_size,
                "sha256": sha256_file(archive_path),
            }
        ]

        if args.source_archive:
            src_name = f"drin-{args.version}-src.tar.gz"
            src_path = out_dir / src_name
            create_source_archive(src_path, args.version, commit, mtime)
            artifacts.append(
                {
                    "name": src_name,
                    "kind": "corresponding-source",
                    "platform": "any",
                    "target": "source",
                    "bytes": src_path.stat().st_size,
                    "sha256": sha256_file(src_path),
                }
            )

        sbom_sha = sha256_file(notices_dir / "SBOM.txt")
        notices_sha = sha256_file(notices_dir / "THIRD_PARTY_LICENSES.txt")

    manifest = {
        "schema_version": 1,
        "product": "Drin",
        "version": args.version,
        "source_commit": commit,
        "source_timestamp_unix": mtime,
        "platform": plat,
        "target_triple": triple,
        "rustc_version": tool_version(["rustc", "--version"]),
        "cargo_version": tool_version(["cargo", "--version"]),
        "dev_tools_excluded": True,
        "sbom_sha256": sbom_sha,
        "third_party_licenses_sha256": notices_sha,
        "signing_status": args.signing_status,
        "artifacts": artifacts,
    }
    manifest_path = out_dir / "release-manifest.json"
    manifest_path.write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n", encoding="utf-8", newline="\n")

    checksum_lines = [f"{a['sha256']}  {a['name']}" for a in artifacts]
    checksum_lines.append(f"{sha256_file(manifest_path)}  {manifest_path.name}")
    checksums_path = out_dir / "SHA256SUMS.txt"
    checksums_path.write_text("\n".join(checksum_lines) + "\n", encoding="utf-8", newline="\n")

    print(f"Packaged {len(artifacts)} artifact(s) in {out_dir}")
    for line in checksum_lines:
        print(f"  {line}")


def verify_release(dist_dir: Path) -> None:
    dist_dir = dist_dir.resolve()
    manifest_path = dist_dir / "release-manifest.json"
    checksums_path = dist_dir / "SHA256SUMS.txt"
    if not manifest_path.is_file() or not checksums_path.is_file():
        raise SystemExit(f"Missing release-manifest.json or SHA256SUMS.txt in {dist_dir}")

    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    if manifest.get("schema_version") != 1 or not manifest.get("dev_tools_excluded"):
        raise SystemExit("Invalid manifest schema or dev_tools_excluded is not true")
    if not SEMVER_RE.fullmatch(manifest.get("version", "")):
        raise SystemExit(f"Invalid manifest version: {manifest.get('version')!r}")

    sums = {}
    for raw_line in checksums_path.read_text(encoding="utf-8").splitlines():
        if not raw_line.strip():
            continue
        parts = raw_line.split("  ", 1)
        if len(parts) != 2 or len(parts[0]) != 64:
            raise SystemExit(f"Malformed SHA256SUMS.txt line: {raw_line!r}")
        digest, name = parts
        sums[name] = digest

    # Verify manifest itself against SHA256SUMS.txt
    if sums.get("release-manifest.json") != sha256_file(manifest_path):
        raise SystemExit("SHA-256 mismatch for release-manifest.json")

    if not manifest.get("artifacts"):
        raise SystemExit("Manifest contains no artifacts")

    for art in manifest["artifacts"]:
        name = art["name"]
        path = dist_dir / name
        if not path.is_file():
            raise SystemExit(f"Missing artifact: {path}")
        actual_size = path.stat().st_size
        if actual_size != art["bytes"]:
            raise SystemExit(f"Size mismatch for {name}: expected {art['bytes']}, got {actual_size}")
        actual_sha = sha256_file(path)
        if actual_sha != art["sha256"]:
            raise SystemExit(f"Manifest SHA-256 mismatch for {name}: expected {art['sha256']}, got {actual_sha}")
        if sums.get(name) != actual_sha:
            raise SystemExit(f"SHA256SUMS.txt mismatch for {name}: expected {sums.get(name)}, got {actual_sha}")
        if art["kind"] == "binary-archive":
            members = archive_members(path)
            missing = [req for req in REQUIRED_NOTICE_FILES if req not in members]
            if missing:
                raise SystemExit(f"Archive {name} missing required legal/provenance files: {missing}")

    print(f"VERIFIED OK: {len(manifest['artifacts'])} artifact(s) + manifest in {dist_dir} (version {manifest['version']})")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="cmd", required=True)

    pkg = sub.add_parser("package", help="create deterministic release package, manifest, and SHA-256 checksums")
    pkg.add_argument("--version", required=True, help="SemVer release version (e.g. 0.1.0-beta.1)")
    pkg.add_argument("--binary", type=Path, required=True, help="path to ordinary release drin binary")
    pkg.add_argument("--companion", type=Path, help="optional path to release drin-git binary")
    pkg.add_argument("--git-dpx", type=Path, help="optional path to checked drin-git.dpx")
    pkg.add_argument("--out-dir", type=Path, required=True, help="output directory for release artifacts")
    pkg.add_argument("--platform", help="override platform label (e.g. windows-x86_64, linux-x86_64, macos-aarch64)")
    pkg.add_argument("--target", help="override Rust target triple")
    pkg.add_argument("--source-archive", action="store_true", help="also emit corresponding-source .tar.gz from git archive")
    pkg.add_argument("--signing-status", default="unsigned-local", help="signing status recorded in manifest")

    ver = sub.add_parser("verify", help="independently verify checksums, manifest, and required archive notices")
    ver.add_argument("dist_dir", type=Path, help="directory containing release-manifest.json and SHA256SUMS.txt")

    args = parser.parse_args()
    if args.cmd == "package":
        package_release(args)
    else:
        verify_release(args.dist_dir)


if __name__ == "__main__":
    main()
