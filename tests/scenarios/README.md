# Scenarios

Scripted chats, and the requests rp (the Python tool viy replaced) sent for
each, recorded once and kept: viy must send the same. **All synthetic**:
none is built from a real chat. If a scenario needs a real chat's shape,
the author provides a mock one.

Per scenario `<name>`:

- `<name>.json`: the script, read by `tools/fakellm.py` (the model side),
  `viy_testkit::mock_llm` and `viy dev drive`.
- `<name>.rp.jsonl`: rp's requests for it, normalized.
- `<name>.rp.session.jsonl`: rp's session log for the same run: one event
  per line, without times, the session's id as `{ID}`, the run's paths and
  date as placeholders.
- `<name>.rp.context.txt`: the same requests as a readable model-context
  snapshot (`viy_testkit::context_snapshot`; rewrite with
  `UPDATE_SNAPSHOTS=1 cargo test -p viy-testkit`).

`python3 -I tools/drive_rp.py tests/scenarios/<name>.json --check` runs a
scenario through `viy dev drive` (build `target/debug/viy` first) against
fakellm and compares viy's requests and session log with rp's: the
requests by content, not bytes (kb d031), the session's events with their
keys in order. viy's side is normalized as rp's was, and curl 8's message
for a refused proxy CONNECT is written in curl 7's words, which the
recordings hold. The pre-commit hook and CI do this for every
scenario, and `cargo test -p viy` does the same against `viy_testkit::mock_llm` for every
scenario with build tools off. Compare two request logs by hand with
`python3 -I tools/parity/compare_requests.py A B`. Keep stream text ASCII:
fakellm's `text/event-stream` names no charset, so rp decoded it as
ISO-8859-1.

## Format

```json
{
  "name": "plain-two-turns",
  "about": "what it covers",
  "config": {"TOOLS_ENABLED": "0"},
  "workspace": {"notes.txt": "file contents"},
  "toolbox": {"csv-profile": {"TOOL.md": "---\nname: csv-profile\n...", "csv-profile": "#!/bin/sh\n..."}},
  "max_model_len": 65536,
  "model": "qwen3.8-abliterated",
  "steps": [{"user": "a user turn"}, {"command": "/maxtok 2048"}],
  "approvals": [{"question": "let the model write it?", "answer": "n"}],
  "responses": [ ... ]
}
```

- `viy_waits` (optional): the WP viy needs before it can run the scenario;
  the hook skips viy's check for it until then.
- `config`: on top of rpctl's DEFAULTS (and viy's), with `VLLM_API_KEY` set
  to `fake-key`. Set what would otherwise depend on the machine, such as
  `CONSULT_ENABLED` (a `claude` on PATH adds a tool).
- `workspace`: files created in the empty workspace before the chat starts.
- `toolbox` (optional): tools put in the global toolbox of both clients
  (`<data>/rpctl/toolbox` and `<data>/viy/toolbox`), each a folder of
  files; the file named as the tool is made executable.
- `steps`: in order; a `user` line goes through a turn, a `command` through
  the slash-command handler. A `user` step may carry `images`, a list of
  image file paths attached to that turn as a pasted image is (viy only). Before the first step the driver does what
  `rp chat` does at startup: GET /v1/models and, with build tools on, the
  tool-parser preflight.
- `approvals`: the answers to the approver's questions, in the order asked;
  `question` must be part of the question asked. An unscripted question, or
  an answer never asked for, fails the run.
- `responses`: one per POST /v1/chat/completions, in order, including the
  preflight and the background title request (the driver waits for the
  title after each turn, so the order is fixed). Each is one of:
  - `{"stream": [events]}`: an SSE reply framed as vLLM 0.27 does (role
    chunk first, then one chunk per event, the finish reason, usage,
    `[DONE]`). Events: `{"reasoning": "..."}`, `{"content": "..."}`,
    `{"tool_call": {"id", "name", "arguments" | "argument_parts": [...],
    "index"}}`, `{"finish": "length"}` (default `stop`), `{"usage": {...}}`,
    `{"delay": seconds}`, `{"drop": true}` (cut the connection, no
    `[DONE]`), `{"raw": "data: ...\n\n"}`.
  - `{"message": "text"}`: a non-streamed chat.completion; with
    `"tool_calls": [{"id", "name", "arguments"}]` its message carries
    those calls (finish `tool_calls`), as an explore helper's reply does.
  - `{"status": 503, "body": "..."}`: an HTTP error.
  - Any of them may carry `"delay": seconds` before replying, and
    `"expect"`: checks on the request (`stream`: bool; `tools`: `auto`,
    `none` or `omit`; `last_user`: the last user message's content;
    `last_role`). A failed check gets HTTP 500 and fails the run.
