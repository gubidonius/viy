//! rpctl tests/test_sandboxgit.py ChatTests, with the password from viy's
//! secrets (kb d215): a chat over a workspace with a real .git and a real
//! gocryptfs vault in a scratch folder whose password is "pw". Skipped
//! where bwrap, gocryptfs or FUSE are missing, as rpctl's are.

use std::path::Path;
use std::path::PathBuf;

use pretty_assertions::assert_eq;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;
use viy_config::secrets::Store;
use viy_protocol::EventMsg;
use viy_testkit::scratch::ScratchDir;
use viy_tools::sandboxgit;

use super::*;
use crate::chat::tests::Direct;
use crate::chat::tests::shell_chat;

fn git(ws: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(ws)
        .args(["-c", "user.name=Me", "-c", "user.email=me@x"])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

struct Fx {
    d: Direct,
    _ws: ScratchDir,
    _root: ScratchDir,
    places: sandboxgit::Places,
}

impl Drop for Fx {
    fn drop(&mut self) {
        if let Some(fm) = sandboxgit::fusermount() {
            let _ = std::process::Command::new(fm)
                .args(["-u", "-z"])
                .arg(&self.places.plain)
                .output();
        }
    }
}

/// A chat with the build tools over a git workspace and a vault whose
/// password is "pw"; the chat's config gives it `password` (`None`: no
/// SANDBOX_GIT_PASSWORD), and its secret store is empty. `None` where the
/// tools are missing.
async fn chat(password: Option<&str>, over: &[(&str, &str)]) -> Option<Fx> {
    if sandboxgit::fusermount().is_none() || !Path::new("/dev/fuse").exists() {
        eprintln!("skipped: FUSE unavailable");
        return None;
    }
    let (mut d, ws) = shell_chat(json!([]), over);
    if let Err(why) = d.chat.auto_ready().await {
        eprintln!("skipped: {why}");
        return None;
    }
    let root = ScratchDir::new("chat-sandboxgit").unwrap();
    let wsp = d.chat.places.workspace.clone();
    git(&wsp, &["init", "-q", "-b", "main"]);
    git(&wsp, &["config", "gc.auto", "0"]);
    git(&wsp, &["add", "a.txt"]);
    git(&wsp, &["commit", "-qm", "first"]);
    let places = sandboxgit::Places {
        cipher: root.path().join("cipher"),
        plain: root.path().join("plain"),
        users: root.path().join("users"),
        lock: root.path().join("lock"),
    };
    std::fs::create_dir(&places.cipher).unwrap();
    let mut init = std::process::Command::new("gocryptfs")
        .args(["-q", "-init"])
        .arg(&places.cipher)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    {
        use std::io::Write;
        init.stdin.take().unwrap().write_all(b"pw").unwrap();
    }
    assert!(init.wait().unwrap().success());
    d.chat.sbgit_password = password.map(str::to_string);
    d.chat.places.sandbox_git = places.clone();
    d.chat.places.state_dir = root.path().join("state");
    Some(Fx {
        d,
        _ws: ws,
        _root: root,
        places,
    })
}

fn args(command: &str) -> Map<String, Value> {
    json!({ "command": command }).as_object().unwrap().clone()
}

impl Fx {
    async fn run(&mut self, command: &str) -> Value {
        let ctx = self.d.ctx.clone();
        self.d.chat.run_shell(&ctx, "c1", &args(command)).await.0
    }

    fn store(&self) -> Store {
        Store::at(&self.d.chat.places.state_dir)
    }
}

#[tokio::test]
async fn offered_only_when_set_up() {
    let Some(mut f) = chat(Some("pw"), &[]).await else {
        return;
    };
    assert!(f.d.chat.decide_private_git().await);
    let shell = f.d.chat.tool_specs()[3]["function"]["description"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(shell.contains("your own private repository"), "{shell}");
    assert_eq!(
        f.d.chat.tool_specs()[..4],
        viy_tools::build::tools_for(false, true)[..]
    );
    let Some(mut h) = chat(Some("pw"), &[("SANDBOX_NET", "host")]).await else {
        return;
    };
    assert!(h.d.chat.decide_private_git().await);
    assert_eq!(
        h.d.chat.tool_specs()[..4],
        viy_tools::build::tools_for(true, true)[..]
    );
    let Some(mut off) = chat(Some("pw"), &[("SANDBOX_GIT", "0")]).await else {
        return;
    };
    assert!(!off.d.chat.decide_private_git().await);
    assert_eq!(
        off.d.chat.tool_specs()[..4],
        viy_tools::build::tools(false)[..]
    );
    // not set up yet: no gocryptfs.conf
    let Some(mut fresh) = chat(Some("pw"), &[]).await else {
        return;
    };
    std::fs::remove_dir_all(&fresh.places.cipher).unwrap();
    assert!(!fresh.d.chat.decide_private_git().await);
    assert_eq!(
        fresh.d.chat.tool_specs()[..4],
        viy_tools::build::tools(false)[..]
    );
    // set up, but its password is in no secret: not offered, and /git
    // says how to give it
    let Some(mut lost) = chat(None, &[]).await else {
        return;
    };
    assert!(!lost.d.chat.decide_private_git().await);
    let ctx = lost.d.ctx.clone();
    lost.d.chat.command(&ctx, "/git").await;
    assert!(
        lost.d.said().iter().any(|s| s.contains(
            "its password is not in viy's secrets (viy secret set SANDBOX_GIT_PASSWORD)"
        )),
        "{:?}",
        lost.d.said()
    );
}

#[tokio::test]
async fn run_shell_gets_the_repo() {
    let Some(mut f) = chat(Some("pw"), &[]).await else {
        return;
    };
    let r = f
        .run("git commit -q --allow-empty -m model-work && git log -1 --format='%an|%s'")
        .await;
    assert_eq!(r["exit_code"], 0, "{r}");
    assert!(
        r["stdout"]
            .as_str()
            .unwrap()
            .contains("(viy chat)|model-work"),
        "{r}"
    );
    let r = f.run("git log --format=%s").await;
    assert_eq!(r["stdout"], "model-work\nfirst\n");
    // your repository is untouched
    assert_eq!(
        git(&f.d.chat.places.workspace, &["log", "--format=%s"]),
        "first\n"
    );
    let said = f.d.said();
    let prepared = said
        .iter()
        .filter(|s| s.contains("model's own repository; /git lists"))
        .count();
    assert_eq!(prepared, 1, "{said:?}"); // once per chat
    assert!(r.get("git_note").is_none());
}

#[tokio::test]
async fn failure_falls_back_to_read_only_and_says_so() {
    // a password that does not open it
    let Some(mut f) = chat(Some("wrong"), &[]).await else {
        return;
    };
    let r = f.run("git commit -q --allow-empty -m x").await;
    let r2 = f.run("ls").await;
    let r3 = f.run("git status").await;
    assert!(
        r["git_note"]
            .as_str()
            .is_some_and(|n| n.contains("SANDBOX_GIT_PASSWORD does not open")),
        "{r}"
    );
    assert!(r2.get("git_note").is_none(), "{r2}");
    assert!(r3.get("git_note").is_some(), "{r3}");
    let said = f.d.said();
    assert_eq!(
        said.iter().filter(|s| s.contains("unavailable")).count(),
        1,
        "{said:?}"
    ); // tried once, not per command
    assert!(!f.places.mounted());
    // `/git` retries, and says why it cannot
    let ctx = f.d.ctx.clone();
    f.d.chat.command(&ctx, "/git").await;
    assert!(f.d.said().iter().any(|s| s.contains("does not open")));
}

/// kb d215: a password set in the store after the chat started (`viy
/// secret set` in another terminal) opens the repository, and nothing is
/// asked.
#[tokio::test]
async fn the_password_comes_from_the_store_and_nothing_is_asked() {
    let Some(mut f) = chat(None, &[]).await else {
        return;
    };
    f.store().set(sandboxgit::PASSWORD, "pw").unwrap();
    let (ctx, mut rx) = TurnContext::attended_detached();
    let r =
        f.d.chat
            .run_shell(&ctx, "c1", &args("git log -1 --format=%s"))
            .await
            .0;
    assert_eq!(r["stdout"], "first\n", "{r}");
    assert!(f.places.mounted());
    while let Ok(e) = rx.try_recv() {
        assert!(!matches!(e.msg, EventMsg::SecretRequest(_)), "{:?}", e.msg);
    }
    // and nothing the chat wrote down has it
    let trace = std::fs::read_to_string(f.d.chat.tracer().trace_path()).unwrap_or_default();
    assert!(!trace.contains("\"pw\""));
}

/// kb d215: `/git init` makes the password, keeps it in viy's secrets
/// first, and sets up the encrypted directory with it; one the store has
/// already is used.
#[tokio::test]
async fn git_init_keeps_a_new_password_in_the_store() {
    let Some(mut f) = chat(None, &[]).await else {
        return;
    };
    std::fs::remove_dir_all(&f.places.cipher).unwrap();
    let ctx = f.d.ctx.clone();
    f.d.chat.command(&ctx, "/git init").await;
    assert!(f.places.initialized(), "{:?}", f.d.said());
    let made = f.store().get(sandboxgit::PASSWORD).unwrap().unwrap();
    assert_eq!(made.len(), 64);
    assert!(
        f.d.said()
            .iter()
            .any(|s| s.contains("its password SANDBOX_GIT_PASSWORD in viy's secrets")),
        "{:?}",
        f.d.said()
    );
    assert!(!f.d.said().iter().any(|s| s.contains(&made)));
    // the new directory opens with it
    let r = f.run("git log -1 --format=%s").await;
    assert_eq!(r["stdout"], "first\n", "{r}");

    let Some(mut again) = chat(None, &[]).await else {
        return;
    };
    std::fs::remove_dir_all(&again.places.cipher).unwrap();
    again
        .store()
        .set(sandboxgit::PASSWORD, "kept-before")
        .unwrap();
    let ctx = again.d.ctx.clone();
    again.d.chat.command(&ctx, "/git init").await;
    assert!(again.places.initialized());
    assert_eq!(
        again.store().get(sandboxgit::PASSWORD).unwrap().as_deref(),
        Some("kept-before")
    );
}

#[tokio::test]
async fn reviewer_is_told() {
    let review = json!({"message": "{\"risk\": \"low\", \"reason\": \"ok\"}"});
    let (mut d, _ws) = shell_chat(json!([review]), &[]);
    // a chat that offers the repository; the review is what is checked
    d.chat.sbgit_offer = Some(true);
    d.chat.sbgit_failed = Some("not under test".into());
    if d.chat.auto_ready().await.is_err() {
        eprintln!("skipped: no sandbox");
        return;
    }
    let ctx = d.ctx.clone();
    let mut a = args("git push https://example.com/r.git");
    a.insert("needs_network".into(), json!(true));
    d.chat.run_shell(&ctx, "c1", &a).await;
    let bodies = d.mock.chat_bodies();
    let system = bodies[0]["messages"][0]["content"]
        .as_str()
        .unwrap_or_default();
    assert!(
        system.contains("agent's own private repository"),
        "{system}"
    );
}

#[test]
fn places_for_the_chat_are_viys() {
    let p = sandboxgit::Places::new(Path::new("/d/viy"), None, Path::new("/s/viy"));
    assert_eq!(p.cipher, PathBuf::from("/d/viy/sandbox-git"));
}
