use crossterm::event::{self, poll, Event, KeyCode, KeyEvent, KeyModifiers};
use std::time::Duration;

/// A normalized key input ready to send to the core via SendInput.
#[derive(Debug, Clone)]
pub struct NormalizedKey {
    /// The key name: "a", "Enter", "Escape", "Backspace", "Tab", "Space", etc.
    pub key: String,
    /// Modifier names: "ctrl", "shift", "alt"
    pub modifiers: Vec<String>,
}

/// Poll for a terminal event with a timeout.
/// Returns `None` if no event arrived within the timeout.
pub fn poll_event(timeout: Duration) -> Option<Event> {
    if poll(timeout).ok()? {
        event::read().ok()
    } else {
        None
    }
}

/// Normalize a crossterm KeyEvent into our protocol representation.
pub fn normalize_key(key_event: KeyEvent) -> Option<NormalizedKey> {
    let key = match key_event.code {
        KeyCode::Char(c) => {
            if c == ' ' {
                "Space".to_string()
            } else {
                c.to_string()
            }
        }
        KeyCode::Enter => "Enter".to_string(),
        KeyCode::Esc => "Escape".to_string(),
        KeyCode::Backspace => "Backspace".to_string(),
        KeyCode::Tab => "Tab".to_string(),
        KeyCode::Delete => "Delete".to_string(),
        KeyCode::Up => "Up".to_string(),
        KeyCode::Down => "Down".to_string(),
        KeyCode::Left => "Left".to_string(),
        KeyCode::Right => "Right".to_string(),
        KeyCode::Home => "Home".to_string(),
        KeyCode::End => "End".to_string(),
        KeyCode::PageUp => "PageUp".to_string(),
        KeyCode::PageDown => "PageDown".to_string(),
        KeyCode::Insert => "Insert".to_string(),
        KeyCode::F(n) => format!("F{n}"),
        _ => return None,
    };

    let mut modifiers = Vec::new();
    if key_event.modifiers.contains(KeyModifiers::CONTROL) {
        modifiers.push("ctrl".to_string());
    }
    if key_event.modifiers.contains(KeyModifiers::ALT) {
        modifiers.push("alt".to_string());
    }
    // Only include shift for non-char keys (for chars, the case already
    // reflects shift state).
    if key_event.modifiers.contains(KeyModifiers::SHIFT) {
        match key_event.code {
            KeyCode::Char(_) => {} // shift is implicit in the char
            _ => modifiers.push("shift".to_string()),
        }
    }

    Some(NormalizedKey { key, modifiers })
}
