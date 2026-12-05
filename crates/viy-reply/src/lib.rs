//! What a subscription route needs to answer the chat's Chat Completions
//! requests itself, the ChatGPT one through Codex (kb d204) and the Claude
//! one through Claude Code (kb d206): the reply as the route reads it
//! ([`Out`]), sent back streamed or whole as the chat asked ([`respond`]),
//! a failure as an HTTP status and the words the chat shows ([`Failure`]),
//! the [`Mark`]s that tell whether a request's history continues one a
//! route already holds ([`continues`]), and the models a route offers
//! ([`Catalog`]).

mod catalog;
mod history;
mod reply;

pub use catalog::Catalog;
pub use catalog::Model;
pub use history::Mark;
pub use history::content_hash;
pub use history::continues;
pub use history::text_of;
pub use reply::Call;
pub use reply::Failure;
pub use reply::Out;
pub use reply::json_response;
pub use reply::respond;
