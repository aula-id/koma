use super::*;

#[test]
fn gui_install_hint_follows_the_distro_family() {
    let cases = [
        ("ID=debian\n", "apt-get install libwebkit2gtk-4.1-0"),
        ("ID=pop\nID_LIKE=\"ubuntu debian\"\n", "apt-get install"),
        ("ID=fedora\n", "dnf install webkit2gtk4.1"),
        (
            "ID=\"rocky\"\nID_LIKE=\"rhel centos fedora\"\n",
            "dnf install",
        ),
        ("ID=arch\n", "pacman -S webkit2gtk-4.1"),
        ("ID=endeavouros\nID_LIKE=arch\n", "pacman -S"),
        (
            "ID=\"opensuse-tumbleweed\"\nID_LIKE=\"opensuse suse\"\n",
            "zypper install",
        ),
    ];
    for (os_release, expected) in cases {
        let hint = gui_install_hint(os_release);
        assert!(hint.contains(expected), "{os_release:?} -> {hint}");
    }
}

#[test]
fn gui_install_hint_names_the_library_when_the_distro_is_unknown() {
    for os_release in ["", "ID=void\n"] {
        let hint = gui_install_hint(os_release);
        assert!(hint.contains("libwebkit2gtk-4.1.so.0"), "{hint}");
        assert!(!hint.contains("sudo"), "{hint}");
    }
}

#[test]
fn window_mode_warns_only_without_gui_conf_outside_debian() {
    use crate::model::linux_window::Mode;
    let (note, warn) = window_mode_note(Some(Mode::Opaque), "ID=fedora\n");
    assert!(note.starts_with("opaque (/etc/koma/gui.conf"), "{note}");
    assert!(!warn);
    let (_, warn) = window_mode_note(Some(Mode::Transparent), "ID=arch\n");
    assert!(!warn, "an explicit choice is respected");
    let (note, warn) = window_mode_note(None, "ID=ubuntu\n");
    assert_eq!(note, "transparent (no gui.conf)");
    assert!(!warn);
    let (_, warn) = window_mode_note(None, "ID=fedora\n");
    assert!(warn);
}

// ─── ClaudeAI (Plan) ────────────────────────────────────────────────────────

mod plan {
    use super::super::*;
    use crate::service::claude_sub::detect::{DetectError, Detected};
    use std::path::PathBuf;

    fn probe(outcome: Option<Result<Detected, DetectError>>) -> PlanProbe {
        PlanProbe {
            configured: true,
            main_on_plan: true,
            bin: Some(PathBuf::from("/usr/local/bin/claude")),
            outcome,
            timed_out: false,
            live_children: Some(1),
            overage: Some("ClaudeAI (Plan) overage: stop on extra usage (default); not blocked.".into()),
        }
    }

    fn text(r: &CheckResult) -> String {
        let mut t = r.headline.clone();
        for d in &r.details {
            t.push('\n');
            t.push_str(d);
        }
        t
    }

    fn assert_clean(r: &CheckResult) {
        let t = text(r);
        assert!(!t.contains("Claude Code"), "{t}");
        assert!(!t.contains('@'), "{t}");
    }

    #[test]
    fn signed_in_reports_path_version_plan_and_children() {
        let r = plan_report(probe(Some(Ok(Detected {
            bin: PathBuf::from("/usr/local/bin/claude"),
            version: (2, 1, 339),
            newer_untested: false,
            subscription_type: Some("max".into()),
        }))));
        assert_eq!(r.status, Status::Ok);
        assert_eq!(
            r.headline,
            "ClaudeAI (Plan) (claude CLI 2.1.339, signed in, max plan, main)"
        );
        let t = text(&r);
        assert!(t.contains("claude CLI: /usr/local/bin/claude"), "{t}");
        assert!(t.contains("signed in: yes"), "{t}");
        assert!(t.contains("subscription: max"), "{t}");
        assert!(t.contains("live claude children: 1 (cap 2"), "{t}");
        assert!(t.contains("overage: stop on extra usage"), "{t}");
        assert_clean(&r);
    }

    #[test]
    fn newer_version_is_noted_and_plan_type_is_scrubbed() {
        let r = plan_report(probe(Some(Ok(Detected {
            bin: PathBuf::from("/x/claude"),
            version: (2, 2, 0),
            newer_untested: true,
            subscription_type: Some("max <a@b.co>".into()),
        }))));
        assert_eq!(r.status, Status::Ok);
        let t = text(&r);
        assert!(t.contains("newer than the tested 2.1.339"), "{t}");
        assert!(t.contains("subscription: maxabco"), "{t}");
        assert_clean(&r);
    }

    #[test]
    fn signed_out_fails_when_main_is_on_plan_and_warns_otherwise() {
        let r = plan_report(probe(Some(Err(DetectError::NotSignedIn))));
        assert_eq!(r.status, Status::Fail);
        assert!(text(&r).contains("signed in: no"));
        assert!(text(&r).contains("claude auth login"));
        let mut p = probe(Some(Err(DetectError::NotSignedIn)));
        p.main_on_plan = false;
        let r = plan_report(p);
        assert_eq!(r.status, Status::Warn);
        assert_eq!(r.headline, "ClaudeAI (Plan) (not signed in)");
    }

    #[test]
    fn failure_text_is_redacted_and_never_names_the_product() {
        let r = plan_report(probe(Some(Err(DetectError::Failed(
            "Claude Code says user@example.com is locked".into(),
        )))));
        assert_clean(&r);
        assert!(text(&r).contains("<email>"));
    }

    #[test]
    fn missing_binary_and_timeout() {
        let mut p = probe(None);
        p.bin = None;
        let r = plan_report(p);
        assert_eq!(r.status, Status::Fail);
        assert!(text(&r).contains("needs the claude CLI"));
        let mut p = probe(None);
        p.timed_out = true;
        let r = plan_report(p);
        assert_eq!(r.status, Status::Warn);
        assert!(r.headline.contains("not responding"));
        assert_clean(&r);
    }

    #[test]
    fn not_configured_is_ok_and_does_not_need_a_binary() {
        let mut p = probe(None);
        p.configured = false;
        p.main_on_plan = false;
        p.bin = None;
        p.live_children = None;
        let r = plan_report(p);
        assert_eq!(r.status, Status::Ok);
        assert_eq!(r.headline, "ClaudeAI (Plan) (not set up)");
        assert!(text(&r).contains("unknown"));
        assert_clean(&r);
    }

    #[test]
    fn counts_only_claude_children_of_koma() {
        let ps = "\
    1     0 /sbin/launchd
  100     1 /Users/u/.local/bin/koma
  101   100 /Users/u/.local/bin/claude
  102   100 claude
  103     1 /opt/homebrew/bin/claude
  104   103 claude
  105   101 koma
  200     1 koma-gui
  201   200 claude
garbage line
";
        assert_eq!(count_claude_children(ps), 3);
        assert_eq!(count_claude_children(""), 0);
    }
}
