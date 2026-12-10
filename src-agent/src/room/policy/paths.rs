//! Owned paths: the files and folders one code assignment may change.
//!
//! A path is lexical and workspace-relative (`src/login`, `README.md`). Two
//! specs overlap when they are equal or one contains the other. The paths of an
//! assignment live in a side table, so the assignment row keeps its shape.

use std::path::{Component, Path};

use rusqlite::{params, Connection};

use super::R;

const DDL: &str = "CREATE TABLE IF NOT EXISTS ultra_owned_paths(
  assignment_id TEXT PRIMARY KEY,
  paths         TEXT NOT NULL)";

/// `spec` as workspace-relative components joined by `/`, or an error. An
/// absolute path under `workspace` is made relative; `..` may not climb out.
pub fn normalize(spec: &str, workspace: Option<&Path>) -> R<String> {
    let spec = spec.trim();
    if spec.is_empty() {
        return Err("an owned path cannot be empty".to_string());
    }
    let mut path = Path::new(spec).to_path_buf();
    if path.is_absolute() {
        let Some(root) = workspace else {
            return Err(format!("owned path '{spec}' must be relative to the workspace"));
        };
        path = path
            .strip_prefix(root)
            .map_err(|_| format!("owned path '{spec}' is outside the workspace"))?
            .to_path_buf();
    }
    let mut parts: Vec<String> = Vec::new();
    for c in path.components() {
        match c {
            Component::Normal(p) => parts.push(p.to_string_lossy().to_string()),
            Component::CurDir => {}
            Component::ParentDir => {
                if parts.pop().is_none() {
                    return Err(format!("owned path '{spec}' climbs out of the workspace"));
                }
            }
            _ => return Err(format!("owned path '{spec}' must be relative to the workspace")),
        }
    }
    if parts.is_empty() {
        return Err(format!("owned path '{spec}' names the whole workspace; name the files or folders instead"));
    }
    Ok(parts.join("/"))
}

/// Whether `outer` is `inner` or a folder above it. Both normalized.
pub fn contains(outer: &str, inner: &str) -> bool {
    inner == outer || inner.strip_prefix(outer).is_some_and(|rest| rest.starts_with('/'))
}

/// Whether two normalized specs claim any of the same files.
pub fn overlaps(a: &str, b: &str) -> bool {
    contains(a, b) || contains(b, a)
}

/// Whether `path` (as a tool received it) lies inside one of the normalized `owned`.
pub fn covers(owned: &[String], path: &str, workspace: Option<&Path>) -> bool {
    match normalize(path, workspace) {
        Ok(p) => owned.iter().any(|o| contains(o, &p)),
        Err(_) => false,
    }
}

pub fn save(conn: &Connection, assignment_id: &str, paths: &[String]) -> R<()> {
    let err = |e: rusqlite::Error| format!("room storage error: {e}");
    conn.execute(DDL, []).map_err(err)?;
    let text = serde_json::to_string(paths).map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT OR REPLACE INTO ultra_owned_paths(assignment_id, paths) VALUES (?1, ?2)",
        params![assignment_id, text],
    )
    .map_err(err)?;
    Ok(())
}

/// The paths an assignment owns; empty when it declared none.
pub fn of(conn: &Connection, assignment_id: &str) -> Vec<String> {
    conn.query_row("SELECT paths FROM ultra_owned_paths WHERE assignment_id = ?1", [assignment_id], |r| r.get::<_, String>(0))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An absolute workspace root that is absolute on every platform.
    fn root() -> &'static str {
        if cfg!(windows) { "C:\\w" } else { "/w" }
    }

    #[test]
    fn specs_are_normalized_relative_to_the_workspace() {
        assert_eq!(normalize("./src//login/", None).unwrap(), "src/login");
        assert_eq!(normalize("src/a/../b.rs", None).unwrap(), "src/b.rs");
        assert_eq!(normalize(&format!("{}/src/x.rs", root()), Some(Path::new(root()))).unwrap(), "src/x.rs");
        assert!(normalize("/etc/passwd", Some(Path::new(root()))).is_err());
        assert!(normalize("/abs", None).is_err());
        assert!(normalize("../x", None).is_err());
        assert!(normalize("a/../..", None).is_err());
        assert!(normalize(".", None).is_err());
        assert!(normalize("  ", None).is_err());
    }

    #[test]
    fn containment_is_by_whole_components() {
        assert!(contains("src", "src"));
        assert!(contains("src", "src/login.tsx"));
        assert!(!contains("src", "src2/x"));
        assert!(!contains("src/login.tsx", "src"));
        assert!(overlaps("src", "src/a.rs") && overlaps("src/a.rs", "src"));
        assert!(!overlaps("src/a.rs", "src/b.rs"));
    }

    #[test]
    fn covers_reads_a_tool_path() {
        let owned = vec!["src/login.tsx".to_string(), "docs".to_string()];
        let w = Some(Path::new(root()));
        assert!(covers(&owned, "src/login.tsx", w));
        assert!(covers(&owned, &format!("{}/docs/a.md", root()), w));
        assert!(!covers(&owned, "src/other.tsx", w));
        assert!(!covers(&owned, "../w/src/login.tsx.bak", w));
        assert!(!covers(&owned, "/etc/x", w));
    }

    #[test]
    fn paths_round_trip_and_a_missing_table_reads_empty() {
        let conn = Connection::open_in_memory().unwrap();
        assert!(of(&conn, "a1").is_empty());
        save(&conn, "a1", &["src".to_string()]).unwrap();
        assert_eq!(of(&conn, "a1"), vec!["src".to_string()]);
        assert!(of(&conn, "a2").is_empty());
    }
}
