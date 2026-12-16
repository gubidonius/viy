//! The safeguards around what the model does: command approval and the chat
//! modes, the bubblewrap sandbox with its seccomp filter, the egress proxy,
//! netguard, `fetch_url` and `web_search`, untrusted-text handling and
//! netguard, `fetch_url` and `web_search`, untrusted-text handling and mounts.
//!
//! So far the command approver and its network reviewer ([`approve`]), the
//! chat modes ([`modes`]), the bubblewrap sandbox and its seccomp filter
//! ([`sandbox`]), the quarantine of auto-running paths ([`quarantine`]),
//! secret file names ([`secrets`]), the path
//! resolution the guards share ([`resolve`]), the egress proxy of network
//! commands ([`egress`]) with the host rules of netguard it uses
//! ([`netguard`]), the schemas of the internet tools ([`web`]), which
//! the chat offers from phase 3 on, fetch_url's pages read as text
//! ([`webfetch`]), web_search's Tavily client ([`search`]), and the
//! user's doctrines for the network reviewer ([`doctrines`]), new in viy.

pub mod approve;
pub mod build;
pub mod doctrines;
pub mod egress;
pub mod explore;
pub mod guard;
pub mod modes;
pub mod mounts;
pub mod netguard;
pub mod quarantine;
pub mod remote;
pub mod resolve;
pub mod sandbox;
pub mod sandboxgit;
pub mod search;
pub mod secrets;
pub mod untrusted;
pub mod web;
pub mod webfetch;
