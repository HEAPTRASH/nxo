use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Widget;

use crate::theme::Theme;

/// The command line at the bottom of the screen.
pub struct CommandLine<'a> {
    /// The current input text (e.g., ":wq").
    pub input: &'a str,
    /// Whether command mode is active.
    pub active: bool,
    /// Message to display when not in command mode (e.g., status messages).
    pub message: &'a str,
    pub theme: &'a Theme,
}

impl Widget for CommandLine<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        // Fill background.
        for x in area.x..area.x + area.width {
            buf[(x, area.y)]
                .set_style(self.theme.command_style())
                .set_char(' ');
        }

        let text = if self.active {
            format!(":{}", self.input)
        } else if !self.message.is_empty() {
            self.message.to_string()
        } else {
            String::new()
        };

        let span = Span::styled(&text, self.theme.command_style());
        let line = Line::from(vec![span]);
        buf.set_line(area.x, area.y, &line, area.width);

        // Show cursor in command mode.
        if self.active {
            let cursor_x = area.x + 1 + self.input.len() as u16;
            if cursor_x < area.x + area.width {
                buf[(cursor_x, area.y)]
                    .set_char(' ')
                    .set_style(self.theme.cursor_style);
            }
        }
    }
}
