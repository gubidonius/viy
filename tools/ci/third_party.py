#!/usr/bin/env python3
"""Writes the license texts of the crates linked into the viy binary, for
the release archive.

Usage:
    python3 tools/ci/third_party.py --target TRIPLE --out FILE
    python3 tools/ci/third_party.py --metadata JSON --tree TXT --out FILE

`cargo tree` says which crates the viy package links for the target: its
normal dependencies with the features the build turns on (build and dev
dependencies and procedural macros are not linked into the binary).
`cargo metadata` says where each one's source is; its own graph is not
used, since it also holds optional dependencies only tests or other
features turn on. For each crate from a registry the file gets its license
expression and the LICENSE, COPYING and NOTICE files in its source folder.
A text already written for an earlier crate is named, not repeated. Run it
after a build, so the sources are on disk. `--metadata` and `--tree` take
saved copies of the two commands' output. Stdlib only.
"""

import argparse
import hashlib
import json
import pathlib
import subprocess
import sys

ROOT = "viy"
PREFIXES = ("LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE")
RULE = "=" * 78

HEADER = """Third-party licenses

The viy binary is built from viy's own code (LICENSE, THIRD_PARTY_NOTICES)
and the crates below, linked statically. Each crate's license and the
license files it ships follow.
"""


def cargo(args, what):
    run = subprocess.run(["cargo", *args], capture_output=True, text=True)
    if run.returncode != 0:
        raise SystemExit(f"third_party: cargo {what} failed:\n{run.stderr}")
    return run.stdout


def metadata(target):
    # Not --offline: the metadata wants every package's manifest, also those
    # the build did not download (dev dependencies, other targets).
    return json.loads(cargo(
        ["metadata", "--format-version", "1", "--locked", "--filter-platform", target],
        "metadata",
    ))


def tree_args(target):
    return ["tree", "-p", ROOT, "-e", "normal,no-proc-macro", "--target", target,
            "--prefix", "none", "--format", "{p}", "--locked"]


def built(tree):
    """The (name, version) pairs in `cargo tree --prefix none --format {p}`
    output: lines like `serde v1.0.230`, `serde v1.0.230 (*)` or
    `viy-agent v0.4.0 (/path)`."""
    pairs = set()
    for line in tree.splitlines():
        words = line.split()
        if len(words) < 2 or not words[1].startswith("v"):
            continue
        pairs.add((words[0], words[1][1:]))
    if not any(name == ROOT for name, _ in pairs):
        raise SystemExit(f"third_party: cargo tree does not list {ROOT}")
    return pairs


def linked(meta, pairs):
    """The registry packages among `pairs`, sorted by name and version."""
    found = {(p["name"], p["version"]): p for p in meta["packages"]}
    missing = sorted(pairs - found.keys())
    if missing:
        raise SystemExit(f"third_party: not in cargo metadata: {missing}")
    chosen = [found[k] for k in pairs if found[k].get("source")]
    return sorted(chosen, key=lambda p: (p["name"], p["version"]))


def license_files(package):
    folder = pathlib.Path(package["manifest_path"]).parent
    files = {f for f in folder.iterdir()
             if f.is_file() and f.name.upper().startswith(PREFIXES)}
    if package.get("license_file"):
        named = folder / package["license_file"]
        if named.is_file():
            files.add(named)
    return sorted(files, key=lambda f: f.name)


def render(packages):
    parts = [HEADER]
    written = {}
    for p in packages:
        title = f"{p['name']} {p['version']}"
        parts.append(RULE)
        parts.append(f"{title} ({p.get('license') or 'see its license file'})")
        if p.get("repository"):
            parts.append(p["repository"])
        files = license_files(p)
        if not files:
            parts.append("It ships no license file.")
        for f in files:
            text = f.read_text(encoding="utf-8", errors="replace").strip()
            digest = hashlib.sha256(text.encode()).hexdigest()
            if digest in written:
                parts.append(f"{f.name}: the same text as {written[digest]}, above.")
                continue
            written[digest] = f"{title} {f.name}"
            parts.append("-" * 78)
            parts.append(f.name)
            parts.append("")
            parts.append(text)
        parts.append("")
    return "\n".join(parts) + "\n"


def main(argv):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--target", help="the target triple to ask cargo for")
    ap.add_argument("--metadata", type=pathlib.Path, help="saved cargo metadata JSON")
    ap.add_argument("--tree", type=pathlib.Path, help="saved cargo tree output")
    ap.add_argument("--out", type=pathlib.Path, required=True)
    a = ap.parse_args(argv)
    if a.target is None and (a.metadata is None or a.tree is None):
        ap.error("give --target, or --metadata and --tree")
    if a.target is not None and (a.metadata or a.tree):
        ap.error("--target or saved output, not both")
    if a.target:
        meta, tree = metadata(a.target), cargo(tree_args(a.target), "tree")
    else:
        meta, tree = json.loads(a.metadata.read_text()), a.tree.read_text()
    packages = linked(meta, built(tree))
    a.out.write_text(render(packages), encoding="utf-8")
    print(f"third_party: {len(packages)} crates in {a.out}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
