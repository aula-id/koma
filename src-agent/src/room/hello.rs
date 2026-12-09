//! What the hello frame says about the room's preset: the layout the terminal
//! draws, the slash commands, and the roster (§12.2). Everything comes from
//! the loaded registry's `preset.toml`, so a terminal needs no per-preset
//! constants beyond its layouts.

use serde::{Deserialize, Serialize};

use crate::room::registry::{Origin, Registry};

/// At most this many user lanes ride in the hello; the locked lineup always does.
pub const USER_WINDOW: usize = 48;

/// One roster row for the terminal's vocabulary: who can be addressed, how to
/// draw their name, and which ink their lines take.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HelloMember {
    pub avatar: String,
    pub role: String,
    pub display: String,
    pub alias: String,
    /// `preset` or `user`.
    pub origin: String,
    pub order: u32,
    /// A theme color name: `accent`, `error`, `info`, `warn` or `success`.
    pub ink: String,
}

/// The preset part of a hello frame.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HelloPreset {
    pub preset: String,
    pub layout: String,
    pub commands: Vec<String>,
    pub lineup: Vec<HelloMember>,
    pub lineup_total: usize,
}

impl HelloPreset {
    /// The hello of the shipping `/security` room: the same manifest, minus the commands only an
    /// ultra room answers, so the terminal draws exactly the room it always did.
    pub fn for_secure_room(mut self) -> Self {
        self.commands.retain(|c| !matches!(c.as_str(), "minion" | "budget" | "clear"));
        self
    }
}

/// The ink of a role: the chief is the accent, specialists take the status colors.
pub fn ink_of(role: &str) -> &'static str {
    let name = role.to_lowercase();
    if name.starts_with("chief") {
        "accent"
    } else if name.starts_with("red") {
        "error"
    } else if name.starts_with("review") {
        "info"
    } else if name.starts_with("report") {
        "warn"
    } else {
        "success"
    }
}

/// The hello fields of `registry`: the locked lineup in manifest order, then a
/// window of user lanes (`lineup_total` counts them all).
pub fn hello_preset(registry: &Registry) -> HelloPreset {
    let meta = &registry.preset;
    let layout = if meta.layout.is_empty() { "security" } else { meta.layout.as_str() };
    let row = |id: &str, order: usize| {
        registry.avatar(id).map(|a| HelloMember {
            avatar: a.id.clone(),
            role: a.role.clone(),
            display: registry.display_of(id).to_string(),
            alias: registry.alias_of(id),
            origin: if a.origin == Origin::User { "user" } else { "preset" }.to_string(),
            order: order as u32,
            ink: ink_of(&a.role).to_string(),
        })
    };
    let mut lineup: Vec<HelloMember> = meta.lineup.iter().enumerate().filter_map(|(i, id)| row(id, i)).collect();
    let locked = lineup.len();
    let users: Vec<&str> = registry
        .avatars
        .values()
        .filter(|a| a.origin == Origin::User)
        .map(|a| a.id.as_str())
        .collect();
    let total = locked + users.len();
    lineup.extend(users.into_iter().take(USER_WINDOW).enumerate().filter_map(|(i, id)| row(id, locked + i)));
    HelloPreset {
        preset: meta.id.clone(),
        layout: layout.to_string(),
        commands: meta.commands.clone(),
        lineup,
        lineup_total: total,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::room::registry::RegistryHandle;

    #[test]
    fn the_security_hello_names_its_layout_commands_and_lineup() {
        let reg = RegistryHandle::embedded().expect("registry").current();
        let hello = hello_preset(&reg);
        assert_eq!((hello.preset.as_str(), hello.layout.as_str()), ("security", "security"));
        assert!(hello.commands.contains(&"shelf".to_string()) && !hello.commands.contains(&"target".to_string()));
        let ids: Vec<&str> = hello.lineup.iter().map(|m| m.avatar.as_str()).collect();
        assert_eq!(ids.first(), Some(&"chief"));
        assert!(ids.contains(&"red-web") && ids.contains(&"clerk"));
        assert_eq!(hello.lineup_total, hello.lineup.len());
        let ink = |id: &str| hello.lineup.iter().find(|m| m.avatar == id).map(|m| m.ink.clone());
        assert_eq!(ink("chief").as_deref(), Some("accent"));
        assert_eq!(ink("red-api").as_deref(), Some("error"));
        assert_eq!(ink("reviewer").as_deref(), Some("info"));
        assert_eq!(ink("reporter").as_deref(), Some("warn"));
        assert_eq!(ink("builder").as_deref(), Some("success"));
    }

    #[test]
    fn the_casual_hello_is_the_chat_layout_without_the_checklist_commands() {
        let reg = RegistryHandle::embedded_preset("casual").expect("registry").current();
        let hello = hello_preset(&reg);
        assert_eq!((hello.preset.as_str(), hello.layout.as_str()), ("casual", "chat"));
        for want in ["status", "budget", "leave"] {
            assert!(hello.commands.contains(&want.to_string()), "{want}");
        }
        for gone in ["target", "checklist"] {
            assert!(!hello.commands.contains(&gone.to_string()), "{gone}");
        }
        let ids: Vec<&str> = hello.lineup.iter().map(|m| m.avatar.as_str()).collect();
        assert_eq!(ids, ["chief", "clerk", "coder"]);
        assert!(hello.lineup.iter().all(|m| m.origin == "preset"));
    }

    #[test]
    fn an_empty_registry_falls_back_to_the_security_layout() {
        let hello = hello_preset(&Registry::default());
        assert_eq!(hello.layout, "security");
        assert!(hello.lineup.is_empty());
    }
}
