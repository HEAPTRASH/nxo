use ratatui::style::{Color, Modifier, Style};

/// A complete color scheme for the editor UI.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct Theme {
    pub name: String,

    // Editor viewport
    pub editor_fg: Color,
    pub editor_bg: Color,
    pub line_number_fg: Color,
    pub line_number_bg: Color,
    pub current_line_bg: Color,
    pub cursor_style: Style,

    // Status line
    pub status_fg: Color,
    pub status_bg: Color,
    pub status_mode_fg: Color,
    pub status_mode_bg: Color,

    // Tab bar
    pub tab_fg: Color,
    pub tab_bg: Color,
    pub tab_active_fg: Color,
    pub tab_active_bg: Color,

    // Command line
    pub command_fg: Color,
    pub command_bg: Color,

    // General
    pub border_fg: Color,
    pub selection_bg: Color,
}

impl Theme {
    /// The default gruvbox-inspired dark theme.
    pub fn gruvbox() -> Self {
        Self {
            name: "gruvbox".to_string(),

            editor_fg: Color::Rgb(235, 219, 178),      // fg1
            editor_bg: Color::Rgb(40, 40, 40),         // bg0
            line_number_fg: Color::Rgb(146, 131, 116), // gray
            line_number_bg: Color::Rgb(40, 40, 40),
            current_line_bg: Color::Rgb(50, 48, 47), // bg0_s
            cursor_style: Style::default()
                .fg(Color::Rgb(40, 40, 40))
                .bg(Color::Rgb(235, 219, 178))
                .add_modifier(Modifier::BOLD),

            status_fg: Color::Rgb(235, 219, 178),
            status_bg: Color::Rgb(80, 73, 69), // bg2
            status_mode_fg: Color::Rgb(40, 40, 40),
            status_mode_bg: Color::Rgb(152, 151, 26), // green

            tab_fg: Color::Rgb(168, 153, 132), // gray
            tab_bg: Color::Rgb(50, 48, 47),
            tab_active_fg: Color::Rgb(235, 219, 178),
            tab_active_bg: Color::Rgb(80, 73, 69),

            command_fg: Color::Rgb(235, 219, 178),
            command_bg: Color::Rgb(40, 40, 40),

            border_fg: Color::Rgb(80, 73, 69),
            selection_bg: Color::Rgb(69, 65, 59), // bg1
        }
    }

    // ----- Convenience style builders -----

    pub fn editor_style(&self) -> Style {
        Style::default().fg(self.editor_fg).bg(self.editor_bg)
    }

    pub fn line_number_style(&self) -> Style {
        Style::default()
            .fg(self.line_number_fg)
            .bg(self.line_number_bg)
    }

    pub fn current_line_number_style(&self) -> Style {
        Style::default()
            .fg(self.editor_fg)
            .bg(self.current_line_bg)
            .add_modifier(Modifier::BOLD)
    }

    pub fn current_line_style(&self) -> Style {
        Style::default().fg(self.editor_fg).bg(self.current_line_bg)
    }

    pub fn status_style(&self) -> Style {
        Style::default().fg(self.status_fg).bg(self.status_bg)
    }

    pub fn status_mode_style(&self) -> Style {
        Style::default()
            .fg(self.status_mode_fg)
            .bg(self.status_mode_bg)
            .add_modifier(Modifier::BOLD)
    }

    pub fn tab_style(&self) -> Style {
        Style::default().fg(self.tab_fg).bg(self.tab_bg)
    }

    pub fn tab_active_style(&self) -> Style {
        Style::default()
            .fg(self.tab_active_fg)
            .bg(self.tab_active_bg)
            .add_modifier(Modifier::BOLD)
    }

    pub fn command_style(&self) -> Style {
        Style::default().fg(self.command_fg).bg(self.command_bg)
    }
}

impl Default for Theme {
    fn default() -> Self {
        Self::gruvbox()
    }
}
