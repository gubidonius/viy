#!/usr/bin/env python3
"""Lists the changes in a range that the maintainer reads line by line
before merging: code that runs when the project is built, checked or
committed, files that instruct an agent, the recordings that pin viy's
safeguards, and new dependencies.

Usage:
    python3 tools/ci/sensitive_paths.py BASE...HEAD

Prints one line per change and exits 1 if there is any. The range is read
with git as data; nothing in it runs. Stdlib only.
"""

import os
import re
import subprocess
import sys

CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index"

# A changed path matching one of these, and why it is read before merging.
PATHS = [
    (r"^\.github/", "CI workflows and repository settings"),
    (r"^\.cargo/", "Cargo configuration: it can set the linker or a rustc wrapper"),
    (r"^rust-toolchain(\.toml)?$", "the toolchain: its path setting can name any program"),
    (r"(^|/)build\.rs$", "a build script, run at compile time"),
    (r"^\.githooks/", "git hooks"),
    (r"(^|/)(AGENTS|CLAUDE)\.md$", "instructions that coding agents follow"),
    (r"(^|/)\.(claude|codex)/", "settings of a coding agent"),
    (r"^\.gitleaks\.toml$", "what the secret scan allows"),
    (r"^\.gitmodules$", "submodules fetch code from elsewhere"),
    (r"^tools/", "a tool that CI or a git hook runs"),
    (r"^tests/fixtures/", "recorded answers that pin viy's safeguard decisions"),
    (r"^tests/scenarios/", "recorded requests that pin what viy sends to a model"),
]

# An added line in a Cargo.toml matching one of these.
MANIFEST = [
    (r"^\s*build\s*=", "names a build script, run at compile time"),
    (r"^\s*proc[-_]macro\s*=\s*true", "makes a procedural macro, run at compile time"),
    (r"^\s*\[\s*(patch|replace)\b", "replaces where a dependency comes from"),
]


def git(*args, cwd=None, env=None):
    return subprocess.run(
        ["git", *args], cwd=cwd, env=env, check=True, capture_output=True
    ).stdout.decode("utf-8", "replace")


def packages(lock):
    """(name, version, source) for each package in a Cargo.lock's text."""
    found = []
    for block in lock.split("[[package]]")[1:]:
        fields = dict(re.findall(r'^(name|version|source) = "([^"]*)"', block, re.M))
        found.append((fields.get("name"), fields.get("version"), fields.get("source")))
    return found


def lock_at(commit, cwd, env):
    try:
        return git("show", f"{commit}:Cargo.lock", cwd=cwd, env=env)
    except subprocess.CalledProcessError:
        return ""


def findings(base, head, cwd=None, env=None):
    """What the maintainer reads in the changes from base's merge base to head."""
    base = git("merge-base", base, head, cwd=cwd, env=env).strip()
    out = []
    changed = git("diff", "--name-only", "--no-renames", "-z", base, head, cwd=cwd, env=env)
    for path in filter(None, changed.split("\0")):
        for pattern, why in PATHS:
            if re.search(pattern, path):
                out.append(f"{path}: {why}")
                break
    diff = git(
        "diff", "-U0", "--no-renames", "--no-color", "--no-ext-diff", "--no-textconv",
        base, head, "--", "Cargo.toml", "*/Cargo.toml", cwd=cwd, env=env,
    )
    path = None
    for line in diff.splitlines():
        if line.startswith("+++ "):
            path = line[6:] if line.startswith("+++ b/") else None
        elif line.startswith("+") and path:
            for pattern, why in MANIFEST:
                if re.search(pattern, line[1:]):
                    out.append(f"{path}: {why}: {line[1:].strip()}")
    before = packages(lock_at(base, cwd, env))
    names = {name for name, _, _ in before}
    sources = {(name, source) for name, _, source in before}
    for name, version, source in packages(lock_at(head, cwd, env)):
        if source is None:
            continue  # a crate inside the repository: its code is in the diff
        if source != CRATES_IO and (name, source) not in sources:
            out.append(f"Cargo.lock: {name} {version} comes from {source}, not crates.io")
        elif name not in names:
            out.append(f"Cargo.lock: a new dependency, {name} {version}")
    return out


def main(argv):
    if len(argv) != 2 or "..." not in argv[1]:
        print(__doc__.strip(), file=sys.stderr)
        return 2
    base, head = argv[1].split("...", 1)
    found = findings(base, head, cwd=os.getcwd())
    for line in found:
        print(line)
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
