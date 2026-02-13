use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Widget;

use crate::theme::Theme;

/// The status line: mode | filename | cursor position | encoding.
pub struct StatusLine<'a> {
    pub mode: &'a str,
    pub file_name: &'a str,
    pub cursor_line: u32,
    pub cursor_col: u32,
    pub modified: bool,
    pub theme: &'a Theme,
}

impl Widget for StatusLine<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        // Fill background.
        for x in area.x..area.x + area.width {
            buf[(x, area.y)]
                .set_style(self.theme.status_style())
                .set_char(' ');
        }

        // Mode badge.
        let mode_text = format!(" {} ", self.mode.to_uppercase());
        let mode_span = Span::styled(mode_text, self.theme.status_mode_style());

        // File name.
        let modified_marker = if self.modified { " [+]" } else { "" };
        let file_text = format!(
            " {}{}",
            if self.file_name.is_empty() {
                "[scratch]"
            } else {
                self.file_name
            },
            modified_marker,
        );
        let file_span = Span::styled(file_text, self.theme.status_style());

        // Right side: cursor position + encoding.
        let right_text = format!(
            "ln {}, col {} | utf-8 ",
            self.cursor_line + 1,
            self.cursor_col + 1,
        );
        let right_span = Span::styled(&right_text, self.theme.status_style());

        // Render left side.
        let left_line = Line::from(vec![mode_span, file_span]);
        buf.set_line(area.x, area.y, &left_line, area.width);

        // Render right side, right-aligned.
        let right_len = right_text.len() as u16;
        if right_len < area.width {
            let right_x = area.x + area.width - right_len;
            let right_line = Line::from(vec![right_span]);
            buf.set_line(right_x, area.y, &right_line, right_len);
        }
    }
}
