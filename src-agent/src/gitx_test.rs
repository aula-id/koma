use std::path::PathBuf;
use std::process::Command;

use super::*;

fn temp(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("koma-gitx-{tag}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git");
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

pub(crate) fn repo(tag: &str) -> PathBuf {
    let dir = temp(tag);
    git(&dir, &["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("a.txt"), "a").expect("write");
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "one"]);
    dir
}

#[test]
fn outside_a_repo_nothing_is_a_branch() {
    let dir = temp("none");
    assert!(!is_repo(&dir));
    assert_eq!(current_branch(&dir), None);
    assert!(list_heads(&dir).is_empty());
    assert_eq!(rev_parse(&dir, "HEAD"), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_repo_reports_its_branch_heads_and_commits() {
    let dir = repo("repo");
    assert!(is_repo(&dir));
    assert_eq!(current_branch(&dir), Some(Head::Branch("main".into())));
    git(&dir, &["branch", "feat/login"]);
    assert_eq!(list_heads(&dir), vec!["feat/login".to_string(), "main".to_string()]);
    let sha = rev_parse(&dir, "HEAD").expect("sha");
    assert_eq!(sha.len(), 40);
    assert_eq!(rev_parse(&dir, "feat/login"), Some(sha));
    assert_eq!(rev_parse(&dir, "nope"), None);
    assert_eq!(rev_parse(&dir, "--all"), None, "an option is never a revision");
    assert_eq!(default_branch(&dir).as_deref(), Some("main"));
    git(&dir, &["checkout", "-q", "feat/login"]);
    assert_eq!(current_branch(&dir), Some(Head::Branch("feat/login".into())));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_detached_head_is_not_a_branch() {
    let dir = repo("detached");
    git(&dir, &["checkout", "-q", "--detach"]);
    match current_branch(&dir) {
        Some(Head::Detached(sha)) => assert!(!sha.is_empty()),
        other => panic!("{other:?}"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_read_api_writes_nothing() {
    let dir = repo("readonly");
    let before = std::fs::read(dir.join(".git/HEAD")).expect("head");
    let _ = (is_repo(&dir), current_branch(&dir), list_heads(&dir), rev_parse(&dir, "HEAD"), default_branch(&dir));
    assert_eq!(std::fs::read(dir.join(".git/HEAD")).expect("head"), before);
    assert!(!dir.join(".git/index.lock").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn run_keeps_the_formatted_output_and_the_old_error_wording() {
    let dir = repo("run");
    assert!(run(&["rev-parse", "--is-inside-work-tree"], &dir, 10_000).contains("true"));
    let gone = dir.join("gone");
    assert!(run(&["status"], &gone, 1000).starts_with("error: git working directory"));
    let _ = std::fs::remove_dir_all(&dir);
}
