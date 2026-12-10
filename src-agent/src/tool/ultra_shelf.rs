//! `ultra_shelf`: read-only access to what an `/ultra` room found (the additive rename of
//! `secure_shelf`, design section 13). Same actions, but rows are labelled by the preset the room
//! recorded in its `ultra_meta` (`casual`, `ultracode`, `security`; a legacy secure room that was
//! never opened by `/ultra` reads `secure`). Registered only under the `/ultra` dev gate;
//! `secure_shelf` stays until the release flip removes it.

use anyhow::Result;
use serde_json::{json, Value};

use super::secure_shelf::{pick, render, rooms, text_arg, Found};
use super::{Tool, ToolCtx};
use crate::room::shelf::Shelf;

pub struct UltraShelf;

fn label(found: &Found) -> &str {
    found.preset.as_deref().unwrap_or("secure")
}

fn short(id: &str) -> &str {
    &id[..id.len().min(8)]
}

impl Tool for UltraShelf {
    fn name(&self) -> &'static str {
        "ultra_shelf"
    }

    fn description(&self) -> &'static str {
        "Read what the /ultra room (casual, ultracode or security) found in this project, without joining it. Read-only. \
         `sessions` lists the project's rooms with their preset; `list` browses a shelf (claims, evidence, verdicts, findings, notes); \
         `get` reads one item by key; `reports` lists reports and `report` reads one in full; \
         `goals` shows each goal's open, verified and returned counts. Defaults to the newest room."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["sessions", "list", "get", "reports", "report", "goals"], "description": "What to read. Default list."},
                "session": {"type": "string", "description": "Room session id prefix or part of its name. Default: the newest one in this project."},
                "prefix": {"type": "string", "description": "list: only keys starting with this, e.g. claims/ or findings/."},
                "key": {"type": "string", "description": "get/report: the shelf key, e.g. claims/web/ssrf or reports/final."}
            }
        })
    }

    fn run(&self, ctx: &ToolCtx, args: &Value) -> Result<String> {
        let session_dir = ctx.session_dir.as_deref().ok_or_else(|| anyhow::anyhow!("no active session"))?;
        let action = text_arg(args, "action").unwrap_or("list");
        let found = rooms(session_dir)?;
        if action == "sessions" {
            if found.is_empty() {
                return Ok("No ultra room in this project yet.".into());
            }
            let mut out = String::from("Ultra rooms (newest first):\n");
            for f in &found {
                let name = if f.name.is_empty() { "(unnamed)" } else { f.name.as_str() };
                out.push_str(&format!("- {} {} [{}]\n", short(&f.uuid), name, label(f)));
            }
            return Ok(out);
        }
        let room = pick(found, text_arg(args, "session"))?;
        let shelf = Shelf::open_read_only(&crate::room::room_db_path(&room.dir)).map_err(|e| anyhow::anyhow!("{e}"))?;
        let head = format!("{} room {} {}\n", label(&room), short(&room.uuid), room.name);
        Ok(format!("{head}{}", render(&shelf, action, args)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn rows_are_labelled_by_their_recorded_preset_and_a_legacy_room_reads_secure() {
        let f = |preset: Option<&str>| Found { uuid: "abcdef0123".into(), name: "n".into(), dir: PathBuf::new(), preset: preset.map(str::to_string) };
        assert_eq!(label(&f(Some("casual"))), "casual");
        assert_eq!(label(&f(Some("ultracode"))), "ultracode");
        assert_eq!(label(&f(None)), "secure");
        assert_eq!(short("abcdef0123"), "abcdef01");
    }

    #[test]
    fn the_tool_is_named_for_the_rename_and_reads_only() {
        assert_eq!(UltraShelf.name(), "ultra_shelf");
        let params = UltraShelf.parameters();
        let actions: Vec<&str> = params["properties"]["action"]["enum"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        assert_eq!(actions, ["sessions", "list", "get", "reports", "report", "goals"]);
    }

    /// Without the dev gate the tool list is today's: `ultra_shelf` is not in it, `secure_shelf` is.
    #[test]
    fn it_is_registered_only_under_the_gate() {
        assert!(!crate::room::ultra::entry::dev_gate());
        let names: Vec<&str> = super::super::all_tools().iter().map(|t| t.name()).collect();
        assert!(names.contains(&"secure_shelf") && !names.contains(&"ultra_shelf"));
    }
}
