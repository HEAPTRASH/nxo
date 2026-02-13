use std::collections::HashMap;

/// Resolves key input to command strings based on the current mode.
///
/// Keybindings are stored in the state store under `keymap.<mode>.<key>`.
/// This module reads from an in-memory cache that is synced from the store.
pub struct KeymapResolver {
    /// mode -> (key_sequence -> command_string)
    /// Key sequences use space-separated key names: "d d", "g g", "Escape".
    bindings: HashMap<String, HashMap<String, String>>,
    /// Partial key sequence accumulator for multi-key bindings.
    /// Stores individual key presses separated by spaces.
    pending: Vec<String>,
}

impl KeymapResolver {
    pub fn new() -> Self {
        Self {
            bindings: HashMap::new(),
            pending: Vec::new(),
        }
    }

    /// Set a keybinding for a mode.
    /// Single keys: "h", "Escape", "C-s"
    /// Multi-key sequences: "d d", "g g" (space-separated)
    /// Legacy single-char concatenated forms like "dd" are auto-converted
    /// to "d d" for backwards compatibility.
    pub fn bind(&mut self, mode: &str, key: &str, command: impl Into<String>) {
        let mode_map = self
            .bindings
            .entry(mode.to_string())
            .or_insert_with(HashMap::new);
        let normalized = normalize_binding_key(key);
        mode_map.insert(normalized, command.into());
    }

    /// Remove a keybinding.
    #[allow(dead_code)]
    pub fn unbind(&mut self, mode: &str, key: &str) {
        if let Some(mode_map) = self.bindings.get_mut(mode) {
            let normalized = normalize_binding_key(key);
            mode_map.remove(&normalized);
        }
    }

    /// Load keybindings from key-value pairs in the state store format.
    /// Keys are expected in format `keymap.<mode>.<key_sequence>`.
    pub fn load_from_store_entries(&mut self, entries: &[(String, String)]) {
        for (key, command) in entries {
            let parts: Vec<&str> = key.splitn(3, '.').collect();
            if parts.len() == 3 && parts[0] == "keymap" {
                let mode = parts[1];
                let key_seq = parts[2];
                self.bind(mode, key_seq, command.clone());
            }
        }
    }

    /// Resolve a key input in the given mode.
    ///
    /// Returns:
    /// - `ResolveResult::Command(cmd)` if a binding matches.
    /// - `ResolveResult::Pending` if the input is a prefix of a multi-key binding.
    /// - `ResolveResult::NoMatch` if nothing matches.
    pub fn resolve(&mut self, mode: &str, key: &str, modifiers: &[String]) -> ResolveResult {
        // Build the full key representation for this single keypress.
        let full_key = format_key(key, modifiers);

        // Append to pending sequence.
        self.pending.push(full_key);

        let pending_str = self.pending.join(" ");

        let mode_map = match self.bindings.get(mode) {
            Some(m) => m,
            None => {
                self.pending.clear();
                return ResolveResult::NoMatch;
            }
        };

        // Exact match?
        if let Some(cmd) = mode_map.get(&pending_str) {
            let result = cmd.clone();
            self.pending.clear();
            return ResolveResult::Command(result);
        }

        // Is the pending sequence a prefix of any multi-key binding?
        // We check that the binding starts with our pending string followed
        // by a space (meaning there are more keys to come).
        let prefix_with_space = format!("{pending_str} ");
        let is_prefix = mode_map.keys().any(|k| k.starts_with(&prefix_with_space));
        if is_prefix {
            return ResolveResult::Pending;
        }

        // No match.
        self.pending.clear();
        ResolveResult::NoMatch
    }

    /// Clear any pending key sequence.
    pub fn clear_pending(&mut self) {
        self.pending.clear();
    }

    /// Get the current pending key sequence (for display).
    pub fn pending(&self) -> String {
        self.pending.join(" ")
    }
}

/// Normalize a binding key string.
/// Single-char keys and named keys (like "Escape", "C-s") are left as-is.
/// Multi-char strings of single ASCII chars (like "dd", "gg") are split
/// into space-separated individual keys: "dd" -> "d d", "gg" -> "g g".
/// Strings already containing spaces are left as-is.
fn normalize_binding_key(key: &str) -> String {
    // If already contains spaces, it's already in the new format.
    if key.contains(' ') {
        return key.to_string();
    }
    // If it contains a dash (modifier like "C-s") or is a named key
    // (length > 1 with uppercase start like "Escape", "Enter"), keep as-is.
    if key.contains('-') {
        return key.to_string();
    }
    // If all chars are single ASCII chars and length > 1, split them.
    // e.g., "dd" -> "d d", "dw" -> "d w"
    if key.len() > 1
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c.is_ascii_punctuation())
    {
        // But exclude named keys like "Escape", "Enter", "Tab", etc.
        // Named keys start with uppercase and are followed by lowercase.
        let first = key.chars().next().unwrap();
        if first.is_ascii_uppercase() && key.chars().skip(1).any(|c| c.is_ascii_lowercase()) {
            // This is a named key like "Escape", "Enter", "Backspace".
            return key.to_string();
        }
        // Multi-char sequence: split into individual keys.
        return key
            .chars()
            .map(|c| c.to_string())
            .collect::<Vec<_>>()
            .join(" ");
    }
    key.to_string()
}

/// Result of resolving a key input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveResult {
    /// A command was resolved.
    Command(String),
    /// The input is a prefix of a multi-key binding; waiting for more input.
    Pending,
    /// No binding matches.
    NoMatch,
}

/// Format a key + modifiers into a canonical string representation.
/// Examples: "a", "C-s", "S-A-Enter"
fn format_key(key: &str, modifiers: &[String]) -> String {
    if modifiers.is_empty() {
        return key.to_string();
    }

    let mut parts = Vec::new();
    for m in modifiers {
        match m.to_lowercase().as_str() {
            "ctrl" | "control" => parts.push("C"),
            "shift" => parts.push("S"),
            "alt" | "meta" => parts.push("A"),
            "super" => parts.push("D"),
            _ => {}
        }
    }
    parts.sort();
    parts.push(key);
    parts.join("-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_single_key_resolve() {
        let mut km = KeymapResolver::new();
        km.bind("normal", "h", "cursor.move left");
        km.bind("normal", "j", "cursor.move down");

        assert_eq!(
            km.resolve("normal", "h", &[]),
            ResolveResult::Command("cursor.move left".to_string())
        );
    }

    #[test]
    fn test_multi_key_resolve() {
        let mut km = KeymapResolver::new();
        km.bind("normal", "dd", "edit.delete-line");
        km.bind("normal", "dw", "edit.delete-word");

        // First 'd' should be pending.
        assert_eq!(km.resolve("normal", "d", &[]), ResolveResult::Pending);
        // Second 'd' completes "dd".
        assert_eq!(
            km.resolve("normal", "d", &[]),
            ResolveResult::Command("edit.delete-line".to_string())
        );
    }

    #[test]
    fn test_modifier_key() {
        let mut km = KeymapResolver::new();
        km.bind("normal", "C-s", "buffer.save");

        assert_eq!(
            km.resolve("normal", "s", &["ctrl".to_string()]),
            ResolveResult::Command("buffer.save".to_string())
        );
    }

    #[test]
    fn test_no_match() {
        let mut km = KeymapResolver::new();
        km.bind("normal", "h", "cursor.move left");

        assert_eq!(km.resolve("normal", "z", &[]), ResolveResult::NoMatch);
    }

    #[test]
    fn test_load_from_store() {
        let mut km = KeymapResolver::new();
        km.load_from_store_entries(&[
            (
                "keymap.normal.h".to_string(),
                "cursor.move left".to_string(),
            ),
            (
                "keymap.insert.Escape".to_string(),
                "mode.set normal".to_string(),
            ),
        ]);

        assert_eq!(
            km.resolve("normal", "h", &[]),
            ResolveResult::Command("cursor.move left".to_string())
        );
        assert_eq!(
            km.resolve("insert", "Escape", &[]),
            ResolveResult::Command("mode.set normal".to_string())
        );
    }

    #[test]
    fn test_escape_does_not_swallow_e() {
        // Regression test: "Escape" binding should not cause "E" key
        // to return Pending.
        let mut km = KeymapResolver::new();
        km.bind("insert", "Escape", "mode.set normal");

        // Pressing "E" in insert mode should be NoMatch, not Pending.
        assert_eq!(km.resolve("insert", "E", &[]), ResolveResult::NoMatch);

        // Pressing "Escape" should still work.
        assert_eq!(
            km.resolve("insert", "Escape", &[]),
            ResolveResult::Command("mode.set normal".to_string())
        );
    }

    #[test]
    fn test_insert_mode_chars_not_swallowed() {
        // Ensure all printable chars in insert mode with only Escape bound
        // return NoMatch.
        let mut km = KeymapResolver::new();
        km.bind("insert", "Escape", "mode.set normal");

        for ch in "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789".chars() {
            let result = km.resolve("insert", &ch.to_string(), &[]);
            assert_eq!(
                result,
                ResolveResult::NoMatch,
                "char '{}' should be NoMatch in insert mode",
                ch
            );
        }
    }
}
