//! `progress/<task>` on the shelf: a task's story as plain text, built from the room's own records when
//! someone asks. Nothing is stored, so there is no copy to go stale. Folder listings carry only ids.

use rusqlite::Connection;

use super::store::{self, phase};
use super::user::{self, WhyEvent};
use crate::room::shelf::Shelf;

type R<T> = Result<T, String>;

/// Where progress views live on the shelf. Read-only.
pub const PREFIX: &str = "progress/";

/// The longest test excerpt the timeline carries, in characters.
const EXCERPT_MAX: usize = 300;

/// One task of a folder listing: just enough to name the entry.
#[derive(Debug, Clone, PartialEq)]
pub struct ProgressRow {
    pub id: String,
    pub title: String,
    pub phase: String,
}

/// The task id a shelf key names, when it is a `progress/` key.
pub fn id_of(key: &str) -> Option<&str> {
    key.strip_prefix(PREFIX).map(str::trim).filter(|id| !id.is_empty())
}

/// Every task, by id only: no history is read.
pub fn rows(conn: &Connection) -> R<Vec<ProgressRow>> {
    Ok(store::all_tasks(conn)?.into_iter().map(|t| ProgressRow { id: t.id, title: user::short(&t.title, 120), phase: t.phase }).collect())
}

/// One task's timeline, or `None` when there is no such task.
pub fn render(conn: &Connection, shelf: &Shelf, id: &str) -> R<Option<String>> {
    let Some(t) = store::task(conn, id.trim())? else { return Ok(None) };
    let why = user::task_why(conn, shelf, &t.id)?;
    let mut out = format!("{} · {}\n{} · round {}", t.id, why.title, why.phase, why.review_round);
    if let Some(owner) = t.owner.as_deref().filter(|o| !o.is_empty()) {
        out.push_str(&format!(" · {owner}"));
    }
    if why.held {
        out.push_str(" · held");
    }
    out.push_str("\n\n");
    let mut lines: Vec<String> = Vec::new();
    if t.owner.is_some() || t.phase != phase::QUEUED {
        lines.push(format!("started{}", t.owner.as_deref().map(|o| format!(" by {o}")).unwrap_or_default()));
    }
    if let Some(head) = &t.head_commit {
        lines.push(format!("committed {} (+{} −{} in {} files)", head.chars().take(12).collect::<String>(), t.adds, t.dels, t.files));
    }
    lines.extend(why.events.iter().map(event_line));
    if t.phase == phase::INTEGRATED {
        lines.push("integrated".to_string());
    }
    if lines.is_empty() {
        lines.push("not started yet".to_string());
    }
    out.push_str(&lines.iter().map(|l| format!("- {l}")).collect::<Vec<_>>().join("\n"));
    Ok(Some(out))
}

fn event_line(e: &WhyEvent) -> String {
    let mut line = match e.kind.as_str() {
        "review" => format!("review r{} by {}: {}", e.round, e.who, e.verdict),
        "test" => format!("tester r{} by {}: {}", e.round, e.who, e.verdict),
        "test_run" => format!("test run: {}{}", e.verdict, if e.text.is_empty() { String::new() } else { format!(" ({})", e.text) }),
        "conflict" => format!("conflict {}: {}", e.round, e.text),
        "retry" => format!("retry {}{}", e.round, if e.text.is_empty() { String::new() } else { format!(": {}", e.text) }),
        "blocked" => format!("blocked: {}", e.text),
        "dropped" => format!("dropped: {}", e.text),
        other => format!("{other}: {}", e.text),
    };
    for fix in &e.must_fix {
        line.push_str(&format!("\n    must fix: {fix}"));
    }
    if !e.excerpt.is_empty() {
        line.push_str(&format!("\n    {}", user::short(&e.excerpt.replace('\n', " | "), EXCERPT_MAX)));
    }
    line
}

/// Whether every word is in the task's id, title or timeline. Builds the timeline only when the id and title do not settle it.
pub fn matches(conn: &Connection, shelf: &Shelf, row: &ProgressRow, terms: &[&str]) -> bool {
    let head = format!("{} {} {}", row.id, row.title, row.phase).to_lowercase();
    if terms.iter().all(|t| head.contains(t)) {
        return true;
    }
    let Ok(Some(text)) = render(conn, shelf, &row.id) else { return false };
    let all = format!("{head} {}", text.to_lowercase());
    terms.iter().all(|t| all.contains(t))
}

