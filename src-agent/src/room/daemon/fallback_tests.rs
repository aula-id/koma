//! A lane with an unusable model asks before using the free model.

use std::sync::Arc;
use std::time::Duration;

use super::*;
use crate::model::app_config::{AppConfig, OAuthConn, OAuthProvider};
use crate::room::ultra::fixtures::*;

fn keyed() -> AppConfig {
    let mut config = config();
    config.providers[0].api_key = "sk-test".into();
    config
}

fn keyless() -> AppConfig {
    config()
}

fn lane(provider: &str, model: &str) -> LaneModel {
    LaneModel { provider: Some(provider.into()), model: Some(model.into()), effort: None }
}

fn gate(load: fn() -> AppConfig) -> Arc<FallbackGate> {
    FallbackGate::for_test(Settings::default(), load, Duration::from_millis(10), Duration::from_millis(40))
}

#[test]
fn a_lane_is_classified_by_what_is_wrong_with_its_connection() {
    let s = Settings::default();
    assert_eq!(classify(&keyless(), &s, &lane("p1", "m1")), Some(FallbackReason::NoKey));
    assert_eq!(classify(&keyed(), &s, &lane("p1", "m1")), None, "a key makes it usable");
    assert_eq!(classify(&keyed(), &s, &lane("gone", "m1")), Some(FallbackReason::ProviderRemoved));
    assert_eq!(classify(&keyed(), &s, &lane("p1", "no-such")), Some(FallbackReason::ModelRemoved));
    assert_eq!(classify(&keyed(), &s, &LaneModel { provider: None, model: Some("m1".into()), effort: None }), None, "the session route is never a fallback");
    assert_eq!(classify(&keyed(), &s, &lane("p2", "m9")), None, "Plan is refused, never a reason to use the free model");
    let mut config = keyed();
    config.oauth_conns.push(OAuthConn { uuid: "x1".into(), name: "xAI".into(), provider: OAuthProvider::Xai, ..Default::default() });
    config.models.push(serde_json::from_value(serde_json::json!({"uuid": "mx", "name": "Grok", "model_id": "grok-4", "provider_uuid": "x1"})).unwrap());
    assert_eq!(classify(&config, &s, &lane("x1", "mx")), Some(FallbackReason::NotSignedIn));
}

#[test]
fn the_claudeai_credit_login_is_never_a_fallback_case() {
    let mut config = keyed();
    config.oauth_conns.push(OAuthConn { uuid: "c1".into(), name: "ClaudeAI (Credit)".into(), provider: OAuthProvider::ClaudeAI, ..Default::default() });
    config.models.push(serde_json::from_value(serde_json::json!({"uuid": "mc", "name": "C", "model_id": "c-1", "provider_uuid": "c1"})).unwrap());
    assert_eq!(classify(&config, &Settings::default(), &lane("c1", "mc")), None);
}

#[test]
fn a_user_chosen_free_model_is_not_a_fallback() {
    let mut config = keyed();
    config.providers.push(serde_json::from_value(serde_json::json!({"uuid": "pf", "name": "free", "api_type": "koma_free"})).unwrap());
    config.models.push(serde_json::from_value(serde_json::json!({"uuid": "mf", "name": "Apple", "model_id": "koma/apple", "provider_uuid": "pf"})).unwrap());
    assert_eq!(classify(&config, &Settings::default(), &lane("pf", "mf")), None);
}

#[test]
fn the_label_is_the_name_the_user_knows() {
    let s = Settings::default();
    assert_eq!(was_label(&keyed(), &s, &lane("p1", "m1")), "Fast");
    assert_eq!(was_label(&keyed(), &s, &lane("p1", "fast-1")), "Fast");
    assert_eq!(was_label(&keyed(), &s, &lane("p1", "unknown-9")), "unknown-9");
}

#[test]
fn a_stored_model_whose_connection_was_removed_stays_on_the_lane_and_is_listed() {
    let tmp = Tmp::new("fb-list");
    write_store_file(&tmp, "security", "models.toml", "schema = 1\n[avatar.red.work]\nprovider = \"gone\"\nmodel = \"m1\"\n[avatar.chief.chat]\nprovider = \"p2\"\nmodel = \"m9\"\n");
    let handle = registry(&tmp, "security", false);
    let reg = handle.current();
    assert_eq!(reg.lane_model("red", LaneKind::Work).provider.as_deref(), Some("gone"), "kept, so the lane can ask");
    assert_eq!(reg.lane_model("chief", LaneKind::Chat).provider, None, "Plan is still skipped");
    let found = lane_fallbacks(&reg, &keyed(), &Settings::default());
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].0.as_str(), found[0].1, found[0].3), ("red", LaneKind::Work, FallbackReason::ProviderRemoved));
    // The lane that runs the session default is never listed.
    assert!(lane_fallbacks(&handle.current(), &keyed(), &Settings::default()).iter().all(|f| f.0 != "chief"));
}

#[tokio::test]
async fn with_nobody_to_ask_a_call_is_refused_and_nothing_is_held() {
    let g = gate(keyless);
    let held = g.hold("red", LaneKind::Work, &lane("p1", "m1"), FallbackReason::NoKey).await;
    let Held::Refused(text) = held else { panic!("{held:?}") };
    assert!(text.contains("Nothing was sent to the free model"), "{text}");
    assert!(g.lanes().is_empty(), "no pending row is left behind");
}

#[tokio::test]
async fn a_held_call_waits_for_the_keep_and_the_keep_is_for_that_failure_only() {
    let g = gate(keyless);
    let _asker = g.asker();
    let waiting = {
        let g = Arc::clone(&g);
        tokio::spawn(async move { g.hold("red", LaneKind::Work, &lane("p1", "m1"), FallbackReason::NoKey).await })
    };
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(!waiting.is_finished(), "it holds, it does not fall back by itself");
    let pending = g.lanes();
    assert_eq!(pending.len(), 1);
    assert_eq!((pending[0].avatar.as_str(), pending[0].lane.as_str(), pending[0].was.as_str(), pending[0].reason.as_str()), ("red", "work", "Fast", "no_key"));
    assert_eq!(pending[0].now, "koma/apple");
    // A keep for a lane that was not on screen changes nothing.
    g.keep_shown(&[shown("blue", "work")]);
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(!waiting.is_finished(), "a lane that was not shown is not kept");
    g.keep_shown(&[shown("red", "work")]);
    assert_eq!(waiting.await.unwrap(), Held::Keep);
    assert!(g.lanes().is_empty(), "nothing left to ask");
    // The keep is remembered for the room, but only for the same failure.
    assert_eq!(g.hold("red", LaneKind::Work, &lane("p1", "m1"), FallbackReason::NoKey).await, Held::Keep);
    let other = {
        let g = Arc::clone(&g);
        tokio::spawn(async move { g.hold("red", LaneKind::Work, &lane("p1", "m1"), FallbackReason::ModelRemoved).await })
    };
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(!other.is_finished(), "a different failure asks again");
    other.abort();
}

#[tokio::test]
async fn the_question_is_put_again_while_held_and_a_stopped_lane_leaves_it() {
    let g = gate(keyless);
    let _asker = g.asker();
    let mut rev = g.watch();
    let waiting = {
        let g = Arc::clone(&g);
        tokio::spawn(async move { g.hold("red", LaneKind::Work, &lane("p1", "m1"), FallbackReason::NoKey).await })
    };
    let mut changes = 0;
    let started = tokio::time::Instant::now();
    while started.elapsed() < Duration::from_millis(300) {
        if tokio::time::timeout(Duration::from_millis(50), rev.changed()).await.is_ok() {
            changes += 1;
        }
    }
    assert!(changes >= 3, "asked again, never decided for the user: {changes}");
    assert!(!waiting.is_finished());
    waiting.abort();
    let _ = waiting.await;
    assert!(g.lanes().is_empty(), "a stopped lane is off the question");
}

#[tokio::test]
async fn pointing_the_lane_at_another_model_ends_the_wait() {
    let tmp = Tmp::new("fb-change");
    write_store_file(&tmp, "security", "models.toml", "schema = 1\n[avatar.red.work]\nprovider = \"gone\"\nmodel = \"m1\"\n");
    let handle = registry(&tmp, "security", false);
    let g = gate(keyed);
    g.attach(Arc::clone(&handle));
    let _asker = g.asker();
    let stale = handle.current().lane_model("red", LaneKind::Work);
    let waiting = {
        let g = Arc::clone(&g);
        let stale = stale.clone();
        tokio::spawn(async move { g.hold("red", LaneKind::Work, &stale, FallbackReason::ProviderRemoved).await })
    };
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(!waiting.is_finished());
    write_store_file(&tmp, "security", "models.toml", "schema = 1\n[avatar.red.work]\nprovider = \"p1\"\nmodel = \"m2\"\n");
    handle.reload_user_layer();
    g.poke();
    let Held::Changed(next) = waiting.await.unwrap() else { panic!("not changed") };
    assert_eq!(next.model.as_deref(), Some("m2"));
}

#[tokio::test]
async fn the_last_client_leaving_ends_the_wait_without_sending_anything() {
    let g = gate(keyless);
    let asker = g.asker();
    let waiting = {
        let g = Arc::clone(&g);
        tokio::spawn(async move { g.hold("red", LaneKind::Work, &lane("p1", "m1"), FallbackReason::NoKey).await })
    };
    tokio::time::sleep(Duration::from_millis(30)).await;
    drop(asker);
    assert!(matches!(waiting.await.unwrap(), Held::Refused(_)));
}

fn shown(avatar: &str, lane: &str) -> crate::room::wire::FallbackLaneRef {
    crate::room::wire::FallbackLaneRef { avatar: avatar.into(), lane: lane.into() }
}
