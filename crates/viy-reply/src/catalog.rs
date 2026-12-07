//! The models a subscription offers, as `/backend`, `/model` and `/effort`
//! show them: Codex's list for ChatGPT, Claude Code's aliases for Claude,
//! abliteration.ai's `GET /v1/models` for abliteration.ai.

/// One model as the pickers show it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Model {
    pub slug: String,
    pub name: String,
    pub description: String,
    /// The reasoning efforts it takes, in the catalog's order.
    pub efforts: Vec<String>,
    pub default_effort: Option<String>,
    /// The tokens a conversation may hold.
    pub context_window: Option<u64>,
    /// Shown in the picker (Codex hides some).
    pub listed: bool,
    /// It reads images; a request to one that does not carries text
    /// saying each was left out.
    pub images: bool,
    /// The most a reply may hold, in tokens, when the backend says.
    pub max_output: Option<u64>,
}

impl Model {
    /// `wanted` when the model takes it, else its default.
    pub fn effort_for(&self, wanted: &str) -> Option<String> {
        if self.efforts.iter().any(|e| e == wanted) {
            return Some(wanted.to_string());
        }
        self.default_effort.clone()
    }
}

/// The models, in the backend's order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Catalog {
    pub models: Vec<Model>,
    /// Model ids the backend takes as they are besides the listed ones,
    /// by their prefix (Claude Code's full ids, `claude-opus-5-5`). Such a
    /// model is the first one's but for its id.
    pub ids_with_prefix: Option<String>,
    /// The windows of such ids that hold another context than the first
    /// model, by id prefix; the first prefix the id starts with gives it
    /// (`claude-opus-4` holds 200K where `opus` holds 1M).
    pub id_windows: Vec<(String, u64)>,
}

impl Catalog {
    pub fn get(&self, slug: &str) -> Option<Model> {
        if let Some(m) = self.models.iter().find(|m| m.slug == slug) {
            return Some(m.clone());
        }
        let prefix = self.ids_with_prefix.as_deref()?;
        let id_like = slug.len() > prefix.len()
            && slug.starts_with(prefix)
            && slug
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-.".contains(&b));
        if !id_like {
            return None;
        }
        let first = self.models.first()?;
        let window = self
            .id_windows
            .iter()
            .find(|(start, _)| slug.starts_with(start.as_str()))
            .map(|(_, window)| *window);
        Some(Model {
            slug: slug.to_string(),
            name: slug.to_string(),
            description: String::new(),
            listed: false,
            context_window: window.or(first.context_window),
            ..first.clone()
        })
    }

    /// The model `typed` names: its id, or its name in any case.
    pub fn find(&self, typed: &str) -> Option<Model> {
        self.get(typed).or_else(|| {
            self.models
                .iter()
                .find(|m| m.name.eq_ignore_ascii_case(typed) || m.slug.eq_ignore_ascii_case(typed))
                .cloned()
        })
    }

    /// The models the picker offers.
    pub fn listed(&self) -> impl Iterator<Item = &Model> {
        self.models.iter().filter(|m| m.listed)
    }

    /// The backend's first choice: the first listed model.
    pub fn default_model(&self) -> Option<&Model> {
        self.listed().next().or(self.models.first())
    }
}

#[cfg(test)]
#[path = "catalog_tests.rs"]
mod tests;
