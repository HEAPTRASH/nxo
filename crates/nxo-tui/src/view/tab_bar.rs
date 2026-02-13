use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Widget;

use crate::theme::Theme;

/// A single tab entry.
pub struct TabEntry {
    pub label: String,
    pub modified: bool,
}

/// The tab bar for switching between buffers.
pub struct TabBar<'a> {
    pub tabs: &'a [TabEntry],
    pub active_index: usize,
    pub theme: &'a Theme,
}

impl Widget for TabBar<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        // Fill background.
        for x in area.x..area.x + area.width {
            buf[(x, area.y)]
                .set_style(self.theme.tab_style())
                .set_char(' ');
        }

        if self.tabs.is_empty() {
            return;
        }

        let mut spans = Vec::new();
        for (i, tab) in self.tabs.iter().enumerate() {
            let is_active = i == self.active_index;
            let modified = if tab.modified { " +" } else { "" };
            let label = format!(" {}{} ", tab.label, modified);

            let style = if is_active {
                self.theme.tab_active_style()
            } else {
                self.theme.tab_style()
            };

            spans.push(Span::styled(label, style));

            // Separator.
            if i < self.tabs.len() - 1 {
                spans.push(Span::styled("|", self.theme.tab_style()));
            }
        }

        let line = Line::from(spans);
        buf.set_line(area.x, area.y, &line, area.width);
    }
}
