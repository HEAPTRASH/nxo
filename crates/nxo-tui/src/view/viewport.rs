use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Widget;

use crate::theme::Theme;

/// The editor viewport: renders buffer lines with line numbers and cursor.
pub struct Viewport<'a> {
    /// Lines of text to display (fetched from core via BufferGetLines).
    lines: &'a [String],
    /// First line number being displayed (0-indexed).
    first_line: u32,
    /// Total lines in the buffer.
    total_lines: u32,
    /// Cursor line (0-indexed, absolute).
    cursor_line: u32,
    /// Cursor column (0-indexed).
    cursor_col: u32,
    /// Current editor mode ("normal", "insert", etc.).
    mode: &'a str,
    /// Theme.
    theme: &'a Theme,
}

impl<'a> Viewport<'a> {
    pub fn new(
        lines: &'a [String],
        first_line: u32,
        total_lines: u32,
        cursor_line: u32,
        cursor_col: u32,
        mode: &'a str,
        theme: &'a Theme,
    ) -> Self {
        Self {
            lines,
            first_line,
            total_lines,
            cursor_line,
            cursor_col,
            mode,
            theme,
        }
    }
}

impl Widget for Viewport<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        const TAB_WIDTH: usize = 4;

        // Gutter width: enough digits for the largest line number + 1 padding.
        let max_line_num = self.first_line + area.height as u32;
        let gutter_width = digit_count(max_line_num.max(self.total_lines)) + 1;

        let text_area = Rect {
            x: area.x + gutter_width,
            y: area.y,
            width: area.width.saturating_sub(gutter_width),
            height: area.height,
        };

        // Fill background.
        for y in area.y..area.y + area.height {
            for x in area.x..area.x + area.width {
                buf[(x, y)]
                    .set_style(self.theme.editor_style())
                    .set_char(' ');
            }
        }

        for (i, line_text) in self.lines.iter().enumerate() {
            let screen_y = area.y + i as u16;
            if screen_y >= area.y + area.height {
                break;
            }

            let abs_line = self.first_line + i as u32;
            let is_current = abs_line == self.cursor_line;

            // Line number gutter.
            let line_num_str = format!(
                "{:>width$} ",
                abs_line + 1,
                width = (gutter_width - 1) as usize
            );
            let gutter_style = if is_current {
                self.theme.current_line_number_style()
            } else {
                self.theme.line_number_style()
            };
            let gutter_span = Span::styled(line_num_str, gutter_style);
            let gutter_line = Line::from(vec![gutter_span]);
            buf.set_line(area.x, screen_y, &gutter_line, gutter_width);

            // Text content.
            let line_style = if is_current {
                self.theme.current_line_style()
            } else {
                self.theme.editor_style()
            };

            // Strip trailing newline for display.
            let display_text = line_text.trim_end_matches('\n').trim_end_matches('\r');

            // Expand tabs to spaces.
            let expanded = expand_tabs(display_text, TAB_WIDTH);

            // Fill current line background fully.
            if is_current {
                for x in text_area.x..text_area.x + text_area.width {
                    buf[(x, screen_y)].set_style(line_style).set_char(' ');
                }
            }

            let text_span = Span::styled(&*expanded, line_style);
            let text_line = Line::from(vec![text_span]);
            buf.set_line(text_area.x, screen_y, &text_line, text_area.width);

            // Render block cursor in normal/visual mode.
            // In insert mode, the hardware bar cursor is used instead.
            if is_current && self.mode != "insert" {
                // Map logical cursor column to visual column (accounting for tabs).
                let visual_col =
                    logical_to_visual_col(display_text, self.cursor_col as usize, TAB_WIDTH);
                let cursor_x = text_area.x + visual_col as u16;
                if cursor_x < text_area.x + text_area.width {
                    let ch = expanded.chars().nth(visual_col).unwrap_or(' ');
                    buf[(cursor_x, screen_y)]
                        .set_char(ch)
                        .set_style(self.theme.cursor_style);
                }
            }
        }

        // Draw tildes for lines past the end of the buffer.
        let rendered = self.lines.len() as u16;
        for y in (area.y + rendered)..area.y + area.height {
            let tilde = Span::styled(
                format!("{:>width$} ", "~", width = (gutter_width - 1) as usize),
                self.theme.line_number_style(),
            );
            buf.set_line(area.x, y, &Line::from(vec![tilde]), gutter_width);
        }
    }
}

/// Count the number of decimal digits in a number.
fn digit_count(n: u32) -> u16 {
    if n == 0 {
        return 1;
    }
    let mut count = 0u16;
    let mut val = n;
    while val > 0 {
        count += 1;
        val /= 10;
    }
    count
}

/// Expand tab characters to spaces, respecting tab stops.
fn expand_tabs(s: &str, tab_width: usize) -> String {
    let mut result = String::with_capacity(s.len());
    let mut col = 0;
    for ch in s.chars() {
        if ch == '\t' {
            let spaces = tab_width - (col % tab_width);
            for _ in 0..spaces {
                result.push(' ');
            }
            col += spaces;
        } else {
            result.push(ch);
            col += 1;
        }
    }
    result
}

/// Map a logical (character) cursor column to a visual column, accounting for tabs.
pub fn logical_to_visual_col(s: &str, logical_col: usize, tab_width: usize) -> usize {
    let mut visual = 0;
    for (i, ch) in s.chars().enumerate() {
        if i >= logical_col {
            break;
        }
        if ch == '\t' {
            visual += tab_width - (visual % tab_width);
        } else {
            visual += 1;
        }
    }
    visual
}
