//! Where the chat's turns go (kb d204): the pod, or ChatGPT on the user's
//! subscription through the Codex app-server ([`viy_codex`]). `/backend`
//! switches, `/model` and `/effort` pick ChatGPT's model and how hard it
//! thinks. The choice is the chat's: kept in its log, so `/resume` and
//! `/fork` go on where it was, and `/new` keeps it; a chat that never
//! chose is on the pod.
//!
//! Only the address changes. The system prompt, the history, the tools and
//! every safeguard are the pod's; the tools run here, as they do for the
//! pod's model. A chat on ChatGPT neither asks the pod before a turn nor
//! keeps it awake, and the pod commands still run the pod.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use viy_codex::Catalog;
use viy_codex::Home;
use viy_codex::Subscription;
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
pub const CHATGPT: &str = "chatgpt";

/// The pod's efforts (`/effort` on the pod, rp's).
const POD_EFFORTS: [&str; 3] = ["xhigh", "medium", "low"];

/// What the pod route had when the chat left it for ChatGPT.
pub(crate) struct PodSide {
    endpoint: Endpoint,
    model: String,
    effort: String,
    is_vllm: bool,
    touch: Touch,
}

impl Chat {
    /// Whether the turns go to ChatGPT.
    pub fn on_chatgpt(&self) -> bool {
        self.pod_side.is_some()
    }

    /// Where the turns go, as the log keeps it.
    pub fn route(&self) -> Route {
        if self.on_chatgpt() {
            Route {
                backend: CHATGPT.into(),
                model: Some(self.settings.model.clone()),
                effort: Some(self.settings.reasoning_effort.clone()),
            }
        } else {
            Route {
                backend: POD.into(),
                model: None,
                effort: None,
            }
        }
    }

    /// The chat's ChatGPT client, made at first use; its app-server stays
    /// up while the chat lives, whichever route it is on.
    fn subscription(&mut self) -> Arc<Subscription> {
        if let Some(sub) = &self.subscription {
            return Arc::clone(sub);
        }
        let home = Home::in_state(&self.places.state_dir, self.cfg.get("CODEX_BIN"));
        let sub = Arc::new(Subscription::new(home));
        self.subscription = Some(Arc::clone(&sub));
        sub
    }

    /// What ChatGPT offers this account: Codex's model list, fetched once
    /// a day.
    async fn chatgpt_models(&mut self, ctx: &TurnContext) -> Option<Catalog> {
        match self.subscription().models().await {
            Ok(catalog) => Some(catalog),
            Err(why) => {
                notice(ctx, NoticeLevel::Warn, "chatgpt", why);
                None
            }
        }
    }

    /// Sends the turns to ChatGPT's `model` at `effort`; `window` is its
    /// context when known (else the first turn asks).
    pub(crate) fn use_chatgpt(&mut self, model: &str, effort: &str, window: Option<u64>) {
        if self.pod_side.is_none() {
            let http: Arc<dyn HttpClient> = self.subscription();
            let endpoint = Endpoint {
                base: viy_codex::BASE.into(),
                key: String::new(),
                backend: CHATGPT.into(),
                is_vllm: false,
                http,
            };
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
        }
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

    /// Goes where a resumed chat's log says its turns went.
    pub(crate) fn follow_route(&mut self, route: Option<&Route>) {
        match route {
            Some(Route {
                backend,
                model: Some(model),
                effort,
            }) if backend == CHATGPT => {
                let effort = effort
                    .clone()
                    .unwrap_or_else(|| self.settings.reasoning_effort.clone());
                self.use_chatgpt(model, &effort, None);
            }
            _ => self.use_pod(),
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

    /// Tells the footer the effort, and the model when it is ChatGPT's.
    pub(crate) fn announce_effort(&self, ctx: &TurnContext) {
        ctx.emit(EventMsg::EffortChanged(EffortChangedEvent {
            effort: self.settings.reasoning_effort.clone(),
            model: self
                .on_chatgpt()
                .then(|| format!("ChatGPT {}", self.settings.model)),
        }));
    }

    /// `/backend [pod|chatgpt]`; without one, a pick.
    pub(crate) async fn backend_command(&mut self, ctx: &TurnContext, arg: &str) {
        let say = |text: String| notice(ctx, NoticeLevel::Info, "backend", text);
        let wanted = if arg.is_empty() {
            let pod_model = self
                .pod_side
                .as_ref()
                .map_or(self.settings.model.as_str(), |p| p.model.as_str());
            let options = vec![
                format!("{POD:<8} {pod_model}: the tools and the pod commands"),
                format!(
                    "{CHATGPT:<8} your ChatGPT subscription, through Codex, with the same tools"
                ),
            ];
            let now = u32::from(self.on_chatgpt());
            match ctx
                .ask(&Question::pick("send the turns where?", options, now))
                .await
            {
                Answer::Pick(0) => POD.to_string(),
                Answer::Pick(1) => CHATGPT.to_string(),
                _ => return,
            }
        } else {
            arg.to_lowercase()
        };
        match wanted.as_str() {
            POD => {
                if self.on_chatgpt() {
                    self.use_pod();
                    self.refresh_gauge_limits(ctx);
                    self.save_route(ctx);
                }
                self.announce_effort(ctx);
                say(format!(
                    "backend pod: {}, effort {}",
                    self.settings.model, self.settings.reasoning_effort
                ));
            }
            CHATGPT => {
                let Some(catalog) = self.chatgpt_models(ctx).await else {
                    return;
                };
                let current = self
                    .on_chatgpt()
                    .then(|| catalog.get(&self.settings.model))
                    .flatten();
                let Some(model) = current.or_else(|| catalog.default_model()).cloned() else {
                    return notice(ctx, NoticeLevel::Warn, "chatgpt", "ChatGPT offers no model");
                };
                let effort = model
                    .effort_for(&self.settings.reasoning_effort)
                    .unwrap_or_else(|| self.settings.reasoning_effort.clone());
                self.use_chatgpt(&model.slug, &effort, model.context_window);
                self.refresh_gauge_limits(ctx);
                self.save_route(ctx);
                self.announce_effort(ctx);
                say(format!(
                    "backend chatgpt: {} ({}), effort {effort}, on your ChatGPT subscription \
                     (/model, /effort; /backend pod goes back)",
                    model.name, model.slug
                ));
            }
            _ => notice(
                ctx,
                NoticeLevel::Warn,
                "backend",
                "usage: /backend [pod|chatgpt]",
            ),
        }
    }

    /// `/model [name]`: ChatGPT's model; without one, a pick.
    pub(crate) async fn model_command(&mut self, ctx: &TurnContext, arg: &str) {
        if !self.on_chatgpt() {
            let text = if arg.is_empty() {
                format!(
                    "model {}: the pod's (/backend chatgpt to pick ChatGPT's)",
                    self.settings.model
                )
            } else {
                "/model picks ChatGPT's model: /backend chatgpt first (the pod serves one)".into()
            };
            return notice(ctx, NoticeLevel::Info, "model", text);
        }
        let Some(catalog) = self.chatgpt_models(ctx).await else {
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
        self.use_chatgpt(&model.slug, &effort, model.context_window);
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

    /// `/effort [level]`: the pod's three as rp has them; on ChatGPT the
    /// model's own, and without one a pick.
    pub(crate) async fn effort_command(&mut self, ctx: &TurnContext, arg: &str) {
        let say = |text: String| notice(ctx, NoticeLevel::Info, "effort", text);
        if !self.on_chatgpt() {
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
        }
        let Some(catalog) = self.chatgpt_models(ctx).await else {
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
