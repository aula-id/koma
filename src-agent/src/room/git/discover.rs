//! Finding the git repos below a folder that is not itself one.
//!
//! The walk is breadth first over `read_dir`, never follows a symlink or junction, skips build and
//! cache folders and every dot folder, and never descends into a repo it found, so a nested repo or a
//! submodule belongs to its parent. A `.git` that is a file (a linked worktree, a gitlink) is not a
//! repo here: two "repos" must never share one common dir, because they would share the
//! `ultra/<room8>/*` branch names. Only after the walk does git run, once per repo found, to drop
//! duplicates by common dir.

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};

use super::RepoId;

/// Levels searched below the root: 1 = sub, 2 = sub-sub (the root itself is level 0).
pub const MAX_DEPTH: usize = 2;
/// Directories read, hard cap.
pub const MAX_DIRS: usize = 4_000;
pub const MAX_REPOS: usize = 64;
pub const SKIP: &[&str] = &["node_modules", "target", "dist", "build", "vendor", "out", "__pycache__"];

/// What the walk found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Discovery {
    /// `(id, top level)`, in id order. The id is the path below the root with `/` separators.
    pub repos: Vec<(RepoId, PathBuf)>,
    /// A cap stopped the walk early.
    pub truncated: bool,
}

/// The repos below `root`, up to [`MAX_DEPTH`] levels down.
pub fn discover_repos(root: &Path) -> Discovery {
    let mut found: Vec<(RepoId, PathBuf)> = Vec::new();
    let mut truncated = false;
    let mut read = 0usize;
    let mut queue: VecDeque<(PathBuf, String, usize)> = VecDeque::new();
    queue.push_back((root.to_path_buf(), String::new(), 0));
    'walk: while let Some((dir, id, depth)) = queue.pop_front() {
        if read >= MAX_DIRS {
            truncated = true;
            break;
        }
        read += 1;
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        let mut names: Vec<(String, PathBuf)> = Vec::new();
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            if !kind.is_dir() || kind.is_symlink() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || SKIP.contains(&name.as_str()) {
                continue;
            }
            names.push((name, entry.path()));
        }
        names.sort();
        for (name, path) in names {
            let child = if id.is_empty() { name } else { format!("{id}/{name}") };
            match std::fs::symlink_metadata(path.join(".git")) {
                Ok(meta) if meta.is_dir() => {
                    if found.len() >= MAX_REPOS {
                        truncated = true;
                        break 'walk;
                    }
                    found.push((child, path));
                }
                // A linked worktree or a gitlink: not a repo of its own, and not searched either.
                Ok(_) => {}
                Err(_) if depth + 1 < MAX_DEPTH => queue.push_back((path, child, depth + 1)),
                Err(_) => {}
            }
        }
    }
    found.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    Discovery { repos: dedupe_by_common_dir(found), truncated }
}

/// Two found repos with the same common dir would share a branch namespace: keep the one with the
/// shorter id.
fn dedupe_by_common_dir(found: Vec<(RepoId, PathBuf)>) -> Vec<(RepoId, PathBuf)> {
    let mut by_common: BTreeMap<PathBuf, (RepoId, PathBuf)> = BTreeMap::new();
    let mut no_common: Vec<(RepoId, PathBuf)> = Vec::new();
    for (id, path) in found {
        let common = crate::gitx::run_ok(&path, &["rev-parse", "--git-common-dir"]).ok().map(|out| {
            let p = PathBuf::from(out.trim());
            let abs = if p.is_absolute() { p } else { path.join(p) };
            abs.canonicalize().unwrap_or(abs)
        });
        match common {
            Some(common) => match by_common.get(&common) {
                Some((kept, _)) if kept.len() <= id.len() => {}
                _ => {
                    by_common.insert(common, (id, path));
                }
            },
            None => no_common.push((id, path)),
        }
    }
    let mut out: Vec<(RepoId, PathBuf)> = by_common.into_values().chain(no_common).collect();
    out.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::room::git::repo_slug;
    use crate::room::ultra::fixtures::Tmp;

    fn repo(root: &Path, rel: &str) {
        let dir = root.join(rel);
        std::fs::create_dir_all(dir.join(".git")).unwrap();
    }

    fn ids(d: &Discovery) -> Vec<&str> {
        d.repos.iter().map(|(id, _)| id.as_str()).collect()
    }

    #[test]
    fn finds_repos_one_and_two_levels_down_in_id_order() {
        let tmp = Tmp::new("disc-levels");
        for rel in ["kantara-player", "kantara-app", "rpx/kantara-player", "kantara-gateway-rs"] {
            repo(tmp.path(), rel);
        }
        let found = discover_repos(tmp.path());
        assert_eq!(ids(&found), ["kantara-app", "kantara-gateway-rs", "kantara-player", "rpx/kantara-player"]);
        assert!(!found.truncated);
    }

    #[test]
    fn a_repo_three_levels_down_is_not_found() {
        let tmp = Tmp::new("disc-deep");
        repo(tmp.path(), "a/b/c");
        repo(tmp.path(), "a/b2");
        assert_eq!(ids(&discover_repos(tmp.path())), ["a/b2"]);
    }

    #[test]
    fn skips_node_modules_target_dist_build_vendor_and_dot_dirs() {
        let tmp = Tmp::new("disc-skip");
        for rel in ["node_modules/x", "target/x", "dist/x", "build/x", "vendor/x", ".cache/x", "ok/node_modules/y", "keep"] {
            repo(tmp.path(), rel);
        }
        assert_eq!(ids(&discover_repos(tmp.path())), ["keep"]);
    }

    #[test]
    fn does_not_descend_into_a_repo_so_nested_repos_and_submodules_are_ignored() {
        let tmp = Tmp::new("disc-nested");
        repo(tmp.path(), "outer");
        repo(tmp.path(), "outer/inner");
        repo(tmp.path(), "outer/vendor-sub/deep");
        assert_eq!(ids(&discover_repos(tmp.path())), ["outer"]);
    }

    #[cfg(unix)]
    #[test]
    fn skips_symlinked_dirs() {
        let tmp = Tmp::new("disc-link");
        let elsewhere = Tmp::new("disc-link-target");
        repo(elsewhere.path(), "real");
        std::os::unix::fs::symlink(elsewhere.path().join("real"), tmp.path().join("linked")).unwrap();
        repo(tmp.path(), "own");
        assert_eq!(ids(&discover_repos(tmp.path())), ["own"]);
    }

    #[test]
    fn a_dot_git_file_worktree_is_skipped() {
        let tmp = Tmp::new("disc-gitfile");
        std::fs::create_dir_all(tmp.path().join("wt")).unwrap();
        std::fs::write(tmp.path().join("wt/.git"), "gitdir: /somewhere/else\n").unwrap();
        repo(tmp.path(), "real");
        assert_eq!(ids(&discover_repos(tmp.path())), ["real"]);
    }

    #[test]
    fn stops_at_max_dirs_and_reports_truncated() {
        let tmp = Tmp::new("disc-cap");
        // MAX_DIRS + a few empty directories at level 1, each is read once.
        for n in 0..(MAX_DIRS + 5) {
            std::fs::create_dir_all(tmp.path().join(format!("d{n:05}"))).unwrap();
        }
        let found = discover_repos(tmp.path());
        assert!(found.truncated);
        assert!(found.repos.is_empty());
    }

    #[test]
    fn repo_slug_is_safe_short_and_stable() {
        assert_eq!(repo_slug("rpx/kantara-player"), "rpx-kantara-player-35c4");
        assert_eq!(repo_slug("rpx/kantara-player"), repo_slug("rpx/kantara-player"));
        assert_ne!(repo_slug("a/b"), repo_slug("a-b"));
        for id in ["x", "Weird Name!/ü", "a/very/long/path/with/many/components/indeed", "-"] {
            let slug = repo_slug(id);
            assert!(slug.len() <= 25, "{slug}");
            assert!(crate::room::git::safe_component(&format!("ultra-r00m1234-abc.{slug}")), "{slug}");
        }
    }
}
