# Contributing to viy

Issues and pull requests are welcome, small ones too. For a bigger change,
open an issue first, so we agree on the approach before you write the code.

Found a security problem? Don't open an issue for it. Report it privately,
as [SECURITY.md](SECURITY.md) says.

## Build and test

viy runs on Linux. To build and test it you need:

- Rust. rustup installs the version pinned in `rust-toolchain.toml`.
- bubblewrap (`bwrap`), python3, git and curl.
- The OpenSSH server package. The tunnel tests start their own `sshd` on
  127.0.0.1, so it doesn't have to run as a service.

These are the checks CI runs:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace
```

Then the scenarios. Each one runs a scripted chat through viy against a fake
model and compares the requests viy sends with a recording:

```sh
cargo build -p viy
for s in tests/scenarios/*.json; do
    python3 -I tools/drive_rp.py "$s" --check
done
```

If the sandbox tests fail on Ubuntu 24.04, bubblewrap probably can't create
user namespaces there. AppArmor blocks them by default, and CI turns that off
with `kernel.apparmor_restrict_unprivileged_userns=0`.

The tests don't touch your home folder. `.cargo/config.toml` points `HOME`
and the XDG folders at `target/test-home` for every process cargo starts.
They also never start a pod, Codex or Claude Code, and never call a paid API.
Please keep it that way. A test that needs a model uses the fakes in
`viy-testkit`.

## What a change needs

viy treats the model as hostile, and its tests say what it does.

- Some changes are deliberate changes to viy's behaviour: what a safeguard
  decides (approval, the sandbox, the egress proxy, netguard, the fences
  around untrusted text, taint, the write guard), the text the model reads,
  the code that runs on the pod, or a file viy keeps on disk. Say in the pull
  request what changes and why. Update the tests that pinned the old
  behaviour in the same pull request.
- Never delete, skip or loosen a test to make a change pass, and never make a
  safeguard weaker to make a change easier.
- `tests/fixtures/` and the `*.rp.*` files in `tests/scenarios/` are
  recordings. They can't be recorded again, so don't edit or regenerate
  them. If viy's answer has to change, the test states the new answer
  itself ([tests/fixtures/README.md](tests/fixtures/README.md)). If a
  deliberate change makes a scenario differ, say so in the pull request.

## Code

- viy follows the patterns of OpenAI's [Codex](https://github.com/openai/codex).
  Before you write new functionality, read its counterpart there, and write
  it as Codex would, or as plain idiomatic Rust.
- Unit tests go beside their module, in `<module>_tests.rs`.
- A new dependency needs a reason in the pull request.
- Comments like `kb d038` or `WP 9.14` point to my design notes, which are
  not public. You don't need them, and new code doesn't need such references.

## Pull requests

- One topic per pull request.
- CI runs on every pull request. If you are not a collaborator, each run
  waits until I approve it.
- A pull request that touches the build configuration, CI, agent
  instructions, the recordings or the dependencies fails the "sensitive
  paths" check until I have read those changes and labelled it. That is
  expected, you don't have to fix it.
- I squash merge, so your pull request becomes one commit, and you are its
  author. Leave AI tools out of the author and `Co-authored-by` lines. The
  "AI attribution" check fails a pull request that has them.

## License

viy is under the [viy License](LICENSE). A pull request is a Contribution
under its section 6. You give me a license to use it under any terms,
commercial ones included, everyone else gets it under the viy License, and
you confirm it is your own work or that you have the right to submit it.
Please read section 6 itself. The pull request template asks you to confirm
it.
