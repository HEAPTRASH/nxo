use std::collections::HashMap;

use tracing::debug;

use crate::editor::EditorContext;

/// The result of executing a command.
pub type CommandResult = Result<String, String>;

/// A command handler function.
///
/// Commands receive a mutable reference to the editor context and arguments.
/// They return Ok(result_string) or Err(error_string).
pub type CommandHandler = Box<dyn Fn(&mut EditorContext, &[String]) -> CommandResult + Send + Sync>;

/// Metadata about a registered command.
pub struct CommandEntry {
    #[allow(dead_code)]
    pub name: String,
    #[allow(dead_code)]
    pub description: String,
    /// Which client registered this command (empty = built-in).
    pub owner: String,
    pub handler: CommandHandler,
}

/// Registry of all available commands.
pub struct CommandRegistry {
    commands: HashMap<String, CommandEntry>,
}

impl CommandRegistry {
    pub fn new() -> Self {
        Self {
            commands: HashMap::new(),
        }
    }

    /// Register a built-in command.
    pub fn register(
        &mut self,
        name: impl Into<String>,
        description: impl Into<String>,
        handler: CommandHandler,
    ) {
        let name = name.into();
        debug!("registering built-in command '{name}'");
        self.commands.insert(
            name.clone(),
            CommandEntry {
                name,
                description: description.into(),
                owner: String::new(),
                handler,
            },
        );
    }

    /// Register a plugin command. When executed, this will dispatch to the
    /// plugin via the event bus.
    pub fn register_plugin_command(
        &mut self,
        name: impl Into<String>,
        description: impl Into<String>,
        owner: impl Into<String>,
        handler: CommandHandler,
    ) {
        let name = name.into();
        let owner = owner.into();
        debug!("registering plugin command '{name}' from '{owner}'");
        self.commands.insert(
            name.clone(),
            CommandEntry {
                name,
                description: description.into(),
                owner,
                handler,
            },
        );
    }

    /// Unregister all commands owned by a client.
    pub fn unregister_client_commands(&mut self, client_id: &str) {
        self.commands.retain(|_, entry| entry.owner != client_id);
    }

    /// Execute a command by name.
    pub fn execute(&self, name: &str, ctx: &mut EditorContext, args: &[String]) -> CommandResult {
        let entry = self
            .commands
            .get(name)
            .ok_or_else(|| format!("unknown command: '{name}'"))?;
        (entry.handler)(ctx, args)
    }

    /// Check if a command exists.
    #[allow(dead_code)]
    pub fn has(&self, name: &str) -> bool {
        self.commands.contains_key(name)
    }

    /// Check if a command is a plugin command (has a non-empty owner).
    pub fn is_plugin_command(&self, name: &str) -> bool {
        self.commands
            .get(name)
            .map(|e| !e.owner.is_empty())
            .unwrap_or(false)
    }

    /// Get the owner (client_id) of a plugin command.
    pub fn plugin_command_owner(&self, name: &str) -> Option<&str> {
        self.commands.get(name).and_then(|e| {
            if e.owner.is_empty() {
                None
            } else {
                Some(e.owner.as_str())
            }
        })
    }

    /// List all registered command names and descriptions.
    #[allow(dead_code)]
    pub fn list(&self) -> Vec<(&str, &str)> {
        self.commands
            .values()
            .map(|e| (e.name.as_str(), e.description.as_str()))
            .collect()
    }
}
