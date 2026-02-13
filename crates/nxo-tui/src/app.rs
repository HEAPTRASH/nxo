use std::io;
use std::time::{Duration, Instant};

use crossterm::cursor::SetCursorStyle;
use crossterm::event::{Event as CEvent, KeyEventKind};
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode,
    enable_raw_mode,
};
use crossterm::execute;
use nxo_proto::editor::editor_service_client::EditorServiceClient;
use nxo_proto::editor::*;
use nxo_proto::types::BufferInfo;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Layout, Constraint, Direction, Position};
use tokio::sync::mpsc;
use tokio_stream::StreamExt;
use tonic::transport::Channel;
use tracing::{debug, info, warn};

use crate::input::{normalize_key, poll_event};
use crate::theme::Theme;
use crate::view::command_line::CommandLine;
use crate::view::status_line::StatusLine;
use crate::view::tab_bar::{TabBar, TabEntry};
use crate::view::viewport::{Viewport, logical_to_visual_col};

/// Application state for the TUI.
pub struct App {
    /// gRPC client for communicating with nxo-core.
    client: EditorServiceClient<Channel>,
    /// Our assigned client ID from the core.
    client_id: String,
    /// The ratatui terminal.
    terminal: Terminal<CrosstermBackend<io::Stdout>>,
    /// Current theme.
    theme: Theme,

    // ----- Cached state from core -----
    /// Current editor mode.
    mode: String,
    /// Buffer lines for the current viewport.
    viewport_lines: Vec<String>,
    /// First visible line in the viewport.
    scroll_offset: u32,
    /// Total lines in the active buffer.
    total_lines: u32,
    /// Buffer version.
    buffer_version: u64,
    /// Active buffer ID.
    active_buffer: u64,
    /// Cursor position.
    cursor_line: u32,
    cursor_col: u32,
    /// List of open buffers.
    buffers: Vec<BufferInfo>,

    // ----- Command line state -----
    /// Whether command mode is active (typing after ':').
    command_active: bool,
    /// Current command input.
    command_input: String,
    /// Status message displayed in command line area.
    message: String,
    /// When the status message was set (for auto-clear).
    message_time: Option<Instant>,

    /// Whether the app should quit.
    should_quit: bool,

    /// Receiver for server-side event notifications.
    event_rx: mpsc::UnboundedReceiver<()>,
}

impl App {
    /// Create a new App with an established gRPC connection.
    pub async fn new(
        mut client: EditorServiceClient<Channel>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        // Register as a UI client.
        let resp = client
            .register(RegisterRequest {
                name: "nxo-tui".to_string(),
                version: env!("CARGO_PKG_VERSION").to_string(),
                client_type: "ui".to_string(),
                namespaces: vec![],
                commands: vec![],
                config: None,
            })
            .await?;

        let reg = resp.into_inner();
        if !reg.ok {
            return Err(format!("registration failed: {}", reg.error).into());
        }

        let client_id = reg.client_id;
        info!("registered with core as {client_id}");

        // Subscribe to all events from the core.
        let (event_tx, event_rx) = mpsc::unbounded_channel::<()>();
        let mut sub_client = client.clone();
        let sub_resp = sub_client
            .subscribe(SubscribeRequest {
                client_id: client_id.clone(),
                event_types: vec![],   // all events
                key_patterns: vec![],  // all keys
            })
            .await;

        match sub_resp {
            Ok(resp) => {
                let mut stream = resp.into_inner();
                tokio::spawn(async move {
                    while let Some(result) = stream.next().await {
                        match result {
                            Ok(_event) => {
                                // Signal the main loop that state changed.
                                if event_tx.send(()).is_err() {
                                    break; // receiver dropped
                                }
                            }
                            Err(e) => {
                                warn!("subscribe stream error: {e}");
                                break;
                            }
                        }
                    }
                    debug!("subscribe stream ended");
                });
            }
            Err(e) => {
                warn!("failed to subscribe, falling back to polling: {e}");
                // Create a dummy channel that never sends — effectively
                // reverts to polling behavior since select! will always
                // hit the timeout branch.
            }
        }

        // Initialize terminal.
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        execute!(stdout, EnterAlternateScreen)?;
        let backend = CrosstermBackend::new(stdout);
        let terminal = Terminal::new(backend)?;

        Ok(Self {
            client,
            client_id,
            terminal,
            theme: Theme::default(),
            mode: "normal".to_string(),
            viewport_lines: vec![],
            scroll_offset: 0,
            total_lines: 0,
            buffer_version: 0,
            active_buffer: 0,
            cursor_line: 0,
            cursor_col: 0,
            buffers: vec![],
            command_active: false,
            command_input: String::new(),
            message: String::new(),
            message_time: None,
            should_quit: false,
            event_rx,
        })
    }

    /// Run the main event loop.
    pub async fn run(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        // Send initial resize.
        let size = self.terminal.size()?;
        self.send_resize(size.width, size.height).await;

        // Initial fetch and render.
        self.fetch_state().await;
        self.fetch_viewport().await;
        self.draw()?;

        loop {
            // Auto-clear old status messages.
            let needs_clear = self.auto_clear_message();

            // Wait for either: a terminal event, a server event, or a
            // timeout (for auto-clear checks, capped at 1s).
            let dirty = tokio::select! {
                // Check for terminal input events.
                // poll_event is blocking, so run it in a spawn_blocking.
                result = tokio::task::spawn_blocking(|| {
                    poll_event(Duration::from_millis(100))
                }) => {
                    match result {
                        Ok(Some(event)) => {
                            match event {
                                CEvent::Key(key_event) => {
                                    if key_event.kind == KeyEventKind::Press {
                                        self.handle_key(key_event).await;
                                    }
                                }
                                CEvent::Resize(w, h) => {
                                    self.send_resize(w, h).await;
                                }
                                _ => {}
                            }
                            true // input handled, state likely changed
                        }
                        Ok(None) => needs_clear, // timeout, only redraw if message cleared
                        Err(_) => false, // spawn_blocking error, unlikely
                    }
                }
                // Server event notification.
                _ = self.event_rx.recv() => {
                    // Drain any buffered notifications.
                    while self.event_rx.try_recv().is_ok() {}
                    true // state changed
                }
            };

            if dirty {
                self.fetch_state().await;
                self.fetch_viewport().await;
            }

            self.draw()?;

            // Update terminal cursor style based on mode.
            let cursor_style = if self.mode == "insert" {
                SetCursorStyle::SteadyBar
            } else {
                SetCursorStyle::SteadyBlock
            };
            let _ = execute!(io::stdout(), cursor_style);

            if self.should_quit {
                break;
            }
        }

        Ok(())
    }

    /// Handle a key event.
    async fn handle_key(&mut self, key_event: crossterm::event::KeyEvent) {
        // If in command mode, handle locally.
        if self.command_active {
            self.handle_command_key(key_event).await;
            return;
        }

        // Check for ':' to enter command mode (only in normal mode).
        if self.mode == "normal" {
            if let crossterm::event::KeyCode::Char(':') = key_event.code {
                if key_event.modifiers.is_empty() {
                    self.command_active = true;
                    self.command_input.clear();
                    self.message.clear();
                    return;
                }
            }
        }

        // Forward to core via SendInput.
        if let Some(normalized) = normalize_key(key_event) {
            let resp = self
                .client
                .send_input(SendInputRequest {
                    client_id: self.client_id.clone(),
                    key: normalized.key,
                    modifiers: normalized.modifiers,
                })
                .await;

            if let Err(e) = resp {
                warn!("send_input failed: {e}");
            }
        }
    }

    /// Handle a key while in command mode.
    async fn handle_command_key(
        &mut self,
        key_event: crossterm::event::KeyEvent,
    ) {
        match key_event.code {
            crossterm::event::KeyCode::Enter => {
                let cmd = self.command_input.clone();
                self.command_active = false;
                self.command_input.clear();
                self.execute_ex_command(&cmd).await;
            }
            crossterm::event::KeyCode::Esc => {
                self.command_active = false;
                self.command_input.clear();
            }
            crossterm::event::KeyCode::Backspace => {
                self.command_input.pop();
                if self.command_input.is_empty() {
                    self.command_active = false;
                }
            }
            crossterm::event::KeyCode::Char(c) => {
                self.command_input.push(c);
            }
            _ => {}
        }
    }

    /// Execute an ex-style command (e.g., "w", "q", "wq").
    async fn execute_ex_command(&mut self, cmd: &str) {
        let cmd = cmd.trim();
        match cmd {
            "q" | "quit" => {
                // Check if any buffer is modified.
                let has_modified = self.buffers.iter().any(|b| b.modified);
                if has_modified {
                    self.set_message(
                        "unsaved changes! use :q! to force quit, or :wq to save and quit",
                    );
                } else {
                    self.should_quit = true;
                }
            }
            "q!" | "quit!" => {
                self.should_quit = true;
            }
            "w" | "write" => {
                // Execute buffer.save via gRPC, awaiting the result.
                match self
                    .client
                    .execute(ExecuteRequest {
                        client_id: self.client_id.clone(),
                        command: "buffer.save".to_string(),
                        args: vec![],
                    })
                    .await
                {
                    Ok(resp) => {
                        let inner = resp.into_inner();
                        if inner.ok {
                            self.set_message("saved");
                        } else {
                            self.set_message(format!("save failed: {}", inner.error));
                        }
                    }
                    Err(e) => {
                        self.set_message(format!("save error: {e}"));
                    }
                }
            }
            "wq" => {
                match self
                    .client
                    .execute(ExecuteRequest {
                        client_id: self.client_id.clone(),
                        command: "buffer.save".to_string(),
                        args: vec![],
                    })
                    .await
                {
                    Ok(resp) => {
                        let inner = resp.into_inner();
                        if inner.ok {
                            self.should_quit = true;
                        } else {
                            self.set_message(format!(
                                "save failed, not quitting: {}",
                                inner.error
                            ));
                        }
                    }
                    Err(e) => {
                        self.set_message(format!("save error, not quitting: {e}"));
                    }
                }
            }
            "bn" | "bnext" => {
                let _ = self
                    .client
                    .execute(ExecuteRequest {
                        client_id: self.client_id.clone(),
                        command: "buffer.next".to_string(),
                        args: vec![],
                    })
                    .await;
            }
            "bp" | "bprev" => {
                let _ = self
                    .client
                    .execute(ExecuteRequest {
                        client_id: self.client_id.clone(),
                        command: "buffer.prev".to_string(),
                        args: vec![],
                    })
                    .await;
            }
            _ if cmd.starts_with("e ") || cmd.starts_with("edit ") => {
                // :e <path> / :edit <path> — open a file.
                let path = cmd
                    .strip_prefix("e ")
                    .or_else(|| cmd.strip_prefix("edit "))
                    .unwrap_or("")
                    .trim();
                if path.is_empty() {
                    self.set_message("usage: :e <file>");
                } else {
                    match self
                        .client
                        .execute(ExecuteRequest {
                            client_id: self.client_id.clone(),
                            command: "buffer.open".to_string(),
                            args: vec![path.to_string()],
                        })
                        .await
                    {
                        Ok(resp) => {
                            let inner = resp.into_inner();
                            if inner.ok {
                                self.scroll_offset = 0;
                                self.set_message(format!("opened: {path}"));
                            } else {
                                self.set_message(format!("open failed: {}", inner.error));
                            }
                        }
                        Err(e) => {
                            self.set_message(format!("open error: {e}"));
                        }
                    }
                }
            }
            _ => {
                // Try to execute as a core command.
                let parts: Vec<&str> = cmd.splitn(2, ' ').collect();
                let command = parts[0].to_string();
                let args: Vec<String> = if parts.len() > 1 {
                    parts[1]
                        .split_whitespace()
                        .map(String::from)
                        .collect()
                } else {
                    vec![]
                };

                match self
                    .client
                    .execute(ExecuteRequest {
                        client_id: self.client_id.clone(),
                        command,
                        args,
                    })
                    .await
                {
                    Ok(resp) => {
                        let inner = resp.into_inner();
                        if !inner.ok {
                            self.set_message(format!("error: {}", inner.error));
                        } else {
                            self.set_message(format!(":{cmd}"));
                        }
                    }
                    Err(e) => {
                        self.set_message(format!("error: {e}"));
                    }
                }
            }
        }
    }

    /// Fetch editor state from the core (mode, cursor, buffer list).
    async fn fetch_state(&mut self) {
        // Get mode.
        if let Ok(resp) = self
            .client
            .get(GetRequest {
                pattern: "editor.*".to_string(),
            })
            .await
        {
            for kv in &resp.get_ref().items {
                match kv.key.as_str() {
                    "editor.mode" => self.mode = kv.value.clone(),
                    "editor.active_buffer" => {
                        if let Ok(id) = kv.value.parse() {
                            self.active_buffer = id;
                        }
                    }
                    _ => {}
                }
            }
        }

        // Get cursor position from buffer state.
        if self.active_buffer > 0 {
            let pattern = format!("buffer.{}.*", self.active_buffer);
            if let Ok(resp) = self
                .client
                .get(GetRequest { pattern })
                .await
            {
                let prefix = format!("buffer.{}.", self.active_buffer);
                for kv in &resp.get_ref().items {
                    let suffix = kv.key.strip_prefix(&prefix).unwrap_or("");
                    match suffix {
                        "cursor.line" => {
                            if let Ok(v) = kv.value.parse() {
                                self.cursor_line = v;
                            }
                        }
                        "cursor.col" => {
                            if let Ok(v) = kv.value.parse() {
                                self.cursor_col = v;
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        // Get buffer list.
        if let Ok(resp) = self.client.buffer_list(BufferListRequest {}).await {
            self.buffers = resp.into_inner().buffers;
        }
    }

    /// Fetch the visible lines from the active buffer.
    async fn fetch_viewport(&mut self) {
        if self.active_buffer == 0 {
            // Try to find the first buffer.
            if let Some(buf) = self.buffers.first() {
                self.active_buffer = buf.id;
            } else {
                return;
            }
        }

        // Calculate viewport height (total height minus tab bar, status, command).
        let viewport_height = self
            .terminal
            .size()
            .map(|s| s.height.saturating_sub(3))
            .unwrap_or(20) as u32;

        // Ensure cursor is visible: adjust scroll_offset.
        if self.cursor_line < self.scroll_offset {
            self.scroll_offset = self.cursor_line;
        }
        if self.cursor_line >= self.scroll_offset + viewport_height {
            self.scroll_offset =
                self.cursor_line.saturating_sub(viewport_height - 1);
        }

        let start_line = self.scroll_offset;
        let end_line = self.scroll_offset + viewport_height;

        match self
            .client
            .buffer_get_lines(BufferGetLinesRequest {
                buffer_id: self.active_buffer,
                start_line,
                end_line,
            })
            .await
        {
            Ok(resp) => {
                let inner = resp.into_inner();
                self.viewport_lines = inner.lines;
                self.total_lines = inner.total_lines;
                self.buffer_version = inner.version;
            }
            Err(e) => {
                debug!("buffer_get_lines failed: {e}");
            }
        }
    }

    /// Draw the full UI.
    fn draw(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        let theme = self.theme.clone();
        let mode = self.mode.clone();
        let viewport_lines = self.viewport_lines.clone();
        let scroll_offset = self.scroll_offset;
        let total_lines = self.total_lines;
        let cursor_line = self.cursor_line;
        let cursor_col = self.cursor_col;
        let buffers = self.buffers.clone();
        let active_buffer = self.active_buffer;
        let command_active = self.command_active;
        let command_input = self.command_input.clone();
        let message = self.message.clone();

        self.terminal.draw(|frame| {
            let area = frame.area();

            // Layout: tab bar (1) | viewport (flex) | status (1) | command (1).
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(1),  // tab bar
                    Constraint::Min(1),     // viewport
                    Constraint::Length(1),  // status line
                    Constraint::Length(1),  // command line
                ])
                .split(area);

            // Tab bar.
            let tabs: Vec<TabEntry> = buffers
                .iter()
                .map(|b| {
                    let label = if b.file_path.is_empty() {
                        format!("[scratch:{}]", b.id)
                    } else {
                        // Show just the file name.
                        std::path::Path::new(&b.file_path)
                            .file_name()
                            .map(|f| f.to_string_lossy().to_string())
                            .unwrap_or_else(|| b.file_path.clone())
                    };
                    TabEntry {
                        label,
                        modified: b.modified,
                    }
                })
                .collect();

            let active_index = buffers
                .iter()
                .position(|b| b.id == active_buffer)
                .unwrap_or(0);

            frame.render_widget(
                TabBar {
                    tabs: &tabs,
                    active_index,
                    theme: &theme,
                },
                chunks[0],
            );

            // Viewport.
            let viewport_area = chunks[1];
            frame.render_widget(
                Viewport::new(
                    &viewport_lines,
                    scroll_offset,
                    total_lines,
                    cursor_line,
                    cursor_col,
                    &mode,
                    &theme,
                ),
                viewport_area,
            );

            // Set the hardware terminal cursor position.
            // Compute gutter width the same way Viewport does.
            let max_ln = scroll_offset + viewport_area.height as u32;
            let gutter_w = {
                let n = max_ln.max(total_lines);
                if n == 0 { 1u16 } else {
                    let mut c = 0u16;
                    let mut v = n;
                    while v > 0 { c += 1; v /= 10; }
                    c
                }
            } + 1; // +1 padding space
            if cursor_line >= scroll_offset
                && cursor_line < scroll_offset + viewport_area.height as u32
            {
                let screen_y = viewport_area.y
                    + (cursor_line - scroll_offset) as u16;
                // Map logical cursor column to visual column (tabs).
                let line_idx = (cursor_line - scroll_offset) as usize;
                let visual_col = if line_idx < viewport_lines.len() {
                    let raw = viewport_lines[line_idx]
                        .trim_end_matches('\n')
                        .trim_end_matches('\r');
                    logical_to_visual_col(raw, cursor_col as usize, 4)
                } else {
                    cursor_col as usize
                };
                let screen_x = viewport_area.x + gutter_w + visual_col as u16;
                if screen_x < viewport_area.x + viewport_area.width {
                    frame.set_cursor_position(Position::new(
                        screen_x, screen_y,
                    ));
                }
            }

            // Status line.
            let file_name = buffers
                .iter()
                .find(|b| b.id == active_buffer)
                .map(|b| b.file_path.as_str())
                .unwrap_or("");
            let modified = buffers
                .iter()
                .find(|b| b.id == active_buffer)
                .map(|b| b.modified)
                .unwrap_or(false);

            frame.render_widget(
                StatusLine {
                    mode: &mode,
                    file_name,
                    cursor_line,
                    cursor_col,
                    modified,
                    theme: &theme,
                },
                chunks[2],
            );

            // Command line.
            frame.render_widget(
                CommandLine {
                    input: &command_input,
                    active: command_active,
                    message: &message,
                    theme: &theme,
                },
                chunks[3],
            );
        })?;

        Ok(())
    }

    /// Send a resize notification to the core.
    async fn send_resize(&mut self, width: u16, height: u16) {
        let _ = self
            .client
            .resize(ResizeRequest {
                client_id: self.client_id.clone(),
                width: width as u32,
                height: height as u32,
            })
            .await;
    }

    /// Clean up the terminal on shutdown.
    pub fn cleanup(&mut self) {
        let _ = execute!(io::stdout(), SetCursorStyle::DefaultUserShape);
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen);
    }

    /// Set a status message (with auto-clear timestamp).
    fn set_message(&mut self, msg: impl Into<String>) {
        self.message = msg.into();
        self.message_time = Some(Instant::now());
    }

    /// Clear the status message if it has been visible long enough.
    /// Returns true if a message was cleared (indicating redraw needed).
    fn auto_clear_message(&mut self) -> bool {
        if let Some(t) = self.message_time {
            if t.elapsed() > Duration::from_secs(3) {
                self.message.clear();
                self.message_time = None;
                return true;
            }
        }
        false
    }

    /// Unregister from the core.
    pub async fn unregister(&mut self) {
        let _ = self
            .client
            .unregister(UnregisterRequest {
                client_id: self.client_id.clone(),
            })
            .await;
    }

    /// Ask the core server to shut down gracefully.
    pub async fn request_quit(&mut self) {
        let _ = self
            .client
            .execute(ExecuteRequest {
                client_id: self.client_id.clone(),
                command: "editor.quit".to_string(),
                args: vec![],
            })
            .await;
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.cleanup();
    }
}
