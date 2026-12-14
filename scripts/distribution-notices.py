#!/usr/bin/env python3
"""Inventory the three Cargo graphs and build offline-readable notice bundles (Python 3.11+)."""

import argparse
from collections import defaultdict
import hashlib
import json
from pathlib import Path
import re
import shutil
import subprocess
import tarfile
import tomllib

ROOT = Path(__file__).resolve().parents[1]
INVENTORY = ROOT / "docs/COMPONENTS.tsv"
SUPPLEMENT = ROOT / "docs/UPSTREAM-LICENSES.txt"
GRAPHS = {"editor": ROOT, "examples": ROOT / "examples/extensions", "fuzz": ROOT / "fuzz"}
LEGAL = re.compile(r"^(?:licen[cs]e|copying|notice|unlicense|copyright)(?:[-._].*)?$", re.I)
FONTS = {
    "crates/app-ui/assets/fonts/Inter-Regular.ttf": "Inter-LICENSE.txt",
    "crates/app-ui/assets/fonts/JetBrainsMono-Regular.ttf": "JetBrainsMono-OFL.txt",
    "examples/extensions/locale-ar/ui.ttf": "OFL.txt",
    "examples/extensions/locale-ja/ui.otf": "OFL.txt",
    "examples/extensions/locale-zh-hans/ui.otf": "OFL.txt",
}


def packages():
    """Resolve all targets, including build tools. Match each graph to its own lock."""
    entries = {}
    usage = defaultdict(set)
    for label, project in GRAPHS.items():
        locked = tomllib.loads((project / "Cargo.lock").read_text())["package"]
        expected = {(p["name"], p["version"]): p for p in locked}
        command = ["cargo", "metadata", "--locked", "--format-version", "1"]
        graph = json.loads(subprocess.check_output(command, cwd=project))
        for package in graph["packages"]:
            key = (package["name"], package["version"])
            cargo = expected.pop(key)
            source = package["source"]
            if source and source != "registry+https://github.com/rust-lang/crates.io-index":
                raise ValueError(f"Unexpected source for {key}")
            if not package["license"] or source != cargo.get("source"):
                raise ValueError(f"Missing license or mismatched source for {key}")
            manifest = Path(package["manifest_path"])
            origin = "crates.io" if source else manifest.parent.relative_to(ROOT).as_posix()
            entry = (origin, package["license"], cargo["checksum"] if source else "-", manifest)
            if entries.setdefault(key, entry) != entry:
                raise ValueError(f"Inconsistent metadata for {key}")
            usage[key].add(label)
        if expected:
            raise ValueError(f"Unresolved packages in {label}: {sorted(expected)}")
    for key in sorted(entries):
        yield (*key, *entries[key], ",".join(sorted(usage[key])))


def archive_texts(manifest, label, digest):
    """Read only verified registry archives. Never unpack them into the distribution."""
    registry = manifest.parents[1]
    archive = registry.parents[1] / "cache" / registry.name / f"{label}.crate"
    with archive.open("rb") as source:
        if hashlib.file_digest(source, "sha256").hexdigest() != digest:
            raise ValueError(f"Wrong archive digest for {label}")
        source.seek(0)
        with tarfile.open(fileobj=source, mode="r:gz") as crate:
            for entry in crate:
                if not entry.isfile():
                    continue
                path = Path(entry.name)
                protocol = label.startswith("wayland-protocols") and path.suffix == ".xml"
                inline = label == "peak_alloc-0.3.0" and path.parts[1:] == ("src", "lib.rs")
                if not (protocol or inline or LEGAL.fullmatch(path.name) or path.name == "AUTHORS"):
                    continue
                if path.suffix == ".rs" and not inline:
                    continue
                if entry.size > 2**21:
                    raise ValueError(f"Review oversized notice {path}")
                text = crate.extractfile(entry).read().decode("utf-8-sig")
                if protocol:
                    for notice in re.findall(r"<copyright>(.*?)</copyright>", text, re.S):
                        yield entry.name, notice
                elif inline:
                    yield entry.name, text.partition("\n\n")[0]
                else:
                    yield entry.name, text


def inventory():
    rows = ["component\tversion\torigin\tlicense\tsha256\tgraphs"]
    texts = defaultdict(list)

    def add(name, text):
        if not text.strip():
            raise ValueError(f"Empty notice in {name}")
        texts[text.strip()].append(name)

    extra = SUPPLEMENT.read_text(encoding="utf-8")
    add(SUPPLEMENT.name, extra)
    covered = {p for line in extra.splitlines() if line.startswith("Packages: ") for p in line[10:].split(", ")}
    # These archives use the egui project notices and the standard MIT grant respectively.
    covered.update(["ecolor-0.37.0", "emath-0.37.0", "egui-winit-0.37.0", "dispatch-0.2.0"])
    for name, version, origin, license_id, digest, manifest, graphs in packages():
        rows.append("\t".join([name, version, origin, license_id, digest, graphs]))
        if origin != "crates.io":
            continue
        label = f"{name}-{version}"
        found = label in covered
        for path, text in archive_texts(manifest, label, digest):
            add(path, text)
            primary = path.count("/") == 1 and Path(path).name != "AUTHORS"
            found = found or primary or path in {"peak_alloc-0.3.0/src/lib.rs", "r-efi-6.0.0/AUTHORS"}
        if not found:
            raise ValueError(f"Review missing upstream license text for {label}")

    for relative in ("vendor/egui-0.37", "crates/softrender"):
        for license_id in ("MIT", "APACHE"):
            path = ROOT / relative / f"LICENSE-{license_id}"
            add(path.relative_to(ROOT).as_posix(), path.read_text(encoding="utf-8"))
    for name, notice in FONTS.items():
        path = ROOT / name
        add(name, path.with_name(notice).read_text(encoding="utf-8"))
        rows.append(f"{path.stem}\t-\t{name}\tOFL-1.1\t{hashlib.sha256(path.read_bytes()).hexdigest()}\tassets")
    for path in sorted(GRAPHS["examples"].glob("*/extension.json")):
        data = path.read_bytes()
        ext = json.loads(data)
        rows.append("\t".join([ext["id"], ext["version"], path.relative_to(ROOT).as_posix(),
                              "MIT", hashlib.sha256(data).hexdigest(), "manifests"]))
    return "\n".join(rows) + "\n", texts


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--check", action="store_true")
    mode.add_argument("--update", action="store_true", help="regenerate docs/COMPONENTS.tsv")
    mode.add_argument("directory", type=Path, nargs="?", help="stage distribution notices here")
    args = parser.parse_args()
    table, texts = inventory()
    if args.update:
        INVENTORY.write_text(table, encoding="utf-8", newline="\n")
    elif INVENTORY.read_text(encoding="utf-8") != table:
        raise SystemExit("Stale docs/COMPONENTS.tsv. Run python3 scripts/distribution-notices.py --update")
    if args.directory:
        args.directory.mkdir(parents=True, exist_ok=True)
        for file in ("LICENSE", "THIRD_PARTY_NOTICES.md", "docs/SBOM.txt", "docs/COMPONENTS.tsv"):
            shutil.copyfile(ROOT / file, args.directory / Path(file).name)
        with (args.directory / "THIRD_PARTY_LICENSES.txt").open("w", encoding="utf-8", newline="\n") as out:
            for text, names in sorted(texts.items(), key=lambda item: sorted(item[1])):
                print("\n".join(sorted(names)), text, "", sep="\n\n", file=out)
    print(f"{len(table.splitlines()) - 1} components, {len(texts)} distinct notice texts")


if __name__ == "__main__":
    main()
