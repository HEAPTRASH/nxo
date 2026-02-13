use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use nxo_proto::types::{ConfigOption, ConfigSchema, Event, KeyValue};
use tokio::sync::{broadcast, oneshot, watch};
use tracing::{debug, info, warn};

use crate::buffer::BufferManager;
use crate::command::{CommandRegistry, CommandResult};
use crate::keymap::{KeymapResolver, ResolveResult};
use crate::store::StateStore;

/// Editor modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Insert,
    Command,
    Visual,
}

impl Mode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Mode::Normal => "normal",
            Mode::Insert => "insert",
            Mode::Command => "command",
            Mode::Visual => "visual",
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s.to_lowercase().as_str() {
            "normal" => Some(Mode::Normal),
            "insert" => Some(Mode::Insert),
            "command" => Some(Mode::Command),
            "visual" => Some(Mode::Visual),
            _ => None,
        }
    }
}

/// Registered client info.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct ClientInfo {
    pub client_id: String,
    pub name: String,
    pub version: String,
    pub client_type: String,
    pub namespaces: Vec<String>,
}

/// Context passed to command handlers. Provides mutable access to all
/// editor subsystems.
pub struct EditorContext<'a> {
    pub buffers: &'a mut BufferManager,
    pub mode: &'a mut Mode,
    #[allow(dead_code)]
    pub store: &'a StateStore,
    pub event_tx: &'a broadcast::Sender<Event>,
    pub shutdown_tx: &'a watch::Sender<bool>,
}

/// The top-level editor state machine.
pub struct Editor {
    pub buffers: BufferManager,
    pub mode: Mode,
    pub commands: CommandRegistry,
    pub keymap: KeymapResolver,
    pub store: Arc<StateStore>,
    pub clients: HashMap<String, ClientInfo>,
    pub event_tx: broadcast::Sender<Event>,
    pub shutdown_tx: watch::Sender<bool>,
    next_client_id: u64,
    /// Counter for generating unique plugin command request IDs.
    next_request_id: u64,
    /// Pending plugin command responses, keyed by request ID.
    pub pending_plugin_commands: HashMap<String, oneshot::Sender<CommandResult>>,

    /// Terminal dimensions (reported by UI clients).
    pub width: u32,
    pub height: u32,
}

impl Editor {
    pub fn new(event_tx: broadcast::Sender<Event>) -> Self {
        let store = Arc::new(StateStore::new(event_tx.clone()));
        let (shutdown_tx, _) = watch::channel(false);

        let mut editor = Self {
            buffers: BufferManager::new(),
            mode: Mode::Normal,
            commands: CommandRegistry::new(),
            keymap: KeymapResolver::new(),
            store,
            clients: HashMap::new(),
            event_tx,
            shutdown_tx,
            next_client_id: 1,
            next_request_id: 1,
            pending_plugin_commands: HashMap::new(),
            width: 80,
            height: 24,
        };

        editor.register_builtin_commands();
        editor.register_default_keybindings();
        editor
    }

    /// Register the core's config schema for editor settings.
    pub async fn register_core_schema(&self) {
        let schema = ConfigSchema {
            namespace: "editor".to_string(),
            display_name: "Editor".to_string(),
            description: "Core editor settings".to_string(),
            options: vec![
                ConfigOption {
                    key: "tab_size".to_string(),
                    r#type: "int".to_string(),
                    default_value: "4".to_string(),
                    description: "Number of spaces per tab".to_string(),
                    enum_values: vec![],
                    required: false,
                    group: "editing".to_string(),
                },
                ConfigOption {
                    key: "line_numbers".to_string(),
                    r#type: "bool".to_string(),
                    default_value: "true".to_string(),
                    description: "Show line numbers".to_string(),
                    enum_values: vec![],
                    required: false,
                    group: "display".to_string(),
                },
                ConfigOption {
                    key: "word_wrap".to_string(),
                    r#type: "bool".to_string(),
                    default_value: "false".to_string(),
                    description: "Enable word wrapping".to_string(),
                    enum_values: vec![],
                    required: false,
                    group: "display".to_string(),
                },
                ConfigOption {
                    key: "mouse".to_string(),
                    r#type: "bool".to_string(),
                    default_value: "false".to_string(),
                    description: "Enable mouse support".to_string(),
                    enum_values: vec![],
                    required: false,
                    group: "input".to_string(),
                },
                ConfigOption {
                    key: "theme".to_string(),
                    r#type: "string".to_string(),
                    default_value: "gruvbox".to_string(),
                    description: "Color theme".to_string(),
                    enum_values: vec!["gruvbox".to_string()],
                    required: false,
                    group: "display".to_string(),
                },
            ],
        };
        self.store.register_schema(schema).await;
    }

    // -----------------------------------------------------------------------
    // Client management
    // -----------------------------------------------------------------------

    /// Register a new client and return its assigned ID.
    pub async fn register_client(
        &mut self,
        name: String,
        version: String,
        client_type: String,
        namespaces: Vec<String>,
    ) -> Result<String, String> {
        let client_id = format!("client-{}", self.next_client_id);
        self.next_client_id += 1;

        // Register namespace ownership.
        for ns in &namespaces {
            self.store
                .register_namespace(ns, &client_id)
                .await?;
        }

        let info = ClientInfo {
            client_id: client_id.clone(),
            name: name.clone(),
            version,
            client_type: client_type.clone(),
            namespaces,
        };
        self.clients.insert(client_id.clone(), info);

        info!("client registered: {name} ({client_type}) as {client_id}");

        // Emit event.
        let _ = self.event_tx.send(Event {
            r#type: "client.connected".to_string(),
            source: "core".to_string(),
            data: vec![
                KeyValue {
                    key: "client_id".to_string(),
                    value: client_id.clone(),
                },
                KeyValue {
                    key: "name".to_string(),
                    value: name,
                },
            ],
        });

        Ok(client_id)
    }

    /// Unregister a client.
    pub async fn unregister_client(
        &mut self,
        client_id: &str,
    ) -> Result<(), String> {
        let info = self
            .clients
            .remove(client_id)
            .ok_or_else(|| format!("client '{client_id}' not found"))?;

        // Release namespaces.
        self.store.release_namespaces(client_id).await;

        // Unregister plugin commands.
        self.commands.unregister_client_commands(client_id);

        info!("client unregistered: {} ({})", info.name, client_id);

        let _ = self.event_tx.send(Event {
            r#type: "client.disconnected".to_string(),
            source: "core".to_string(),
            data: vec![KeyValue {
                key: "client_id".to_string(),
                value: client_id.to_string(),
            }],
        });

        Ok(())
    }

    // -----------------------------------------------------------------------
    // Input handling
    // -----------------------------------------------------------------------

    /// Process a key input from a UI client.
    pub fn handle_input(
        &mut self,
        key: &str,
        modifiers: &[String],
    ) -> Result<(), String> {
        let mode_str = self.mode.as_str().to_string();

        // In insert mode, if no binding matches, treat as text insertion.
        let result = self.keymap.resolve(&mode_str, key, modifiers);

        match result {
            ResolveResult::Command(cmd_str) => {
                // Clear pending state before executing, in case the command
                // changes mode (avoids stale pending leaking across modes).
                self.keymap.clear_pending();
                self.execute_command_string(&cmd_str)?;
            }
            ResolveResult::Pending => {
                // Waiting for more keys.
                debug!("keymap pending: '{}'", self.keymap.pending());
            }
            ResolveResult::NoMatch => {
                // In insert mode, handle special keys and text insertion.
                if self.mode == Mode::Insert {
                    if modifiers.is_empty() {
                        match key {
                            "Enter" => {
                                self.insert_char("\n")?;
                            }
                            "Backspace" => {
                                self.delete_char_before_cursor()?;
                            }
                            "Tab" => {
                                self.insert_char("\t")?;
                            }
                            _ if key.len() == 1 => {
                                self.insert_char(key)?;
                            }
                            _ => {}
                        }
                    }
                }
            }
        }

        Ok(())
    }

    /// Execute a command string like "cursor.move left".
    pub fn execute_command_string(&mut self, cmd_str: &str) -> CommandResult {
        let parts: Vec<&str> = cmd_str.splitn(2, ' ').collect();
        let name = parts[0];
        let args: Vec<String> = if parts.len() > 1 {
            parts[1]
                .split_whitespace()
                .map(String::from)
                .collect()
        } else {
            vec![]
        };

        self.execute_command(name, &args)
    }

    /// Execute a named command with arguments.
    pub fn execute_command(
        &mut self,
        name: &str,
        args: &[String],
    ) -> CommandResult {
        // Handle _command.respond specially — it completes a pending plugin
        // command and needs access to Editor (not just EditorContext).
        if name == "_command.respond" {
            let request_id = args
                .first()
                .ok_or("_command.respond requires request_id")?;
            let ok = args.get(1).map(|s| s == "ok").unwrap_or(false);
            let result = args.get(2).map(|s| s.as_str()).unwrap_or("");
            return self.complete_plugin_command(request_id, ok, result);
        }

        let mut ctx = EditorContext {
            buffers: &mut self.buffers,
            mode: &mut self.mode,
            store: &self.store,
            event_tx: &self.event_tx,
            shutdown_tx: &self.shutdown_tx,
        };

        let result = self.commands.execute(name, &mut ctx, args);

        // Emit command.executed event.
        let _ = self.event_tx.send(Event {
            r#type: "command.executed".to_string(),
            source: "core".to_string(),
            data: vec![
                KeyValue {
                    key: "command".to_string(),
                    value: name.to_string(),
                },
                KeyValue {
                    key: "success".to_string(),
                    value: result.is_ok().to_string(),
                },
            ],
        });

        result
    }

    /// Check if a command is a plugin command (dispatched to an external client).
    pub fn is_plugin_command(&self, name: &str) -> bool {
        self.commands.is_plugin_command(name)
    }

    /// Dispatch a command to its owning plugin and await the result.
    ///
    /// Sends a `command.dispatch` event with a unique request ID. The plugin
    /// processes the command and calls back via `_command.respond` with the
    /// same request ID and the result. Returns after the plugin responds or
    /// after a 10-second timeout.
    pub async fn dispatch_plugin_command(
        &mut self,
        name: &str,
        args: &[String],
    ) -> CommandResult {
        let rx = self.prepare_plugin_dispatch(name, args)?;

        // Wait for the plugin to respond, with a timeout.
        match tokio::time::timeout(std::time::Duration::from_secs(10), rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => {
                // Sender was dropped without responding.
                Err(format!("plugin command '{name}' handler dropped without responding"))
            }
            Err(_) => {
                Err(format!("plugin command '{name}' timed out after 10s"))
            }
        }
    }

    /// Prepare a plugin command dispatch: set up the oneshot channel, send the
    /// event, and return the receiver. The caller can then drop the editor lock
    /// before awaiting the response.
    pub fn prepare_plugin_dispatch(
        &mut self,
        name: &str,
        args: &[String],
    ) -> Result<oneshot::Receiver<CommandResult>, String> {
        let owner = self
            .commands
            .plugin_command_owner(name)
            .ok_or_else(|| format!("unknown plugin command: '{name}'"))?
            .to_string();

        let request_id = format!("req-{}", self.next_request_id);
        self.next_request_id += 1;

        let (tx, rx) = oneshot::channel();
        self.pending_plugin_commands.insert(request_id.clone(), tx);

        // Send command.dispatch event to the plugin.
        let mut data = vec![
            KeyValue {
                key: "request_id".to_string(),
                value: request_id.clone(),
            },
            KeyValue {
                key: "command".to_string(),
                value: name.to_string(),
            },
            KeyValue {
                key: "owner".to_string(),
                value: owner,
            },
        ];
        for (i, arg) in args.iter().enumerate() {
            data.push(KeyValue {
                key: format!("arg.{i}"),
                value: arg.clone(),
            });
        }

        let _ = self.event_tx.send(Event {
            r#type: "command.dispatch".to_string(),
            source: "core".to_string(),
            data,
        });

        debug!("dispatched plugin command '{name}' as {request_id}");
        Ok(rx)
    }

    /// Complete a pending plugin command with a result.
    ///
    /// Called when a plugin sends a `_command.respond` execute request.
    pub fn complete_plugin_command(
        &mut self,
        request_id: &str,
        ok: bool,
        result: &str,
    ) -> CommandResult {
        if let Some(tx) = self.pending_plugin_commands.remove(request_id) {
            let response = if ok {
                Ok(result.to_string())
            } else {
                Err(result.to_string())
            };
            let _ = tx.send(response);
            Ok(String::new())
        } else {
            warn!("no pending plugin command for request_id '{request_id}'");
            Err(format!("no pending command with request_id '{request_id}'"))
        }
    }

    /// Insert a character at the current cursor position in the active buffer.
    fn insert_char(&mut self, ch: &str) -> Result<(), String> {
        let buf_id = self
            .buffers
            .active_buffer
            .ok_or("no active buffer")?;
        let buf = self
            .buffers
            .get_mut(buf_id)
            .ok_or("active buffer not found")?;
        let cursor = buf.cursor;
        let version = buf.version();
        let edit = nxo_proto::types::TextEdit {
            range: Some(nxo_proto::types::Range {
                start: Some(nxo_proto::types::Position {
                    line: cursor.line,
                    column: cursor.column,
                }),
                end: Some(nxo_proto::types::Position {
                    line: cursor.line,
                    column: cursor.column,
                }),
            }),
            new_text: ch.to_string(),
        };
        let new_version = buf.apply_edits(&[edit], version)?;
        // Move cursor forward.
        if ch == "\n" {
            buf.move_cursor(cursor.line + 1, 0);
        } else {
            buf.move_cursor(cursor.line, cursor.column + ch.chars().count() as u32);
        }
        // Emit buffer.modified event.
        let _ = self.event_tx.send(Event {
            r#type: "buffer.modified".to_string(),
            source: "core".to_string(),
            data: vec![
                KeyValue {
                    key: "buffer_id".to_string(),
                    value: buf_id.to_string(),
                },
                KeyValue {
                    key: "version".to_string(),
                    value: new_version.to_string(),
                },
            ],
        });
        Ok(())
    }

    /// Delete the character before the cursor (backspace behavior).
    fn delete_char_before_cursor(&mut self) -> Result<(), String> {
        let buf_id = self
            .buffers
            .active_buffer
            .ok_or("no active buffer")?;
        let buf = self
            .buffers
            .get_mut(buf_id)
            .ok_or("active buffer not found")?;
        let cursor = buf.cursor;

        if cursor.line == 0 && cursor.column == 0 {
            return Ok(()); // Nothing to delete.
        }

        let version = buf.version();

        let (del_start_line, del_start_col) = if cursor.column > 0 {
            // Delete the character before cursor on the same line.
            (cursor.line, cursor.column - 1)
        } else {
            // At column 0: join with previous line.
            // The delete range is from end of previous line to start of this line.
            let prev_line = cursor.line - 1;
            let prev_line_len = buf.line_length(prev_line);
            (prev_line, prev_line_len)
        };

        let edit = nxo_proto::types::TextEdit {
            range: Some(nxo_proto::types::Range {
                start: Some(nxo_proto::types::Position {
                    line: del_start_line,
                    column: del_start_col,
                }),
                end: Some(nxo_proto::types::Position {
                    line: cursor.line,
                    column: cursor.column,
                }),
            }),
            new_text: String::new(),
        };
        let new_version = buf.apply_edits(&[edit], version)?;
        buf.move_cursor(del_start_line, del_start_col);
        // Emit buffer.modified event.
        let _ = self.event_tx.send(Event {
            r#type: "buffer.modified".to_string(),
            source: "core".to_string(),
            data: vec![
                KeyValue {
                    key: "buffer_id".to_string(),
                    value: buf_id.to_string(),
                },
                KeyValue {
                    key: "version".to_string(),
                    value: new_version.to_string(),
                },
            ],
        });
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Built-in commands
    // -----------------------------------------------------------------------

    fn register_builtin_commands(&mut self) {
        self.commands.register(
            "buffer.open",
            "Open a file in a new buffer",
            Box::new(|ctx, args| {
                let path = args
                    .first()
                    .ok_or("buffer.open requires a file path argument")?;
                let id = ctx.buffers.open_file(PathBuf::from(path))?;

                let _ = ctx.event_tx.send(Event {
                    r#type: "buffer.opened".to_string(),
                    source: "core".to_string(),
                    data: vec![
                        KeyValue {
                            key: "buffer_id".to_string(),
                            value: id.to_string(),
                        },
                        KeyValue {
                            key: "file_path".to_string(),
                            value: path.to_string(),
                        },
                    ],
                });

                Ok(id.to_string())
            }),
        );

        self.commands.register(
            "buffer.close",
            "Close the active buffer",
            Box::new(|ctx, _args| {
                let id = ctx
                    .buffers
                    .active_buffer
                    .ok_or("no active buffer")?;
                ctx.buffers.close(id)?;

                let _ = ctx.event_tx.send(Event {
                    r#type: "buffer.closed".to_string(),
                    source: "core".to_string(),
                    data: vec![KeyValue {
                        key: "buffer_id".to_string(),
                        value: id.to_string(),
                    }],
                });

                Ok(String::new())
            }),
        );

        self.commands.register(
            "buffer.next",
            "Switch to the next buffer",
            Box::new(|ctx, _args| {
                ctx.buffers.next_buffer();
                Ok(String::new())
            }),
        );

        self.commands.register(
            "buffer.prev",
            "Switch to the previous buffer",
            Box::new(|ctx, _args| {
                ctx.buffers.prev_buffer();
                Ok(String::new())
            }),
        );

        self.commands.register(
            "buffer.save",
            "Save the active buffer",
            Box::new(|ctx, _args| {
                let id = ctx
                    .buffers
                    .active_buffer
                    .ok_or("no active buffer")?;
                let buf = ctx
                    .buffers
                    .get_mut(id)
                    .ok_or("active buffer not found")?;
                buf.save()?;
                Ok(String::new())
            }),
        );

        self.commands.register(
            "cursor.move",
            "Move cursor: left, right, up, down, word-forward, word-backward, line-start, line-end, file-start, file-end",
            Box::new(|ctx, args| {
                let direction = args
                    .first()
                    .map(|s| s.as_str())
                    .ok_or("cursor.move requires direction")?;
                let id = ctx
                    .buffers
                    .active_buffer
                    .ok_or("no active buffer")?;
                let buf = ctx
                    .buffers
                    .get_mut(id)
                    .ok_or("active buffer not found")?;
                match direction {
                    "left" => buf.move_cursor_relative(0, -1),
                    "right" => buf.move_cursor_relative(0, 1),
                    "up" => buf.move_cursor_relative(-1, 0),
                    "down" => buf.move_cursor_relative(1, 0),
                    "word-forward" => buf.move_cursor_to_word_forward(),
                    "word-backward" => buf.move_cursor_to_word_backward(),
                    "line-start" => buf.move_cursor_to_line_start(),
                    "line-end" => buf.move_cursor_to_line_end(),
                    "file-start" => buf.move_cursor_to_file_start(),
                    "file-end" => buf.move_cursor_to_file_end(),
                    _ => return Err(format!("unknown direction: '{direction}'")),
                }

                // Emit cursor.moved event.
                let cursor = buf.cursor;
                let _ = ctx.event_tx.send(Event {
                    r#type: "cursor.moved".to_string(),
                    source: "core".to_string(),
                    data: vec![
                        KeyValue {
                            key: "buffer_id".to_string(),
                            value: id.to_string(),
                        },
                        KeyValue {
                            key: "line".to_string(),
                            value: cursor.line.to_string(),
                        },
                        KeyValue {
                            key: "column".to_string(),
                            value: cursor.column.to_string(),
                        },
                    ],
                });

                Ok(String::new())
            }),
        );

        self.commands.register(
            "edit.insert",
            "Insert text at cursor position",
            Box::new(|ctx, args| {
                let text = args.join(" ");
                let id = ctx
                    .buffers
                    .active_buffer
                    .ok_or("no active buffer")?;
                let buf = ctx
                    .buffers
                    .get_mut(id)
                    .ok_or("active buffer not found")?;
                let cursor = buf.cursor;
                let version = buf.version();
                let edit = nxo_proto::types::TextEdit {
                    range: Some(nxo_proto::types::Range {
                        start: Some(nxo_proto::types::Position {
                            line: cursor.line,
                            column: cursor.column,
                        }),
                        end: Some(nxo_proto::types::Position {
                            line: cursor.line,
                            column: cursor.column,
                        }),
                    }),
                    new_text: text.clone(),
                };
                buf.apply_edits(&[edit], version)?;
                // Move cursor past the inserted text.
                let newlines: Vec<&str> = text.split('\n').collect();
                if newlines.len() > 1 {
                    let new_line = cursor.line + (newlines.len() as u32 - 1);
                    let new_col = newlines.last().unwrap().len() as u32;
                    buf.move_cursor(new_line, new_col);
                } else {
                    buf.move_cursor(cursor.line, cursor.column + text.len() as u32);
                }
                Ok(String::new())
            }),
        );

        self.commands.register(
            "edit.delete",
            "Delete character at cursor",
            Box::new(|ctx, _args| {
                let id = ctx
                    .buffers
                    .active_buffer
                    .ok_or("no active buffer")?;
                let buf = ctx
                    .buffers
                    .get_mut(id)
                    .ok_or("active buffer not found")?;
                let cursor = buf.cursor;
                let line_len = buf.line_length(cursor.line);
                // Don't delete past end of line (would eat the newline).
                if cursor.column >= line_len {
                    return Ok(String::new());
                }
                let version = buf.version();
                let edit = nxo_proto::types::TextEdit {
                    range: Some(nxo_proto::types::Range {
                        start: Some(nxo_proto::types::Position {
                            line: cursor.line,
                            column: cursor.column,
                        }),
                        end: Some(nxo_proto::types::Position {
                            line: cursor.line,
                            column: cursor.column + 1,
                        }),
                    }),
                    new_text: String::new(),
                };
                buf.apply_edits(&[edit], version)?;
                Ok(String::new())
            }),
        );

        self.commands.register(
            "edit.delete-line",
            "Delete the entire current line",
            Box::new(|ctx, _args| {
                let id = ctx
                    .buffers
                    .active_buffer
                    .ok_or("no active buffer")?;
                let buf = ctx
                    .buffers
                    .get_mut(id)
                    .ok_or("active buffer not found")?;
                buf.delete_line()?;
                Ok(String::new())
            }),
        );

        self.commands.register(
            "edit.delete-word",
            "Delete from cursor to start of next word",
            Box::new(|ctx, _args| {
                let id = ctx
                    .buffers
                    .active_buffer
                    .ok_or("no active buffer")?;
                let buf = ctx
                    .buffers
                    .get_mut(id)
                    .ok_or("active buffer not found")?;
                buf.delete_word_forward()?;
                Ok(String::new())
            }),
        );

        self.commands.register(
            "edit.undo",
            "Undo the last edit",
            Box::new(|ctx, _args| {
                let id = ctx
                    .buffers
                    .active_buffer
                    .ok_or("no active buffer")?;
                let buf = ctx
                    .buffers
                    .get_mut(id)
                    .ok_or("active buffer not found")?;
                buf.undo()
                    .map(|v| v.to_string())
                    .ok_or_else(|| "nothing to undo".to_string())
            }),
        );

        self.commands.register(
            "edit.redo",
            "Redo the last undone edit",
            Box::new(|ctx, _args| {
                let id = ctx
                    .buffers
                    .active_buffer
                    .ok_or("no active buffer")?;
                let buf = ctx
                    .buffers
                    .get_mut(id)
                    .ok_or("active buffer not found")?;
                buf.redo()
                    .map(|v| v.to_string())
                    .ok_or_else(|| "nothing to redo".to_string())
            }),
        );

        self.commands.register(
            "mode.set",
            "Set editor mode: normal, insert, command, visual",
            Box::new(|ctx, args| {
                let mode_str = args
                    .first()
                    .ok_or("mode.set requires a mode argument")?;
                let new_mode = Mode::from_str(mode_str)
                    .ok_or_else(|| format!("unknown mode: '{mode_str}'"))?;
                *ctx.mode = new_mode;

                let _ = ctx.event_tx.send(Event {
                    r#type: "mode.changed".to_string(),
                    source: "core".to_string(),
                    data: vec![KeyValue {
                        key: "mode".to_string(),
                        value: mode_str.to_string(),
                    }],
                });

                Ok(String::new())
            }),
        );

        self.commands.register(
            "cursor.append",
            "Move cursor right one position and enter insert mode (vim 'a')",
            Box::new(|ctx, _args| {
                // Move cursor right by one (if possible).
                if let Some(id) = ctx.buffers.active_buffer {
                    if let Some(buf) = ctx.buffers.get_mut(id) {
                        buf.move_cursor_relative(0, 1);
                    }
                }
                // Enter insert mode.
                *ctx.mode = Mode::Insert;
                let _ = ctx.event_tx.send(Event {
                    r#type: "mode.changed".to_string(),
                    source: "core".to_string(),
                    data: vec![KeyValue {
                        key: "mode".to_string(),
                        value: "insert".to_string(),
                    }],
                });
                Ok(String::new())
            }),
        );

        self.commands.register(
            "editor.quit",
            "Quit the editor",
            Box::new(|ctx, _args| {
                // Signal the server to shut down.
                let _ = ctx.shutdown_tx.send(true);
                Ok("quit".to_string())
            }),
        );

        self.commands.register(
            "edit.open-line-below",
            "Open a new line below the cursor and enter insert mode (vim 'o')",
            Box::new(|ctx, _args| {
                let id = ctx
                    .buffers
                    .active_buffer
                    .ok_or("no active buffer")?;
                let buf = ctx
                    .buffers
                    .get_mut(id)
                    .ok_or("active buffer not found")?;
                let cursor = buf.cursor;
                let line_len = buf.line_length(cursor.line);
                let version = buf.version();
                // Insert a newline at end of current line.
                let edit = nxo_proto::types::TextEdit {
                    range: Some(nxo_proto::types::Range {
                        start: Some(nxo_proto::types::Position {
                            line: cursor.line,
                            column: line_len,
                        }),
                        end: Some(nxo_proto::types::Position {
                            line: cursor.line,
                            column: line_len,
                        }),
                    }),
                    new_text: "\n".to_string(),
                };
                buf.apply_edits(&[edit], version)?;
                buf.move_cursor(cursor.line + 1, 0);
                *ctx.mode = Mode::Insert;
                let _ = ctx.event_tx.send(Event {
                    r#type: "mode.changed".to_string(),
                    source: "core".to_string(),
                    data: vec![KeyValue {
                        key: "mode".to_string(),
                        value: "insert".to_string(),
                    }],
                });
                Ok(String::new())
            }),
        );

        self.commands.register(
            "edit.open-line-above",
            "Open a new line above the cursor and enter insert mode (vim 'O')",
            Box::new(|ctx, _args| {
                let id = ctx
                    .buffers
                    .active_buffer
                    .ok_or("no active buffer")?;
                let buf = ctx
                    .buffers
                    .get_mut(id)
                    .ok_or("active buffer not found")?;
                let cursor = buf.cursor;
                let version = buf.version();
                // Insert a newline at start of current line.
                let edit = nxo_proto::types::TextEdit {
                    range: Some(nxo_proto::types::Range {
                        start: Some(nxo_proto::types::Position {
                            line: cursor.line,
                            column: 0,
                        }),
                        end: Some(nxo_proto::types::Position {
                            line: cursor.line,
                            column: 0,
                        }),
                    }),
                    new_text: "\n".to_string(),
                };
                buf.apply_edits(&[edit], version)?;
                buf.move_cursor(cursor.line, 0);
                *ctx.mode = Mode::Insert;
                let _ = ctx.event_tx.send(Event {
                    r#type: "mode.changed".to_string(),
                    source: "core".to_string(),
                    data: vec![KeyValue {
                        key: "mode".to_string(),
                        value: "insert".to_string(),
                    }],
                });
                Ok(String::new())
            }),
        );

        self.commands.register(
            "cursor.append-eol",
            "Move cursor to end of line and enter insert mode (vim 'A')",
            Box::new(|ctx, _args| {
                if let Some(id) = ctx.buffers.active_buffer {
                    if let Some(buf) = ctx.buffers.get_mut(id) {
                        buf.move_cursor_to_line_end();
                        // Move one past end for appending.
                        let line_len = buf.line_length(buf.cursor.line);
                        buf.cursor.column = line_len;
                    }
                }
                *ctx.mode = Mode::Insert;
                let _ = ctx.event_tx.send(Event {
                    r#type: "mode.changed".to_string(),
                    source: "core".to_string(),
                    data: vec![KeyValue {
                        key: "mode".to_string(),
                        value: "insert".to_string(),
                    }],
                });
                Ok(String::new())
            }),
        );

        self.commands.register(
            "cursor.insert-bol",
            "Move cursor to first non-whitespace of line and enter insert mode (vim 'I')",
            Box::new(|ctx, _args| {
                if let Some(id) = ctx.buffers.active_buffer {
                    if let Some(buf) = ctx.buffers.get_mut(id) {
                        // Find first non-whitespace character on the line.
                        let line = buf.cursor.line;
                        let line_len = buf.line_length(line) as usize;
                        let line_text = buf
                            .get_lines(line, line + 1)
                            .unwrap_or_default()
                            .into_iter()
                            .next()
                            .unwrap_or_default();
                        let first_non_ws = line_text
                            .char_indices()
                            .find(|&(i, c)| i < line_len && !c.is_whitespace())
                            .map(|(i, _)| i as u32)
                            .unwrap_or(0);
                        buf.move_cursor(line, first_non_ws);
                    }
                }
                *ctx.mode = Mode::Insert;
                let _ = ctx.event_tx.send(Event {
                    r#type: "mode.changed".to_string(),
                    source: "core".to_string(),
                    data: vec![KeyValue {
                        key: "mode".to_string(),
                        value: "insert".to_string(),
                    }],
                });
                Ok(String::new())
            }),
        );

        self.commands.register(
            "cursor.move-page",
            "Move cursor by page: up or down",
            Box::new(|ctx, args| {
                let direction = args
                    .first()
                    .map(|s| s.as_str())
                    .ok_or("cursor.move-page requires direction (up/down)")?;
                let id = ctx
                    .buffers
                    .active_buffer
                    .ok_or("no active buffer")?;
                let buf = ctx
                    .buffers
                    .get_mut(id)
                    .ok_or("active buffer not found")?;
                // Use a page size of ~half the viewport height.
                // We don't have direct viewport height here, so approximate with 20 lines.
                // The actual viewport-aware scrolling happens in the TUI.
                let page_size = 20i32;
                match direction {
                    "up" => buf.move_cursor_relative(-page_size, 0),
                    "down" => buf.move_cursor_relative(page_size, 0),
                    _ => return Err(format!("unknown page direction: '{direction}'")),
                }
                Ok(String::new())
            }),
        );
    }

    fn register_default_keybindings(&mut self) {
        // Normal mode - vim-style.
        self.keymap.bind("normal", "h", "cursor.move left");
        self.keymap.bind("normal", "j", "cursor.move down");
        self.keymap.bind("normal", "k", "cursor.move up");
        self.keymap.bind("normal", "l", "cursor.move right");
        self.keymap.bind("normal", "i", "mode.set insert");
        self.keymap.bind("normal", "a", "cursor.append");
        self.keymap.bind("normal", "u", "edit.undo");
        self.keymap.bind("normal", "C-r", "edit.redo");
        self.keymap.bind("normal", "x", "edit.delete");
        self.keymap.bind("normal", "w", "cursor.move word-forward");
        self.keymap.bind("normal", "b", "cursor.move word-backward");
        self.keymap.bind("normal", "0", "cursor.move line-start");
        self.keymap.bind("normal", "$", "cursor.move line-end");
        self.keymap.bind("normal", "gg", "cursor.move file-start");
        self.keymap.bind("normal", "G", "cursor.move file-end");
        self.keymap.bind("normal", "dd", "edit.delete-line");
        self.keymap.bind("normal", "dw", "edit.delete-word");
        self.keymap.bind("normal", "gt", "buffer.next");
        self.keymap.bind("normal", "gT", "buffer.prev");
        self.keymap.bind("normal", "o", "edit.open-line-below");
        self.keymap.bind("normal", "O", "edit.open-line-above");
        self.keymap.bind("normal", "A", "cursor.append-eol");
        self.keymap.bind("normal", "I", "cursor.insert-bol");

        // Arrow keys and navigation — work in all modes.
        for mode in &["normal", "insert", "visual"] {
            self.keymap.bind(mode, "Up", "cursor.move up");
            self.keymap.bind(mode, "Down", "cursor.move down");
            self.keymap.bind(mode, "Left", "cursor.move left");
            self.keymap.bind(mode, "Right", "cursor.move right");
            self.keymap.bind(mode, "Home", "cursor.move line-start");
            self.keymap.bind(mode, "End", "cursor.move line-end");
            self.keymap.bind(mode, "PageUp", "cursor.move-page up");
            self.keymap.bind(mode, "PageDown", "cursor.move-page down");
        }

        // Ctrl-S to save in normal and insert modes.
        self.keymap.bind("normal", "C-s", "buffer.save");
        self.keymap.bind("insert", "C-s", "buffer.save");

        // Insert mode.
        self.keymap.bind("insert", "Escape", "mode.set normal");
        self.keymap.bind("insert", "C-c", "mode.set normal");

        // Visual mode.
        self.keymap.bind("visual", "Escape", "mode.set normal");

        // Command mode.
        self.keymap.bind("command", "Escape", "mode.set normal");
    }

    /// Sync keybindings from the state store (called after bootstrap load).
    pub async fn sync_keybindings_from_store(&mut self) {
        let items = self.store.get("keymap.*").await;
        let entries: Vec<(String, String)> = items
            .into_iter()
            .map(|kv| (kv.key, kv.value))
            .collect();
        if !entries.is_empty() {
            self.keymap.load_from_store_entries(&entries);
            debug!("loaded {} keybindings from store", entries.len());
        }
    }

    /// Sync editor state to the store (mode, active buffer, etc.).
    pub async fn sync_state_to_store(&self) {
        self.store
            .core_set("editor.mode", self.mode.as_str())
            .await;
        self.store
            .core_set("editor.width", &self.width.to_string())
            .await;
        self.store
            .core_set("editor.height", &self.height.to_string())
            .await;

        if let Some(id) = self.buffers.active_buffer {
            self.store
                .core_set("editor.active_buffer", &id.to_string())
                .await;
        }

        // Mirror buffer metadata and cursor positions.
        for info in self.buffers.list() {
            let prefix = format!("buffer.{}", info.id);
            self.store
                .core_set(&format!("{prefix}.file_path"), &info.file_path)
                .await;
            self.store
                .core_set(&format!("{prefix}.language"), &info.language)
                .await;
            self.store
                .core_set(
                    &format!("{prefix}.modified"),
                    &info.modified.to_string(),
                )
                .await;
            self.store
                .core_set(
                    &format!("{prefix}.version"),
                    &info.version.to_string(),
                )
                .await;
            self.store
                .core_set(
                    &format!("{prefix}.line_ending"),
                    &info.line_ending,
                )
                .await;

            // Sync cursor position to state store.
            if let Some(buf) = self.buffers.get(info.id) {
                self.store
                    .core_set(
                        &format!("{prefix}.cursor.line"),
                        &buf.cursor.line.to_string(),
                    )
                    .await;
                self.store
                    .core_set(
                        &format!("{prefix}.cursor.col"),
                        &buf.cursor.column.to_string(),
                    )
                    .await;
            }
        }
    }
}
