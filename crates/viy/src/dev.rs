//! `viy dev`: developer tools, hidden from `--help`. `viy dev drive
//! SCENARIO --url URL` runs a scenario through the chat against the model
//! server at URL and prints every event as a JSON line; problems of the run
//! go to stderr with exit status 1. As drive_rp's child does for rp, the
//! chat gets rpctl's DEFAULTS plus the scenario's `config`, with
//! `VLLM_API_KEY` set to `fake-key`, and before the first step asks the
//! server for its context length. `--result FILE` writes what the request
//! log is normalized with: the chat's date and the questions asked, and
//! the path of the chat's session log.
//! `--live` drives a real server instead: viy's own config, with the
//! scenario's `config` on top, and the scripted responses unused.
//! `--dir DIR` runs the chat as from DIR. A scripted run refuses
//! instruction files from outside that directory and viy's config
//! directory, as drive_rp refuses them from outside its tree: a scenario
//! never carries the files of the project it was started in.
//!
//! The chat is saved as a session in viy's sessions directory, as every
//! chat is (kb d083) and as drive_rp saves rp's.
//!
//! The server, the workspace (the working directory) and HOME and the XDG
//! directories are the caller's: `tools/drive_rp.py --client viy` sets them
//! up as for rp (implementation plan 3.4).
//!
//! `viy dev chat --url URL` opens the chat in viy's terminal UI (the shell
//! of WP 3.6) against the model server at URL, with viy's own config and
//! TOOLS_ENABLED off until phase 4 brings the tools, and no pod: `viy chat`
//! ([`crate::chat`]) is the chat on the pod. Without a terminal, or with
//! `--plain`, it is the plain renderer: one message per line of stdin, and
//! the chat closes once the last has been answered.

use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use viy_tools::modes;
use viy_tools::modes::Mode;

use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;
use viy_agent::Engine;
use viy_agent::chat::Chat;
use viy_agent::chat::ChatTurns;
use viy_agent::chat::Places;
use viy_agent::drive;
use viy_agent::drive::Scenario;
use viy_agent::sessions::Sessions;
use viy_agent::stream::Endpoint;
use viy_config::Config;
use viy_config::Paths;
use viy_config::Project;
use viy_exec::SystemExec;
use viy_http::HttpClient;
use viy_http::ReqwestHttp;
use viy_pod::backend::Backend;
use viy_pod::idle;
use viy_pod::notice::{Alert, desktop_notify};
use viy_protocol::Answer;
use viy_protocol::EventMsg;
use viy_protocol::Op;
use viy_term::app::App;
use viy_term::header::Colors;
use viy_term::header::Header;
use viy_term::history::History;
use viy_term::notification::Notification;
use viy_term::plain::Plain;
use viy_term::tabtitle;
use viy_term::tui::Tui;
use viy_time::SystemTimeProvider;

use crate::Failure;
use crate::Terminal;
use crate::cli::DevArgs;
use crate::cli::DevCommand;

impl DevArgs {
    /// Whether the run takes viy's own config.
    pub fn live(&self) -> bool {
        match &self.command {
            DevCommand::Drive { live, .. } => *live,
            DevCommand::Chat { .. } | DevCommand::WithModel { .. } | DevCommand::Payload { .. } => {
                true
            }
        }
    }
}

/// What a scripted run's config starts from: rpctl's DEFAULTS and the key
/// the scenario server takes.
pub fn scripted_base() -> Config {
    let mut cfg = Config::defaults();
    cfg.set("VLLM_API_KEY", "fake-key");
    cfg
}

/// Runs the dev command with `base` as its config.
pub fn run(
    args: &DevArgs,
    paths: &Paths,
    base: Config,
    out: &mut (dyn Write + Send),
    terminal: Terminal,
) -> Result<(), Failure> {
    match &args.command {
        DevCommand::Drive {
            scenario,
            url,
            result,
            dir,
            live,
            rounds,
            abliteration_base,
        } => drive_scenario(
            scenario,
            url,
            result.as_deref(),
            dir.as_deref(),
            *live,
            rounds.as_deref(),
            abliteration_base.as_deref(),
            paths,
            base,
            out,
        ),
        DevCommand::Chat { url, dir, plain } => {
            let plain = *plain || !terminal.tty || !terminal.stdin_tty;
            chat_ui(url, dir.as_deref(), plain, paths, base, out)
        }
        DevCommand::WithModel { command } => with_model(command, paths, &base, out),
        DevCommand::Payload { dir, set } => payload(dir.as_deref(), set, paths, base, out),
    }
}

/// `viy dev payload`: the system prompt and request bodies of a chat in
/// `dir` under viy's config and `set`, for the replay benches.
fn payload(
    dir: Option<&Path>,
    set: &[String],
    paths: &Paths,
    mut cfg: Config,
    out: &mut (dyn Write + Send),
) -> Result<(), Failure> {
    for kv in set {
        let (k, v) = kv
            .split_once('=')
            .ok_or_else(|| Failure::from(format!("--set {kv}: not KEY=VALUE")))?;
        cfg.set(k, v);
    }
    let http: Arc<dyn HttpClient> =
        Arc::new(ReqwestHttp::new().map_err(|e| Failure::from(e.to_string()))?);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| Failure::from(e.to_string()))?;
    let _guard = runtime.enter();
    let start = start_dir(dir)?;
    let url = std::env::var("VLLM_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:1".into());
    let chat = chat(&cfg, &url, http, paths, &start, false)?;
    let io = |e: std::io::Error| Failure::from(e.to_string());
    for line in std::io::stdin().lines() {
        let line = line.map_err(io)?;
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(job) => payload_answer(&chat, &job),
            Err(e) => json!({"error": e.to_string()}),
        };
        writeln!(out, "{reply}").map_err(io)?;
        out.flush().map_err(io)?;
    }
    Ok(())
}

fn payload_answer(chat: &viy_agent::chat::Chat, job: &Value) -> Value {
    let msgs = job["messages"].as_array().cloned().unwrap_or_default();
    match job["op"].as_str() {
        Some("system") => json!({"system": chat.bench_system()}),
        Some("body") => match job["tools"].as_str().unwrap_or("auto") {
            "auto" => json!({"body": chat.bench_body(&msgs, viy_agent::payload::Tools::Auto)}),
            "none" => json!({"body": chat.bench_body(&msgs, viy_agent::payload::Tools::None)}),
            "omit" => json!({"body": chat.bench_body(&msgs, viy_agent::payload::Tools::Omit)}),
            other => json!({"error": format!("tools {other:?}: auto, none or omit")}),
        },
        Some("notice") => json!({"messages": viy_agent::payload::with_notice(
            &msgs,
            viy_agent::payload::TOOL_BUDGET_NOTICE
        )}),
        other => json!({"error": format!("unknown op {other:?}")}),
    }
}

/// `viy dev with-model CMD...`: CMD with the model server in its
/// environment, the pod's activity touched while it runs (a bench sends
/// requests, not chat turns, and rpctl's reaper goes by that file). The
/// key goes into CMD's environment only; nothing prints it.
fn with_model(
    command: &[std::ffi::OsString],
    paths: &Paths,
    cfg: &Config,
    out: &mut (dyn Write + Send),
) -> Result<(), Failure> {
    let http: Arc<dyn HttpClient> =
        Arc::new(ReqwestHttp::new().map_err(|e| Failure::from(e.to_string()))?);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| Failure::from(e.to_string()))?;
    let backend = Backend::resolve(cfg)?;
    let _lease = if backend == Backend::Managed {
        Some(viy_pod::rental::lease(paths, false).map_err(|e| Failure::from(e.to_string()))?)
    } else {
        None
    };
    let selected = paths.selected().map_err(|e| Failure::from(e.to_string()))?;
    let paths = &selected;
    let url = runtime.block_on(crate::exec::base_url(cfg, None, paths, &http, out))?;
    if backend.api_key(cfg).is_empty() {
        return Err(Failure::from(backend.missing_key_hint(paths)));
    }
    let (program, args) = command.split_first().ok_or("no command given")?;
    let mut child = std::process::Command::new(program)
        .args(args)
        .env("VLLM_BASE_URL", url.trim_end_matches('/'))
        .env("VLLM_API_KEY", backend.api_key(cfg))
        .env("SERVED_MODEL_NAME", backend.model_name(cfg))
        .spawn()
        .map_err(|e| Failure::from(format!("{}: {e}", program.to_string_lossy())))?;
    let status = loop {
        idle::touch(paths, &SystemTimeProvider, false);
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => std::thread::sleep(std::time::Duration::from_secs(1)),
            Err(e) => return Err(Failure::from(e.to_string())),
        }
    };
    match status.code() {
        Some(0) => Ok(()),
        Some(code) => Err(Failure::silent(code)),
        None => Err(Failure::from(format!(
            "{} was killed",
            program.to_string_lossy()
        ))),
    }
}

/// Runs the scenario with `base` under its `config`.
#[allow(clippy::too_many_arguments)]
fn drive_scenario(
    scenario: &Path,
    url: &str,
    result: Option<&Path>,
    dir: Option<&Path>,
    live: bool,
    rounds: Option<&Path>,
    abliteration: Option<&str>,
    paths: &Paths,
    base: Config,
    out: &mut (dyn Write + Send),
) -> Result<(), Failure> {
    let shown = scenario.display();
    let text = std::fs::read_to_string(scenario).map_err(|e| format!("{shown}: {e}"))?;
    let value: Value = serde_json::from_str(&text).map_err(|e| format!("{shown}: {e}"))?;
    let steps = Scenario::from_json(&value).map_err(|e| format!("{shown}: {e}"))?;
    let cfg = config(base, &value).map_err(|e| format!("{shown}: {e}"))?;
    let http: Arc<dyn HttpClient> =
        Arc::new(ReqwestHttp::new().map_err(|e| Failure::from(e.to_string()))?);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| Failure::from(e.to_string()))?;
    let (run, today, session) = runtime.block_on(async {
        let start = start_dir(dir)?;
        let mut chat = chat_with(
            &cfg,
            url,
            Arc::clone(&http),
            paths,
            &start,
            true,
            abliteration,
        )?;
        if let Some(net) = drive::scenario_web(url, &value, http).map_err(Failure::from)? {
            chat.set_web_net(net);
        }
        if !live {
            outside_files(&chat, &start)?;
        }
        if let Some(path) = rounds {
            chat.log_rounds(path)
                .map_err(|e| Failure::from(format!("{}: {e}", path.display())))?;
        }
        chat.discover_max_model_len().await;
        let today = chat.today().to_string();
        let turns = Arc::new(ChatTurns::new(chat));
        // The scenario's answers are a person's, as drive_rp's terminal.
        let mut engine = Engine::spawn_with(turns.clone(), chat_mode(&cfg), true);
        let run = drive::drive(&mut engine, &steps).await;
        let session = turns
            .with_chat(|c| c.session_id())
            .flatten()
            .map(|id| paths.sessions_dir().join(format!("{id}.jsonl")));
        Ok::<_, Failure>((run, today, session))
    })?;
    for event in &run.events {
        let line = serde_json::to_string(event).map_err(|e| Failure::from(e.to_string()))?;
        writeln!(out, "{line}").map_err(|e| Failure::from(e.to_string()))?;
    }
    if let Some(file) = result {
        write_result(file, &today, &run.asked, session.as_deref())?;
    }
    if run.problems.is_empty() {
        Ok(())
    } else {
        Err(Failure::from(run.problems.join("\n")))
    }
}

/// `viy dev chat`: the chat on `url` in the terminal UI, or in the plain
/// renderer with stdin's lines.
fn chat_ui(
    url: &str,
    dir: Option<&Path>,
    plain: bool,
    paths: &Paths,
    mut cfg: Config,
    out: &mut (dyn Write + Send),
) -> Result<(), Failure> {
    cfg.set("TOOLS_ENABLED", "0");
    let http: Arc<dyn HttpClient> =
        Arc::new(ReqwestHttp::new().map_err(|e| Failure::from(e.to_string()))?);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| Failure::from(e.to_string()))?;
    let session = runtime.block_on(async {
        let start = start_dir(dir)?;
        let mut chat = chat(&cfg, url, http, paths, &start, true)?;
        chat.discover_max_model_len().await;
        let turns = Arc::new(ChatTurns::new(chat));
        let mut engine = Engine::spawn_with(turns.clone(), chat_mode(&cfg), !plain);
        if plain {
            plain_chat(&mut engine, Vec::new(), stdin_lines(), &mut *out).await?;
        } else {
            let project = Project::find_or_init(&start, &paths.home)
                .map_err(|e| Failure::from(e.to_string()))?;
            let tab = tab_title(&cfg);
            let history = project
                .saved_history()
                .map_or_else(History::default, History::load);
            tui_chat(
                engine,
                history,
                tab,
                chat_header(&cfg),
                false,
                paths.state_dir(),
            )
            .await?;
        }
        Ok::<_, Failure>(turns.with_chat(|c| c.session_id()).flatten())
    })?;
    if let Some(id) = session {
        writeln!(out, "chat saved: {id}").map_err(|e| Failure::from(e.to_string()))?;
    }
    Ok(())
}

/// The mode a chat starts in: CHAT_MODE, else normal (rpctl's
/// `modes.get(...) or modes.DEFAULT`).
pub(crate) fn chat_mode(cfg: &Config) -> &'static Mode {
    cfg.get("CHAT_MODE")
        .and_then(modes::get)
        .unwrap_or(modes::DEFAULT)
}

/// Whether the chat sets the tab title (rp's `CHAT_TAB_TITLE`: on only
/// for `1`, its default).
pub(crate) fn tab_title(cfg: &Config) -> bool {
    cfg.get("CHAT_TAB_TITLE").unwrap_or("1") == "1"
}

/// The centipede header for the chat's transcript, with viy's version
/// and the chat's directory under the art: its ghost for `1` (viy's own
/// key, its default), the coloured art for `colour`, none for anything
/// else or when NO_COLOR is set.
pub(crate) fn chat_header(cfg: &Config) -> Option<Header> {
    let value = cfg.get("CHAT_HEADER").unwrap_or("1");
    let on = matches!(value, "1" | "colour");
    let no_color = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());
    let directory = std::env::current_dir().unwrap_or_default();
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    (on && !no_color).then(|| Header {
        colors: Colors::detect(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        directory: home_relative(&directory, home.as_deref()),
        ghost: value == "1",
        art: true,
        dissolve: 0,
    })
}

/// `directory` with the home directory written `~`, as Codex's session
/// header shows it.
pub(crate) fn home_relative(directory: &std::path::Path, home: Option<&std::path::Path>) -> String {
    match home.and_then(|h| directory.strip_prefix(h).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Some(rest) => format!("~/{}", rest.display()),
        None => directory.display().to_string(),
    }
}

/// The chat in the terminal UI, the engine's events and the UI's ops
/// passed between them by a task; with `tab`, the tab title too, and
/// `header` first in the transcript.
pub(crate) async fn tui_chat(
    mut engine: Engine,
    history: History,
    tab: bool,
    header: Option<Header>,
    desktop: bool,
    state_dir: std::path::PathBuf,
) -> Result<(), Failure> {
    let terminal = |e| Failure::from(format!("the terminal: {e}"));
    let mut tui = Tui::init().map_err(terminal)?;
    if tab {
        tui.save_title().map_err(terminal)?;
    }
    let (ops, mut ops_rx) = mpsc::unbounded_channel();
    let (events_tx, mut events) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                op = ops_rx.recv() => {
                    let Some(op) = op else { return };
                    if engine.submit(op).is_err() {
                        return;
                    }
                }
                event = engine.next_event() => {
                    let Some(event) = event else { return };
                    if events_tx.send(event).is_err() {
                        return;
                    }
                }
            }
        }
    });
    let mut app = App::new(ops, history);
    app.completion_values(crate::profile::profile_values(state_dir));
    // The popups need a desktop; the bell with "Action required" does not
    // (kb d199).
    app.notifications(move |notification| {
        if desktop {
            desktop_notify(&SystemExec, &alert(notification));
        }
    });
    if let Some(header) = header {
        app.header(header);
    }
    if tab {
        app.tab_title(tabtitle::Encoding::detect());
    }
    let result = viy_term::app::run(&mut tui, &mut app, &mut events).await;
    drop(tui);
    result.map_err(|e| Failure::from(format!("the terminal: {e}")))
}

/// The desktop popup for one of the chat's notifications: normal
/// urgency, as rp's "rp up needs an answer" (kb d186, d199).
fn alert(notification: Notification) -> Alert {
    Alert {
        title: Notification::SUMMARY.into(),
        body: notification.body(),
        urgent: false,
    }
}

/// The chat in the plain renderer: each of `lines` is sent (a slash command
/// as one), and once they have run and `lines` has ended, the chat closes.
pub(crate) async fn plain_chat(
    engine: &mut Engine,
    first: Vec<Op>,
    mut lines: mpsc::UnboundedReceiver<String>,
    out: &mut (dyn Write + Send),
) -> Result<(), Failure> {
    let failed = |e: std::io::Error| Failure::from(e.to_string());
    let mut plain = Plain::new(out);
    let mut reading = true;
    // Lines and commands sent that have not finished, `first` included.
    let mut running = 0usize;
    for op in first {
        if engine.submit(op).is_ok() {
            running += 1;
        }
    }
    // Pod commands running beside the chat (kb d041): the chat waits for
    // them, as a terminal waits for the subcommand.
    let mut pod_work = std::collections::HashSet::new();
    let mut closing = false;
    loop {
        if !reading && running == 0 && pod_work.is_empty() && !closing {
            closing = true;
            let _ = engine.submit(Op::Shutdown);
        }
        tokio::select! {
            line = lines.recv(), if reading => match line {
                Some(text) if text.trim().is_empty() => {}
                // The plain renderer's own `/exit`: no more lines.
                Some(text) if matches!(text.trim(), "/exit" | "/quit" | "/q") => reading = false,
                Some(text) => {
                    let op = if text.starts_with('/') {
                        Op::Command { text }
                    } else {
                        Op::UserTurn {
                            text,
                            images: Vec::new(),
                        }
                    };
                    if engine.submit(op).is_ok() {
                        running += 1;
                    }
                }
                None => reading = false,
            },
            event = engine.next_event() => {
                let Some(event) = event else {
                    return Ok(());
                };
                match &event.msg {
                    EventMsg::ShutdownComplete => return Ok(()),
                    EventMsg::TurnComplete(_)
                    | EventMsg::TurnAborted(_)
                    | EventMsg::TurnRefused(_)
                    | EventMsg::CommandComplete(_) => running = running.saturating_sub(1),
                    EventMsg::Background(b) => {
                        if let viy_protocol::BackgroundTask::Pod { job, .. } = b.task {
                            if matches!(
                                b.state,
                                viy_protocol::BackgroundState::Done
                                    | viy_protocol::BackgroundState::Failed
                            ) {
                                pod_work.remove(&job);
                            } else {
                                pod_work.insert(job);
                            }
                        }
                    }
                    _ => {}
                }
                if let Some(op) = plain.event(&event.msg).map_err(failed)? {
                    let _ = engine.submit(op);
                }
            }
        }
    }
}

/// Stdin's lines, read by a thread.
pub(crate) fn stdin_lines() -> mpsc::UnboundedReceiver<String> {
    let (tx, rx) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lines() {
            let Ok(line) = line else {
                return;
            };
            if tx.send(line).is_err() {
                return;
            }
        }
    });
    rx
}

/// `dir`, or the working directory.
fn start_dir(dir: Option<&Path>) -> Result<std::path::PathBuf, Failure> {
    match dir {
        Some(dir) => Ok(dir.to_path_buf()),
        None => std::env::current_dir()
            .map_err(|e| Failure::from(format!("the working directory: {e}"))),
    }
}

/// `cfg` under the scenario's `config`.
fn config(mut cfg: Config, scenario: &Value) -> Result<Config, String> {
    for (key, value) in scenario["config"].as_object().into_iter().flatten() {
        let value = value
            .as_str()
            .ok_or_else(|| format!("config {key}: not a string"))?;
        cfg.set(key, value);
    }
    // The scenario's answers are what a run hears: a CHAT_MODE from the
    // user's own config (a --live run) must not answer for them.
    if scenario["config"]["CHAT_MODE"].is_null() {
        cfg.set("CHAT_MODE", "normal");
    }
    Ok(cfg)
}

/// The chat at `url`, the backend's key and model, streaming touching the
/// activity file under `paths`, kept with the other chats when `saved`.
pub(crate) fn chat(
    cfg: &Config,
    url: &str,
    http: Arc<dyn HttpClient>,
    paths: &Paths,
    start: &Path,
    saved: bool,
) -> Result<Chat, Failure> {
    chat_with(cfg, url, http, paths, start, saved, None)
}

/// [`chat`], with abliteration.ai's API at `abliteration` (`None`: the
/// real one).
fn chat_with(
    cfg: &Config,
    url: &str,
    http: Arc<dyn HttpClient>,
    paths: &Paths,
    start: &Path,
    saved: bool,
    abliteration: Option<&str>,
) -> Result<Chat, Failure> {
    let backend = Backend::resolve(cfg)?;
    let endpoint = Endpoint {
        base: url.trim_end_matches('/').to_string(),
        key: backend.api_key(cfg).to_string(),
        backend: backend.name().to_string(),
        is_vllm: backend.is_vllm(),
        http,
    };
    let project = Project::find(start).map_err(|e| format!("{}: {e}", start.display()))?;
    let places = Places {
        workspace: viy_agent::prompt::workspace(cfg, project.root(), &paths.home),
        config_dir: paths.config_dir(),
        home: paths.home.clone(),
        project_dir: project.root().to_path_buf(),
        // rpctl's state folder: rp and viy lock each other out of a write.
        locks_dir: paths.pod_state_dir().join("locks"),
        quarantine_dir: paths.state_dir().join("quarantine"),
        sandbox_tmp_dir: paths.state_dir().join("sandbox-tmp"),
        state_dir: paths.state_dir(),
        doctrine_sources: viy_tools::doctrines::sources(
            &paths.config_dir(),
            &paths.rpctl_config_dir(),
            project.root(),
            &paths.home,
        ),
        guarded: vec![
            paths.config_dir(),
            paths.state_dir(),
            paths.data_dir(),
            paths.rpctl_config_dir(),
            // rp's, which holds the pod state until the cutover and rp's
            // own chat records after it (kb d135).
            paths.rpctl_state_dir(),
            paths.rpctl_data_dir(),
        ],
        toolbox: viy_agent::toolbox::Dirs::new(paths, &project),
        skills: viy_agent::skills::Dirs::new(paths, &project),
        sandbox_git: viy_tools::sandboxgit::Places::new(
            &paths.data_dir(),
            std::env::var_os("XDG_RUNTIME_DIR")
                .filter(|v| !v.is_empty())
                .map(std::path::PathBuf::from)
                .as_deref(),
            &paths.state_dir(),
        ),
        claude_run: None,
        viy: None,
        abliteration: abliteration.map(|base| base.trim_end_matches('/').to_string()),
    };
    let sessions = Sessions::new(paths.sessions_dir(), Arc::new(SystemTimeProvider));
    let paths = paths.clone();
    let touch = Arc::new(move || {
        if let Ok(selected) = paths.selected() {
            idle::touch(&selected, &SystemTimeProvider, false);
        }
    });
    let mut chat = Chat::new(
        cfg,
        places,
        endpoint,
        backend.model_name(cfg),
        viy_agent::prompt::today(),
        touch,
    )?;
    if saved {
        chat.use_sessions(sessions, Some(project.root().display().to_string()));
    }
    Ok(chat)
}

/// Refuses instruction files from outside `start` and the config directory.
fn outside_files(chat: &Chat, start: &Path) -> Result<(), Failure> {
    let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let (start, config_dir) = (real(start), real(&chat.places().config_dir));
    for file in chat.instructions() {
        let path = real(&file.path);
        if !path.starts_with(&start) && !path.starts_with(&config_dir) {
            return Err(Failure::from(format!(
                "an instruction file from outside the scenario would be sent: {} (run from \
                 the scenario's workspace, or give it with --dir)",
                file.path.display()
            )));
        }
    }
    Ok(())
}

/// drive_rp's `result.json`: the date and the questions asked, and the
/// session log the chat was saved to.
fn write_result(
    file: &Path,
    today: &str,
    asked: &[(String, Answer)],
    session: Option<&Path>,
) -> Result<(), Failure> {
    let asked: Vec<Value> = asked
        .iter()
        .map(|(question, answer)| {
            json!({"question": question, "answer": viy_term::question::answer_word(*answer)})
        })
        .collect();
    let text = json!({"today": today, "asked": asked, "session": session}).to_string();
    std::fs::write(file, text).map_err(|e| Failure::from(format!("{}: {e}", file.display())))
}

#[cfg(test)]
#[path = "dev_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "dev_model_tests.rs"]
mod model_tests;
