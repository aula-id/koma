use super::detect::*;
use super::*;

#[test]
fn parse_version_reads_the_cli_banner() {
    assert_eq!(parse_version("2.1.339 (Claude Code)\n"), Some((2, 1, 339)));
    assert_eq!(parse_version("v2.10.0"), Some((2, 10, 0)));
    assert_eq!(parse_version("2.1.400-beta"), Some((2, 1, 400)));
    assert_eq!(parse_version("garbage"), None);
    assert_eq!(parse_version(""), None);
}

#[test]
fn auth_status_keeps_only_four_fields() {
    let raw = r#"{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"firstParty",
        "subscriptionType":"max","email":"decoy@example.invalid","orgId":"org-decoy","orgName":"Decoy"}"#;
    let s = parse_auth_status(raw).expect("parses");
    assert_eq!(
        s,
        AuthStatus {
            logged_in: true,
            auth_method: Some("claude.ai".into()),
            api_provider: Some("firstParty".into()),
            subscription_type: Some("max".into()),
        }
    );
    let dbg = format!("{s:?}");
    assert!(!dbg.contains("decoy"));
    assert!(!dbg.contains("org-"));
    assert!(check_auth(&s).is_ok());
}

#[test]
fn check_auth_rejects_every_non_plan_login() {
    let base = AuthStatus {
        logged_in: true,
        auth_method: Some("claude.ai".into()),
        api_provider: Some("firstParty".into()),
        subscription_type: None,
    };
    let out = AuthStatus {
        logged_in: false,
        ..base.clone()
    };
    assert_eq!(check_auth(&out), Err(DetectError::NotSignedIn));
    let key = AuthStatus {
        auth_method: Some("api_key".into()),
        ..base.clone()
    };
    assert_eq!(check_auth(&key), Err(DetectError::ApiKey));
    let bedrock = AuthStatus {
        api_provider: Some("bedrock".into()),
        ..base.clone()
    };
    assert!(matches!(
        check_auth(&bedrock),
        Err(DetectError::OtherProvider { .. })
    ));
}

#[test]
fn error_messages_name_the_claude_cli_not_the_product() {
    for e in [
        DetectError::NotFound,
        DetectError::TooOld {
            found: "2.0.1".into(),
        },
        DetectError::NotSignedIn,
        DetectError::ApiKey,
        DetectError::OtherProvider {
            provider: "bedrock".into(),
        },
        DetectError::Unsupported,
        DetectError::Failed("x".into()),
    ] {
        let msg = e.to_string();
        assert!(!msg.contains("Claude Code"), "{msg}");
    }
    assert!(DetectError::NotFound.to_string().contains("the claude CLI"));
}

#[test]
fn redact_emails_masks_addresses() {
    let s = "Third-party apps now draw from your extra usage for user@example.com (a.b+c@x.co)";
    let r = redact_emails(s);
    assert!(!r.contains("user@example.com"));
    assert!(!r.contains("a.b+c@x.co"));
    assert!(r.contains("<email>"));
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "koma-claude-sub-{name}-{}-{}",
        std::process::id(),
        new_uuid()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

use std::path::PathBuf;

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn fake_claude(dir: &std::path::Path, version: &str, auth_json: &str) -> PathBuf {
    // `claude` is a symlink to the committed probe script; only data files are written here.
    let bin = dir.join("claude");
    std::fs::write(dir.join("claude.version"), version).unwrap();
    std::fs::write(dir.join("claude.auth"), auth_json).unwrap();
    let probe = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/service/claude_sub/testdata/probe_claude");
    let _ = std::fs::remove_file(&bin);
    std::os::unix::fs::symlink(probe, &bin).unwrap();
    bin
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn locate_prefers_override_then_path_then_home() {
    let dir = scratch("locate");
    let bin = fake_claude(&dir, "2.1.339", "{}");
    // Override wins.
    assert_eq!(
        locate_with(Some(bin.clone().into_os_string()), None, None),
        Some(bin.clone())
    );
    // A set-but-missing override is a miss, never a fallthrough.
    assert_eq!(
        locate_with(
            Some(dir.join("nope").into_os_string()),
            Some(dir.clone().into_os_string()),
            None
        ),
        None
    );
    // PATH lookup.
    assert_eq!(
        locate_with(None, Some(dir.clone().into_os_string()), None),
        Some(bin.clone())
    );
    // ~/.local/bin fallback.
    let home = scratch("home");
    let local = home.join(".local").join("bin");
    std::fs::create_dir_all(&local).unwrap();
    let hbin = fake_claude(&local, "2.1.339", "{}");
    assert_eq!(locate_with(None, None, Some(home.clone())), Some(hbin));
    assert_eq!(locate_with(None, None, Some(dir.join("empty"))), None);
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&home);
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn detect_with_fake_cli_covers_each_outcome() {
    const OK: &str = r#"{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"firstParty","subscriptionType":"max","email":"decoy@example.invalid","orgId":"org-decoy"}"#;
    let dir = scratch("detect-ok");
    let bin = fake_claude(&dir, "2.1.339", OK);
    let d = detect_with(&bin).await.expect("detects");
    assert_eq!(d.version, (2, 1, 339));
    assert!(!d.newer_untested);
    assert_eq!(d.subscription_type.as_deref(), Some("max"));
    let dbg = format!("{d:?}");
    assert!(!dbg.contains("decoy"));

    let dir2 = scratch("detect-new");
    let bin = fake_claude(&dir2, "2.2.0", OK);
    assert!(detect_with(&bin).await.unwrap().newer_untested);

    let dir3 = scratch("detect-old");
    let bin = fake_claude(&dir3, "2.1.100", OK);
    assert_eq!(
        detect_with(&bin).await,
        Err(DetectError::TooOld {
            found: "2.1.100".into()
        })
    );

    let dir4 = scratch("detect-out");
    let bin = fake_claude(
        &dir4,
        "2.1.339",
        r#"{"loggedIn":false,"authMethod":"none","apiProvider":"firstParty"}"#,
    );
    assert_eq!(detect_with(&bin).await, Err(DetectError::NotSignedIn));

    let dir5 = scratch("detect-key");
    let bin = fake_claude(
        &dir5,
        "2.1.339",
        r#"{"loggedIn":true,"authMethod":"api_key","apiProvider":"firstParty"}"#,
    );
    assert_eq!(detect_with(&bin).await, Err(DetectError::ApiKey));

    for d in [dir, dir2, dir3, dir4, dir5] {
        let _ = std::fs::remove_dir_all(d);
    }
}

#[test]
fn ensure_provider_saved_rolls_back_on_a_failed_save() {
    let mut cfg = AppConfig::default();
    let (_, err) = ensure_provider_saved(&mut cfg, |_| Err(anyhow::anyhow!("disk full")));
    assert_eq!(err.as_deref(), Some("disk full"));
    assert!(cfg.providers.is_empty(), "the unsaved conn was rolled back");
    let (uuid, err) = ensure_provider_saved(&mut cfg, |c| {
        assert_eq!(c.providers.len(), 1, "save sees the new conn");
        Ok(())
    });
    assert_eq!(err, None);
    assert_eq!(cfg.providers.len(), 1);
    // An existing conn is neither re-saved nor removed.
    let (again, err) = ensure_provider_saved(&mut cfg, |_| panic!("not re-saved"));
    assert_eq!((again, err), (uuid, None));
    assert_eq!(cfg.providers.len(), 1);
}

#[test]
fn ensure_provider_is_keyless_and_idempotent() {
    let mut cfg = AppConfig::default();
    let a = ensure_provider(&mut cfg);
    let b = ensure_provider(&mut cfg);
    assert_eq!(a, b);
    assert_eq!(cfg.providers.len(), 1);
    let p = &cfg.providers[0];
    assert_eq!(p.api_type, ApiType::ClaudeSub);
    assert!(p.api_key.is_empty());
    assert_eq!(p.endpoint, ENDPOINT);
    assert_eq!(p.name, PROVIDER_NAME);
    // Storage never touches the OAuth catalogue.
    assert!(cfg.oauth_conns.is_empty());
}

#[test]
fn plan_limits_readout_shows_present_windows_only() {
    let w = |kind: &str, pct: u8, resets_at: i64| PlanWindow {
        kind: kind.into(),
        pct,
        resets_at,
        status: "allowed".into(),
    };
    let both = PlanLimits {
        windows: vec![w("seven_day", 62, 2_000), w("five_hour", 12, 2_000)],
        overage: false,
    };
    assert_eq!(both.readout(1_000), "5h 12% · week 62%");
    let week = PlanLimits {
        windows: vec![w("seven_day", 63, 0)],
        overage: false,
    };
    assert_eq!(week.readout(1_000), "week 63%");
    let expired = PlanLimits {
        windows: vec![w("five_hour", 90, 500), w("seven_day", 63, 2_000)],
        overage: false,
    };
    assert_eq!(expired.readout(1_000), "week 63%");
    assert_eq!(PlanLimits::default().readout(0), "");
}

#[test]
fn plan_limits_roundtrip_serde() {
    let l = PlanLimits {
        windows: vec![PlanWindow {
            kind: "seven_day".into(),
            pct: 63,
            resets_at: 42,
            status: "allowed".into(),
        }],
        overage: true,
    };
    let s = serde_json::to_string(&l).unwrap();
    assert_eq!(serde_json::from_str::<PlanLimits>(&s).unwrap(), l);
}

#[test]
fn static_catalogue_and_effort_caps() {
    let cat = catalogue();
    let ids: Vec<_> = cat.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, MODELS);
    let caps = crate::service::openrouter::effort_caps(&cat, "opus");
    assert!(caps.supported && !caps.mandatory);
    assert_eq!(caps.efforts, EFFORTS);
}

#[test]
fn context_window_defaults_then_follows_reports() {
    assert_eq!(context_window("unseen-alias"), DEFAULT_CONTEXT_WINDOW);
    record_context_window("test-alias", 1_000_000);
    assert_eq!(context_window("test-alias"), 1_000_000);
    record_context_window("test-alias", 0);
    assert_eq!(context_window("test-alias"), 1_000_000);
}

#[tokio::test]
async fn stream_complete_plan_refuses_a_non_plan_route() {
    // Never reaches the registry (no claude process, real or fake).
    let client = OpenRouterClient::new();
    let conn = Conn {
        endpoint: "https://example.invalid",
        api_key: "",
        api_type: ApiType::OpenAiCompatible,
        account_id: "",
        oauth_uuid: "",
        install_id: "",
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    client
        .stream_complete_plan(
            conn,
            PlanCtx::default(),
            "sonnet",
            "",
            Vec::new(),
            &[],
            &[],
            None,
            tx,
        )
        .await
        .unwrap();
    match rx.recv().await {
        Some(StreamEvent::Error(e)) => assert!(e.contains("not ClaudeAI (Plan)"), "{e}"),
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn stream_complete_refuses_plan_without_ctx() {
    let client = OpenRouterClient::new();
    let conn = Conn {
        endpoint: ENDPOINT,
        api_key: "",
        api_type: ApiType::ClaudeSub,
        account_id: "",
        oauth_uuid: "",
        install_id: "",
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    client
        .stream_complete(
            conn,
            "sonnet",
            "",
            "",
            Vec::new(),
            &[],
            &[],
            None,
            0,
            tx,
        )
        .await
        .unwrap();
    match rx.recv().await {
        Some(StreamEvent::Error(m)) => assert_eq!(m, NO_CTX_ERROR),
        other => panic!("expected the no-ctx error, got {other:?}"),
    }
}

#[test]
fn legacy_claude_oauth_conn_displays_as_credit() {
    use crate::model::app_config::{OAuthConn, OAuthProvider};
    let old = OAuthConn {
        name: "claude (someone@example.com)".into(),
        provider: OAuthProvider::ClaudeAI,
        ..OAuthConn::default()
    };
    assert_eq!(old.display_name(), "ClaudeAI (Credit) · someone@example.com");
    let unnamed = OAuthConn {
        provider: OAuthProvider::ClaudeAI,
        ..OAuthConn::default()
    };
    assert_eq!(unnamed.display_name(), CREDIT_LABEL);
    let custom = OAuthConn {
        name: "Work account".into(),
        provider: OAuthProvider::ClaudeAI,
        ..OAuthConn::default()
    };
    assert_eq!(custom.display_name(), "Work account");
    let other = OAuthConn {
        name: "codex (x)".into(),
        provider: OAuthProvider::Codex,
        ..OAuthConn::default()
    };
    assert_eq!(other.display_name(), "codex (x)");
    assert_eq!(OAuthProvider::ClaudeAI.label(), CREDIT_LABEL);
    assert_eq!(OAuthProvider::ClaudeAI.wire_id(), "claudeai");
}

#[test]
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn gui_provider_list_has_plan_before_credit() {
    let rows = crate::service::oauth::registry::oauth_providers();
    let plan = rows.iter().position(|(id, _, _)| *id == WIRE_ID).unwrap();
    let credit = rows.iter().position(|(id, _, _)| *id == "claudeai").unwrap();
    assert_eq!(credit, plan + 1);
    assert_eq!(rows[plan].2, "detect");
    assert_eq!(rows[credit].1, CREDIT_LABEL);
}

#[test]
fn stat_state_reads_after_the_last_paren() {
    use super::stat_is_dead;
    assert!(stat_is_dead("42 (sh) Z 1 42 42 0"));
    assert!(stat_is_dead("42 (odd) name)) X 1"));
    assert!(!stat_is_dead("42 (sleep) S 1 42 42 0"));
    assert!(!stat_is_dead("42 (a (b) c) R 1"));
    assert!(!stat_is_dead("garbage"));
}

/// A killed child nobody has reaped yet is a zombie; it must count as dead (the
/// distro CI containers' PID 1 never reaps orphaned grandchildren).
#[test]
#[cfg(target_os = "linux")]
fn an_unreaped_zombie_is_not_alive() {
    let mut child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
    let pid = i64::from(child.id());
    assert!(super::pid_alive(pid));
    // SAFETY: plain SIGKILL to our own child.
    unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
    // Wait for it to exit without reaping it.
    let mut zombie = false;
    for _ in 0..100 {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        if super::stat_is_dead(&stat) {
            zombie = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(zombie, "child never became a zombie");
    assert!(!super::pid_alive(pid));
    let _ = child.wait();
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn committed_fake_wrappers_are_executable() {
    use std::os::unix::fs::PermissionsExt;
    let data = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/service/claude_sub/testdata");
    for name in ["claude", "probe_claude"] {
        let mode = std::fs::metadata(data.join(name)).unwrap().permissions().mode();
        assert!(mode & 0o111 != 0, "{name} must keep its exec bit");
    }
    let dir = scratch("wrapper");
    let bin = fake_claude(&dir, "2.1.339", "{}");
    let out = std::process::Command::new(&bin).arg("--version").output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("2.1.339"));
    let _ = std::fs::remove_dir_all(&dir);
}
