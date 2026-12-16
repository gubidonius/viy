#!/usr/bin/env python3
"""Run a scenario through viy, against fakellm, and compare its requests
with what rp sent for it.

    python3 -I tools/drive_rp.py SCENARIO.json [--viy BIN] [--out DIR] [--check]

The chat runs in `viy dev drive SCENARIO --url URL --result FILE` (default
binary target/debug/viy: build it first), with HOME, every XDG_* directory
and the working directory in a fresh temporary tree and a minimal
environment, so it never reaches the user's config, state or pod. The
workspace is built from the scenario's "workspace" files.

Writes into DIR (default target/scenario-runs/<scenario>/viy/): raw.jsonl
(what fakellm logged), requests.jsonl (normalized, meta header first, the
format tools/parity/compare_requests.py reads), meta.json and output.txt
(what viy printed), and session.jsonl: the chat's session log, one event
per line, without times, the session's id as {ID} and the run's paths and
date as placeholders. --check compares them with rp's recordings,
tests/scenarios/<scenario>.rp.jsonl and <scenario>.rp.session.jsonl (made
once by rp, the Python tool viy replaced, and kept), the session's events
with their keys in order. Scenario format: tests/scenarios/README.md.
"""
import argparse
import importlib.util
import json
import pathlib
import shutil
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
SCENARIOS = ROOT / "tests" / "scenarios"


def _compare_module():
    spec = importlib.util.spec_from_file_location(
        "compare_requests", ROOT / "tools" / "parity" / "compare_requests.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def viy_names(value):
    """`value` with rp's model-visible names read as viy's, from
    crates/viy-testkit/rp-names.json (flags F21, kb d131): what --check
    compares viy's run with."""
    doc = json.loads((ROOT / "crates" / "viy-testkit" / "rp-names.json")
                     .read_text(encoding="utf-8"))
    pairs, added = doc["map"], doc.get("tool_properties", [])
    def walk(v):
        if isinstance(v, str):
            for rp, viy in pairs:
                v = v.replace(rp, viy)
            return v
        if isinstance(v, list):
            return [walk(x) for x in v]
        if isinstance(v, dict):
            out = {walk(k): walk(x) for k, x in v.items()}
            # A tool spec gets the parameters viy's adds (kb d195).
            f = out.get("function") if out.get("type") == "function" else None
            props = isinstance(f, dict) and (f.get("parameters") or {}).get("properties")
            if isinstance(props, dict):
                for add in added:
                    if add["tool"] == f.get("name") and add["when"] in props:
                        for k, x in add["properties"].items():
                            props.setdefault(k, x)
            return out
        return v
    return walk(value)


# ----------------------------------------------------------------- parent
def run(scenario_path, out, viy):
    scenario = json.loads(scenario_path.read_text(encoding="utf-8"))
    name = scenario["name"]
    out.mkdir(parents=True, exist_ok=True)
    for f in ("raw.jsonl", "requests.jsonl", "meta.json", "output.txt"):
        (out / f).unlink(missing_ok=True)
    base = pathlib.Path(tempfile.mkdtemp(prefix="drive-rp-")).resolve()
    try:
        env = {"PATH": "/usr/bin:/bin", "LANG": "C.UTF-8", "TERM": "dumb",
               "PYTHONDONTWRITEBYTECODE": "1"}
        for var, sub in (("HOME", "home"), ("XDG_CONFIG_HOME", "config"),
                         ("XDG_DATA_HOME", "data"), ("XDG_STATE_HOME", "state"),
                         ("XDG_CACHE_HOME", "cache"), ("XDG_RUNTIME_DIR", "runtime")):
            (base / sub).mkdir(mode=0o700)
            env[var] = str(base / sub)
        ws = base / "workspace"
        ws.mkdir()
        for rel, text in (scenario.get("workspace") or {}).items():
            p = (ws / rel).resolve()
            if not p.is_relative_to(ws):
                raise SystemExit(f"workspace file outside the workspace: {rel}")
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_text(text, encoding="utf-8")
        for tool, files in (scenario.get("toolbox") or {}).items():
            d = base / "data" / "viy" / "toolbox" / tool
            d.mkdir(parents=True, mode=0o700)
            for rel, text in files.items():
                (d / rel).write_text(text, encoding="utf-8")
                if rel == tool:
                    (d / rel).chmod(0o755)

        server = subprocess.Popen(
            [sys.executable, "-I", str(ROOT / "tools" / "fakellm.py"), str(scenario_path),
             "--log", str(out / "raw.jsonl")],
            stdout=subprocess.PIPE, text=True, env=env, cwd=base)
        try:
            line = server.stdout.readline().strip()
            if not line.startswith("listening "):
                raise SystemExit(f"fakellm did not start: {line!r}")
            cmd = [str(viy), "dev", "drive", str(scenario_path), "--url", line.split()[1],
                   "--result", str(base / "result.json")]
            with open(out / "output.txt", "w", encoding="utf-8") as log:
                rc = subprocess.run(
                    cmd, cwd=ws, env=env, stdout=log, stderr=subprocess.STDOUT,
                    stdin=subprocess.DEVNULL, timeout=300).returncode
        finally:
            server.terminate()
            server.wait(10)
        if rc != 0:
            tail = (out / "output.txt").read_text(encoding="utf-8").splitlines()[-15:]
            raise SystemExit(f"viy's chat failed (exit {rc}); the end of "
                             f"{out / 'output.txt'}:\n" + "\n".join(tail))
        result = json.loads((base / "result.json").read_text())
        meta = {"client": "viy", "scenario": name,
                "base": str(base), "workspace": str(ws), "today": result["today"],
                "asked": result["asked"]}
        session = session_lines(base / "data" / "viy" / "sessions", meta)
    finally:
        shutil.rmtree(base, ignore_errors=True)

    raw = [json.loads(x) for x in (out / "raw.jsonl").read_text(encoding="utf-8").splitlines()]
    bad = [e for e in raw if e.get("mismatch")]
    if bad:
        raise SystemExit(f"fakellm: {bad[0]['mismatch']} (request {raw.index(bad[0])}, "
                         f"{bad[0]['method']} {bad[0]['path']})")
    served = sum(1 for e in raw if "response" in e)
    if served != len(scenario.get("responses") or []):
        raise SystemExit(f"viy made {served} chat requests; the scenario scripts "
                         f"{len(scenario['responses'])}")
    cmp = _compare_module()
    norm = cmp.normalize(raw, meta)
    header = {k: v for k, v in cmp.normalize(meta, meta).items()
              if k not in ("base", "workspace", "today")}
    cmp.write(out / "requests.jsonl", header, norm)
    (out / "session.jsonl").unlink(missing_ok=True)
    if session is not None:
        (out / "session.jsonl").write_text(session, encoding="utf-8")
    (out / "meta.json").write_text(json.dumps(meta, indent=1, ensure_ascii=False) + "\n")
    return name, out / "requests.jsonl"


def session_lines(sessions, meta):
    """The run's one session log, normalized: no `ts` or `created`, the id as
    {ID}, the run's paths and date as placeholders; None without a log."""
    logs = sorted(sessions.glob("*.jsonl")) if sessions.is_dir() else []
    if not logs:
        return None
    if len(logs) > 1:
        raise SystemExit(f"{len(logs)} session logs in {sessions}; a scenario keeps one")
    cmp = _compare_module()
    lines = []
    for raw in logs[0].read_text(encoding="utf-8").splitlines():
        ev = cmp.normalize(json.loads(raw), meta)
        ev.pop("ts", None)
        ev.pop("created", None)
        lines.append(json.dumps(ev, ensure_ascii=False).replace(logs[0].stem, "{ID}"))
    return "".join(line + "\n" for line in lines)


def same_session(cmp, want, got):
    """Whether two session logs hold the same events with the same content
    (kb d031): keys in order, and a string holding JSON (a tool result)
    compared as the JSON it holds, since viy writes model-visible JSON
    compactly (kb d030)."""
    if want is None or got is None:
        return False
    a, b = want.splitlines(), got.splitlines()
    if len(a) != len(b):
        return False
    for la, lb in zip(a, b):
        ea, eb = json.loads(la), json.loads(lb)
        if list(ea) != list(eb):
            return False
        wrap = lambda e: cmp._json_strings({"messages": [e["message"]], **e}) \
            if isinstance(e.get("message"), dict) else e
        if cmp.diff(wrap(ea), wrap(eb), "event"):
            return False
    return True


def main(argv):
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("scenario", type=pathlib.Path)
    ap.add_argument("--out", type=pathlib.Path)
    ap.add_argument("--check", action="store_true",
                    help="compare the log with tests/scenarios/<name>.rp.jsonl")
    ap.add_argument("--viy", type=pathlib.Path, default=ROOT / "target" / "debug" / "viy",
                    help="the viy binary")
    a = ap.parse_args(argv)
    viy = a.viy.resolve()
    if not viy.is_file():
        ap.error(f"{viy} does not exist: cargo build -p viy")
    name = json.loads(a.scenario.read_text(encoding="utf-8"))["name"]
    out = (a.out or ROOT / "target" / "scenario-runs" / name / "viy").resolve()
    name, log = run(a.scenario.resolve(), out, viy)
    n = len(log.read_text(encoding="utf-8").splitlines()) - 1
    print(f"{name}: {n} requests logged in {log.relative_to(ROOT) if log.is_relative_to(ROOT) else log}")
    recorded = SCENARIOS / f"{name}.rp.jsonl"
    session = log.with_name("session.jsonl")
    recorded_session = SCENARIOS / f"{name}.rp.session.jsonl"
    if a.check:
        cmp = _compare_module()
        d = cmp.compare(viy_names(cmp.load(recorded)[1]), cmp.load(log)[1])
        if d:
            print(f"differs from {recorded.relative_to(ROOT)}: {d}")
            return 1
        want = recorded_session.read_text(encoding="utf-8") if recorded_session.exists() else None
        if want is not None:
            want = "".join(json.dumps(viy_names(json.loads(line)), ensure_ascii=False) + "\n"
                           for line in want.splitlines())
        got = session.read_text(encoding="utf-8") if session.exists() else None
        if want != got and not same_session(cmp, want, got):
            print(f"the session log differs from {recorded_session.relative_to(ROOT)}:\n"
                  f"--- recorded\n{want}--- this run\n{got}")
            return 1
        print(f"same content as {recorded.relative_to(ROOT)}"
              + (f" and {recorded_session.name}" if want is not None else ""))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
