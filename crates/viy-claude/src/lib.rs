//! The Claude route (kb d206): the chat on a Claude subscription, through
//! the installed, unmodified Claude Code run headless (`claude -p`,
//! stream-json in and out), signed in to with Claude Code's own sign-in in
//! a profile's home (kb d205).
//!
//! [`Subscription`] is a [`viy_http::HttpClient`]: the chat sends it the
//! same Chat Completions requests it sends a pod, and it answers them by
//! driving Claude Code processes, so the chat's loop, tools, safeguards
//! and saved chats stay the same on any route:
//!
//! - the chat's system prompt is the system prompt (`--system-prompt`),
//!   and the chat's tools are the only tools: Claude Code's own are off
//!   (`--tools ""`), and the chat's are offered by one MCP server that
//!   hands each call back to the chat to run with its approvals and
//!   sandbox ([`relay`], [`process`]);
//! - nothing of the user's reaches Claude Code: its environment is
//!   cleared, its settings, CLAUDE.md, memory, skills, hooks and other
//!   MCP servers are off, it runs in an empty folder of the route's
//!   ([`home::Run`]), and its own compaction is off (the chat compacts);
//! - it answers with the profile's claude.ai sign-in or not at all: the
//!   sign-in is checked before the first process starts, and a process
//!   that would use an API key, run a tool of its own, or ask for a
//!   permission is stopped (fail closed).
//!
//! The terms Claude Code is used under are in kb f215.

mod client;
mod convert;
pub mod home;
mod process;
pub mod relay;

pub use client::EFFORTS;
pub use client::MODELS;
pub use client::Relay;
pub use client::Subscription;
pub use client::WINDOW;
pub use client::catalog;
pub use client::signed_in;
pub use home::Home;
pub use home::Run;
pub use home::SignedIn;

/// The base URL the chat's endpoint has on this route. Nothing is sent
/// there: [`Subscription`] answers every request itself.
pub const BASE: &str = "http://claude.subscription";
