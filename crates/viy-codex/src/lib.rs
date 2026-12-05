//! The ChatGPT route (kb d204): the chat on a ChatGPT subscription, through
//! OpenAI's Codex app-server (`codex app-server`, JSON-RPC over stdio), the
//! way Codex's own clients use a subscription.
//!
//! [`Subscription`] is a [`viy_http::HttpClient`]: the chat sends it the
//! same Chat Completions requests it sends a pod, and it answers them by
//! driving Codex threads, so the chat's loop, tools, safeguards and saved
//! chats stay the same on either route. What reaches the model is what the
//! chat sends, readable, nothing re-encoded:
//!
//! - the system prompt is the thread's base instructions, and the chat's
//!   tools are the thread's dynamic tools, which Codex hands back to the
//!   chat (`item/tool/call`) to run with its approvals and sandbox;
//! - Codex's own tools, instructions, memories, plugins and telemetry are
//!   off ([`home::CONFIG`]), and the model catalog Codex is started with
//!   names no tool of its own ([`catalog::stripped`]). Should Codex still
//!   run anything of its own, or ask for anything but a dynamic tool call,
//!   the turn is stopped and the request fails (fail closed);
//! - a thread lives while the chat's history extends it: the next request
//!   continues it when the history it carries is the thread's plus new
//!   messages (or the tool results the thread waits for); any other
//!   history starts a new thread with the earlier messages injected as
//!   they are (`thread/inject_items`).
//!
//! Sign-in is Codex's own (`codex login`) in a Codex home of the chat's
//! ([`Home`]), apart from the user's `~/.codex`.

pub mod catalog;
mod client;
mod convert;
pub mod home;
mod rpc;

pub use catalog::Catalog;
pub use catalog::Model;
pub use client::SignedIn;
pub use client::Subscription;
pub use client::signed_in;
pub use home::Home;

/// The base URL the chat's endpoint has on this route. Nothing is sent
/// there: [`Subscription`] answers every request itself.
pub const BASE: &str = "http://chatgpt.subscription";
