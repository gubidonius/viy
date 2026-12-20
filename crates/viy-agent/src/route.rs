//! Where the chat's turns go (kb d204, d205, d206, d210): the pod, or a
//! profile's account (`viy profile`): ChatGPT through the Codex app-server
//! ([`viy_codex`]), Claude through Claude Code run headless
//! ([`viy_claude`]), abliteration.ai's API on a pay-per-use key
//! ([`viy_abliteration`]). `/backend` picks the backend, a GPU rental's
//! pod (RunPod, Nebius) or a subscription, `/profile` the account on it
//! (kb d208), `/model` and `/effort` the account's model and how hard it
//! thinks, and `/login` signs the chat's profile in again. A subscription
//! can be picked before it has a profile: the chat is on it with none, and
//! a turn waits, with a warning, until `/profile` gives it one; an
//! abliteration.ai profile with no key waits for `/login` the same way.
//! The choice is the chat's: kept in its log, so `/resume` and `/fork` go
//! on where it was, the pod's effort included. The last one picked
//! (`/backend`, `/profile`, `/model`, `/effort`) is where a new chat
//! starts, `viy`'s first or `/new`'s, as Codex and Claude Code start one
//! on the model `/model` saved: `route.json` in the state folder keeps it.
//! Resuming a chat picks nothing. With nothing picked yet, viy opens on
//! the pod and `/new` goes where the chat it leaves went.
//!
//! Only the address changes. The system prompt, the history, the tools and
//! every safeguard are the pod's; the tools run here, as they do for the
//! pod's model. A chat on a subscription neither asks the pod before a
//! turn nor keeps it awake, and the pod commands still run the pod.

use std::path::Path;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use viy_config::accounts::Account;
use viy_config::accounts::Accounts;
use viy_config::accounts::Backend;
use viy_config::accounts::valid_email;
use viy_http::HttpClient;
use viy_protocol::Answer;
use viy_protocol::EffortChangedEvent;
use viy_protocol::EventMsg;
use viy_protocol::NoticeLevel;
use viy_protocol::Question;
use viy_protocol::SecretAsk;
use viy_reply::Catalog;
use viy_reply::Model;

use super::Chat;
use super::Touch;
use super::consult::Group;
use super::lock;
use super::notice;
use crate::engine::TurnContext;
use crate::sessions::Route;
use crate::stream::Endpoint;

pub const POD: &str = "pod";

/// What `/backend` offers (kb d208): a GPU rental's pod, the rental
/// machine-wide (`viy provider`), or a subscription.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Choice {
    Pod(&'static str),
    Sub(Backend),
}

impl Choice {
    /// Every one, in the order `/backend` lists them.
    fn all() -> Vec<Self> {
        viy_config::Rental::NAMES
            .into_iter()
            .map(Self::Pod)
            .chain(Backend::ALL.into_iter().map(Self::Sub))
            .collect()
    }

    fn name(self) -> &'static str {
        match self {
            Self::Pod(rental) => rental,
            Self::Sub(backend) => backend.name(),
        }
    }

    fn parse(arg: &str) -> Option<Self> {
        Self::all()
            .into_iter()
            .find(|c| c.name().eq_ignore_ascii_case(arg))
    }
}

/// `runpod, nebius, chatgpt, claude or abliteration`.
fn choice_names() -> String {
    let names: Vec<&str> = Choice::all().into_iter().map(Choice::name).collect();
    match names.split_last() {
        Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
        None => String::new(),
    }
}

/// The pod's efforts (`/effort` on the pod).
const POD_EFFORTS: [&str; 3] = ["xhigh", "medium", "low"];

/// The last route picked, in viy's state folder: where new chats start.
pub const PICK_FILE: &str = "route.json";

/// A profile's client: where the chat's requests go, and the models it
/// offers. One per chat, for the account last used; its Codex app-server
/// or Claude Code processes live as long as it does.
#[derive(Clone)]
pub(crate) enum Sub {
    Chatgpt(Arc<viy_codex::Subscription>),
    Claude(Arc<viy_claude::Subscription>),
    Abliteration(Arc<viy_abliteration::Api>, viy_abliteration::Home),
}

/// How long abliteration.ai's model list is kept before it is asked
/// again, as Codex's is.
const ABLITERATION_CATALOG_AGE: Duration = Duration::from_secs(24 * 3600);

/// How long `/backend` and `/profile` wait for an abliteration.ai balance.
const BALANCE_WAIT: Duration = Duration::from_secs(5);

impl Sub {
    fn http(&self) -> Arc<dyn HttpClient> {
        match self {
            Self::Chatgpt(sub) => Arc::clone(sub) as Arc<dyn HttpClient>,
            Self::Claude(sub) => Arc::clone(sub) as Arc<dyn HttpClient>,
            Self::Abliteration(api, _) => Arc::clone(api) as Arc<dyn HttpClient>,
        }
    }

    fn base(&self) -> String {
        match self {
            Self::Chatgpt(_) => viy_codex::BASE.into(),
            Self::Claude(_) => viy_claude::BASE.into(),
            Self::Abliteration(api, _) => api.base().into(),
        }
    }

    async fn models(&self) -> Result<Catalog, String> {
        match self {
            Self::Chatgpt(sub) => sub.models().await,
            Self::Claude(_) => Ok(viy_claude::catalog()),
            Self::Abliteration(api, home) => abliteration_models(api, home).await,
        }
    }
}

/// abliteration.ai's models: the list the profile's home keeps while it is
/// a day old at most, else the API's (not billed), kept for next time;
/// when the API cannot be asked, the list kept, however old.
async fn abliteration_models(
    api: &viy_abliteration::Api,
    home: &viy_abliteration::Home,
) -> Result<Catalog, String> {
    let file = home.catalog_file();
    let kept = || {
        let bytes = std::fs::read(&file).ok()?;
        viy_abliteration::parse(&serde_json::from_slice(&bytes).ok()?)
    };
    let fresh = std::fs::metadata(&file)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age < ABLITERATION_CATALOG_AGE);
    if fresh && let Some(catalog) = kept() {
        return Ok(catalog);
    }
    match api.models().await.map_err(|f| f.message) {
        Ok(list) => {
            let catalog = viy_abliteration::parse(&list).ok_or("abliteration.ai lists no model")?;
            let _ = viy_config::atomic::write_atomically(&file, &format!("{list}\n"));
            Ok(catalog)
        }
        Err(why) => kept().ok_or(why),
    }
}

/// abliteration.ai keeps this many images in a request's history at most
/// (its images page): earlier ones go as `[image]` text.
const ABLITERATION_IMAGES: usize = 4;

/// This program, which Claude Code starts as the tool relay (`viy
/// relay`). A viy installed again while the chat runs is the same path.
fn this_program() -> Result<PathBuf, String> {
    let path = std::env::current_exe().map_err(|e| format!("where viy is: {e}"))?;
    Ok(path
        .to_str()
        .and_then(|p| p.strip_suffix(" (deleted)"))
        .map_or(path.clone(), PathBuf::from))
}

/// What the pod route had when the chat left it for a subscription.
pub(crate) struct PodSide {
    endpoint: Endpoint,
    model: String,
    effort: String,
    is_vllm: bool,
    touch: Touch,
    /// The pod's context window as last known: the gauge's until the pod
    /// is asked again.
    window: u64,
    /// The pod's reply budget and the images its requests carry.
    max_tokens: i64,
    max_images: usize,
}

impl Chat {
    /// Whether the turns go to a subscription, not the pod.
    pub fn on_subscription(&self) -> bool {
        self.pod_side.is_some()
    }

    /// The account the turns go to, when not the pod.
    pub fn account(&self) -> Option<&Account> {
        self.account.as_ref().filter(|_| self.on_subscription())
    }

    /// The subscription the turns go to, with a profile or without one
    /// yet; `None` on the pod.
    pub fn sub_backend(&self) -> Option<Backend> {
        self.account()
            .map(|a| a.backend)
            .or(self.bare.filter(|_| self.on_subscription()))
    }

    /// Why a turn cannot go now: the chat is on a subscription with no
    /// profile, or on one that is no longer a profile (kb d208). Said
    /// instead, the line given back.
    pub fn missing_profile(&self) -> Option<String> {
        let backend = self.sub_backend()?;
        let Some(account) = self.account() else {
            return Some(format!(
                "not sent: no {} profile on this chat: /profile add <email> adds one, \
                 /profile picks one (/backend picks another backend)",
                backend.title()
            ));
        };
        let gone = self
            .accounts()
            .is_ok_and(|accounts| accounts.get(backend, &account.email).is_none());
        gone.then(|| {
            format!(
                "not sent: {} is no longer a profile (viy profile lists them): /profile picks \
                 another, /profile add <email> adds one",
                account.id()
            )
        })
    }

    /// Why a turn cannot go to the chat's profile although it has one: an
    /// abliteration.ai profile whose home holds no API key. Said instead,
    /// the line given back.
    pub fn missing_key(&self) -> Option<String> {
        let account = self.account()?;
        self.keyless(account).map(|why| format!("not sent: {why}"))
    }

    /// `abliteration me@a.com has no API key: /login gives it one` when
    /// `account` is a key and its home holds none: never given, forgotten,
    /// or kept with tok by viy 0.3.x, which is none now.
    fn keyless(&self, account: &Account) -> Option<String> {
        if !account.backend.takes_a_key() {
            return None;
        }
        let dir = Accounts::home_in(&self.places.state_dir, account);
        let lacks = match viy_abliteration::Home::new(dir).has_key() {
            Ok(true) => return None,
            Ok(false) => "has no API key".to_string(),
            Err(e) => format!("has no API key that can be read ({e})"),
        };
        let id = account.id();
        Some(format!(
            "{id} {lacks}: {} gives it one",
            self.sign_in_hint(&id)
        ))
    }

    /// What signs the profile `id` in again: `/login` in a chat, `viy
    /// profile login <id>` for `viy exec`, which takes no slash commands.
    fn sign_in_hint(&self, id: &str) -> String {
        if self.end_reason == "exec" {
            format!("viy profile login {id}")
        } else {
            "/login".into()
        }
    }

    /// Where the turns go, as the log keeps it.
    pub fn route(&self) -> Route {
        match (self.account(), self.sub_backend()) {
            (Some(account), _) => Route {
                backend: account.backend.name().into(),
                profile: Some(account.email.clone()),
                model: Some(self.settings.model.clone()),
                effort: Some(self.settings.reasoning_effort.clone()),
            },
            (None, Some(backend)) => Route {
                backend: backend.name().into(),
                profile: None,
                model: None,
                effort: None,
            },
            (None, None) => Route {
                backend: POD.into(),
                profile: None,
                model: None,
                effort: Some(self.settings.reasoning_effort.clone()),
            },
        }
    }

    /// The file that keeps the last route picked, for new chats.
    fn pick_file(&self) -> PathBuf {
        self.places.state_dir.join(PICK_FILE)
    }

    /// The route the user picked last, in this chat or another; `None`
    /// before the first pick, or when the file cannot be read.
    fn last_pick(&self) -> Option<Route> {
        let bytes = std::fs::read(self.pick_file()).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    /// Keeps the chat's route as the one new chats start on: the user
    /// picked it.
    fn keep_pick(&self, ctx: &TurnContext) {
        let kept = serde_json::to_string(&self.route())
            .map_err(std::io::Error::other)
            .and_then(|text| {
                viy_config::atomic::write_atomically(&self.pick_file(), &format!("{text}\n"))
            });
        if let Err(e) = kept {
            notice(
                ctx,
                NoticeLevel::Warn,
                "backend",
                format!("not kept for new chats: {e}"),
            );
        }
    }

    /// Writes the route into the chat's log and keeps it for new chats.
    fn save_pick(&mut self, ctx: &TurnContext) {
        self.save_route(ctx);
        self.keep_pick(ctx);
    }

    /// Puts a new chat where the user last picked; true when there was a
    /// pick to go to. A pick that cannot be gone to leaves the chat on the
    /// pod, with a note.
    pub(crate) fn take_last_pick(&mut self) -> bool {
        let Some(route) = self.last_pick() else {
            return false;
        };
        self.go_to(Some(&route), "new chats go to", "this one is on the pod");
        true
    }

    /// `viy` (or `viy chat`) opening: the new chat starts where the user
    /// last picked, and its log keeps that route.
    pub fn open_where_last_picked(&mut self) {
        if self.take_last_pick() {
            let route = self.route();
            if let Some(log) = lock(&self.session).as_mut() {
                let _ = log.set_route(route);
            }
        }
    }

    /// The GPU rental the pod commands use now, machine-wide.
    fn rental(&self) -> &'static str {
        viy_config::Rental::load_in(&self.places.config_dir)
            .map_or("runpod", |rental| rental.name())
    }

    fn accounts(&self) -> Result<Accounts, String> {
        Accounts::load(&self.places.state_dir).map_err(|e| e.to_string())
    }

    /// The program CODEX_BIN or CLAUDE_BIN names.
    fn program(&self, key: &str, default: &str) -> String {
        self.cfg
            .get(key)
            .map(str::trim)
            .filter(|b| !b.is_empty())
            .unwrap_or(default)
            .to_string()
    }

    /// The pod's HTTP client: the one abliteration.ai's requests go out
    /// through.
    fn network(&self) -> Arc<dyn HttpClient> {
        let pod = self
            .pod_side
            .as_ref()
            .map_or(&self.endpoint, |p| &p.endpoint);
        Arc::clone(&pod.http)
    }

    /// The account's client, made at first use; it stays while the chat
    /// lives or until it changes account.
    fn subscription(&mut self, account: &Account) -> Result<Sub, String> {
        let id = account.id();
        if let Some((now, sub)) = &self.subscription
            && *now == id
        {
            return Ok(sub.clone());
        }
        let dir = Accounts::home_in(&self.places.state_dir, account);
        let sub = match account.backend {
            Backend::Chatgpt => {
                let home = viy_codex::Home::new(dir, self.program("CODEX_BIN", "codex"));
                let sign_in = self.sign_in_hint(&id);
                Sub::Chatgpt(Arc::new(viy_codex::Subscription::for_account(
                    home, sign_in,
                )))
            }
            Backend::Claude => {
                let home = viy_claude::Home::new(dir, self.program("CLAUDE_BIN", "claude"));
                let run = match &self.places.claude_run {
                    Some(dir) => viy_claude::Run::new(dir),
                    None => viy_claude::Run::for_user()
                        .map_err(|e| format!("the folder Claude Code runs in: {e}"))?,
                };
                let relay = viy_claude::Relay {
                    program: this_program()?,
                    args: vec!["relay".into()],
                };
                Sub::Claude(Arc::new(viy_claude::Subscription::new(
                    home,
                    run,
                    relay,
                    self.sign_in_hint(&id),
                )))
            }
            Backend::Abliteration => {
                let home = viy_abliteration::Home::new(dir);
                let keys = home.clone();
                let base = self
                    .places
                    .abliteration
                    .clone()
                    .unwrap_or_else(|| viy_abliteration::BASE.into());
                let api = viy_abliteration::Api::new(
                    self.network(),
                    base,
                    Arc::new(move || keys.key()),
                    self.sign_in_hint(&id),
                );
                Sub::Abliteration(Arc::new(api), home)
            }
        };
        self.subscription = Some((id, sub.clone()));
        Ok(sub)
    }

    /// What the account offers: Codex's model list, fetched once a day,
    /// Claude Code's models, or abliteration.ai's list, fetched once a day.
    async fn models(&mut self, ctx: &TurnContext, account: &Account) -> Option<Catalog> {
        let listed = match self.subscription(account) {
            Ok(sub) => sub.models().await,
            Err(why) => Err(why),
        };
        match listed {
            Ok(catalog) => Some(catalog),
            Err(why) => {
                notice(ctx, NoticeLevel::Warn, account.backend.name(), why);
                None
            }
        }
    }

    /// Sends the turns to `account`'s `model` at `effort`; `known` is the
    /// catalog's row for it, when there is one: its context (else the
    /// first turn asks), whether it reads images, its longest reply.
    pub(crate) fn use_account(
        &mut self,
        account: &Account,
        model: &str,
        effort: &str,
        known: Option<&Model>,
    ) -> Result<(), String> {
        let sub = self.subscription(account)?;
        self.leave_pod(Endpoint {
            base: sub.base(),
            key: String::new(),
            backend: account.backend.name().into(),
            is_vllm: false,
            http: sub.http(),
        });
        self.account = Some(account.clone());
        self.bare = None;
        self.settings.model = model.to_string();
        self.settings.reasoning_effort = effort.to_string();
        self.limit_replies(account.backend, known);
        self.server_changed();
        if let Some(window) = known.and_then(|m| m.context_window) {
            self.max_model_len = window;
            self.discovered = true;
        }
        Ok(())
    }

    /// Puts the chat on `backend` with no profile yet (kb d208): nothing
    /// is sent until `/profile` gives it one ([`Self::missing_profile`]).
    pub(crate) fn use_backend(&mut self, backend: Backend) {
        let http = self.network();
        self.leave_pod(Endpoint {
            base: String::new(),
            key: String::new(),
            backend: backend.name().into(),
            is_vllm: false,
            http,
        });
        self.account = None;
        self.bare = Some(backend);
        self.server_changed();
    }

    /// Sends the requests to `endpoint`, keeping the pod's side to go back
    /// to when the chat is still on the pod.
    fn leave_pod(&mut self, endpoint: Endpoint) {
        if self.pod_side.is_none() {
            let quiet: Touch = Arc::new(|| {});
            self.pod_side = Some(PodSide {
                endpoint: std::mem::replace(&mut self.endpoint, endpoint),
                model: self.settings.model.clone(),
                effort: self.settings.reasoning_effort.clone(),
                is_vllm: self.settings.is_vllm,
                touch: std::mem::replace(&mut self.touch, quiet),
                window: self.max_model_len,
                max_tokens: self.settings.max_tokens,
                max_images: self.settings.max_images,
            });
            self.settings.is_vllm = false;
            self.settings.effort_field = true;
            self.on_subscription_flag.store(true, Ordering::SeqCst);
        } else {
            self.endpoint = endpoint;
        }
    }

    /// The reply budget and the images of requests to `model` on
    /// `backend` (kb d210): where the backend says how long a reply may
    /// be (abliteration.ai), an eighth of the window at most, which leaves
    /// the rest to the history; elsewhere the pod's, which the
    /// subscription routes do not read. A model that does not read images
    /// gets none, and abliteration.ai takes four.
    fn limit_replies(&mut self, backend: Backend, model: Option<&Model>) {
        let Some(pod) = self.pod_side.as_ref() else {
            return;
        };
        self.settings.max_tokens = model
            .and_then(|m| {
                let window = m.context_window.unwrap_or(u64::MAX);
                m.max_output.map(|out| out.min(window / 8))
            })
            .and_then(|n| i64::try_from(n).ok())
            .unwrap_or(pod.max_tokens);
        self.settings.least_effort = if backend == Backend::Abliteration {
            "none"
        } else {
            crate::payload::LEAST_EFFORT
        };
        self.settings.max_images = if model.is_some_and(|m| !m.images) {
            0
        } else if backend == Backend::Abliteration {
            pod.max_images.min(ABLITERATION_IMAGES)
        } else {
            pod.max_images
        };
    }

    /// Sends the turns to the pod again, as they went before; the next
    /// turn asks it for its address and context, and until then the
    /// gauge shows the context it had.
    pub(crate) fn use_pod(&mut self) {
        self.bare = None;
        let Some(pod) = self.pod_side.take() else {
            return;
        };
        self.endpoint = pod.endpoint;
        self.settings.model = pod.model;
        self.settings.reasoning_effort = pod.effort;
        self.settings.is_vllm = pod.is_vllm;
        self.settings.effort_field = false;
        self.settings.least_effort = crate::payload::LEAST_EFFORT;
        self.settings.max_tokens = pod.max_tokens;
        self.settings.max_images = pod.max_images;
        self.touch = pod.touch;
        self.on_subscription_flag.store(false, Ordering::SeqCst);
        self.server_changed();
        self.max_model_len = pod.window;
    }

    /// `model` on `account` as far as is known without asking anyone:
    /// Claude Code's catalog, or the model list the ChatGPT or
    /// abliteration.ai profile's home keeps, however old (a resumed chat's
    /// gauge).
    fn known_model(&self, account: &Account, model: &str) -> Option<Model> {
        let dir = Accounts::home_in(&self.places.state_dir, account);
        let catalog = match account.backend {
            Backend::Claude => viy_claude::catalog(),
            Backend::Chatgpt => {
                let home = viy_codex::Home::new(dir, self.program("CODEX_BIN", "codex"));
                let bytes = std::fs::read(home.catalog_file()).ok()?;
                viy_codex::catalog::parse(&serde_json::from_slice(&bytes).ok()?)?
            }
            Backend::Abliteration => {
                let home = viy_abliteration::Home::new(dir);
                let bytes = std::fs::read(home.catalog_file()).ok()?;
                viy_abliteration::parse(&serde_json::from_slice(&bytes).ok()?)?
            }
        };
        catalog.get(model)
    }

    /// Goes where a resumed chat's log says its turns went: its profile's
    /// email, or the backend's default for a log from before profiles were
    /// their emails (kb d207); a subscription with no profile, as it was
    /// left (kb d208); the pod, at the effort it was left on. A profile
    /// that is gone leaves the chat on the pod, with a note to say so.
    pub(crate) fn follow_route(&mut self, route: Option<&Route>) {
        self.go_to(route, "this chat went to", "it is on the pod");
    }

    /// [`Self::follow_route`], its notes saying `went` the profile that
    /// cannot be gone to, and `now` that the chat is on the pod.
    fn go_to(&mut self, route: Option<&Route>, went: &str, now: &str) {
        self.route_note = None;
        if let Some(Route {
            backend,
            profile: None,
            model: None,
            ..
        }) = route
            && let Some(backend) = Backend::parse(backend)
        {
            return self.use_backend(backend);
        }
        let Some(Route {
            backend,
            profile,
            model: Some(model),
            effort,
        }) = route
        else {
            self.use_pod();
            if let Some(effort) = route
                .filter(|r| r.backend == POD)
                .and_then(|r| r.effort.as_deref())
                .filter(|e| POD_EFFORTS.contains(e))
            {
                self.settings.reasoning_effort = effort.to_string();
            }
            return;
        };
        let Some(wanted) = Backend::parse(backend) else {
            return self.use_pod();
        };
        let email = profile.as_deref().filter(|p| p.contains('@'));
        let found = self.accounts().ok().and_then(|accounts| match email {
            Some(email) => accounts.get(wanted, email).cloned(),
            None => accounts.default_for(wanted).cloned(),
        });
        let Some(account) = found else {
            self.use_pod();
            let was = email.map_or_else(
                || wanted.title().to_string(),
                |email| format!("{} {email}", wanted.name()),
            );
            self.route_note = Some(format!(
                "{went} {was}, which is not a profile now: {now} (/backend picks another)"
            ));
            return;
        };
        let effort = effort
            .clone()
            .unwrap_or_else(|| self.settings.reasoning_effort.clone());
        let known = self.known_model(&account, model);
        if let Err(why) = self.use_account(&account, model, &effort, known.as_ref()) {
            self.use_pod();
            self.route_note = Some(format!(
                "{went} {}, which cannot be reached ({why}): {now} (/backend picks another)",
                account.id()
            ));
            return;
        }
        self.route_note = self
            .keyless(&account)
            .map(|why| format!("{why} (nothing is sent until it has one)"));
    }

    /// Says, once, that a resumed chat's profile was gone, or has no key.
    pub(crate) fn say_route_note(&mut self, ctx: &TurnContext) {
        if let Some(note) = self.route_note.take() {
            notice(ctx, NoticeLevel::Warn, "backend", note);
        }
    }

    /// Writes the route into the chat's log.
    fn save_route(&mut self, ctx: &TurnContext) {
        let route = self.route();
        let saved = lock(&self.session).as_mut().map(|log| log.set_route(route));
        if let Some(Err(e)) = saved {
            notice(
                ctx,
                NoticeLevel::Error,
                "autosave_failed",
                format!("[autosave failed: {e}]"),
            );
        }
    }

    /// Tells the footer the effort, and the backend, profile and model
    /// when the turns go to a subscription.
    pub(crate) fn announce_effort(&self, ctx: &TurnContext) {
        let account = self.account();
        ctx.emit(EventMsg::EffortChanged(EffortChangedEvent {
            effort: self.settings.reasoning_effort.clone(),
            backend: self.sub_backend().map(|b| b.name().to_string()),
            profile: account.map(|a| a.email.clone()),
            model: account.map(|_| self.settings.model.clone()),
        }));
    }

    /// The profile `/backend <backend>` takes (kb d208): the one the chat
    /// is on when it is on that backend, else the backend's default.
    fn profile_for(&self, accounts: &Accounts, backend: Backend) -> Option<Account> {
        self.account()
            .filter(|now| now.backend == backend)
            .and_then(|now| accounts.get(backend, &now.email))
            .or_else(|| accounts.default_for(backend))
            .cloned()
    }

    /// `/backend [runpod|nebius|chatgpt|claude|abliteration]` (kb d208,
    /// d210); without one, a pick of all of them, the pods marked. A
    /// rental's pod puts the chat on the pod, and a rental other than the
    /// machine's starts `/provider <rental>`, which may ask to stop the
    /// pod on the other one. A subscription takes its profile as
    /// [`Self::profile_for`] says, or puts the chat on it with none.
    pub(crate) async fn backend_command(&mut self, ctx: &TurnContext, arg: &str) {
        let say = |text: String| notice(ctx, NoticeLevel::Info, "backend", text);
        let warn = |text: String| notice(ctx, NoticeLevel::Warn, "backend", text);
        let accounts = match self.accounts() {
            Ok(accounts) => accounts,
            Err(why) => return warn(why),
        };
        let rental = self.rental();
        let choice = if arg.is_empty() {
            let pod_model = self
                .pod_side
                .as_ref()
                .map_or(self.settings.model.as_str(), |p| p.model.as_str());
            let choices = Choice::all();
            let width = choices.iter().map(|c| c.name().len()).max().unwrap_or(0);
            let options = choices
                .iter()
                .map(|&c| {
                    let what = match c {
                        Choice::Pod(_) => format!("pod: {pod_model}"),
                        Choice::Sub(b) => match self.profile_for(&accounts, b) {
                            None => "no profile yet (/profile add <email> once on it)".into(),
                            Some(a) => {
                                let mut line = a.email.clone();
                                if let Some(plan) = &a.plan {
                                    line.push_str(&format!(" ({plan})"));
                                }
                                let more = accounts.on(b).count().saturating_sub(1);
                                if more > 0 {
                                    line.push_str(&format!(", {more} more (/profile)"));
                                }
                                line
                            }
                        },
                    };
                    format!("{:<width$}  {what}", c.name())
                })
                .collect();
            let now = match self.sub_backend() {
                Some(b) => Choice::Sub(b),
                None => Choice::Pod(rental),
            };
            let at = choices.iter().position(|c| *c == now).unwrap_or(0);
            let at = u32::try_from(at).unwrap_or(0);
            match ctx
                .ask(&Question::pick("send the turns where?", options, at))
                .await
            {
                Answer::Pick(n) => match choices.get(n as usize) {
                    Some(c) => *c,
                    None => return,
                },
                _ => return,
            }
        } else {
            match Choice::parse(arg) {
                Some(c) => c,
                None => {
                    return warn(format!(
                        "{arg}: a backend is {} (/profile <email> picks the account)",
                        choice_names()
                    ));
                }
            }
        };
        let backend = match choice {
            Choice::Pod(wanted) => {
                if self.on_subscription() {
                    self.use_pod();
                    self.refresh_gauge_limits(ctx);
                }
                self.save_pick(ctx);
                self.announce_effort(ctx);
                say(format!(
                    "backend {wanted} (pod): {}, effort {}",
                    self.settings.model, self.settings.reasoning_effort
                ));
                if wanted != rental {
                    say(format!(
                        "the pod commands go from {rental} to {wanted}: /provider {wanted}"
                    ));
                    self.rental_wanted = Some(wanted);
                }
                return;
            }
            Choice::Sub(backend) => backend,
        };
        match self.profile_for(&accounts, backend) {
            Some(account) => {
                if self.switch_to(ctx, "backend", &account).await {
                    self.keep_pick(ctx);
                }
            }
            None => {
                self.use_backend(backend);
                self.refresh_gauge_limits(ctx);
                self.save_pick(ctx);
                self.announce_effort(ctx);
                warn(format!(
                    "backend {}: no profile yet: /profile add <email> {} (nothing is sent \
                     until it has one)",
                    backend.name(),
                    if backend.takes_a_key() {
                        "adds one with its API key"
                    } else {
                        "signs one in"
                    }
                ));
            }
        }
    }

    /// What `/model` and `/effort` say on a subscription with no profile
    /// yet: the model list is the profile's.
    pub(crate) fn no_profile_yet(&self) -> Option<String> {
        let backend = self.sub_backend().filter(|_| self.account().is_none())?;
        Some(format!(
            "no {} profile on this chat yet: /profile add <email> adds one",
            backend.title()
        ))
    }

    /// The rental `/backend` picked that the machine is not on: the chat's
    /// engine starts `/provider <rental>` for it, as typed.
    pub fn take_rental_wanted(&mut self) -> Option<&'static str> {
        self.rental_wanted.take()
    }

    /// `/profile [<email>|add <email>]` (kb d208): the account the turns go
    /// to on the chat's backend; without one, a pick. `add` signs one in
    /// and goes to it. The pod has no profiles.
    pub(crate) async fn profile_command(&mut self, ctx: &TurnContext, arg: &str) {
        let warn = |text: String| notice(ctx, NoticeLevel::Warn, "profile", text);
        let Some(backend) = self.sub_backend() else {
            return notice(
                ctx,
                NoticeLevel::Info,
                "profile",
                "/profile picks a profile's account: /backend chatgpt, claude or abliteration \
                 first (a pod has none)",
            );
        };
        let now = self.account().cloned();
        if let Some(rest) = arg.strip_prefix("add")
            && (rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            return self.add_profile(ctx, backend, rest.trim()).await;
        }
        let accounts = match self.accounts() {
            Ok(accounts) => accounts,
            Err(why) => return warn(why),
        };
        let account = if arg.is_empty() {
            let mine: Vec<Account> = accounts.on(backend).cloned().collect();
            if mine.is_empty() {
                return warn(format!(
                    "no {} profile yet: /profile add <email> {}",
                    backend.title(),
                    if backend.takes_a_key() {
                        "adds one with its API key"
                    } else {
                        "signs one in"
                    }
                ));
            }
            let options = mine
                .iter()
                .map(|a| match &a.plan {
                    Some(plan) => format!("{} ({plan})", a.email),
                    None => a.email.clone(),
                })
                .collect();
            let at = now
                .and_then(|now| mine.iter().position(|a| a.is(backend, &now.email)))
                .unwrap_or(0);
            let question = Question::pick(
                format!(
                    "which {} profile? (/profile add <email> signs in another)",
                    backend.title()
                ),
                options,
                u32::try_from(at).unwrap_or(0),
            );
            match ctx.ask(&question).await {
                Answer::Pick(n) => match mine.get(n as usize) {
                    Some(a) => a.clone(),
                    None => return,
                },
                _ => return,
            }
        } else {
            match accounts.get(backend, arg) {
                Some(a) => a.clone(),
                None => {
                    let email = arg.to_lowercase();
                    return warn(format!(
                        "no {} profile {email}: /profile add {email} signs it in",
                        backend.title()
                    ));
                }
            }
        };
        if self.switch_to(ctx, "profile", &account).await {
            self.keep_pick(ctx);
        }
    }

    /// `/profile add <email>` (kb d208, d210): `viy profile add <backend>
    /// <email>` as at the terminal, what it says shown as it says it, what
    /// it asks for hidden (abliteration.ai's API key) asked in the chat's
    /// hidden-input box; once the account is signed
    /// in, the turns go to it. Esc stops it.
    async fn add_profile(&mut self, ctx: &TurnContext, backend: Backend, email: &str) {
        let warn = |text: String| notice(ctx, NoticeLevel::Warn, "profile", text);
        if email.is_empty() {
            return warn("usage: /profile add <email>".into());
        }
        let email = match valid_email(email) {
            Ok(email) => email,
            Err(why) => return warn(why),
        };
        let program = match self.viy_program() {
            Ok(program) => program,
            Err(why) => return warn(why),
        };
        let id = format!("{} {email}", backend.name());
        let doing = if backend.takes_a_key() {
            format!("adding {id}: the box below asks for its API key (Esc stops it)")
        } else {
            format!("signing in {id}: the browser opens (Esc stops it)")
        };
        notice(ctx, NoticeLevel::Info, "profile", doing);
        let args = ["profile", "add", backend.name(), &email, "--in-chat"];
        match run_sign_in(ctx, &program, &args, backend.takes_a_key()).await {
            Ok(true) => {}
            Ok(false) if backend.takes_a_key() => {
                return warn(format!("{id} was not added: the chat stays where it was"));
            }
            Ok(false) => {
                return warn(format!(
                    "{id} is not signed in: the chat stays where it was"
                ));
            }
            Err(why) => return warn(why),
        }
        let added = self
            .accounts()
            .map(|accounts| accounts.get(backend, &email).cloned());
        match added {
            Ok(Some(account)) => {
                if self.switch_to(ctx, "profile", &account).await {
                    self.keep_pick(ctx);
                }
            }
            Ok(None) => warn(format!(
                "{id} is not a profile after all: viy profile lists them"
            )),
            Err(why) => warn(why),
        }
    }

    /// `/login`: signs the chat's profile in again, as `viy profile login
    /// <backend> <email>` does at the terminal, run as `/profile add` runs
    /// `viy profile add`: on abliteration.ai a new API key, asked in the
    /// hidden-input box, checked and kept; on ChatGPT and Claude the
    /// browser's sign-in. The profile's client is made again, so the next
    /// turn goes with the new key or sign-in. Esc stops it.
    pub(crate) async fn login_command(&mut self, ctx: &TurnContext, arg: &str) {
        let warn = |text: String| notice(ctx, NoticeLevel::Warn, "login", text);
        if !arg.is_empty() {
            return warn(
                "usage: /login (it signs in the chat's profile; /profile picks another)".into(),
            );
        }
        let Some(backend) = self.sub_backend() else {
            return notice(
                ctx,
                NoticeLevel::Info,
                "login",
                "/login signs in again the profile a chat on a subscription is on; the pod needs \
                 no sign-in (/backend chatgpt, claude or abliteration first)",
            );
        };
        if let Some(why) = self.missing_profile() {
            return warn(why.replacen("not sent", "/login", 1));
        }
        let Some(account) = self.account().cloned() else {
            return;
        };
        let program = match self.viy_program() {
            Ok(program) => program,
            Err(why) => return warn(why),
        };
        let id = account.id();
        let doing = if backend.takes_a_key() {
            format!("a new API key for {id}: the box below asks for it (Esc stops it)")
        } else {
            format!("signing in {id} again: the browser opens (Esc stops it)")
        };
        notice(ctx, NoticeLevel::Info, "login", doing);
        let args = [
            "profile",
            "login",
            backend.name(),
            &account.email,
            "--in-chat",
        ];
        match run_sign_in(ctx, &program, &args, backend.takes_a_key()).await {
            Ok(true) => {}
            Ok(false) if backend.takes_a_key() => {
                return warn(format!("{id} was given no new key"));
            }
            Ok(false) => return warn(format!("{id} is not signed in again")),
            Err(why) => return warn(why),
        }
        // The client holds the old key or sign-in: the next one reads the
        // new. Signing in again picks nothing: new chats start where they
        // did.
        self.subscription = None;
        self.switch_to(ctx, "login", &account).await;
    }

    /// The viy that `/profile add` and `/login` run: this one, or a test's.
    fn viy_program(&self) -> Result<PathBuf, String> {
        match &self.places.viy {
            Some(program) => Ok(program.clone()),
            None => this_program(),
        }
    }

    /// Sends the turns to `account`, as `what` (`/backend`, `/profile`,
    /// `/login`) asked: with the chat's model when it stays on the same
    /// backend and the account offers it, else the account's default. An
    /// abliteration.ai profile without a key is gone to all the same, from
    /// the model list its home keeps, with a warning: its turns wait for
    /// `/login`. True when the turns go to `account` now.
    async fn switch_to(&mut self, ctx: &TurnContext, what: &str, account: &Account) -> bool {
        let keyless = self.keyless(account);
        let listed = match self.subscription(account) {
            Ok(sub) => sub.models().await,
            Err(why) => Err(why),
        };
        let catalog = match listed {
            Ok(catalog) => catalog,
            Err(why) => {
                // No key, and no list kept to go to it with: only the
                // terminal can give it one.
                let why = match keyless {
                    Some(_) => format!(
                        "{} has no API key: viy profile login {0} gives it one, at a terminal \
                         (this chat stays where it was)",
                        account.id()
                    ),
                    None => why,
                };
                notice(ctx, NoticeLevel::Warn, account.backend.name(), why);
                return false;
            }
        };
        let same = self.account().is_some_and(|a| a.backend == account.backend);
        let current = same.then(|| catalog.get(&self.settings.model)).flatten();
        let Some(model) = current.or_else(|| catalog.default_model().cloned()) else {
            notice(
                ctx,
                NoticeLevel::Warn,
                account.backend.name(),
                format!("{} offers no model", account.backend.title()),
            );
            return false;
        };
        let effort = model
            .effort_for(&self.settings.reasoning_effort)
            .unwrap_or_else(|| self.settings.reasoning_effort.clone());
        if let Err(why) = self.use_account(account, &model.slug, &effort, Some(&model)) {
            notice(ctx, NoticeLevel::Warn, account.backend.name(), why);
            return false;
        }
        self.refresh_gauge_limits(ctx);
        self.save_route(ctx);
        self.announce_effort(ctx);
        let hint = if what == "backend" {
            " (/profile, /model, /effort; /backend picks another)"
        } else {
            ""
        };
        let left = self.balance().await.unwrap_or_default();
        notice(
            ctx,
            NoticeLevel::Info,
            what,
            format!(
                "{what} {}: {} ({}), effort {effort}{left}{hint}",
                account.id(),
                model.name,
                model.slug
            ),
        );
        if let Some(why) = keyless {
            notice(
                ctx,
                NoticeLevel::Warn,
                what,
                format!("{why} (nothing is sent until it has one)"),
            );
        }
        true
    }

    /// `, $10.92 left` on abliteration.ai, whose turns are paid from a
    /// balance; `None` elsewhere, or when it does not say in time.
    async fn balance(&self) -> Option<String> {
        let Some((_, Sub::Abliteration(api, _))) = &self.subscription else {
            return None;
        };
        let left = tokio::time::timeout(BALANCE_WAIT, api.balance())
            .await
            .ok()?
            .ok()?;
        Some(format!(", ${left:.2} left"))
    }

    /// `/model [name]`: the subscription's model; without one, a pick.
    pub(crate) async fn model_command(&mut self, ctx: &TurnContext, arg: &str) {
        if let Some(why) = self.no_profile_yet() {
            return notice(ctx, NoticeLevel::Warn, "model", why);
        }
        let Some(account) = self.account().cloned() else {
            let text = if arg.is_empty() {
                format!(
                    "model {}: the pod's (/backend picks a subscription, and /model its model)",
                    self.settings.model
                )
            } else {
                "/model picks a subscription's model: /backend first (the pod serves one)".into()
            };
            return notice(ctx, NoticeLevel::Info, "model", text);
        };
        let Some(catalog) = self.models(ctx, &account).await else {
            return;
        };
        let model = if arg.is_empty() {
            let listed: Vec<_> = catalog.listed().cloned().collect();
            let options = listed
                .iter()
                .map(|m| {
                    if m.description.is_empty() {
                        format!("{} ({})", m.name, m.slug)
                    } else {
                        format!("{} ({}): {}", m.name, m.slug, m.description)
                    }
                })
                .collect();
            let now = listed
                .iter()
                .position(|m| m.slug == self.settings.model)
                .unwrap_or(0);
            let now = u32::try_from(now).unwrap_or(0);
            let question = format!("which {} model?", account.backend.title());
            match ctx.ask(&Question::pick(question, options, now)).await {
                Answer::Pick(n) => match listed.get(n as usize) {
                    Some(m) => m.clone(),
                    None => return,
                },
                _ => return,
            }
        } else {
            match catalog.find(arg) {
                Some(m) => m,
                None => {
                    let names: Vec<&str> = catalog.listed().map(|m| m.slug.as_str()).collect();
                    let mut offered = names.join(", ");
                    if let Some(prefix) = &catalog.ids_with_prefix {
                        offered.push_str(&format!(", or a full id ({prefix}...)"));
                    }
                    return notice(
                        ctx,
                        NoticeLevel::Warn,
                        "model",
                        format!("{} offers no {arg}: {offered}", account.backend.title()),
                    );
                }
            }
        };
        let effort = model
            .effort_for(&self.settings.reasoning_effort)
            .unwrap_or_else(|| self.settings.reasoning_effort.clone());
        if let Err(why) = self.use_account(&account, &model.slug, &effort, Some(&model)) {
            return notice(ctx, NoticeLevel::Warn, account.backend.name(), why);
        }
        self.refresh_gauge_limits(ctx);
        self.save_pick(ctx);
        self.announce_effort(ctx);
        notice(
            ctx,
            NoticeLevel::Info,
            "model",
            format!("model {} ({}), effort {effort}", model.name, model.slug),
        );
    }

    /// `/effort [level]`: the pod's three; on a subscription the model's own,
    /// and without one a pick.
    pub(crate) async fn effort_command(&mut self, ctx: &TurnContext, arg: &str) {
        let say = |text: String| notice(ctx, NoticeLevel::Info, "effort", text);
        if let Some(why) = self.no_profile_yet() {
            return notice(ctx, NoticeLevel::Warn, "effort", why);
        }
        let Some(account) = self.account().cloned() else {
            if POD_EFFORTS.contains(&arg) {
                self.settings.reasoning_effort = arg.to_string();
                self.save_pick(ctx);
                self.announce_effort(ctx);
            } else if !arg.is_empty() {
                return notice(
                    ctx,
                    NoticeLevel::Warn,
                    "effort",
                    "usage: /effort xhigh|medium|low",
                );
            }
            return say(format!(
                "reasoning effort = {}",
                self.settings.reasoning_effort
            ));
        };
        let Some(catalog) = self.models(ctx, &account).await else {
            return;
        };
        let efforts = catalog
            .get(&self.settings.model)
            .map(|m| m.efforts)
            .unwrap_or_default();
        if efforts.is_empty() {
            return say(format!(
                "{} takes no effort setting; reasoning effort = {}",
                self.settings.model, self.settings.reasoning_effort
            ));
        }
        let effort = if arg.is_empty() {
            let now = efforts
                .iter()
                .position(|e| *e == self.settings.reasoning_effort)
                .unwrap_or(0);
            let now = u32::try_from(now).unwrap_or(0);
            let question = Question::pick(
                format!("how hard should {} think?", self.settings.model),
                efforts.clone(),
                now,
            );
            match ctx.ask(&question).await {
                Answer::Pick(n) => match efforts.get(n as usize) {
                    Some(e) => e.clone(),
                    None => return,
                },
                _ => return,
            }
        } else if let Some(e) = efforts.iter().find(|e| e.eq_ignore_ascii_case(arg)) {
            e.clone()
        } else {
            return notice(
                ctx,
                NoticeLevel::Warn,
                "effort",
                format!("usage: /effort {}", efforts.join("|")),
            );
        };
        self.settings.reasoning_effort = effort;
        self.save_pick(ctx);
        self.announce_effort(ctx);
        say(format!(
            "reasoning effort = {}",
            self.settings.reasoning_effort
        ));
    }
}

/// How long a sign-in's output is read once it has ended: a browser it
/// started may hold the streams open.
const SIGN_IN_DRAIN: Duration = Duration::from_secs(1);

/// A line `viy profile add|login --in-chat` writes to ask for a secret:
/// this, then what it asks as a [`SecretAsk`] in JSON (a plain prompt is
/// taken too). The chat asks it in the hidden-input box and writes the
/// answer, a line, to its stdin (kb d210).
pub const SECRET_ASK: &str = "\u{1e}secret ";

/// Runs `program args` in a group of its own, saying each line it writes
/// as it comes; true when it exits 0. Its stdin is closed, or with
/// `answers` a pipe that takes the secrets it asks for ([`SECRET_ASK`]).
/// Dropped half way (Esc), or a secret not given, its group is killed.
async fn run_sign_in(
    ctx: &TurnContext,
    program: &Path,
    args: &[&str],
    answers: bool,
) -> Result<bool, String> {
    use tokio::io::AsyncBufReadExt as _;
    use tokio::io::AsyncWriteExt as _;
    let mut child = tokio::process::Command::new(program)
        .args(args)
        .stdin(if answers {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|e| format!("could not start {}: {e}", program.display()))?;
    let mut group = Group(child.id().and_then(|p| i32::try_from(p).ok()));
    let mut stdin = child.stdin.take();
    // True when a secret it asked for was not given.
    let mut say = async |line: &str| -> bool {
        if let Some(asked) = line.strip_prefix(SECRET_ASK) {
            let ask = serde_json::from_str::<SecretAsk>(asked)
                .unwrap_or_else(|_| SecretAsk::from(asked.trim()));
            let given = ctx.ask_secret(ask).await;
            let written = match (given, stdin.as_mut()) {
                (Some(secret), Some(pipe)) => {
                    let line = format!("{}\n", secret.expose());
                    pipe.write_all(line.as_bytes()).await.is_ok() && pipe.flush().await.is_ok()
                }
                _ => false,
            };
            return !written;
        }
        if let Some(line) = sign_in_line(line) {
            notice(ctx, NoticeLevel::Info, "profile", line);
        }
        false
    };
    let mut out = child
        .stdout
        .take()
        .map(|s| tokio::io::BufReader::new(s).lines());
    let mut err = child
        .stderr
        .take()
        .map(|s| tokio::io::BufReader::new(s).lines());
    let mut reading = std::pin::pin!(async {
        while out.is_some() || err.is_some() {
            tokio::select! {
                line = async { out.as_mut()?.next_line().await.ok().flatten() }, if out.is_some() => {
                    match line {
                        Some(line) => if say(&line).await { return true },
                        None => out = None,
                    }
                }
                line = async { err.as_mut()?.next_line().await.ok().flatten() }, if err.is_some() => {
                    match line {
                        Some(line) => if say(&line).await { return true },
                        None => err = None,
                    }
                }
            }
        }
        false
    });
    let mut read = false;
    let status = loop {
        tokio::select! {
            refused = &mut reading, if !read => {
                read = true;
                if refused {
                    // `group` kills it on the way out.
                    return Ok(false);
                }
            }
            status = child.wait() => break status,
        }
    };
    group.0 = None;
    if !read {
        let _ = tokio::time::timeout(SIGN_IN_DRAIN, &mut reading).await;
    }
    Ok(status.is_ok_and(|s| s.success()))
}

/// A line of a sign-in as the chat shows it: no escape sequences or
/// control characters, and without Claude Code's prompt for a code typed
/// in, which the chat has no way to answer (`/profile add` signs in
/// through the browser only). `None` when nothing is left.
fn sign_in_line(line: &str) -> Option<String> {
    let mut text = String::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            // CSI: ESC [ parameters, then a final letter.
            if chars.next_if_eq(&'[').is_some() {
                while chars.next().is_some_and(|c| !c.is_ascii_alphabetic()) {}
            }
        } else if c == '\t' || !c.is_control() {
            text.push(c);
        }
    }
    let text = text.trim();
    let text = text
        .strip_prefix("Paste code here if prompted >")
        .map_or(text, str::trim_start);
    (!text.is_empty()).then(|| text.to_string())
}

#[cfg(test)]
#[path = "route_tests.rs"]
mod tests;
