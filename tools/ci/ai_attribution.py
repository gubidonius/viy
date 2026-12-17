#!/usr/bin/env python3
"""Finds commits in a range that would credit an AI tool: an author or
committer that is one, a Co-authored-by trailer naming one, or a
"Generated with" line for one. viy's history credits people only.

Usage:
    python3 tools/ci/ai_attribution.py BASE..HEAD   (or any git log revisions)

Prints one line per finding and exits 1 if there is any. The range is read
with git as data; nothing in it runs. Stdlib only.
"""

import os
import re
import subprocess
import sys

TOOL = re.compile(
    r"(?i)(claude|anthropic|codex|openai|chatgpt|copilot|cursor|gemini|devin|aider"
    r"|windsurf|\[bot\])"
)
TRAILER = re.compile(r"(?i)^\s*co-authored-by:\s*(.*)$")
GENERATED = re.compile(r"(?i)generated (with|by)\b.*" + TOOL.pattern[4:])
FIELDS = "%H%x00%an <%ae>%x00%cn <%ce>%x00%B%x00"


def git(*args, cwd=None, env=None):
    return subprocess.run(
        ["git", *args], cwd=cwd, env=env, check=True, capture_output=True
    ).stdout.decode("utf-8", "replace")


def message_findings(text):
    """What in one commit message credits an AI tool."""
    out = []
    for line in text.splitlines():
        m = TRAILER.match(line)
        if m and TOOL.search(m.group(1)):
            out.append(f"a co-author trailer for an AI tool: {m.group(1).strip()}")
        elif GENERATED.search(line):
            out.append(f"a \"generated with\" line for an AI tool: {line.strip()}")
    return out


def findings(commits, cwd=None, env=None):
    """What credits an AI tool in the commits `git log commits` lists."""
    out = []
    fields = git("log", f"--format={FIELDS}", commits, cwd=cwd, env=env).split("\0")
    for i in range(0, len(fields) - 4, 4):
        sha, author, committer, message = (f.strip("\n") for f in fields[i:i + 4])
        short = sha[:9]
        if TOOL.search(author):
            out.append(f"{short}: authored by an AI tool: {author}")
        if TOOL.search(committer):
            out.append(f"{short}: committed by an AI tool: {committer}")
        out += [f"{short}: {f}" for f in message_findings(message)]
    return out


def main(argv):
    if len(argv) != 2:
        print(__doc__.strip(), file=sys.stderr)
        return 2
    found = findings(argv[1], cwd=os.getcwd())
    for line in found:
        print(line)
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
