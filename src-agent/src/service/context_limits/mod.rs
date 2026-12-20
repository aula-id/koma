//! Public OpenRouter capability discovery, independent of dispatch credentials.
//! Context matching never changes the model ID sent to a provider.
mod catalogue;
mod matching;

use crate::dto::openrouter::ModelInfo;
use serde::{Deserialize, Serialize};

/// Automatic bump-down. A detected window above this is reduced to this
/// unless the user set `context_window_limit`. An explicit setting may exceed
/// it, up to the known model window. Above 300k is the user's risk.
pub const OPERATING_CEILING: u64 = 300_000;
/// Window assumed when no catalogue or provider reports one. Deliberately
/// generous: the provider rejects an oversized request instead of Koma
/// truncating on a guess. `OPERATING_CEILING` or `context_window_limit` still apply.
pub const FALLBACK_WINDOW: u64 = 1_000_000;
pub const FALLBACK_OUTPUT_TOKENS: u32 = 128_000;
pub const OUTPUT_MARGIN: u64 = 1_024;

/// Missing or zero metadata is unknown. A serving-provider limit and a nominal
/// model limit can both constrain the request; use the smaller positive value.
pub(crate) fn reported_window(provider: Option<u64>, nominal: Option<u64>) -> Option<u64> {
    [provider, nominal]
        .into_iter()
        .flatten()
        .filter(|n| *n > 0)
        .min()
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct CatalogModel {
    pub id: String,
    #[serde(default)]
    pub canonical_slug: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub context_length: Option<u64>,
    #[serde(default, deserialize_with = "nullable_top_provider")]
    pub top_provider: TopProvider,
}

fn nullable_top_provider<'de, D: serde::Deserializer<'de>>(d: D) -> Result<TopProvider, D::Error> {
    Ok(Option::<TopProvider>::deserialize(d)?.unwrap_or_default())
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct TopProvider {
    pub context_length: Option<u64>,
    pub max_completion_tokens: Option<u64>,
}

impl CatalogModel {
    fn window(&self) -> Option<u64> {
        reported_window(self.top_provider.context_length, self.context_length)
    }
}

/// Display-only context sample. Prefer the latest provider-reported sample;
/// use estimates only until the first report. Keep input, cache and the request's
/// dispatch-time denominator together so new estimates cannot skew the readout.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct ContextUsage {
    pub prompt_tokens: u64,
    pub effective_window: u64,
    pub estimated: bool,
    /// Cache count from the same provider report, including a real zero. None
    /// before a report or when reading a snapshot from an older daemon.
    #[serde(default)]
    pub cached_tokens: Option<u64>,
    /// Latest dispatched request uses condensed context. This indicator may
    /// advance while the numeric sample waits for the next provider report.
    #[serde(default)]
    pub drss_active: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct ContextLimits {
    pub requested_model: String,
    pub matched_model: Option<String>,
    pub match_method: String,
    pub catalogue_source: String,
    pub catalog_window: Option<u64>,
    pub route_window: Option<u64>,
    pub effective_window: u64,
    pub auto_output_tokens: u64,
    pub max_completion_tokens: Option<u64>,
}

impl ContextLimits {
    pub fn desired_output(&self, configured: u32) -> u64 {
        let desired = if configured == 0 {
            self.auto_output_tokens
        } else {
            u64::from(configured)
        };
        self.max_completion_tokens
            .filter(|n| *n > 0)
            .map_or(desired, |n| desired.min(n))
    }

    /// Reserve a useful reply even on small windows. Extra free room can still
    /// be used at dispatch, up to the requested/provider output cap.
    pub fn reserved_output(&self, configured: u32) -> u64 {
        self.desired_output(configured)
            .min((self.effective_window / 5).max(1))
    }

    pub fn output_tokens(&self, configured: u32, prompt: u64) -> anyhow::Result<u32> {
        let room = self
            .effective_window
            .saturating_sub(prompt)
            .saturating_sub(OUTPUT_MARGIN);
        let minimum = self.reserved_output(configured).min(4096);
        anyhow::ensure!(room >= minimum,
            "Insufficient context headroom: estimated prompt {prompt}, effective window {}. Conversation preserved; reduce input or configure a verified context limit.", self.effective_window);
        Ok(self
            .desired_output(configured)
            .min(room)
            .min(u64::from(u32::MAX)) as u32)
    }
}

/// The context window chosen for the model, further capped by a session limit
/// when one is set. 0 means neither is set, so the automatic ceiling applies.
pub fn configured_window(model: u64, session: u64) -> u64 {
    match (model, session) {
        (0, limit) | (limit, 0) => limit,
        (model, session) => model.min(session),
    }
}

/// The native catalogue is usable only when the caller has verified its endpoint.
/// Public OR metadata is primary; smaller known native/user limits still win.
pub fn resolve(
    requested: &str,
    endpoint: &str,
    alias: &str,
    configured_limit: u64,
    public: &[CatalogModel],
    native: &[ModelInfo],
) -> ContextLimits {
    if endpoint == crate::service::claude_sub::ENDPOINT {
        return plan_limits(requested, configured_limit);
    }
    let query = if alias.trim().is_empty() {
        requested
    } else {
        alias.trim()
    };
    let found = matching::find(query, endpoint, public);
    let native_models: Vec<_> = native
        .iter()
        .map(|m| CatalogModel {
            id: m.id.clone(),
            name: m.name.clone().unwrap_or_default(),
            context_length: m.context_length,
            top_provider: TopProvider {
                context_length: m.top_provider.as_ref().and_then(|p| p.context_length),
                max_completion_tokens: None,
            },
            ..Default::default()
        })
        .collect();
    let route = matching::find(requested, endpoint, &native_models);
    let route_window = route
        .model
        .and_then(CatalogModel::window)
        .or(route.conservative_window);
    let catalog_window = found.model.and_then(CatalogModel::window);
    let mut window = catalog_window.or(route_window).unwrap_or(FALLBACK_WINDOW);
    // A fuzzy spelling guess or ambiguous name is not trusted: use the generous
    // fallback and let the provider reject what does not fit.
    let uncertain = if catalog_window.is_some() || found.conservative_window.is_some() {
        found.uncertain
    } else {
        route.uncertain
    };
    if uncertain {
        window = FALLBACK_WINDOW;
    }
    if let Some(n) = found.conservative_window {
        window = window.min(n);
    }
    if let Some(n) = route_window {
        window = window.min(n);
    }
    // Zero keeps the automatic bump-down. A positive setting replaces that
    // ceiling and may exceed 300k, but it still cannot exceed a known window.
    if configured_limit > 0 {
        window = window.min(configured_limit);
    } else {
        window = window.min(OPERATING_CEILING);
    }
    ContextLimits {
        requested_model: requested.into(),
        matched_model: found.model.map(|m| m.id.clone()),
        match_method: if alias.trim().is_empty() {
            found.method.into()
        } else {
            format!("configured_alias/{}", found.method)
        },
        catalogue_source: if catalog_window.is_some() {
            "openrouter"
        } else if route_window.is_some() {
            "active_provider"
        } else {
            "fallback"
        }
        .into(),
        catalog_window,
        route_window,
        effective_window: window,
        auto_output_tokens: u64::from(FALLBACK_OUTPUT_TOKENS),
        max_completion_tokens: found
            .model
            .and_then(|m| m.top_provider.max_completion_tokens)
            .filter(|n| *n > 0),
    }
}

/// "ClaudeAI (Plan)": the model is a CLI alias (`opus`/`sonnet`/`haiku`), never
/// matched against the public catalogue. The window is the CLI's last reported
/// `contextWindow` for that alias, else `claude_sub::DEFAULT_CONTEXT_WINDOW`; a
/// positive `configured_limit` still caps it.
fn plan_limits(requested: &str, configured_limit: u64) -> ContextLimits {
    let reported = crate::service::claude_sub::context_window(requested);
    let window = if configured_limit > 0 {
        reported.min(configured_limit)
    } else {
        reported.min(OPERATING_CEILING)
    };
    ContextLimits {
        requested_model: requested.into(),
        matched_model: None,
        match_method: "claude_sub".into(),
        catalogue_source: "claude_sub".into(),
        catalog_window: None,
        route_window: Some(reported),
        effective_window: window,
        auto_output_tokens: u64::from(FALLBACK_OUTPUT_TOKENS),
        max_completion_tokens: None,
    }
}

pub async fn discover(
    requested: &str,
    endpoint: &str,
    alias: &str,
    configured_limit: u64,
    native: &[ModelInfo],
) -> ContextLimits {
    if endpoint == crate::service::claude_sub::ENDPOINT {
        return plan_limits(requested, configured_limit);
    }
    let models = catalogue::models().await;
    let mut result = resolve(
        requested,
        endpoint,
        alias,
        configured_limit,
        &models,
        native,
    );
    if result.matched_model.is_none() {
        let query = if alias.trim().is_empty() {
            requested
        } else {
            alias
        };
        if let Some(model) = catalogue::lookup_alias(query, endpoint).await {
            // The server resolved this alias; bind that identity explicitly.
            result = resolve(
                requested,
                endpoint,
                &model.id,
                configured_limit,
                std::slice::from_ref(&model),
                native,
            );
            result.match_method = "openrouter_alias".into();
        }
    }
    result
}

#[cfg(test)]
mod tests;
