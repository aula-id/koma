//! Read-only/control dispatch arm bodies for [`super::core::DaemonHub`] —
//! split out of `requests.rs` for file size (pure code motion, no behaviour
//! change). Every method here is called from `requests.rs`'s `dispatch_request`
//! match, one method per moved `ClientRequest` variant, taking exactly the
//! parameters the original arm body used.

use std::sync::Arc;

use crate::app::state::AppState;
use crate::ipc::proto::{DaemonEvent, SessionStatus};
use crate::ipc::snapshot::build_snapshot;
use crate::service::openrouter::OpenRouterClient;

use super::core::DaemonHub;

/// The fields of one [`crate::ipc::proto::ClientRequest::GetHistory`].
pub(super) struct HistoryQuery {
    pub(super) request_id: String,
    pub(super) session_id: String,
    pub(super) before: Option<usize>,
    pub(super) after: Option<usize>,
    pub(super) max_messages: usize,
    pub(super) max_bytes: usize,
}

impl DaemonHub {
    /// Apply a `ClientSync::history_window` opt-in (clamped). The epoch seed is taken by
    /// the [`attach`](Self::attach) that follows.
    pub(super) fn set_history_window(
        &mut self,
        idx: usize,
        window: Option<crate::ipc::proto::HistoryWindow>,
    ) {
        self.clients[idx].history_window = window.map(crate::ipc::proto::HistoryWindow::clamped);
    }

    /// Every attach of a `history_window` client takes a fresh epoch seed and forgets the
    /// old epochs, so nothing it loaded before this attach (on this or an earlier
    /// connection, or from an earlier daemon) matches an epoch it is sent from now on.
    fn reseed_epochs(&mut self, idx: usize) {
        let client = &mut self.clients[idx];
        client.history_epochs.clear();
        client.epoch_seed = if client.history_window.is_some() {
            crate::ipc::snapshot::window::new_epoch_seed()
        } else {
            0
        };
    }

    /// Bump client `idx`'s history epoch for every session (a `Resync` or
    /// `ListSessions`). No-op for a client without `history_window`.
    pub(super) fn bump_all_epochs(&mut self, idx: usize, state: &AppState) {
        let client = &mut self.clients[idx];
        if client.history_window.is_none() {
            return;
        }
        for rt in &state.rest.sessions {
            crate::ipc::snapshot::window::bump_epoch(
                client.epoch_seed,
                &mut client.history_epochs,
                &rt.id,
            );
        }
    }

    /// `GetHistory`: one page of a session's committed messages, sent only to the
    /// requester. Strictly read-only: it touches neither `attached`, the baseline, the
    /// foreground nor the epoch. An unknown session answers with an empty page and
    /// `total: 0`.
    pub(super) fn get_history(&mut self, idx: usize, state: &AppState, q: HistoryQuery) {
        use crate::ipc::snapshot::window::{epoch_of, page_range};
        // Serve from this client's baseline (the full history it was last sent, and
        // the one its epoch describes); live state only when it has none.
        let baseline = self.clients[idx]
            .last_snapshot
            .as_ref()
            .and_then(|snap| snap.sessions.iter().find(|s| s.id == q.session_id))
            .map(|s| &s.messages[..]);
        let messages = baseline.or_else(|| {
            state
                .rest
                .sessions
                .iter()
                .find(|rt| rt.id == q.session_id)
                .map(|rt| {
                    rt.session
                        .as_ref()
                        .map_or(&[][..], |s| s.conversation.messages())
                })
        });
        let event = match messages {
            Some(msgs) => {
                let range = page_range(msgs, q.before, q.after, q.max_messages, q.max_bytes);
                let client = &self.clients[idx];
                DaemonEvent::HistoryPage {
                    from_index: range.start,
                    total: msgs.len(),
                    history_epoch: epoch_of(
                        client.epoch_seed,
                        &client.history_epochs,
                        &q.session_id,
                    ),
                    messages: msgs[range].to_vec(),
                    request_id: q.request_id,
                    session_id: q.session_id,
                }
            }
            None => DaemonEvent::HistoryPage {
                request_id: q.request_id,
                session_id: q.session_id,
                from_index: 0,
                total: 0,
                history_epoch: 0,
                messages: Vec::new(),
            },
        };
        self.send_to(idx, event);
    }
    // Daemon-per-session: the daemon ALREADY OWNS its one session (created or
    // loaded at startup, keyed to its socket — see `install_daemon_session`),
    // so Attach NO LONGER creates a session. The `cwd` the client carries is
    // ignored here (the daemon's session is already rooted at the cwd it
    // inherited at spawn). Attach is now purely: Hello + Snapshot + mark
    // attached + seed this client's baseline. Re-attach / resync from an
    // already-attached client is unchanged (it just re-snapshots).
    //
    // Build-skew handshake (task #142): emit the daemon's startup
    // fingerprint as the FIRST frame this client receives, BEFORE its
    // initial Snapshot. A client built from different code restarts this
    // stale daemon instead of rendering its frames. Sent on every attach
    // (incl. a re-attach) — it is one tiny frame and the client simply
    // re-verifies it; the seq it carries stays monotonic with the Snapshot
    // that follows. Cloning the stored string keeps `&mut self` free for the
    // `send_to` below.
    pub(super) fn attach(&mut self, idx: usize, state: &mut AppState) {
        self.send_to(
            idx,
            DaemonEvent::Hello {
                version: self.version.clone(),
                protocol: crate::ipc::proto::IPC_PROTOCOL_VERSION,
                capabilities: vec!["submit_turn".into(), "interrupt_turn".into(), "session_policy".into(), "session_policy_readback".into(), "enqueue_follow_up".into(), "interrupt_and_submit".into(), "turn_attachments".into(), "session_progress".into(), "session_patch".into(), "history_window".into()],
            },
        );
        // Reload global catalogue from disk so a reconnecting client always sees
        // the freshest models/providers/agents (covers detach-reopen and any
        // missed broadcast).
        crate::app::runtime::actions::apply_global_catalogue_reload(state);
        // Every attach (terminal or GUI, first entry or re-entry) re-checks for a
        // newer koma. The daemon outlives its clients, so a startup-only check goes
        // stale. The result arrives later through `drain_version` and a full snapshot.
        if let Some(tx) = state.rest.version_tx.as_ref() {
            crate::app::version::spawn_check_on_reentry(tx.clone());
        }
        // ATOMIC attach (critique #2): build the full snapshot, send it, and
        // flip the client to attached + seed ITS OWN baseline IN THIS TICK.
        // Only this client's baseline is (re)seeded (blocker #2) — never a
        // hub-global one — so a late attach can't swallow deltas another
        // already-attached client still owes; that client diffs against its
        // own untouched baseline. Reflects the daemon's single owned session.
        self.reseed_epochs(idx);
        let mut snap = if self.clients[idx].usage_reader {
            crate::ipc::snapshot::build_snapshot_with_mode(
                state,
                crate::ipc::snapshot::projection::mode_snapshot_for_reader(state),
            )
        } else {
            build_snapshot(state)
        };
        self.shape_baseline(idx, &mut snap);
        self.send_snapshot(idx, &mut snap);
        self.clients[idx].attached = true;
        self.clients[idx].last_snapshot = Some(snap);
    }

    // Both `Resync` and `ListSessions` answer with a fresh full snapshot (the
    // simplest correct reply for ListSessions too — it carries the full
    // session set). Re-seed ONLY this client's baseline so its subsequent
    // deltas fold onto what it was just sent; other clients' baselines are
    // untouched (blocker #2), so one client's resync never disturbs another's
    // delta stream.
    pub(super) fn resync_or_list_sessions(&mut self, idx: usize, state: &mut AppState) {
        let mut snap = if self.clients[idx].usage_reader {
            crate::ipc::snapshot::build_snapshot_with_mode(
                state,
                crate::ipc::snapshot::projection::mode_snapshot_for_reader(state),
            )
        } else {
            build_snapshot(state)
        };
        self.shape_baseline(idx, &mut snap);
        self.send_snapshot(idx, &mut snap);
        self.clients[idx].attached = true;
        self.clients[idx].last_snapshot = Some(snap);
    }

    // Live-session DISCOVERY probe (daemon-per-session): answer with a single
    // metadata frame for this daemon's ONE owned session and nothing else. This
    // is the data source the hub/swapper consumes to enumerate live daemons
    // WITHOUT attaching. It is strictly READ-ONLY — it must NOT create/attach a
    // session, must NOT touch the foreground, and must NOT flip `attached` or
    // seed `last_snapshot` (so a transient connect→Status→close never registers
    // this connection as an attached client owing deltas, and never disturbs
    // another client's baseline). It just reads metadata off the foreground
    // runtime (the daemon's single session; `fg()` IS that session) and sends one
    // `Status` frame. The C2 LOAD/STORE bracket around this in `handle_request`
    // only moves the transient acting cursor (Status moves no foreground), so it
    // adds no observable side effect here.
    pub(super) fn status(&mut self, idx: usize, state: &mut AppState) {
        let rt = state.rest.fg();
        let status = SessionStatus {
            session_id: rt.id.clone(),
            // The session's display name (empty before a session is installed).
            name: rt
                .session
                .as_ref()
                .map(|s| s.name.clone())
                .unwrap_or_default(),
            // The session's effective working dir — the live `cd` override, else
            // its configured workdir; empty when no session is installed yet
            // (guarded on `session` so we don't leak the daemon's process cwd).
            pwd: rt
                .session
                .as_ref()
                .map(|_| rt.effective_cwd().display().to_string())
                .unwrap_or_default(),
            working: rt.is_ui_busy(),
        };
        self.send_to(idx, DaemonEvent::Status(status));
    }

    // Polite leave: drop the client + pass the controller seat to the
    // next attached client (single-writer controller-passing, DECISIONS).
    // `deregister` also disarms the GUI OAuth side-channel if this was the armed client.
    pub(super) fn detach(&mut self, idx: usize, state: &mut AppState) {
        self.deregister(idx, state);
    }

    // GUI omnisearch: run the EXISTING `@`-palette fuzzy search over this client's
    // foreground workspace index and reply with a one-shot results frame. Strictly
    // READ-ONLY — `DirCache::search` is a memoized in-memory read-lock call (the
    // per-tick snapshot projection already runs it), so it does NOT block and needs
    // no off-thread hop; it must NOT attach, snapshot, or touch the foreground. Each
    // hit is resolved to an absolute path (mirroring the `@`-picker's `[N]`-prefix
    // strip + workdir join) so the GUI can attach the pick straight back via Paste;
    // directory rows carry an empty `path` (not attachable).
    pub(super) fn file_search(
        &mut self,
        idx: usize,
        state: &mut AppState,
        query: String,
        limit: Option<usize>,
    ) {
        let fg = state.rest.fg();
        let raw = fg
            .dir_cache
            .read()
            .map(|c| c.search(&query, limit.unwrap_or(200)))
            .unwrap_or_default();
        let workdirs = fg
            .session
            .as_ref()
            .map(|s| s.workdirs())
            .unwrap_or_default();
        let items = raw
            .into_iter()
            .map(|entry| {
                if entry.ends_with('/') {
                    return crate::ipc::proto::FileSearchItem {
                        path: String::new(),
                        label: entry,
                    };
                }
                // Strip a leading multi-root `[N]` prefix to (ws_idx, bare path);
                // single-root entries are the bare relative path (ws_idx 0).
                let (ws_idx, bare) = match entry.strip_prefix('[') {
                    Some(after) => match after.find(']') {
                        Some(end) => (
                            after[..end].parse::<usize>().unwrap_or(0),
                            after[end + 1..].to_string(),
                        ),
                        None => (0usize, entry.clone()),
                    },
                    None => (0usize, entry.clone()),
                };
                let path = workdirs
                    .get(ws_idx)
                    .or_else(|| workdirs.first())
                    .map(|root| root.join(&bare).to_string_lossy().into_owned())
                    .unwrap_or_else(|| bare.clone());
                crate::ipc::proto::FileSearchItem { path, label: entry }
            })
            .collect();
        self.send_to(idx, DaemonEvent::FileSearchResults { query, items });
    }

    /// GUI Usage panel: compute LAST-7-DAYS preview from THIS daemon host's
    /// `~/.koma/usage.sqlite` and reply one-shot. Read-only; no attach/snapshot.
    /// Bridged so a remote-attached GUI sees the session machine's ledger.
    pub(super) fn usage_preview(&mut self, idx: usize, session: Option<String>, scope: String) {
        let result = crate::app::runtime::client::diff::compute_usage_preview(session.as_deref());
        self.send_to(
            idx,
            DaemonEvent::UsagePreview {
                cost: result.cost,
                tokens_in: result.tokens_in,
                tokens_cached: result.tokens_cached,
                tokens_out: result.tokens_out,
                calls: result.calls,
                days: result.days,
                top_models: result.top_models,
                scope,
                session_id: session,
            },
        );
    }

    /// GUI Analytics tab: compute dashboard projection from THIS daemon host's
    /// ledger and reply one-shot. Read-only; no attach/snapshot.
    pub(super) fn analytics(
        &mut self,
        idx: usize,
        req_seq: u64,
        session: Option<String>,
        scope: String,
        range: String,
        metric: String,
    ) {
        let result = crate::app::runtime::client::diff::compute_analytics(
            req_seq, scope, session, range, metric,
        );
        self.send_to(
            idx,
            DaemonEvent::Analytics {
                req_seq: result.req_seq,
                scope: result.scope,
                session_id: result.session_id,
                range: result.range,
                metric: result.metric,
                status: result.status,
                error: result.error,
                cost: result.cost,
                tokens_in: result.tokens_in,
                tokens_cached: result.tokens_cached,
                tokens_out: result.tokens_out,
                calls: result.calls,
                cache_rate: result.cache_rate,
                series: result
                    .series
                    .into_iter()
                    .map(|p| (p.epoch, p.cost, p.tokens))
                    .collect(),
                models: result
                    .models
                    .into_iter()
                    .map(|m| crate::ipc::proto::AnalyticsModelRow {
                        model_id: m.model_id,
                        cost: m.cost,
                        tokens_in: m.tokens_in,
                        tokens_cached: m.tokens_cached,
                        tokens_out: m.tokens_out,
                        calls: m.calls,
                    })
                    .collect(),
                main_cost: result.main_cost,
                main_calls: result.main_calls,
                sub_cost: result.sub_cost,
                sub_calls: result.sub_calls,
            },
        );
    }

    // GUI Connector model picker: fetch the model-id catalogue for a provider.
    // Read-only wrt session state. Three cases:
    //  - A `config.providers` entry: live `GET {endpoint}/models` (network call, so
    //    SPAWNed on the tokio handle rather than run inline); if that comes back
    //    empty (error OR a genuinely empty catalogue), fall back to the curated
    //    `catalogue_overlay` for that endpoint.
    //  - Any `config.oauth_conns` entry: cached OA membership, via
    //    `catalogue_overlay::oauth_catalogue_for` (the public list, plus the private
    //    and token models a signed-in Koma account may use). Never a native provider
    //    request. A Koma connection waits briefly for fresh account rows.
    //  - Neither: unknown provider uuid — reply with an EMPTY list so the picker's
    //    spinner clears instead of hanging with no answer.
    // Every branch ships a `ListModelsReply` over the hub's channel, which
    // `drain_list_models` turns into a seq'd `ModelList` frame to THIS client next
    // tick (so the per-client seq stays gap-free — a background task can't advance
    // it). Mirrors the FileSearch one-shot pattern.
    pub(super) fn list_models(
        &mut self,
        idx: usize,
        state: &mut AppState,
        handle: &tokio::runtime::Handle,
        provider: String,
    ) {
        let client_id = self.clients[idx].id;
        let tx = self.list_models_tx.clone();
        if let Some(p) = state
            .rest
            .config
            .providers
            .iter()
            .find(|p| p.uuid == provider)
        {
            let endpoint = p.endpoint.clone();
            let api_key = p.api_key.clone();
            let prov = provider.clone();
            let c = crate::app::runtime::session_mgmt::build_client();
            handle.spawn(async move {
                let conn = crate::service::openrouter::Conn {
                    endpoint: &endpoint,
                    api_key: &api_key,
                    api_type: crate::model::app_config::ApiType::OpenAiCompatible,
                    account_id: "",
                    oauth_uuid: "",
                    install_id: "",
                };
                // On any error, fall through to the overlay below (the picker
                // shows curated ids rather than nothing).
                let mut models = c
                    .list_models(conn)
                    .await
                    .map(|v| v.into_iter().map(|m| m.id).collect::<Vec<_>>())
                    .unwrap_or_default();
                if models.is_empty() {
                    models = crate::service::catalogue_overlay::models_for(&endpoint)
                        .into_iter()
                        .map(|m| m.id)
                        .collect();
                }
                let _ = tx.send(super::core::ListModelsReply {
                    client_id,
                    provider: prov,
                    models,
                });
            });
        } else if let Some(conn) = state
            .rest
            .config
            .oauth_conns
            .iter()
            .find(|c| c.uuid == provider)
        {
            let conn_uuid = conn.uuid.clone();
            let conn_provider = conn.provider;
            handle.spawn(async move {
                if conn_provider == crate::model::app_config::OAuthProvider::KomaRun {
                    // Fresh rows if koma.run answers quickly; cached rows otherwise.
                    let _ = tokio::time::timeout(
                        std::time::Duration::from_secs(4),
                        crate::service::catalogue_overlay::refresh_account(&conn_uuid),
                    )
                    .await;
                }
                let models = crate::service::catalogue_overlay::oauth_catalogue_for(
                    &conn_uuid,
                    conn_provider,
                )
                .into_iter()
                .map(|m| m.id)
                .collect();
                let _ = tx.send(super::core::ListModelsReply {
                    client_id,
                    provider,
                    models,
                });
            });
        } else {
            // Unknown provider uuid — reply empty so the GUI picker's spinner
            // clears rather than hanging with no answer.
            let _ = tx.send(super::core::ListModelsReply {
                client_id,
                provider,
                models: Vec::new(),
            });
        }
    }

    // GUI Connector ModelForm route picker: fetch ONE model's live provider-route
    // list (`GET {endpoint}/models/{model_id}/endpoints`). Same async-spawn contract
    // as `ListModels` — a NETWORK call that must NOT run inline. Only fired for an
    // OpenRouter-style ROUTABLE provider (the endpoints API is OpenRouter-specific);
    // a non-OpenRouter (or unknown) provider replies with an EMPTY route list so the
    // form shows only "Auto" rather than stranding the request. The spawned task maps
    // each `ModelEndpoint` to the flat GUI subset (`ModelEndpointWire`) and ships a
    // `ListRoutesReply`, which `drain_list_routes` turns into a seq'd `ModelRoutes`
    // frame to THIS client next tick.
    pub(super) fn list_routes(
        &mut self,
        idx: usize,
        state: &mut AppState,
        handle: &tokio::runtime::Handle,
        provider: String,
        model_id: String,
    ) {
        let is_openrouter = state
            .rest
            .config
            .providers
            .iter()
            .find(|p| p.uuid == provider)
            .map(|p| p.api_type.is_routable() && p.endpoint.to_lowercase().contains("openrouter"))
            .unwrap_or(false);
        let client_id = self.clients[idx].id;
        let tx = self.list_routes_tx.clone();
        if !is_openrouter {
            // Non-OpenRouter / unknown provider: reply immediately with an empty
            // route list (the form falls back to "Auto" only). No network call.
            let _ = tx.send(super::core::ListRoutesReply {
                client_id,
                provider,
                model_id,
                routes: Vec::new(),
            });
        } else if let Some(p) = state
            .rest
            .config
            .providers
            .iter()
            .find(|p| p.uuid == provider)
        {
            let endpoint = p.endpoint.clone();
            let api_key = p.api_key.clone();
            let prov = provider.clone();
            let mid = model_id.clone();
            let c = crate::app::runtime::session_mgmt::build_client();
            handle.spawn(async move {
                let conn = crate::service::openrouter::Conn {
                    endpoint: &endpoint,
                    api_key: &api_key,
                    api_type: crate::model::app_config::ApiType::OpenAiCompatible,
                    account_id: "",
                    oauth_uuid: "",
                    install_id: "",
                };
                // On any error, reply with an EMPTY route list (the form shows only
                // "Auto") rather than stranding the request with no answer.
                let routes = c
                    .list_model_endpoints(conn, &mid)
                    .await
                    .map(|eps| {
                        eps.into_iter()
                            .map(|ep| crate::ipc::proto::ModelEndpointWire {
                                name: ep.name,
                                provider_name: ep.provider_name,
                                price_prompt: ep.pricing.as_ref().and_then(|p| p.prompt.clone()),
                                price_completion: ep
                                    .pricing
                                    .as_ref()
                                    .and_then(|p| p.completion.clone()),
                                uptime_last_30m: ep.uptime_last_30m,
                            })
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let _ = tx.send(super::core::ListRoutesReply {
                    client_id,
                    provider: prov,
                    model_id: mid,
                    routes,
                });
            });
        }
    }

    // GUI chip removal: unstage one attachment by its `[Image #N]` marker number
    // from THIS client's foreground `pending_attachments` (the C2 bracket already
    // points the cursor at this client's view), and strip its marker from the
    // daemon composer input so the daemon's own reconcile stays consistent. No
    // model round-trip — the staged bytes are simply dropped from the next submit.
    pub(super) fn remove_attachment(
        &mut self,
        idx: usize,
        state: &mut AppState,
        marker_n: usize,
        kind: Option<String>,
    ) {
        let fg = state.rest.fg_mut();
        let want_paste = kind.as_deref() == Some("pasted_text");
        let want_image = matches!(kind.as_deref(), Some("image" | "file"));
        fg.pending_attachments.retain(|a| {
            if a.marker_n != marker_n {
                return true;
            }
            if kind.is_none() {
                return false;
            }
            if want_paste {
                return !a.is_pasted_text();
            }
            if want_image {
                return !a.is_image();
            }
            true
        });
        let markers: Vec<String> = if want_paste {
            vec![crate::model::attachment::paste_marker(marker_n)]
        } else if want_image {
            vec![format!("[Image #{marker_n}]")]
        } else {
            vec![
                format!("[Image #{marker_n}]"),
                crate::model::attachment::paste_marker(marker_n),
            ]
        };
        for marker in markers {
            if fg.input.contains(&marker) {
                fg.input = fg.input.replace(&marker, "");
            }
        }
        fg.cursor = fg.cursor.min(fg.input.chars().count());
        self.send_to(idx, DaemonEvent::Ack);
    }

    fn staged_paste_path(state: &AppState, marker_n: usize) -> Option<std::path::PathBuf> {
        let fg = state.rest.fg();
        let att = fg
            .pending_attachments
            .iter()
            .find(|a| a.is_pasted_text() && a.marker_n == marker_n)?;
        Some(fg.session.as_ref()?.path.join(&att.rel_path))
    }

    pub(super) fn attach_paste(
        &mut self,
        idx: usize,
        state: &mut AppState,
        text: String,
        name: Option<String>,
        force: bool,
    ) {
        if !crate::model::attachment::accept_paste_body(&text, force) {
            let msg = if text.len() > crate::model::attachment::PASTE_SOFT_MAX_BYTES {
                "paste too large or no session"
            } else {
                "paste is short enough to stay inline"
            };
            self.send_to(idx, DaemonEvent::Error(msg.into()));
            return;
        }
        if !state
            .rest
            .try_attach_paste_text_named(&text, name.as_deref())
        {
            self.send_to(
                idx,
                DaemonEvent::Error("paste too large or no session".into()),
            );
            return;
        }
        let marker_n = state
            .rest
            .fg()
            .pending_attachments
            .iter()
            .rev()
            .find(|a| a.is_pasted_text())
            .map(|a| a.marker_n);
        if let Some(marker_n) = marker_n {
            self.send_to(idx, DaemonEvent::PasteBody { marker_n, text });
        } else {
            self.send_to(idx, DaemonEvent::Ack);
        }
    }

    pub(super) fn update_paste(
        &mut self,
        idx: usize,
        state: &mut AppState,
        marker_n: usize,
        text: String,
    ) {
        if text.len() > crate::model::attachment::PASTE_SOFT_MAX_BYTES {
            self.send_to(idx, DaemonEvent::Error("pasted text exceeds 2 MiB".into()));
            return;
        }
        let Some(path) = Self::staged_paste_path(state, marker_n) else {
            self.send_to(
                idx,
                DaemonEvent::Error("pasted text is no longer attached".into()),
            );
            return;
        };
        if let Err(err) = std::fs::write(&path, &text) {
            self.send_to(idx, DaemonEvent::Error(err.to_string()));
            return;
        }
        self.send_to(idx, DaemonEvent::PasteBody { marker_n, text });
    }

    pub(super) fn read_paste(&mut self, idx: usize, state: &AppState, marker_n: usize) {
        let Some(path) = Self::staged_paste_path(state, marker_n) else {
            self.send_to(
                idx,
                DaemonEvent::Error("pasted text is no longer attached".into()),
            );
            return;
        };
        match std::fs::read_to_string(&path) {
            Ok(text) => self.send_to(idx, DaemonEvent::PasteBody { marker_n, text }),
            Err(err) => self.send_to(idx, DaemonEvent::Error(err.to_string())),
        }
    }

    pub(super) fn read_attachment(&mut self, idx: usize, state: &AppState, marker_n: usize) {
        let fg = state.rest.fg();
        let Some(session) = fg.session.as_ref() else {
            self.send_to(idx, DaemonEvent::Error("no active session".into()));
            return;
        };
        let att = fg
            .pending_attachments
            .iter()
            .find(|a| a.is_image() && a.marker_n == marker_n);
        let Some(att) = att else {
            self.send_to(
                idx,
                DaemonEvent::Error("image attachment is no longer staged".into()),
            );
            return;
        };
        let abs = session.path.join(&att.rel_path);
        if !abs.is_file() {
            self.send_to(
                idx,
                DaemonEvent::Error("attachment file missing on disk".into()),
            );
            return;
        }
        self.send_to(
            idx,
            DaemonEvent::AttachmentLocated {
                marker_n,
                abs_path: abs.display().to_string(),
                rel_path: att.rel_path.clone(),
                name: att.file_name().to_string(),
            },
        );
    }

    // The single-writer gate is RELAXED: any client may now submit / send keys /
    // paste / approve / `/new` / switch / attach-select against its own foreground
    // session (the C2 LOAD/STORE bracket scoped that mutation to this client's view,
    // and `stream_deltas` projects each client's own foreground). The ONE exception
    // is `QuitDaemon` — a daemon-wide teardown — which stays CONTROLLER-ONLY so a
    // non-controller can't kill the whole daemon out from under the other clients; a
    // non-controller `QuitDaemon` is rejected with an Error + no-op. (QuitConfirm `[k]`
    // is now PER-WINDOW (C4): it sends `QuitSession` of this client's own foreground
    // + `Detach`, both allowed for any client below — never `QuitDaemon` — so a
    // non-controller closing ITS window is fine and touches no other window.)
    pub(super) fn quit_daemon_observer_rejected(&mut self, idx: usize) {
        self.send_to(
            idx,
            DaemonEvent::Error(
                "read-only: only the controlling client can shut down the daemon".into(),
            ),
        );
    }

    // GUI Settings tab: read the foreground session's GUI-editable prefs + the
    // global palette and reply with a one-shot `SettingsValues`. Strictly READ-ONLY
    // (no attach / snapshot / foreground move) and ALWAYS replies, even with no
    // session (best-effort defaults) — mirrors the FileSearch/ListModels one-shot.
    pub(super) fn get_settings(&mut self, idx: usize, state: &AppState) {
        self.send_settings_values(idx, state);
    }

    // GUI composer EFFORT picker opened: derive the `/effort` menu for the
    // foreground session's current model via the SAME `effort_menu` helper
    // the TUI's `/effort` uses (incl. its cold-cache fetch-arm side effect),
    // and ALWAYS reply with a one-shot `EffortOptions` — never a bare
    // Ack/Error — so the picker never hangs on Loading/Unsupported. Mirrors
    // `GetSettings`: strictly a reply, no attach/snapshot/foreground move,
    // delivered whether or not this client is session-attached.
    pub(super) fn get_effort_options(
        &mut self,
        idx: usize,
        state: &mut AppState,
        client: &mut Option<Arc<OpenRouterClient>>,
    ) {
        let event = effort_event(crate::app::runtime::commands::effort::effort_menu(
            state, client,
        ));
        self.send_to(idx, event);
    }

    /// Completion fan-out: only attached clients whose CURRENT foreground
    /// matches a refreshed session. Derive inside each client's own bracket.
    pub(super) fn drain_effort_pushes(&mut self, state: &mut AppState) {
        let refreshed = std::mem::take(&mut state.rest.effort_refresh_sessions);
        if refreshed.is_empty() {
            return;
        }
        let saved_fg = state.rest.foreground;
        for idx in 0..self.clients.len() {
            if !self.clients[idx].attached {
                continue;
            }
            let fg = state
                .rest
                .resolve_foreground(self.clients[idx].foreground.as_deref());
            let session = &state.rest.sessions[fg];
            let identity = session
                .session
                .as_ref()
                .and_then(|s| {
                    crate::app::resolve::resolve_role(
                        &state.rest.config,
                        &s.settings,
                        crate::model::app_config::ModelRole::Main,
                    )
                })
                .map(|route| {
                    (
                        crate::app::runtime::commands::effort::route_catalogue_key(
                            &state.rest.config,
                            &route,
                        ),
                        route.model_id,
                    )
                });
            let Some(expected) = refreshed.get(&session.id) else {
                continue;
            };
            if session.closed || identity.as_ref() != Some(expected) {
                continue;
            }
            state.rest.foreground = fg;
            let menu = crate::app::runtime::commands::effort::derive_effort_menu(state);
            self.send_to(idx, effort_event(menu));
        }
        state.rest.foreground = saved_fg;
    }

    // GUI Explore stream tab: set THIS client's read-only stream view (which
    // sub-agent / bash job it is live-streaming, PINNED to `session`). Pure
    // per-client state — it touches no session, so it sits here rather than in the
    // mutation funnel. `session`, `subagent`, and `bash` are set ATOMICALLY so the
    // pinned session id can never lag the numeric ids it disambiguates (agent/job
    // ids are per-session counters; see `ClientRequest::SetStreamView`). A view
    // CHANGE flips the HUB-WIDE `force_resync` flag — the SAME one `Interrupt` uses
    // — so [`stream_deltas`] sends a full `Snapshot` to EVERY attached client on its
    // very next pass (not just this one); that guarantees the fresh transcript /
    // output tail lands immediately for an IDLE/finished agent or restored job (which
    // produce no churn to piggyback on), and a full snapshot is always valid for the
    // other clients. Unchanged view = no resync (a repeated activate is cheap). `Ack`
    // completes the request.
    pub(super) fn set_stream_view(
        &mut self,
        idx: usize,
        subagent: Option<usize>,
        bash: Option<usize>,
        session: Option<String>,
    ) {
        let changed = self.clients[idx].stream_subagent != subagent
            || self.clients[idx].stream_bash != bash
            || self.clients[idx].stream_session != session;
        self.clients[idx].stream_subagent = subagent;
        self.clients[idx].stream_bash = bash;
        self.clients[idx].stream_session = session;
        if changed {
            self.force_resync = true;
        }
        self.send_to(idx, DaemonEvent::Ack);
    }

    // GUI /agents dashboard: read the merged sub-agent registry + model / provider
    // catalogue and reply with a one-shot `AgentsValues`. Strictly READ-ONLY (no attach /
    // snapshot / foreground move) and ALWAYS replies, even with no session (built-in +
    // global only) — mirrors the `get_settings` one-shot.
    pub(super) fn list_agents(&mut self, idx: usize, state: &AppState) {
        self.send_agents_values(idx, state, 0, None);
    }

    /// Build + send client `idx` a [`DaemonEvent::AgentsValues`]: the merged sub-agent
    /// registry (built-in + global + the foreground session's, hidden INCLUDED, disabled
    /// already dropped by the loader) plus the editor's model / provider catalogue — the
    /// reply to a [`crate::ipc::proto::ClientRequest::ListAgents`] AND the re-push after a
    /// `SetAgent` / `DeleteAgent`. When `agents` is `Some`, uses the pre-built entries
    /// directly (the caller already loaded the registry); when `None`, loads from disk
    /// (the read-only `list_agents` path). ALWAYS sends — so the dashboard never hangs.
    pub(super) fn send_agents_values(
        &mut self,
        idx: usize,
        state: &AppState,
        req_seq: u64,
        agents: Option<Vec<crate::ipc::proto::AgentEntry>>,
    ) {
        use crate::model::agent_def::{load_registry, AgentSource};
        let config = &state.rest.config;
        let session = state.rest.fg().session.as_ref();

        // Registry roster: built-in < global < session, matching the TUI browse.
        // When callers already have the registry, they pass pre-built entries;
        // the read-only `list_agents` path passes `None` and loads from disk.
        let agents = match agents {
            Some(entries) => entries,
            None => {
                let registry = load_registry(session.map(|s| s.path.as_path()));
                registry
                    .list(false)
                    .into_iter()
                    .map(|ag| crate::ipc::proto::AgentEntry {
                        name: ag.name.clone(),
                        description: ag.description.clone(),
                        conditions: ag.conditions.clone(),
                        source: match ag.source {
                            AgentSource::Session => "session",
                            AgentSource::Global => "global",
                            AgentSource::Builtin => "builtin",
                            AgentSource::Extension => "extension",
                        }
                        .to_string(),
                        model_uuid: ag.model_uuid.clone(),
                        model: ag.model.clone(),
                        tools: ag.tools.clone(),
                        prompt: ag.prompt.clone(),
                        ext_id: ag.ext_id.clone(),
                    })
                    .collect()
            }
        };

        // Catalogue: the foreground session's LOCAL overrides FIRST, then the global
        // catalogue — the SAME seeding order the `agents_snapshot` projection uses.
        let mut catalogue_models: Vec<crate::ipc::proto::CatalogueModelSnapshot> = Vec::new();
        if let Some(sess) = session {
            for e in &sess.settings.session_models {
                catalogue_models.push(crate::ipc::proto::CatalogueModelSnapshot {
                    uuid: e.uuid.clone(),
                    name: e.name.clone(),
                    model_id: e.model_id.clone(),
                    provider_uuid: e.provider_uuid.clone(),
                });
            }
        }
        for e in &config.models {
            catalogue_models.push(crate::ipc::proto::CatalogueModelSnapshot {
                uuid: e.uuid.clone(),
                name: e.name.clone(),
                model_id: e.model_id.clone(),
                provider_uuid: e.provider_uuid.clone(),
            });
        }
        // Include OAuth conns alongside static providers so OAuth-backed models
        // (xAI / Codex / koma.run / …) resolve to `name @ provider` in /agents,
        // not `name @ ?`. Projected KEYLESS (uuid + display name only).
        let mut catalogue_providers: Vec<crate::ipc::proto::CatalogueProviderSnapshot> = config
            .providers
            .iter()
            .map(|p| crate::ipc::proto::CatalogueProviderSnapshot {
                uuid: p.uuid.clone(),
                name: p.name.clone(),
                endpoint: p.endpoint.clone(),
            })
            .collect();
        for c in &config.oauth_conns {
            let name = if !c.name.trim().is_empty() {
                c.name.clone()
            } else {
                c.provider.label().to_string()
            };
            catalogue_providers.push(crate::ipc::proto::CatalogueProviderSnapshot {
                uuid: c.uuid.clone(),
                name,
                endpoint: String::new(),
            });
        }

        self.send_to(
            idx,
            DaemonEvent::AgentsValues {
                req_seq,
                agents,
                catalogue_models,
                catalogue_providers,
                available_tools: crate::tool::agent_selectable_tools(),
            },
        );
    }
}

fn effort_event(menu: crate::app::runtime::commands::effort::EffortMenu) -> DaemonEvent {
    use crate::app::runtime::commands::effort::EffortMenu;
    match menu {
        EffortMenu::Loading(note) => DaemonEvent::EffortOptions {
            options: Vec::new(),
            selected: 0,
            note,
            state: "loading".to_string(),
        },
        EffortMenu::Unsupported(note) => DaemonEvent::EffortOptions {
            options: Vec::new(),
            selected: 0,
            note,
            state: "unsupported".to_string(),
        },
        EffortMenu::Ready {
            options,
            selected,
            note,
        } => DaemonEvent::EffortOptions {
            options,
            selected,
            note,
            state: "ready".to_string(),
        },
    }
}

#[cfg(test)]
#[path = "requests_effort_tests.rs"]
mod effort_tests;
