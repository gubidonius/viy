#!/usr/bin/env python3
"""Writes the license texts of the crates linked into the viy binary, for
the release archive.

Usage:
    python3 tools/ci/third_party.py --target TRIPLE --out FILE
    python3 tools/ci/third_party.py --metadata JSON --out FILE

Reads `cargo metadata` for the target (or a saved copy of its output),
walks the viy package's normal dependencies (build and dev dependencies and
procedural macros are not linked into the binary) and writes, for each
crate from a registry, its license expression and the LICENSE, COPYING and
NOTICE files in its source folder. A text already written for an earlier
crate is named, not repeated. Run it after a build, so the sources are on
disk. Stdlib only.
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


def metadata(target):
    # Not --offline: the metadata wants every package's manifest, also those
    # the build did not download (dev dependencies, other targets).
    run = subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--locked",
         "--filter-platform", target],
        capture_output=True, text=True,
    )
    if run.returncode != 0:
        raise SystemExit(f"third_party: cargo metadata failed:\n{run.stderr}")
    return json.loads(run.stdout)


def linked(meta):
    """The registry packages the viy binary links, sorted by name and
    version."""
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    roots = [p["id"] for p in meta["packages"]
             if p["name"] == ROOT and p.get("source") is None]
    if len(roots) != 1:
        raise SystemExit(f"third_party: no single workspace package named {ROOT}")
    seen, stack = set(), roots
    while stack:
        pid = stack.pop()
        if pid in seen:
            continue
        seen.add(pid)
        for dep in nodes[pid]["deps"]:
            if not any(k.get("kind") is None for k in dep["dep_kinds"]):
                continue
            if any("proc-macro" in t["kind"] for t in packages[dep["pkg"]]["targets"]):
                continue
            stack.append(dep["pkg"])
    found = [packages[i] for i in seen if packages[i].get("source")]
    return sorted(found, key=lambda p: (p["name"], p["version"]))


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
    src = ap.add_mutually_exclusive_group(required=True)
    src.add_argument("--target", help="the target triple to ask cargo metadata for")
    src.add_argument("--metadata", type=pathlib.Path, help="saved cargo metadata JSON")
    ap.add_argument("--out", type=pathlib.Path, required=True)
    a = ap.parse_args(argv)
    meta = json.loads(a.metadata.read_text()) if a.metadata else metadata(a.target)
    packages = linked(meta)
    a.out.write_text(render(packages), encoding="utf-8")
    print(f"third_party: {len(packages)} crates in {a.out}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
