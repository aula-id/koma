//! Team notes: the short pattern / contract / decision / gotcha notes that casual and ultracode
//! lanes share for one room. They are ordinary shelf rows under `kb/`, so the room's wipe, its
//! database and the per-room scope come for free. Nothing here is ever put into a prompt: a lane
//! looks a note up with `shelf_find` and opens it with `shelf_get`.

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use super::args::{assert_size, fail, parse_object, string_list, text, text_req, Args};
use super::store::{get_row, write_item, ShelfEvent};
use super::{Shelf, ShelfError};

/// Where notes live on the shelf.
pub const PREFIX: &str = "kb/";
/// Where a finished investigation's report lives. `shelf_find` and `shelf_get` read these too, labelled as reports.
pub const REPORTS: &str = "results/";
/// The kinds a note may have.
pub const KINDS: &[&str] = &["pattern", "contract", "decision", "gotcha"];
const MAX_TITLE: usize = 120;
const MAX_BODY: usize = 1500;
const MAX_FILES: usize = 8;
const SNIPPET: usize = 100;
const FIND_DEFAULT: usize = 8;
const FIND_MAX: usize = 20;

/// One note as the browse panel draws it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub key: String,
    pub revision: i64,
    pub updated: i64,
    pub kind: String,
    pub title: String,
    pub body: String,
    pub files: Vec<String>,
    pub author: String,
}

fn note_of(key: &str, revision: i64, updated: i64, content: &str) -> Option<Note> {
    let map = parse_object(content)?;
    let s = |name: &str| map.get(name).and_then(Value::as_str).unwrap_or("").to_string();
    let files = map.get("files").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
    Some(Note { key: key.to_string(), revision, updated, kind: s("kind"), title: s("title"), body: s("body"), files, author: s("author") })
}

fn slug(title: &str) -> String {
    let mut out = String::new();
    for c in title.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
        if out.len() >= 40 {
            break;
        }
    }
    let out = out.trim_end_matches('-').to_string();
    if out.is_empty() { "note".into() } else { out }
}

fn clip(text: &str, max: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out: String = line.chars().take(max).collect();
    if line.chars().count() > max {
        out.push('…');
    }
    out
}

/// Set by the daemon (never the model) on a `shelf_put` made by the chief, which may revise any note.
pub const AS_CHIEF: &str = "as_chief";

/// `shelf_put`: post a note, or revise one when `key` names an existing note. A lane revises only
/// its own notes; the chief may revise any, which keeps the first author and records `revised_by`.
pub(super) fn put(conn: &mut Connection, args: &Args) -> Result<(Value, Vec<ShelfEvent>), ShelfError> {
    let kind = text_req(args, "kind", 16)?;
    if !KINDS.contains(&kind.as_str()) {
        return fail(format!("kind must be one of {}", KINDS.join(", ")));
    }
    let title = text_req(args, "title", MAX_TITLE)?;
    let body = text_req(args, "body", MAX_BODY)?;
    let files = string_list(args, "files", MAX_FILES)?;
    let author = text(args, "author", false, 64)?.unwrap_or_default();
    let tx = conn.transaction()?;
    let chief = args.get(AS_CHIEF).and_then(Value::as_bool).unwrap_or(false);
    let mut first_author: Option<String> = None;
    let mut revised_by: Option<String> = None;
    let (key, expected) = match text(args, "key", false, 128)? {
        Some(key) => {
            if !key.starts_with(PREFIX) || !super::args::valid_key(&key) {
                return fail("A note key starts with kb/");
            }
            let Some(row) = get_row(&tx, &key)? else {
                return fail("Note not found; leave key out to post a new one");
            };
            let before = parse_object(&row.content).and_then(|m| m.get("author").and_then(Value::as_str).map(str::to_string)).unwrap_or_default();
            if !before.is_empty() && before != author {
                if !chief {
                    return fail(format!("{key} is {before}'s note; you can revise only your own. Post a new note instead."));
                }
                revised_by = Some(author.clone());
            }
            first_author = Some(before);
            (key, row.revision)
        }
        None => {
            let base = format!("{PREFIX}{}", slug(&title));
            let mut key = base.clone();
            let mut n = 2;
            while get_row(&tx, &key)?.is_some() {
                key = format!("{base}-{n}");
                n += 1;
            }
            (key, 0)
        }
    };
    let mut record = Map::new();
    record.insert("kind".into(), kind.into());
    record.insert("title".into(), title.into());
    record.insert("body".into(), body.into());
    if !files.is_empty() {
        record.insert("files".into(), json!(files));
    }
    // A chief's revision of another lane's note keeps who first wrote it.
    record.insert("author".into(), first_author.filter(|a| !a.is_empty()).unwrap_or(author).into());
    if let Some(by) = revised_by {
        record.insert("revised_by".into(), by.into());
    }
    let content = serde_json::to_string(&Value::Object(record))?;
    assert_size(&content)?;
    let written = write_item(&tx, &key, &content, expected)?;
    tx.commit()?;
    let event = ShelfEvent { key: written.key.clone(), revision: written.revision };
    Ok((json!({ "ok": true, "key": written.key, "revision": written.revision }), vec![event]))
}

fn all(conn: &Connection) -> Result<Vec<Note>, ShelfError> {
    let mut stmt = conn.prepare("SELECT key, revision, updated, content FROM shelf_items WHERE substr(key, 1, 3) = ?1 ORDER BY key")?;
    let rows = stmt.query_map(params![PREFIX], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?)))?;
    let mut out = Vec::new();
    for row in rows {
        let (key, revision, updated, content) = row?;
        if let Some(note) = note_of(&key, revision, updated, &content) {
            out.push(note);
        }
    }
    Ok(out)
}

/// One stored report, as the finder and `shelf_get` show it.
struct Report {
    key: String,
    revision: i64,
    title: String,
    body: String,
}

/// A report is a `results/` item: a record with a title and a body, or plain text (the key is its title then).
fn report_of(key: &str, revision: i64, content: &str) -> Report {
    let map = parse_object(content);
    let field = |name: &str| map.as_ref().and_then(|m| m.get(name)).and_then(Value::as_str).map(str::to_string);
    Report { key: key.to_string(), revision, title: field("title").unwrap_or_else(|| key.trim_start_matches(REPORTS).to_string()), body: field("body").unwrap_or_else(|| content.to_string()) }
}

fn reports(conn: &Connection) -> Result<Vec<(Report, i64)>, ShelfError> {
    let mut stmt = conn.prepare("SELECT key, revision, updated, content FROM shelf_items WHERE substr(key, 1, 8) = ?1 ORDER BY key")?;
    let rows = stmt.query_map(params![REPORTS], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?)))?;
    let mut out = Vec::new();
    for row in rows {
        let (key, revision, updated, content) = row?;
        out.push((report_of(&key, revision, &content), updated));
    }
    Ok(out)
}

/// `shelf_find`: compact results by text and kind, best match first. No bodies.
pub(super) fn find(conn: &Connection, args: &Args) -> Result<Value, ShelfError> {
    let query = text(args, "query", false, 200)?.unwrap_or_default().to_lowercase();
    let kind = text(args, "kind", false, 16)?;
    if let Some(k) = &kind {
        if !KINDS.contains(&k.as_str()) {
            return fail(format!("kind must be one of {}", KINDS.join(", ")));
        }
    }
    let limit = args.get("limit").and_then(Value::as_u64).map_or(FIND_DEFAULT, |n| (n as usize).clamp(1, FIND_MAX));
    let terms: Vec<&str> = query.split_whitespace().collect();
    let mut hits: Vec<(usize, Note)> = Vec::new();
    for note in all(conn)? {
        if kind.as_deref().is_some_and(|k| k != note.kind) {
            continue;
        }
        let title = note.title.to_lowercase();
        let rest = format!("{} {} {}", note.body, note.files.join(" "), note.key).to_lowercase();
        if !terms.iter().all(|t| title.contains(t) || rest.contains(t)) {
            continue;
        }
        let score = terms.iter().map(|t| if title.contains(t) { 3 } else { 1 }).sum();
        hits.push((score, note));
    }
    hits.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.updated.cmp(&a.1.updated)).then(a.1.key.cmp(&b.1.key)));
    // Reports of finished investigations (`results/`) are searched too. They have no kind, so a kind filter leaves them out.
    let mut found: Vec<(usize, i64, String, Value)> = hits
        .into_iter()
        .map(|(score, n)| (score, n.updated, n.key.clone(), json!({ "type": "note", "key": n.key, "kind": n.kind, "title": n.title, "author": n.author, "files": n.files, "snippet": clip(&n.body, SNIPPET) })))
        .collect();
    if kind.is_none() {
        for (r, updated) in reports(conn)? {
            let title = r.title.to_lowercase();
            let rest = format!("{} {}", r.body, r.key).to_lowercase();
            if !terms.iter().all(|t| title.contains(t) || rest.contains(t)) {
                continue;
            }
            let score = terms.iter().map(|t| if title.contains(t) { 3 } else { 1 }).sum();
            found.push((score, updated, r.key.clone(), json!({ "type": "report", "key": r.key, "title": r.title, "snippet": clip(&r.body, SNIPPET) })));
        }
    }
    found.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
    let total = found.len();
    let notes: Vec<Value> = found.into_iter().take(limit).map(|(_, _, _, v)| v).collect();
    Ok(json!({ "count": total, "notes": notes, "more": total > limit }))
}

/// `shelf_get`: one whole note, or a whole report (`results/<key>`).
pub(super) fn get(conn: &Connection, args: &Args) -> Result<Value, ShelfError> {
    let key = text_req(args, "key", 128)?;
    if key.starts_with(REPORTS) {
        return match get_row(conn, &key)? {
            Some(row) => {
                let r = report_of(&key, row.revision, &row.content);
                Ok(json!({ "type": "report", "key": r.key, "revision": r.revision, "title": r.title, "body": r.body }))
            }
            None => fail("Report not found"),
        };
    }
    let note = get_row(conn, &key)?.filter(|_| key.starts_with(PREFIX)).and_then(|r| note_of(&key, r.revision, r.updated, &r.content));
    match note {
        Some(n) => Ok(json!({ "key": n.key, "revision": n.revision, "kind": n.kind, "title": n.title, "body": n.body, "files": n.files, "author": n.author })),
        None => fail("Note not found"),
    }
}

impl Shelf {
    /// Every note, ordered by key, for the browse panel.
    pub fn notes(&self) -> Result<Vec<Note>, ShelfError> {
        all(&self.lock())
    }

    /// Delete one note. Only `kb/` rows can go; any other key is refused.
    pub fn delete_note(&self, key: &str) -> Result<(), ShelfError> {
        if key.starts_with(super::store::PROGRESS) {
            return fail("progress/ is read-only");
        }
        if !key.starts_with(PREFIX) {
            return fail("Only notes can be deleted here");
        }
        let removed = self.lock().execute("DELETE FROM shelf_items WHERE key = ?1", params![key])?;
        if removed == 0 {
            return fail("Note not found");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn shelf() -> Shelf {
        Shelf::open_in_memory().expect("shelf")
    }

    fn allow() -> Vec<String> {
        ["shelf_put", "shelf_find", "shelf_get"].iter().map(|s| s.to_string()).collect()
    }

    fn put(shelf: &Shelf, args: Value) -> Value {
        shelf.call_as(&allow(), "shelf_put", &args).unwrap_or_else(|e| panic!("shelf_put: {e}"))
    }

    fn find(shelf: &Shelf, args: Value) -> Value {
        shelf.call_as(&allow(), "shelf_find", &args).unwrap_or_else(|e| panic!("shelf_find: {e}"))
    }

    fn pattern(title: &str, body: &str) -> Value {
        json!({ "kind": "pattern", "title": title, "body": body, "files": ["src/http.rs"], "author": "coder" })
    }

    #[test]
    fn a_note_put_by_one_lane_is_found_and_read_back_by_another() {
        let s = shelf();
        let put = put(&s, pattern("Paginated list endpoints", "Use Page<T> from src/http.rs; cursor is the last id."));
        assert_eq!(put["ok"], true);
        let key = put["key"].as_str().expect("key").to_string();
        assert_eq!(key, "kb/paginated-list-endpoints");

        let found = find(&s, json!({ "query": "pagination endpoint cursor" }));
        assert_eq!(found["count"], 0, "every word must match: {found}");
        let found = find(&s, json!({ "query": "paginated cursor" }));
        assert_eq!(found["count"], 1);
        let hit = &found["notes"][0];
        assert_eq!((hit["key"].as_str(), hit["kind"].as_str(), hit["author"].as_str()), (Some(key.as_str()), Some("pattern"), Some("coder")));
        assert!(hit["snippet"].as_str().expect("snippet").contains("Page<T>"));
        assert!(hit.get("body").is_none(), "find returns compact rows: {hit}");

        let got = s.call_as(&allow(), "shelf_get", &json!({ "key": key })).expect("get");
        assert_eq!(got["body"], "Use Page<T> from src/http.rs; cursor is the last id.");
        assert_eq!(got["files"], json!(["src/http.rs"]));
    }

    #[test]
    fn find_filters_by_kind_ranks_titles_first_and_caps_the_result() {
        let s = shelf();
        put(&s, json!({ "kind": "gotcha", "title": "Retry needs idempotency", "body": "The client retries POST twice." }));
        put(&s, json!({ "kind": "contract", "title": "Client", "body": "Retry policy lives in client.rs" }));
        for i in 0..12 {
            put(&s, json!({ "kind": "decision", "title": format!("retry decision {i}"), "body": "x" }));
        }
        let by_kind = find(&s, json!({ "query": "retry", "kind": "gotcha" }));
        assert_eq!(by_kind["count"], 1);
        // A title hit outranks a body hit.
        let all = find(&s, json!({ "query": "retry", "limit": 3 }));
        assert_eq!(all["notes"].as_array().expect("notes").len(), 3);
        assert_eq!((all["count"].as_u64(), all["more"].as_bool()), (Some(14), Some(true)));
        assert_ne!(all["notes"][0]["key"], "kb/client");
        // No query lists the newest notes.
        assert_eq!(find(&s, json!({}))["notes"].as_array().expect("notes").len(), 8);
        assert!(shelf().call_as(&allow(), "shelf_find", &json!({ "kind": "idea" })).is_err());
    }

    #[test]
    fn a_note_is_checked_and_a_same_title_gets_its_own_key() {
        let s = shelf();
        let refused = |args: Value| s.call_as(&allow(), "shelf_put", &args).expect_err("refused").0;
        assert!(refused(json!({ "kind": "idea", "title": "t", "body": "b" })).contains("pattern, contract, decision, gotcha"));
        assert!(refused(json!({ "kind": "gotcha", "title": "t" })).contains("body is required"));
        assert!(refused(json!({ "kind": "gotcha", "title": "t", "body": "x".repeat(1501) })).contains("body"));
        assert!(refused(json!({ "kind": "gotcha", "title": "t", "body": "b", "key": "results/x" })).contains("kb/"));
        assert!(refused(json!({ "kind": "gotcha", "title": "t", "body": "b", "key": "kb/nope" })).contains("not found"));
        let a = put(&s, pattern("Same title", "one"));
        let b = put(&s, pattern("Same title", "two"));
        assert_ne!(a["key"], b["key"]);
        // A key revises the note and bumps its revision.
        let revised = put(&s, json!({ "kind": "pattern", "title": "Same title", "body": "three", "key": a["key"], "author": "coder" }));
        assert_eq!(revised["revision"], 2);
        assert_eq!(s.notes().expect("notes").len(), 2);
    }

    #[test]
    fn a_role_without_the_tools_cannot_use_them_and_the_free_shelf_stays_apart() {
        let s = shelf();
        let none: Vec<String> = vec!["get".into(), "list".into()];
        assert!(s.call_as(&none, "shelf_put", &pattern("t", "b")).expect_err("refused").0.contains("not available"));
        put(&s, pattern("A note", "b"));
        s.call("put", &json!({ "key": "notes/free", "content": "free text", "expected_revision": 0 })).expect("put");
        // Notes and free items do not leak into each other's finds.
        assert_eq!(find(&s, json!({}))["count"], 1);
        assert_eq!(s.notes().expect("notes").len(), 1);
    }

    #[test]
    fn each_room_has_its_own_notes() {
        let (one, two) = (shelf(), shelf());
        put(&one, pattern("Only in one", "b"));
        assert_eq!(find(&one, json!({ "query": "only" }))["count"], 1);
        assert_eq!(find(&two, json!({ "query": "only" }))["count"], 0);
        assert!(two.call_as(&allow(), "shelf_get", &json!({ "key": "kb/only-in-one" })).is_err());
    }

    #[test]
    fn only_notes_can_be_deleted() {
        let s = shelf();
        let key = put(&s, pattern("Doomed", "b"))["key"].as_str().expect("key").to_string();
        s.call("put", &json!({ "key": "notes/free", "content": "x", "expected_revision": 0 })).expect("put");
        assert!(s.delete_note("notes/free").is_err(), "a non-note row is refused");
        assert!(s.delete_note("kb/missing").is_err());
        s.delete_note(&key).expect("delete");
        assert!(s.notes().expect("notes").is_empty());
        assert!(s.call("get", &json!({ "key": "notes/free" })).is_ok());
    }

    #[test]
    fn a_wipe_empties_the_notes_and_the_room_summary_counts_them() {
        let dir = std::env::temp_dir().join(format!("koma-notes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let db = dir.join("room.sqlite");
        let s = Shelf::open(&db).expect("shelf");
        put(&s, pattern("One", "b"));
        put(&s, pattern("Two", "b"));
        assert_eq!(crate::room::lifecycle::summarize(&db).shelf_items, 2);
        s.wipe().expect("wipe");
        assert!(s.notes().expect("notes").is_empty());
        assert_eq!(find(&s, json!({}))["count"], 0);
        assert!(crate::room::lifecycle::summarize(&db).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn put_as(shelf: &Shelf, author: &str, chief: bool, mut args: Value) -> Result<Value, ShelfError> {
        args["author"] = json!(author);
        args[AS_CHIEF] = json!(chief);
        shelf.call_as(&allow(), "shelf_put", &args)
    }

    #[test]
    fn a_lane_revises_only_its_own_note() {
        let s = shelf();
        let first = put_as(&s, "coder", false, pattern("Paginated lists", "v1")).expect("post");
        let key = first["key"].as_str().expect("key").to_string();
        let mut revise = pattern("Paginated lists", "v2");
        revise["key"] = json!(key);
        let mine = put_as(&s, "coder", false, revise.clone()).expect("own revision");
        assert_eq!(mine["revision"], 2);
        let refused = put_as(&s, "coder2", false, revise).expect_err("another lane's note");
        assert!(refused.to_string().contains("coder's note"), "{refused}");
        assert!(refused.to_string().contains("Post a new note"), "{refused}");
        let got = s.call_as(&allow(), "shelf_get", &json!({ "key": key })).expect("get");
        assert_eq!((got["body"].as_str(), got["author"].as_str()), (Some("v2"), Some("coder")));
    }

    #[test]
    fn the_chief_may_revise_any_note_and_the_first_author_stays() {
        let s = shelf();
        let first = put_as(&s, "coder", false, pattern("Paginated lists", "v1")).expect("post");
        let key = first["key"].as_str().expect("key").to_string();
        let mut revise = pattern("Paginated lists", "fixed by the chief");
        revise["key"] = json!(key);
        put_as(&s, "chief", true, revise).expect("chief revision");
        let got = s.call_as(&allow(), "shelf_get", &json!({ "key": key })).expect("get");
        assert_eq!((got["body"].as_str(), got["author"].as_str()), (Some("fixed by the chief"), Some("coder")));
        let raw = s.lock().query_row("SELECT content FROM shelf_items WHERE key = ?1", params![key], |r| r.get::<_, String>(0)).expect("row");
        let record: Value = serde_json::from_str(&raw).expect("json");
        assert_eq!(record["revised_by"], "chief");
    }
}
