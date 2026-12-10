//! The abliteration.ai route (kb d210): the chat on abliteration.ai's API,
//! which takes the same Chat Completions requests a pod takes
//! (`POST /v1/chat/completions`), billed per token against the account's
//! prepaid balance.
//!
//! [`Api`] is a [`viy_http::HttpClient`] in front of the network: it puts
//! the profile's API key on each request to the API, reading it through
//! the profile's [`Home`] at the first one and keeping it nowhere else, and
//! says in its own words what an error means (a refused key, a used-up
//! balance, a policy, a rate limit). The body goes as the chat built it:
//! each field viy sends is one abliteration.ai's schema takes, and the API
//! refuses any other (kb f224).
//!
//! A profile's key is a project API key (`ak_...`) made in the console,
//! with no end date (kb f223), so there is no sign-in to renew: the
//! profile's [`Home`] names the tok entry that holds it, or holds it
//! itself where tok is not installed (kb d213).

pub mod api;
pub mod catalog;
pub mod home;

pub use api::Api;
pub use api::KeySource;
pub use catalog::parse;
pub use home::Home;
pub use home::vault_name;

/// The API, without `/v1`.
pub const BASE: &str = "https://api.abliteration.ai";
/// Where keys are made and the balance is topped up.
pub const CONSOLE: &str = "https://abliteration.ai/console";
/// How a project API key starts.
pub const KEY_PREFIX: &str = "ak_";
