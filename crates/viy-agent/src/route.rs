//! Where the chat's turns go (kb d204, d205): the pod, or a subscription
//! account (a profile, `viy profile`): ChatGPT through the Codex
//! app-server ([`viy_codex`]). `/backend` switches, `/model` and `/effort`
//! pick the account's model and how hard it thinks. The choice is the
//! chat's: kept in its log, so `/resume` and `/fork` go on where it was,
//! and `/new` keeps it; a chat that never chose is on the pod.
//!
//! Only the address changes. The system prompt, the history, the tools and
//! every safeguard are the pod's; the tools run here, as they do for the
//! pod's model. A chat on a subscription neither asks the pod before a
//! turn nor keeps it awake, and the pod commands still run the pod.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use viy_codex::Catalog;
use viy_codex::Home;
use viy_codex::Subscription;
use viy_config::accounts::Account;
use viy_config::accounts::Accounts;
use viy_config::accounts::Backend;
use viy_http::HttpClient;
use viy_protocol::Answer;
use viy_protocol::EffortChangedEvent;
use viy_protocol::EventMsg;
use viy_protocol::NoticeLevel;
use viy_protocol::Question;

use super::Chat;
use super::Touch;
use super::lock;
use super::notice;
use crate::engine::TurnContext;
use crate::sessions::Route;
use crate::stream::Endpoint;

pub const POD: &str = "pod";

/// The pod's efforts (`/effort` on the pod, rp's).
const POD_EFFORTS: [&str; 3] = ["xhigh", "medium", "low"];

/// What the pod route had when the chat left it for a subscription.
pub(crate) struct PodSide {
    endpoint: Endpoint,
    model: String,
    effort: String,
    is_vllm: bool,
    touch: Touch,
}

impl Chat {
    /// Whether the turns go to a subscription, not the pod.
    pub fn on_chatgpt(&self) -> bool {
        self.pod_side.is_some()
    }

    /// The account the turns go to, when not the pod.
    pub fn account(&self) -> Option<&Account> {
        self.account.as_ref().filter(|_| self.on_chatgpt())
    }

    /// Where the turns go, as the log keeps it.
    pub fn route(&self) -> Route {
        match self.account() {
            Some(account) => Route {
                backend: account.backend.name().into(),
                profile: Some(account.name.clone()),
                model: Some(self.settings.model.clone()),
                effort: Some(self.settings.reasoning_effort.clone()),
            },
            None => Route {
                backend: POD.into(),
                profile: None,
                model: None,
                effort: None,
            },
        }
    }

    fn accounts(&self) -> Result<Accounts, String> {
        Accounts::load(&self.places.state_dir).map_err(|e| e.to_string())
    }

    /// The account's ChatGPT client, made at first use; its app-server
    /// stays up while the chat lives or until it changes account.
    fn subscription(&mut self, account: &Account) -> Arc<Subscription> {
        if let Some((name, sub)) = &self.subscription
            && *name == account.name
        {
            return Arc::clone(sub);
        }
        let bin = self
            .cfg
            .get("CODEX_BIN")
            .map(str::trim)
            .filter(|b| !b.is_empty())
            .unwrap_or("codex");
        let home = Home::new(
            Accounts::home_in(&self.places.state_dir, &account.name),
            bin,
        );
        let sub = Arc::new(Subscription::for_account(home, &account.name));
        self.subscription = Some((account.name.clone(), Arc::clone(&sub)));
        sub
    }

    /// What the account offers: Codex's model list, fetched once a day.
    async fn models(&mut self, ctx: &TurnContext, account: &Account) -> Option<Catalog> {
        match self.subscription(account).models().await {
            Ok(catalog) => Some(catalog),
            Err(why) => {
                notice(ctx, NoticeLevel::Warn, "chatgpt", why);
                None
            }
        }
    }

    /// Sends the turns to `account`'s `model` at `effort`; `window` is its
    /// context when known (else the first turn asks).
    pub(crate) fn use_account(
        &mut self,
        account: &Account,
        model: &str,
        effort: &str,
        window: Option<u64>,
    ) {
        let http: Arc<dyn HttpClient> = self.subscription(account);
        let endpoint = Endpoint {
            base: viy_codex::BASE.into(),
            key: String::new(),
            backend: account.backend.name().into(),
            is_vllm: false,
            http,
        };
        if self.pod_side.is_none() {
            let quiet: Touch = Arc::new(|| {});
            self.pod_side = Some(PodSide {
                endpoint: std::mem::replace(&mut self.endpoint, endpoint),
                model: self.settings.model.clone(),
                effort: self.settings.reasoning_effort.clone(),
                is_vllm: self.settings.is_vllm,
                touch: std::mem::replace(&mut self.touch, quiet),
            });
            self.settings.is_vllm = false;
            self.settings.effort_field = true;
            self.on_chatgpt_flag.store(true, Ordering::SeqCst);
        } else {
            self.endpoint = endpoint;
        }
        self.account = Some(account.clone());
        self.settings.model = model.to_string();
        self.settings.reasoning_effort = effort.to_string();
        self.server_changed();
        if let Some(window) = window {
            self.max_model_len = window;
            self.discovered = true;
        }
    }

    /// Sends the turns to the pod again, as they went before; the next
    /// turn asks it for its address and context.
    pub(crate) fn use_pod(&mut self) {
        let Some(pod) = self.pod_side.take() else {
            return;
        };
        self.endpoint = pod.endpoint;
        self.settings.model = pod.model;
        self.settings.reasoning_effort = pod.effort;
        self.settings.is_vllm = pod.is_vllm;
        self.settings.effort_field = false;
        self.touch = pod.touch;
        self.on_chatgpt_flag.store(false, Ordering::SeqCst);
        self.server_changed();
    }

    /// Goes where a resumed chat's log says its turns went. A profile that
    /// is gone leaves the chat on the pod, with a note to say so.
    pub(crate) fn follow_route(&mut self, route: Option<&Route>) {
        self.route_note = None;
        let Some(Route {
            backend,
            profile,
            model: Some(model),
            effort,
        }) = route
        else {
            return self.use_pod();
        };
        let Some(wanted) = Backend::parse(backend) else {
            return self.use_pod();
        };
        let found = self.accounts().ok().and_then(|accounts| {
            match profile {
                Some(name) => accounts.get(name).cloned(),
                None => accounts.default_for(wanted).cloned(),
            }
            .filter(|a| a.backend == wanted && a.backend == Backend::Chatgpt)
        });
        match found {
            Some(account) => {
                let effort = effort
                    .clone()
                    .unwrap_or_else(|| self.settings.reasoning_effort.clone());
                self.use_account(&account, model, &effort, None);
            }
            None => {
                self.use_pod();
                self.route_note = Some(format!(
                    "this chat went to {}, which is not a profile now: it is on the pod \
                     (/backend picks another)",
                    profile.as_deref().unwrap_or(wanted.title())
                ));
            }
        }
    }

    /// Says, once, that a resumed chat's profile was gone.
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

    /// Tells the footer the effort, and the profile and model when the
    /// turns go to a subscription.
    pub(crate) fn announce_effort(&self, ctx: &TurnContext) {
        ctx.emit(EventMsg::EffortChanged(EffortChangedEvent {
            effort: self.settings.reasoning_effort.clone(),
            model: self
                .account()
                .map(|a| format!("{} {}", a.name, self.settings.model)),
        }));
    }

    /// `/backend [pod|<profile>|<email>|<backend>]`; without one, a pick.
    pub(crate) async fn backend_command(&mut self, ctx: &TurnContext, arg: &str) {
        let say = |text: String| notice(ctx, NoticeLevel::Info, "backend", text);
        let accounts = match self.accounts() {
            Ok(accounts) => accounts,
            Err(why) => return notice(ctx, NoticeLevel::Warn, "backend", why),
        };
        let wanted = if arg.is_empty() {
            if accounts.all().is_empty() {
                return say(format!(
                    "backend pod: {}. No subscription profile yet: viy profile add chatgpt \
                     <email> signs one in",
                    self.pod_side
                        .as_ref()
                        .map_or(self.settings.model.as_str(), |p| p.model.as_str())
                ));
            }
            let pod_model = self
                .pod_side
                .as_ref()
                .map_or(self.settings.model.as_str(), |p| p.model.as_str());
            let width = accounts
                .all()
                .iter()
                .map(|a| a.name.len())
                .max()
                .unwrap_or(0)
                .max(POD.len());
            let mut options = vec![format!(
                "{POD:<width$}  {pod_model}: the tools and the pod commands"
            )];
            for a in accounts.all() {
                let mut line = format!("{:<width$}  {}", a.name, a.backend.title());
                if !a.email.is_empty() {
                    line.push_str(&format!(", {}", a.email));
                }
                if let Some(plan) = &a.plan {
                    line.push_str(&format!(" ({plan})"));
                }
                options.push(line);
            }
            let now = self
                .account()
                .and_then(|now| accounts.all().iter().position(|a| a.name == now.name))
                .map_or(0, |n| n + 1);
            let now = u32::try_from(now).unwrap_or(0);
            match ctx
                .ask(&Question::pick("send the turns where?", options, now))
                .await
            {
                Answer::Pick(0) => None,
                Answer::Pick(n) => match accounts.all().get(n as usize - 1) {
                    Some(a) => Some(a.clone()),
                    None => return,
                },
                _ => return,
            }
        } else if arg.eq_ignore_ascii_case(POD) {
            None
        } else {
            match accounts.resolve(arg) {
                Ok(a) => Some(a.clone()),
                Err(why) => return notice(ctx, NoticeLevel::Warn, "backend", why),
            }
        };
        let Some(account) = wanted else {
            if self.on_chatgpt() {
                self.use_pod();
                self.refresh_gauge_limits(ctx);
                self.save_route(ctx);
            }
            self.announce_effort(ctx);
            return say(format!(
                "backend pod: {}, effort {}",
                self.settings.model, self.settings.reasoning_effort
            ));
        };
        if account.backend == Backend::Claude {
            return notice(
                ctx,
                NoticeLevel::Warn,
                "backend",
                "the Claude route is still being built: /backend takes ChatGPT profiles for now",
            );
        }
        let Some(catalog) = self.models(ctx, &account).await else {
            return;
        };
        let same = self.account().is_some_and(|a| a.name == account.name);
        let current = same.then(|| catalog.get(&self.settings.model)).flatten();
        let Some(model) = current.or_else(|| catalog.default_model()).cloned() else {
            return notice(ctx, NoticeLevel::Warn, "chatgpt", "ChatGPT offers no model");
        };
        let effort = model
            .effort_for(&self.settings.reasoning_effort)
            .unwrap_or_else(|| self.settings.reasoning_effort.clone());
        self.use_account(&account, &model.slug, &effort, model.context_window);
        self.refresh_gauge_limits(ctx);
        self.save_route(ctx);
        self.announce_effort(ctx);
        let whose = if account.email.is_empty() {
            format!("{} subscription", account.backend.title())
        } else {
            format!("{} as {}", account.backend.title(), account.email)
        };
        say(format!(
            "backend {}: {} ({}), effort {effort}, {whose} (/model, /effort; /backend pod goes back)",
            account.name, model.name, model.slug
        ));
    }

    /// `/model [name]`: the subscription's model; without one, a pick.
    pub(crate) async fn model_command(&mut self, ctx: &TurnContext, arg: &str) {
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
            match ctx
                .ask(&Question::pick("which ChatGPT model?", options, now))
                .await
            {
                Answer::Pick(n) => match listed.get(n as usize) {
                    Some(m) => m.clone(),
                    None => return,
                },
                _ => return,
            }
        } else {
            let found = catalog.get(arg).or_else(|| {
                catalog
                    .models
                    .iter()
                    .find(|m| m.name.eq_ignore_ascii_case(arg))
            });
            match found {
                Some(m) => m.clone(),
                None => {
                    let names: Vec<&str> = catalog.listed().map(|m| m.slug.as_str()).collect();
                    return notice(
                        ctx,
                        NoticeLevel::Warn,
                        "model",
                        format!("ChatGPT offers no {arg}: {}", names.join(", ")),
                    );
                }
            }
        };
        let effort = model
            .effort_for(&self.settings.reasoning_effort)
            .unwrap_or_else(|| self.settings.reasoning_effort.clone());
        self.use_account(&account, &model.slug, &effort, model.context_window);
        self.refresh_gauge_limits(ctx);
        self.save_route(ctx);
        self.announce_effort(ctx);
        notice(
            ctx,
            NoticeLevel::Info,
            "model",
            format!("model {} ({}), effort {effort}", model.name, model.slug),
        );
    }

    /// `/effort [level]`: the pod's three as rp has them; on a
    /// subscription the model's own, and without one a pick.
    pub(crate) async fn effort_command(&mut self, ctx: &TurnContext, arg: &str) {
        let say = |text: String| notice(ctx, NoticeLevel::Info, "effort", text);
        let Some(account) = self.account().cloned() else {
            if POD_EFFORTS.contains(&arg) {
                self.settings.reasoning_effort = arg.to_string();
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
            .map(|m| m.efforts.clone())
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
        self.save_route(ctx);
        self.announce_effort(ctx);
        say(format!(
            "reasoning effort = {}",
            self.settings.reasoning_effort
        ));
    }
}

#[cfg(test)]
#[path = "route_tests.rs"]
mod tests;
