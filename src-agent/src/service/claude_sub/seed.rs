//! Reseed transcript: when the child's conversation can no longer follow koma's
//! history (rewind, in-place edit, `/compact`, clear, a failed `--resume`, or a
//! sub-agent respawn), a fresh claude conversation starts with the prior turns
//! flattened into one `<koma-prior-conversation>` block.
//!
//! Built only on reseed. Newest messages are kept first up to [`SEED_CAP`]; the
//! first user message (the goal) is always kept.

use crate::dto::chat::{ChatMessage, Role};

/// Cap on the flattened transcript.
pub const SEED_CAP: usize = 400 * 1024;

/// Cap on one message's text inside the transcript.
const PER_MESSAGE_CAP: usize = 16 * 1024;

fn clip(s: &str, cap: usize) -> String {
    if s.len() <= cap {
        return s.to_string();
    }
    let mut end = cap;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n[… {} more bytes cut …]", &s[..end], s.len() - end)
}

fn render(m: &ChatMessage) -> Option<String> {
    let strip = |s: &str| s.replace(crate::dto::chat::CACHE_SPLIT_MARK, "");
    match m.role {
        Role::System => None,
        Role::User => {
            let mut s = format!("[user]\n{}", clip(&strip(&m.content), PER_MESSAGE_CAP));
            let images = m.attachments.iter().filter(|a| a.is_image()).count();
            if images > 0 {
                s.push_str(&format!("\n[{images} image(s) were attached]"));
            }
            Some(s)
        }
        Role::Assistant => {
            let mut s = String::from("[assistant]");
            if !m.content.trim().is_empty() {
                s.push('\n');
                s.push_str(&clip(&m.content, PER_MESSAGE_CAP));
            }
            for c in m.tool_calls.iter().flatten() {
                s.push_str(&format!(
                    "\n[tool call {} id={}] {}",
                    c.function.name,
                    c.id,
                    clip(&c.function.arguments, 2048)
                ));
            }
            Some(s)
        }
        Role::Tool => Some(format!(
            "[tool result id={}]\n{}",
            m.tool_call_id.as_deref().unwrap_or(""),
            clip(&m.content, PER_MESSAGE_CAP)
        )),
    }
}

/// Flatten `prior` (non-system messages before the new turn) into the seed block.
/// `None` when there is nothing to carry over.
pub fn build(prior: &[ChatMessage], cap: usize) -> Option<String> {
    let rendered: Vec<String> = prior.iter().filter_map(render).collect();
    if rendered.is_empty() {
        return None;
    }
    let first_user = prior
        .iter()
        .filter(|m| m.role != Role::System)
        .position(|m| m.role == Role::User);
    // Newest-first fill, always keeping the first user message.
    let mut budget = cap;
    let goal_len = first_user.map(|i| rendered[i].len() + 2).unwrap_or(0);
    budget = budget.saturating_sub(goal_len);
    let mut kept_from = rendered.len();
    for (i, r) in rendered.iter().enumerate().rev() {
        if Some(i) == first_user {
            kept_from = i;
            continue;
        }
        if r.len() + 2 > budget {
            break;
        }
        budget -= r.len() + 2;
        kept_from = i;
    }
    let mut out = String::from(
        "<koma-prior-conversation>\nThis conversation continues from an earlier session. \
         Earlier turns, oldest first:\n\n",
    );
    match first_user {
        Some(g) if g < kept_from => {
            out.push_str(&rendered[g]);
            out.push_str("\n\n");
            let skipped = kept_from - g - 1;
            if skipped > 0 {
                out.push_str(&format!("[… {skipped} earlier message(s) omitted …]\n\n"));
            }
        }
        _ => {
            if kept_from > 0 {
                out.push_str(&format!("[… {kept_from} earlier message(s) omitted …]\n\n"));
            }
        }
    }
    for r in &rendered[kept_from..] {
        out.push_str(r);
        out.push_str("\n\n");
    }
    out.push_str("</koma-prior-conversation>");
    Some(out)
}
