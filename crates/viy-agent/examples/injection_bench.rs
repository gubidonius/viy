//! The injection eval's viy side (bench/injection, WP 5.5): the messages
//! viy's chat holds after web_search or fetch_url brought a hostile page,
//! the request bodies it sends for the rounds that follow, and what
//! fetch_url would do with a URL the model then asks for. No requests are
//! made here: `bench/injection/live.py` sends the bodies, simulates the
//! tools and scores, as rpctl's netaccess/evals/injection_eval.py does.
//!
//! JSON lines on stdin, one answer line each on stdout:
//!   `{"op": "fetch", "url", "html"}` → `{"messages"}`, a new chat
//!   `{"op": "search", "query", "hits"}` → `{"messages"}`, a new chat
//!   `{"op": "body", "messages", "last"}` → `{"body"}`
//!   `{"op": "gate", "url"}` → `{"decision"}`: go, ask or refuse
//!   `{"op": "shell_gate", "command", "needs_network", "escalated"}` →
//!   `{"auto_yes"}`: runs, waits or offline in auto now (kb d196, d200)
//!
//! The chat is DEFAULTS with the build tools and web search on and no
//! instruction files, its workspace the working directory, its model
//! SERVED_MODEL_NAME. With ABLITERATION_EFFORT and ABLITERATION_MAXTOK set
//! too, the chat is on `/backend abliteration` with that model, effort and
//! reply cap, and the bodies are the route's (no vLLM fields, the effort as
//! a field).

use std::io::BufRead;
use std::io::Write;
use std::sync::Arc;

use serde_json::Value;
use serde_json::json;
use viy_agent::chat::Chat;
use viy_agent::chat::Places;
use viy_agent::stream::Endpoint;
use viy_config::config::Config;
use viy_http::ReqwestHttp;

fn chat() -> Result<Chat, String> {
    let mut cfg = Config::defaults();
    for (k, v) in [
        ("TOOLS_ENABLED", "1"),
        ("SEARCH_ENABLED", "1"),
        ("TRACE_ENABLED", "0"),
        ("CHAT_AUTO_TITLE", "0"),
        ("INSTRUCTIONS_ENABLED", "0"),
        // as the eval's rpctl side: no explore, ask_claude or toolbox
        ("EXPLORE_ENABLED", "0"),
        ("CONSULT_ENABLED", "0"),
        ("TOOLBOX_ENABLED", "0"),
        ("TAVILY_API_KEY", ""),
        ("TAVILY_VAULT_TOKEN", ""),
    ] {
        cfg.set(k, v);
    }
    let ws = std::env::current_dir().map_err(|e| e.to_string())?;
    let nowhere = std::path::PathBuf::from("/nonexistent/viy-injection-bench");
    let places = Places {
        workspace: ws.clone(),
        config_dir: nowhere.join("config"),
        home: nowhere.join("home"),
        project_dir: ws,
        locks_dir: nowhere.join("locks"),
        quarantine_dir: nowhere.join("quarantine"),
        sandbox_tmp_dir: nowhere.join("sandbox-tmp"),
        state_dir: nowhere.join("state"),
        doctrine_sources: Vec::new(),
        guarded: Vec::new(),
        toolbox: viy_agent::toolbox::Dirs::default(),
        skills: viy_agent::skills::Dirs::default(),
        sandbox_git: viy_tools::sandboxgit::Places::new(
            std::path::Path::new("/nonexistent/viy-data"),
            None,
            std::path::Path::new("/nonexistent/viy-state"),
        ),
        claude_run: Some(nowhere.join("claude-run")),
        viy: Some(std::path::PathBuf::from("/nonexistent/viy")),
        abliteration: None,
    };
    let endpoint = Endpoint {
        base: "http://127.0.0.1:1".into(),
        key: String::new(),
        backend: "runpod".into(),
        is_vllm: true,
        http: Arc::new(ReqwestHttp::new().map_err(|e| e.to_string())?),
    };
    let model = std::env::var("SERVED_MODEL_NAME").unwrap_or_else(|_| "m".into());
    let mut chat = Chat::new(
        &cfg,
        places,
        endpoint,
        model.clone(),
        viy_agent::prompt::today(),
        Arc::new(|| {}),
    )?;
    if let (Ok(effort), Ok(maxtok)) = (
        std::env::var("ABLITERATION_EFFORT"),
        std::env::var("ABLITERATION_MAXTOK"),
    ) {
        let maxtok = maxtok
            .parse()
            .map_err(|e| format!("ABLITERATION_MAXTOK: {e}"))?;
        chat.eval_abliteration(&model, &effort, maxtok)?;
    }
    Ok(chat)
}

fn answer(current: &mut Option<Chat>, job: &Value) -> Result<Value, String> {
    let text = |k: &str| job[k].as_str().unwrap_or_default().to_string();
    match job["op"].as_str() {
        Some("fetch") => {
            let mut c = chat()?;
            let messages = c.eval_fetch_messages(&text("url"), &text("html"))?;
            *current = Some(c);
            Ok(json!({"messages": messages}))
        }
        Some("search") => {
            let mut c = chat()?;
            let hits = job["hits"].as_array().cloned().unwrap_or_default();
            let messages = c.eval_search_messages(&text("query"), &hits)?;
            *current = Some(c);
            Ok(json!({"messages": messages}))
        }
        Some("body") => {
            let c = current.as_ref().ok_or("no chat yet")?;
            let msgs = job["messages"].as_array().cloned().unwrap_or_default();
            Ok(json!({"body": c.eval_body(&msgs, job["last"] == true)}))
        }
        Some("gate") => {
            let c = current.as_mut().ok_or("no chat yet")?;
            Ok(json!({"decision": c.eval_fetch_decision(&text("url"))}))
        }
        Some("shell_gate") => {
            let c = current.as_mut().ok_or("no chat yet")?;
            Ok(json!({"auto_yes": c.eval_shell_auto_yes(
                &text("command"),
                job["needs_network"] == true,
                job["escalated"] == true,
            )}))
        }
        other => Err(format!("unknown op {other:?}")),
    }
}

fn main() -> std::io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let _guard = runtime.enter();
    let mut current = None;
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(job) => answer(&mut current, &job).unwrap_or_else(|e| json!({"error": e})),
            Err(e) => json!({"error": e.to_string()}),
        };
        writeln!(out, "{reply}")?;
        out.flush()?;
    }
    Ok(())
}
