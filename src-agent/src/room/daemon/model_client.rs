//! A [`ModelClient`](crate::room::lane::ModelClient) over the real provider.
//!
//! It streams a reply from `OpenRouterClient::stream_complete` and folds the
//! events into a [`ModelReply`], the same way the sub-agent engine does. Every
//! room tool is presented to the model as a function definition.
//!
//! The lane's per-avatar [`LaneModel`] selects the model, provider and effort.
//! A provider that names a configured connection is resolved with that
//! connection's endpoint and key. A lane that names none overrides the session's Main
//! route in place; a lane that names a connection that is gone never falls back to Main.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use tokio::sync::mpsc;

use crate::app::resolve::Resolved;
use crate::dto::openrouter::{ToolDef, ToolFunctionDef};
use crate::model::app_config::AppConfig;
use crate::model::settings::Settings;
use crate::room::lane::{ModelClient, ModelReply, ModelRequest, ToolSpec, Usage};
use crate::room::registry::{LaneKind, LaneModel};
use crate::service::openrouter::OpenRouterClient;
use crate::service::StreamEvent;

pub struct ProviderModelClient {
    client: Arc<OpenRouterClient>,
    base: Resolved,
    config: AppConfig,
    settings: Settings,
    settings_cap: u32,
    context_window: Option<u64>,
    /// The coding session this room belongs to, whose usage the lanes' calls are recorded under.
    usage_session: Option<(String, String)>,
    /// Re-reads the app config from disk when a lane names a connection the snapshot lacks.
    reload: fn() -> AppConfig,
    /// What a lane waits on when its model cannot be used. Without it such a call just fails.
    gate: Option<Arc<super::fallback::FallbackGate>>,
}

/// Why a lane has no route to call.
#[derive(Debug, PartialEq)]
enum RouteFail {
    /// The lane's model cannot be used: the free model is an option, with the user's yes.
    Unusable(super::fallback::FallbackReason),
    /// A fixed refusal (ClaudeAI (Plan)), or a model nobody knows by that name.
    Refused(String),
}

impl RouteFail {
    fn message(self) -> String {
        match self {
            Self::Refused(text) => text,
            Self::Unusable(reason) => format!("The lane's model can't be used: {}.", reason.words()),
        }
    }
}

/// How a lane's spend is filed in the usage ledger: the Chief is the main role, a minion is a `sub:` role.
pub(super) fn usage_role(avatar: &str) -> String {
    if avatar == "chief" {
        "main".to_string()
    } else {
        format!("sub:{avatar}")
    }
}

/// The cost of a call: the provider's own figure, or the catalogue's price for the tokens when it reports none.
pub(super) fn effective_cost(endpoint: &str, model_id: &str, prompt: u64, cached: u64, completion: u64, reported: f64) -> f64 {
    if reported != 0.0 {
        return reported;
    }
    crate::service::catalogue_overlay::overlay_cost(endpoint, model_id, prompt, cached, completion).unwrap_or(reported)
}

impl ProviderModelClient {
    pub fn new(
        client: Arc<OpenRouterClient>,
        base: Resolved,
        config: AppConfig,
        settings: Settings,
        settings_cap: u32,
        context_window: Option<u64>,
    ) -> Self {
        Self { client, base, config, settings, settings_cap, context_window, usage_session: None, reload: AppConfig::load, gate: None }
    }

    /// Hold a lane whose model cannot be used until the user decides what it runs on.
    pub fn with_fallback(mut self, gate: Arc<super::fallback::FallbackGate>) -> Self {
        self.gate = Some(gate);
        self
    }

    /// Record every call into the usage ledger under this coding session.
    pub fn with_usage(mut self, session_uuid: String, pwd_hash: String) -> Self {
        self.usage_session = Some((session_uuid, pwd_hash));
        self
    }

    /// The lane's own provider connection when it names one, otherwise the
    /// session Main route with the lane's model and effort applied. A lane that names a connection
    /// never runs on the Main route: a connection missing from the snapshot is looked up again on
    /// disk once, and if it is still missing the call fails. A connection that is ClaudeAI (Plan)
    /// is refused, and so is a model that only another connection knows.
    fn route_for(&self, model: &LaneModel) -> Result<Resolved, String> {
        self.route_or_fail(model).map_err(|fail| match fail {
            RouteFail::Unusable(super::fallback::FallbackReason::ProviderRemoved) => {
                format!("the model's connection {} is no longer configured", model.provider.as_deref().unwrap_or_default())
            }
            other => other.message(),
        })
    }

    fn route_or_fail(&self, model: &LaneModel) -> Result<Resolved, RouteFail> {
        let Some(provider) = model.provider.as_deref().map(str::trim).filter(|name| !name.is_empty()) else {
            let mut route = self.base.clone();
            if let Some(id) = &model.model {
                // The chosen window belongs to Main's model, not to another one.
                if *id != route.model_id {
                    route.context_window = 0;
                }
                route.model_id = id.clone();
            }
            if let Some(effort) = &model.effort {
                route.effort = effort.clone();
            }
            return Ok(route);
        };
        match self.named_route(&self.config, provider, model) {
            Ok(route) => return Ok(route),
            Err(RouteFail::Refused(text)) => return Err(RouteFail::Refused(text)),
            Err(RouteFail::Unusable(_)) => {}
        }
        // The snapshot may be old: a connection added, or a key entered, since the room started.
        let fresh = (self.reload)();
        match self.named_route(&fresh, provider, model) {
            Err(RouteFail::Unusable(_)) => Err(RouteFail::Unusable(
                super::fallback::classify(&fresh, &self.settings, model).unwrap_or(super::fallback::FallbackReason::ProviderRemoved),
            )),
            other => other,
        }
    }

    fn named_route(&self, config: &AppConfig, provider: &str, model: &LaneModel) -> Result<Resolved, RouteFail> {
        if let Some(reason) = super::fallback::classify(config, &self.settings, model) {
            return Err(RouteFail::Unusable(reason));
        }
        if crate::app::resolve::is_lane_plan_connection(config, provider) {
            return Err(RouteFail::Refused(crate::room::ultra::PLAN_REFUSAL.to_string()));
        }
        let Some(mut resolved) =
            crate::app::resolve::resolve_lane_route(config, &self.settings, provider, model.model.as_deref())
        else {
            let want = model.model.as_deref().unwrap_or("its default model");
            return Err(RouteFail::Refused(format!("The model {want} isn't one of the models of the connection {provider}.")));
        };
        if let Some(effort) = model.effort.as_deref().filter(|effort| !effort.is_empty()) {
            resolved.effort = effort.to_string();
        }
        Ok(resolved)
    }

    /// The free route for a lane the user already kept after its provider turned the key or model
    /// away, so the next call goes straight there instead of failing once more first.
    fn kept_after_rejection(&self, avatar: &str, lane: LaneKind, model: &LaneModel) -> Option<Resolved> {
        let gate = self.gate.as_ref()?;
        gate.is_kept_for(avatar, lane, model, super::fallback::FallbackReason::KeyRejected)
            .then(|| crate::app::resolve::koma_free_lane_route(&self.config, &self.settings))
    }

    /// The route for a lane's call. A lane whose model cannot be used waits for the user's answer
    /// instead of running anywhere else: on the free model if they keep it, on the model they pick otherwise.
    async fn lane_route(&self, avatar: &str, lane: LaneKind, model: &LaneModel) -> Result<Resolved, String> {
        let mut model = model.clone();
        loop {
            // A lane the user already kept goes straight to the free route, with no disk read per call.
            if let (Some(gate), Some(reason)) = (&self.gate, super::fallback::classify(&self.config, &self.settings, &model)) {
                if gate.is_kept_for(avatar, lane, &model, reason) {
                    return Ok(crate::app::resolve::koma_free_lane_route(&self.config, &self.settings));
                }
            }
            let reason = match self.route_or_fail(&model) {
                Ok(route) => return Ok(route),
                Err(RouteFail::Refused(text)) => return Err(text),
                Err(RouteFail::Unusable(reason)) => reason,
            };
            let Some(gate) = &self.gate else { return Err(RouteFail::Unusable(reason).message()) };
            match gate.hold(avatar, lane, &model, reason).await {
                super::fallback::Held::Keep => {
                    return Ok(crate::app::resolve::koma_free_lane_route(&self.config, &self.settings));
                }
                super::fallback::Held::Changed(next) => model = next,
                super::fallback::Held::Refused(text) => return Err(text),
            }
        }
    }
}

fn to_tool_def(spec: &ToolSpec) -> ToolDef {
    ToolDef {
        kind: "function".to_string(),
        function: ToolFunctionDef {
            name: spec.name.clone(),
            description: spec.description.clone(),
            parameters: spec.parameters.clone(),
        },
    }
}

/// The tool list a request carries: the built-in names to add (none) and the definitions.
/// Every room tool, host tools included, goes out as an explicit definition. A names list
/// would make the provider layer add the built-in version of the same tool again, and a
/// provider rejects two definitions of one function.
pub(super) fn wire_tools(tools: &[ToolSpec]) -> (Vec<String>, Vec<ToolDef>) {
    (Vec::new(), tools.iter().map(to_tool_def).collect())
}

/// Whether a provider's error text means the key, the login or the model was turned away, which a
/// lane can only get past by another model (or the free one, with the user's say-so). A 404 counts
/// only when it names the model.
pub(super) fn rejected_by_provider(error: &str) -> bool {
    let text = error.trim_start().to_ascii_lowercase();
    text.starts_with("401") || text.starts_with("403") || (text.starts_with("404") && text.contains("model"))
}

/// What one provider call is made of, kept so a call can be made again on another route.
struct CallInput {
    history: Vec<crate::dto::chat::ChatMessage>,
    advertise: Vec<String>,
    defs: Vec<ToolDef>,
    archive_dir: Option<std::path::PathBuf>,
    objective: String,
    avatar: String,
    sink: Option<crate::room::lane::DeltaSink>,
}

impl ProviderModelClient {
    /// One call on `route`: shapes the request, streams the reply and files its spend.
    async fn call(&self, route: Resolved, input: &CallInput) -> ModelReply {
        let client = Arc::clone(&self.client);
        let history = input.history.clone();
        let advertise = input.advertise.clone();
        let defs = input.defs.clone();
        let archive_dir = input.archive_dir.clone();
        // Images a lane has loaded live in its own directory, so that is where the wire reads them.
        // A model the catalogue does not rule out is assumed to take images, as in a cold chat session.
        let image_ctx = archive_dir.clone().map(|dir| crate::dto::openrouter::ImageWireCtx { session_dir: dir, model_takes_images: true });
        let objective = input.objective.clone();
        let avatar = input.avatar.clone();
        let sink = input.sink.clone();
        let usage_session = self.usage_session.clone();
        let settings = self.settings.clone();
        let settings_cap = self.settings_cap;
        let context_window = Some(crate::service::context_limits::configured_window(
            route.context_window,
            self.context_window.unwrap_or(0),
        ))
        .filter(|window| *window > 0);
        // DRSS: the same request shaping a coding session uses, from this
        // lane's own archive, so a long lane stays inside the window.
        let mut drss_active = false;
        let history = match archive_dir {
            Some(dir) if settings.short_send_enabled => {
                let limits = crate::service::context_limits::discover(
                    &route.model_id,
                    &route.endpoint,
                    &settings.context_model_alias,
                    crate::service::context_limits::configured_window(
                        route.context_window,
                        settings.context_window_limit,
                    ),
                    &[],
                )
                .await;
                let user = history.iter().rev().find(|m| m.role == crate::dto::chat::Role::User).map(|m| m.content.clone()).unwrap_or_default();
                let goal = crate::app::runtime::shortsend::GoalWire { source: "room".into(), objective, charter: String::new() };
                let kind = crate::app::runtime::shortsend::tokenizer::Kind::for_model(&route.model_id);
                let schemas = crate::app::runtime::shortsend::budget::schema_tokens_kind(&advertise, &defs, kind);
                match crate::app::runtime::shortsend::shape(history, &dir, &settings, &user, &goal, &limits, schemas, kind) {
                    Ok(shaped) => {
                        drss_active = shaped.drss_active;
                        shaped.history
                    }
                    Err(error) => {
                        return ModelReply { error: Some(error.to_string()), ..Default::default() };
                    }
                }
            }
            _ => history,
        };
        let prompt_est = crate::app::runtime::shortsend::estimate_prompt_tokens_for_max_clamp_kind(&history, crate::app::runtime::shortsend::tokenizer::Kind::for_model(&route.model_id));
        let max_tokens = crate::service::openrouter::effective_max_output_tokens(settings_cap, context_window, prompt_est);
        let (tx, mut rx) = mpsc::unbounded_channel();
        let model_id = route.model_id.clone();
        let provider = route.provider().to_string();
        let effort = route.effort.clone();
        let conn_route = route.clone();
        let send = tokio::spawn(async move {
            let conn = conn_route.conn();
            // Room tools are all presented as function defs; no koma-builtin-by-name set.
            let _ = client
                .stream_complete(
                    conn, &model_id, &provider, &effort, history, &advertise, &defs, image_ctx, max_tokens, tx,
                )
                .await;
        });
        let mut reply = ModelReply::default();
        let mut call_usage: Option<(u64, u64, u64, f64)> = None;
        let mut live = Live::new(sink);
        while let Some(event) = rx.recv().await {
            match event {
                StreamEvent::Token(t) => {
                    live.text(&t);
                    reply.text.push_str(&t);
                }
                StreamEvent::Reasoning(r) => {
                    live.reasoning(&r);
                    reply.reasoning.get_or_insert_with(String::new).push_str(&r);
                }
                StreamEvent::ToolCalls(calls) => reply.tool_calls = calls,
                StreamEvent::Error(e) => reply.error = Some(e),
                StreamEvent::Usage { prompt_tokens, completion_tokens, cached_tokens, cost } => {
                    reply.usage = Some(Usage { prompt_tokens, completion_tokens, cost });
                    call_usage = Some((prompt_tokens, cached_tokens, completion_tokens, cost));
                }
                _ => {}
            }
        }
        live.flush();
        let _ = send.await;
        // Every lane's call is spend like the coding chat's, so it goes in the ledger.
        if let (Some((uuid, pwd_hash)), Some((prompt, cached, completion, reported))) = (&usage_session, call_usage) {
            let cost = effective_cost(&route.endpoint, &route.model_id, prompt, cached, completion, reported);
            // The goal's ledger sees the same figure as the usage ledger.
            if let Some(usage) = reply.usage.as_mut() {
                usage.cost = cost;
            }
            crate::model::usage::record_usage(&route.model_id, &usage_role(&avatar), uuid, pwd_hash, prompt, cached, completion, cost);
        }
        reply.drss_active = drss_active;
        reply
    }
}

impl ModelClient for ProviderModelClient {
    fn stream<'a>(&'a self, request: ModelRequest) -> BoxFuture<'a, ModelReply> {
        let (advertise, defs) = wire_tools(&request.tools);
        let archive_dir = request.archive_dir;
        let avatar = request.avatar;
        let lane = request.lane;
        let mut lane_model = request.model.clone();
        let input = CallInput {
            history: request.history,
            advertise,
            defs,
            archive_dir,
            objective: request.objective,
            avatar: avatar.clone(),
            sink: request.deltas,
        };
        Box::pin(async move {
            let mut forced: Option<Resolved> = None;
            loop {
                let route = match forced.take() {
                    Some(route) => route,
                    None => match self.kept_after_rejection(&avatar, lane, &lane_model) {
                        Some(route) => route,
                        None => match self.lane_route(&avatar, lane, &lane_model).await {
                            Ok(route) => route,
                            Err(error) => return ModelReply { error: Some(error), ..Default::default() },
                        },
                    },
                };
                let free = route.api_type == crate::model::app_config::ApiType::KomaFree;
                let reply = self.call(route, &input).await;
                // A key or model the provider turns away mid-run is held like one that is missing from the config.
                let named = lane_model.provider.as_deref().is_some_and(|p| !p.trim().is_empty());
                let (Some(gate), Some(error), true) = (&self.gate, reply.error.as_deref(), named && !free) else { return reply };
                if !rejected_by_provider(error) {
                    return reply;
                }
                match gate.hold(&avatar, lane, &lane_model, super::fallback::FallbackReason::KeyRejected).await {
                    super::fallback::Held::Keep => {
                        forced = Some(crate::app::resolve::koma_free_lane_route(&self.config, &self.settings));
                    }
                    super::fallback::Held::Changed(next) => lane_model = next,
                    super::fallback::Held::Refused(text) => {
                        return ModelReply { error: Some(format!("{error} {text}")), ..Default::default() };
                    }
                }
            }
        })
    }
}

/// How often live pieces are handed on. A token at a time would flood the socket.
const LIVE_MS: u128 = 60;

/// Gathers streamed text and thinking and reports them in batches.
struct Live {
    sink: Option<crate::room::lane::DeltaSink>,
    text: String,
    reasoning: String,
    last: std::time::Instant,
}

impl Live {
    fn new(sink: Option<crate::room::lane::DeltaSink>) -> Self {
        Self { sink, text: String::new(), reasoning: String::new(), last: std::time::Instant::now() }
    }

    fn text(&mut self, piece: &str) {
        self.text.push_str(piece);
        self.maybe_flush();
    }

    fn reasoning(&mut self, piece: &str) {
        self.reasoning.push_str(piece);
        self.maybe_flush();
    }

    fn maybe_flush(&mut self) {
        if self.last.elapsed().as_millis() >= LIVE_MS {
            self.flush();
        }
    }

    fn flush(&mut self) {
        self.last = std::time::Instant::now();
        let Some(sink) = &self.sink else { return };
        // Thinking comes before the reply it led to.
        if !self.reasoning.is_empty() {
            sink(crate::room::lane::Delta::Reasoning(std::mem::take(&mut self.reasoning)));
        }
        if !self.text.is_empty() {
            sink(crate::room::lane::Delta::Text(std::mem::take(&mut self.text)));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::room::lane::Delta;

    #[test]
    fn live_batches_pieces_and_puts_thinking_before_text() {
        let seen: Arc<Mutex<Vec<Delta>>> = Arc::new(Mutex::new(Vec::new()));
        let sink_seen = Arc::clone(&seen);
        let mut live = Live::new(Some(Arc::new(move |d| sink_seen.lock().unwrap().push(d))));
        live.text("Hel");
        live.reasoning("th");
        live.text("lo");
        live.reasoning("ink");
        assert!(seen.lock().unwrap().is_empty(), "pieces within the interval are held back");
        live.flush();
        assert_eq!(
            *seen.lock().unwrap(),
            vec![Delta::Reasoning("think".into()), Delta::Text("Hello".into())]
        );
        live.flush();
        assert_eq!(seen.lock().unwrap().len(), 2, "an empty flush sends nothing");
    }

    #[test]
    fn every_lane_files_its_spend_under_its_name() {
        assert_eq!(usage_role("chief"), "main");
        assert_eq!(usage_role("red"), "sub:red");
        assert_eq!(usage_role("red-web"), "sub:red-web");
        // The provider's own figure wins; with none, an unknown model costs nothing rather than guessing.
        assert_eq!(effective_cost("https://example.invalid", "no-such-model", 100, 0, 50, 0.0123), 0.0123);
        assert_eq!(effective_cost("https://example.invalid", "no-such-model", 100, 0, 50, 0.0), 0.0);
    }

    fn client(config: AppConfig, reload: fn() -> AppConfig) -> ProviderModelClient {
        let base = Resolved {
            model_id: "main-model".into(),
            provider_uuid: "main".into(),
            endpoint: "https://main.invalid".into(),
            api_key: "k".into(),
            api_type: crate::model::app_config::ApiType::OpenAiCompatible,
            route: None,
            effort: String::new(),
            account_id: String::new(),
            oauth_uuid: String::new(),
            install_id: String::new(),
            context_window: 0,
        };
        let mut c = ProviderModelClient::new(Arc::new(OpenRouterClient::new()), base, config, Settings::default(), 0, None);
        c.reload = reload;
        c
    }

    fn xai_conn() -> crate::model::app_config::OAuthConn {
        crate::model::app_config::OAuthConn {
            uuid: "x1".into(),
            name: "xAI".into(),
            provider: crate::model::app_config::OAuthProvider::Xai,
            access_token: "t".into(),
            ..Default::default()
        }
    }

    fn with_xai() -> AppConfig {
        let mut config = AppConfig::default();
        config.oauth_conns.push(xai_conn());
        config.models.push(
            serde_json::from_value(serde_json::json!({"uuid": "mx", "name": "Grok", "model_id": "grok-4", "provider_uuid": "x1"})).unwrap(),
        );
        config
    }

    fn lane(provider: &str, model: &str) -> LaneModel {
        LaneModel { provider: Some(provider.into()), model: Some(model.into()), effort: None }
    }

    #[test]
    fn a_lane_naming_a_missing_connection_reloads_once_and_never_runs_on_main() {
        // Added after the room started: the snapshot lacks it, the disk has it.
        let found = client(AppConfig::default(), with_xai).route_for(&lane("xAI", "grok-4")).expect("found after reload");
        assert_eq!(found.model_id, "grok-4");
        // Removed later (or never there): a clear error, not the Main route.
        let gone = client(with_xai(), AppConfig::default).route_for(&lane("gone", "grok-4"));
        assert_eq!(gone.unwrap_err(), "the model's connection gone is no longer configured");
        // A lane naming no connection still overrides Main.
        let bare = client(AppConfig::default(), AppConfig::default)
            .route_for(&LaneModel { provider: None, model: Some("m".into()), effort: None })
            .unwrap();
        assert_eq!((bare.model_id.as_str(), bare.endpoint.as_str()), ("m", "https://main.invalid"));
    }

    #[test]
    fn a_lane_on_the_claudeai_login_or_plan_is_refused_at_routing() {
        let mut config = with_xai();
        config.oauth_conns.push(crate::model::app_config::OAuthConn {
            uuid: "c1".into(),
            name: "ClaudeAI (Credit)".into(),
            provider: crate::model::app_config::OAuthProvider::ClaudeAI,
            ..Default::default()
        });
        config.models.push(
            serde_json::from_value(serde_json::json!({"uuid": "mc", "name": "C", "model_id": "c-1", "provider_uuid": "c1"})).unwrap(),
        );
        let c = client(config, AppConfig::default);
        assert_eq!(c.route_for(&lane("c1", "c-1")).unwrap_err(), crate::room::ultra::PLAN_REFUSAL);
        assert!(c.route_for(&lane("xAI", "grok-4")).is_ok(), "other OAuth logins stay usable");
    }

    fn no_key_config() -> AppConfig {
        let mut config = with_xai();
        config.oauth_conns[0].access_token = String::new();
        config
    }

    #[test]
    fn a_connection_without_a_key_is_not_called() {
        let c = client(no_key_config(), no_key_config);
        let fail = c.route_or_fail(&lane("xAI", "grok-4")).unwrap_err();
        assert_eq!(fail, RouteFail::Unusable(super::super::fallback::FallbackReason::NotSignedIn));
        assert!(client(AppConfig::default(), AppConfig::default).route_or_fail(&lane("gone", "g")).is_err());
        // A key entered since the room started is picked up from disk.
        let healed = client(no_key_config(), with_xai).route_or_fail(&lane("xAI", "grok-4")).expect("usable after reload");
        assert_eq!(healed.model_id, "grok-4");
    }

    #[tokio::test]
    async fn an_unusable_lane_without_a_gate_fails_and_never_uses_the_free_model() {
        let c = client(no_key_config(), no_key_config);
        let error = c.lane_route("red", LaneKind::Work, &lane("xAI", "grok-4")).await.unwrap_err();
        assert!(error.contains("can't be used"), "{error}");
    }

    #[tokio::test]
    async fn a_kept_free_model_routes_the_lane_to_koma_free_and_other_lanes_keep_their_model() {
        let gate = super::super::fallback::FallbackGate::for_test(
            Settings::default(),
            no_key_config,
            std::time::Duration::from_millis(10),
            std::time::Duration::from_secs(60),
        );
        let _asker = gate.asker();
        let c = client(no_key_config(), no_key_config).with_fallback(Arc::clone(&gate));
        let held = {
            let gate = Arc::clone(&gate);
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(40)).await;
                gate.keep_shown(&[crate::room::wire::FallbackLaneRef { avatar: "red".into(), lane: "work".into() }]);
            })
        };
        let route = c.lane_route("red", LaneKind::Work, &lane("xAI", "grok-4")).await.expect("kept");
        held.await.unwrap();
        assert_eq!(route.api_type, crate::model::app_config::ApiType::KomaFree);
        assert_eq!(route.model_id, crate::service::koma_free::KOMA_FREE_MODEL);
        assert!(route.api_key.is_empty());
        // A lane on a usable connection is not touched by the keep.
        let ok = client(with_xai(), with_xai).with_fallback(gate);
        assert_eq!(ok.lane_route("scout", LaneKind::Chat, &lane("xAI", "grok-4")).await.unwrap().model_id, "grok-4");
    }

    #[test]
    fn a_provider_turning_the_key_or_model_away_is_told_from_other_errors() {
        assert!(rejected_by_provider("401 Unauthorized: bad key"));
        assert!(rejected_by_provider("403 Forbidden"));
        assert!(rejected_by_provider("404 Not Found: model foo does not exist"));
        assert!(!rejected_by_provider("404 Not Found: no route"));
        assert!(!rejected_by_provider("500 Internal Server Error"));
        assert!(!rejected_by_provider("request failed: timeout"));
    }

    /// A server that answers every request with 401.
    async fn stub_401() -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else { return };
                tokio::spawn(async move {
                    use tokio::io::{AsyncReadExt, AsyncWriteExt};
                    let mut seen = Vec::new();
                    let mut buf = [0u8; 4096];
                    loop {
                        let Ok(n) = socket.read(&mut buf).await else { return };
                        if n == 0 {
                            return;
                        }
                        seen.extend_from_slice(&buf[..n]);
                        let text = String::from_utf8_lossy(&seen).to_string();
                        if let Some(at) = text.find("\r\n\r\n") {
                            let want = text[..at]
                                .lines()
                                .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok()))
                                .unwrap_or(0);
                            if seen.len() >= at + 4 + want {
                                break;
                            }
                        }
                    }
                    let body = r#"{"error":{"message":"invalid api key"}}"#;
                    let head = format!(
                        "HTTP/1.1 401 Unauthorized\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(head.as_bytes()).await;
                    let _ = socket.write_all(body.as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        format!("http://{addr}")
    }

    fn rejecting(endpoint: &str) -> AppConfig {
        let mut config = AppConfig::default();
        config.providers.push(crate::model::app_config::ProviderConn {
            uuid: "p1".into(),
            name: "Stub".into(),
            endpoint: endpoint.into(),
            api_key: "expired".into(),
            ..Default::default()
        });
        config.models.push(
            serde_json::from_value(serde_json::json!({"uuid": "m1", "name": "Stub", "model_id": "stub-1", "provider_uuid": "p1"})).unwrap(),
        );
        config
    }

    fn request() -> ModelRequest {
        ModelRequest {
            avatar: "red".into(),
            lane: LaneKind::Work,
            history: vec![crate::dto::chat::ChatMessage::new(crate::dto::chat::Role::User, "hi")],
            tools: Vec::new(),
            model: lane("Stub", "stub-1"),
            archive_dir: None,
            objective: String::new(),
            deltas: None,
        }
    }

    #[tokio::test]
    async fn a_key_the_provider_rejects_mid_run_is_held_not_sent_to_the_free_model() {
        let endpoint = stub_401().await;
        let config = rejecting(&endpoint);
        // No gate: the lane just fails with the provider's error.
        let plain = client(config.clone(), AppConfig::default);
        let reply = plain.stream(request()).await;
        assert!(reply.error.as_deref().is_some_and(rejected_by_provider), "{:?}", reply.error);
        // A gate with nobody to ask: it fails, and says nothing went to the free model.
        let gate = super::super::fallback::FallbackGate::for_test(
            Settings::default(),
            AppConfig::default,
            std::time::Duration::from_millis(10),
            std::time::Duration::from_secs(60),
        );
        let headless = client(config.clone(), AppConfig::default).with_fallback(Arc::clone(&gate));
        let reply = headless.stream(request()).await;
        let error = reply.error.expect("fails");
        assert!(error.contains("401") && error.contains("Nothing was sent to the free model"), "{error}");
        // With a terminal attached the lane waits, and the question names the rejected key.
        let _asker = gate.asker();
        let asked = client(config, AppConfig::default).with_fallback(Arc::clone(&gate));
        let run = tokio::spawn(async move { asked.stream(request()).await });
        let mut rows = Vec::new();
        for _ in 0..100 {
            rows = gate.lanes();
            if !rows.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(rows.len(), 1, "the rejected lane is asked about");
        assert_eq!((rows[0].avatar.as_str(), rows[0].lane.as_str(), rows[0].reason.as_str()), ("red", "work", "key_rejected"));
        assert!(!run.is_finished(), "held, not failed and not rerouted");
        run.abort();
    }

    #[test]
    fn live_without_a_sink_is_silent() {
        let mut live = Live::new(None);
        live.text("x");
        live.flush();
    }
}
