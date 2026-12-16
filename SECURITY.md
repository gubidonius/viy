# Security

viy treats the model as hostile. A way around its safeguards is the bug I
most want to hear about.

## Reporting

Report it privately. On GitHub, open this repository's Security tab and
choose "Report a vulnerability". Please don't open a public issue or pull
request for it. If private reporting doesn't work for you, open an issue
that asks for a contact, with no details in it.

Include:

- viy's version (`viy --version`) and the backend you used
- what you did, step by step, and what happened
- a proof of concept, if you have one

Use synthetic data. Don't send real keys or chats, and don't test against
systems that aren't yours.

viy has one maintainer, so an answer can take a few days. I'll tell you when
the fix is out. The advisory credits you, if you agree.

## In scope

- Escaping the sandbox: a command the model runs reads or writes outside
  what the sandbox allows, or keeps running after the sandbox ends.
- Getting past approval: a command, write or fetch that should ask you and
  doesn't, in the mode you chose.
- Getting past the egress proxy or netguard: reaching a host the policy
  blocks, or sending data out through a channel viy should stop.
- Untrusted text: web pages, files or command output that make viy act
  without the approval it would otherwise need, or that break out of the
  fence viy puts around them.
- Leaking secrets: a key from viy's secret store, its config or the
  environment that reaches the model, a log, a request or the pod.
- The pod side: the SSH tunnel, the pod's idle watchdog or the boot scripts
  exposing the pod or your machine.

## Out of scope

- Commands that you approved, or that auto or yolo mode approved for you,
  doing what they say inside the sandbox. Those modes answer yes by design.
- Bugs in Codex, Claude Code, vLLM or a GPU provider's own service. Report
  those to their maintainers. A way viy uses them unsafely is in scope.
- Attacks that need control of your machine or your accounts first.

## Versions

Fixes go into main and the next release on crates.io.
