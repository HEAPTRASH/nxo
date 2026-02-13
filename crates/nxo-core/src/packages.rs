use std::collections::HashMap;
use std::path::{Path, PathBuf};

use nxo_proto::types::Event;
use serde::Deserialize;
use tokio::process::{Child, Command};
use tokio::sync::broadcast;
use tracing::{debug, error, info, warn};

use crate::store::StateStore;

/// Plugin manifest parsed from `manifest.toml`.
#[derive(Debug, Clone, Deserialize)]
pub struct PluginManifest {
    pub package: PackageInfo,
    pub run: RunConfig,
    #[serde(default)]
    pub options: PluginOptions,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PackageInfo {
    pub name: String,
    #[serde(default)]
    #[allow(dead_code)]
    pub version: String,
    #[serde(default)]
    #[allow(dead_code)]
    pub description: String,
    #[serde(default)]
    #[allow(dead_code)]
    pub authors: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RunConfig {
    pub command: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PluginOptions {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub restart_on_crash: bool,
    #[serde(default = "default_max_restarts")]
    pub max_restarts: u32,
}

impl Default for PluginOptions {
    fn default() -> Self {
        Self {
            enabled: true,
            restart_on_crash: false,
            max_restarts: 3,
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_max_restarts() -> u32 {
    3
}

/// Runtime state of a managed plugin.
struct PluginState {
    manifest: PluginManifest,
    dir: PathBuf,
    child: Option<Child>,
    restarts: u32,
    status: PluginStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PluginStatus {
    Running,
    Stopped,
    Crashed,
    Disabled,
}

impl PluginStatus {
    fn as_str(&self) -> &'static str {
        match self {
            PluginStatus::Running => "running",
            PluginStatus::Stopped => "stopped",
            PluginStatus::Crashed => "crashed",
            PluginStatus::Disabled => "disabled",
        }
    }
}

/// Discovers, spawns, and supervises plugins from `~/.config/nxo/pkgs/`.
pub struct PackageManager {
    plugins: HashMap<String, PluginState>,
    pkgs_dir: PathBuf,
    listen_addr: String,
    event_tx: broadcast::Sender<Event>,
}

impl PackageManager {
    pub fn new(listen_addr: String, event_tx: broadcast::Sender<Event>) -> Self {
        let pkgs_dir = dirs_path();
        Self {
            plugins: HashMap::new(),
            pkgs_dir,
            listen_addr,
            event_tx,
        }
    }

    /// Discover all plugins in the packages directory.
    pub fn discover(&mut self) -> Vec<String> {
        let mut discovered = Vec::new();

        if !self.pkgs_dir.exists() {
            debug!(
                "packages directory does not exist: {}",
                self.pkgs_dir.display()
            );
            return discovered;
        }

        let entries = match std::fs::read_dir(&self.pkgs_dir) {
            Ok(e) => e,
            Err(e) => {
                warn!("failed to read packages dir: {e}");
                return discovered;
            }
        };

        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }

            let manifest_path = path.join("manifest.toml");
            if !manifest_path.exists() {
                debug!(
                    "skipping {}: no manifest.toml",
                    path.display()
                );
                continue;
            }

            match std::fs::read_to_string(&manifest_path) {
                Ok(content) => match toml::from_str::<PluginManifest>(&content)
                {
                    Ok(manifest) => {
                        let name = manifest.package.name.clone();
                        info!(
                            "discovered plugin: {} v{}",
                            name, manifest.package.version
                        );
                        self.plugins.insert(
                            name.clone(),
                            PluginState {
                                manifest,
                                dir: path,
                                child: None,
                                restarts: 0,
                                status: if self
                                    .plugins
                                    .get(&name)
                                    .map_or(true, |p| {
                                        p.manifest.options.enabled
                                    })
                                {
                                    PluginStatus::Stopped
                                } else {
                                    PluginStatus::Disabled
                                },
                            },
                        );
                        discovered.push(name);
                    }
                    Err(e) => {
                        warn!(
                            "failed to parse {}: {e}",
                            manifest_path.display()
                        );
                    }
                },
                Err(e) => {
                    warn!(
                        "failed to read {}: {e}",
                        manifest_path.display()
                    );
                }
            }
        }

        discovered
    }

    /// Spawn all enabled plugins.
    pub async fn spawn_all(&mut self, store: &StateStore) {
        let names: Vec<String> = self
            .plugins
            .keys()
            .cloned()
            .collect();

        for name in names {
            self.spawn_plugin(&name, store).await;
        }
    }

    /// Spawn a single plugin by name.
    pub async fn spawn_plugin(
        &mut self,
        name: &str,
        store: &StateStore,
    ) {
        let plugin = match self.plugins.get_mut(name) {
            Some(p) => p,
            None => {
                warn!("plugin '{name}' not found");
                return;
            }
        };

        if !plugin.manifest.options.enabled {
            plugin.status = PluginStatus::Disabled;
            self.update_plugin_store(name, store).await;
            debug!("plugin '{name}' is disabled, skipping");
            return;
        }

        let cmd_str = &plugin.manifest.run.command;
        let parts: Vec<&str> = cmd_str.split_whitespace().collect();
        if parts.is_empty() {
            warn!("plugin '{name}' has empty run command");
            return;
        }

        let program = parts[0];
        let args = &parts[1..];

        info!("spawning plugin '{name}': {cmd_str}");

        match Command::new(program)
            .args(args)
            .args(&["--nxo-addr", &self.listen_addr])
            .current_dir(&plugin.dir)
            .env("NXO_ADDR", &self.listen_addr)
            .env("NXO_PLUGIN_DIR", &plugin.dir)
            .kill_on_drop(true)
            .spawn()
        {
            Ok(child) => {
                let pid = child
                    .id()
                    .map(|p| p.to_string())
                    .unwrap_or_default();
                plugin.child = Some(child);
                plugin.status = PluginStatus::Running;

                // Emit plugin.spawned event.
                let _ = self.event_tx.send(Event {
                    r#type: "plugin.spawned".to_string(),
                    source: "core".to_string(),
                    data: vec![
                        nxo_proto::types::KeyValue {
                            key: "name".to_string(),
                            value: name.to_string(),
                        },
                        nxo_proto::types::KeyValue {
                            key: "pid".to_string(),
                            value: pid.clone(),
                        },
                    ],
                });

                // Update store.
                store
                    .core_set(
                        &format!("_plugins.{name}.pid"),
                        &pid,
                    )
                    .await;
                self.update_plugin_store(name, store).await;
            }
            Err(e) => {
                error!("failed to spawn plugin '{name}': {e}");
                plugin.status = PluginStatus::Crashed;
                self.update_plugin_store(name, store).await;
            }
        }
    }

    /// Check running plugins and respawn crashed ones if configured.
    pub async fn check_and_respawn(&mut self, store: &StateStore) {
        let names: Vec<String> = self
            .plugins
            .keys()
            .cloned()
            .collect();

        for name in names {
            let plugin = self.plugins.get_mut(&name).unwrap();
            if plugin.status != PluginStatus::Running {
                continue;
            }

            if let Some(child) = &mut plugin.child {
                match child.try_wait() {
                    Ok(Some(status)) => {
                        warn!(
                            "plugin '{name}' exited with status: {status}"
                        );
                        plugin.child = None;
                        plugin.status = PluginStatus::Crashed;

                        // Emit plugin.crashed event.
                        let _ = self.event_tx.send(Event {
                            r#type: "plugin.crashed".to_string(),
                            source: "core".to_string(),
                            data: vec![
                                nxo_proto::types::KeyValue {
                                    key: "name".to_string(),
                                    value: name.clone(),
                                },
                                nxo_proto::types::KeyValue {
                                    key: "exit_status".to_string(),
                                    value: status.to_string(),
                                },
                            ],
                        });

                        if plugin.manifest.options.restart_on_crash
                            && plugin.restarts
                                < plugin.manifest.options.max_restarts
                        {
                            plugin.restarts += 1;
                            info!(
                                "respawning plugin '{name}' (attempt {}/{})",
                                plugin.restarts,
                                plugin.manifest.options.max_restarts
                            );
                            plugin.status = PluginStatus::Stopped;
                            self.update_plugin_store(&name, store).await;
                            self.spawn_plugin(&name, store).await;
                        } else {
                            self.update_plugin_store(&name, store).await;
                        }
                    }
                    Ok(None) => {} // still running
                    Err(e) => {
                        warn!(
                            "failed to check plugin '{name}' status: {e}"
                        );
                    }
                }
            }
        }
    }

    /// Gracefully shutdown all plugins.
    pub async fn shutdown_all(&mut self) {
        for (name, plugin) in &mut self.plugins {
            if let Some(child) = plugin.child.take() {
                info!("stopping plugin '{name}'");
                graceful_stop(child).await;
                plugin.status = PluginStatus::Stopped;
            }
        }
    }

    /// Update plugin state in the store.
    async fn update_plugin_store(
        &self,
        name: &str,
        store: &StateStore,
    ) {
        if let Some(plugin) = self.plugins.get(name) {
            store
                .core_set(
                    &format!("_plugins.{name}.status"),
                    plugin.status.as_str(),
                )
                .await;
            store
                .core_set(
                    &format!("_plugins.{name}.restarts"),
                    &plugin.restarts.to_string(),
                )
                .await;
            store
                .core_set(
                    &format!("_plugins.{name}.version"),
                    &plugin.manifest.package.version,
                )
                .await;
        }
    }

    /// Enable a plugin by name. Spawns it if not already running.
    pub async fn enable_plugin(
        &mut self,
        name: &str,
        store: &StateStore,
    ) -> Result<String, String> {
        let plugin = self.plugins.get_mut(name).ok_or_else(|| {
            format!("plugin '{name}' not found")
        })?;

        if plugin.status == PluginStatus::Running {
            return Ok(format!("plugin '{name}' is already running"));
        }

        plugin.manifest.options.enabled = true;
        plugin.status = PluginStatus::Stopped;
        plugin.restarts = 0;
        self.update_plugin_store(name, store).await;

        // Spawn the plugin.
        self.spawn_plugin(name, store).await;

        let plugin = self.plugins.get(name).unwrap();
        if plugin.status == PluginStatus::Running {
            Ok(format!("plugin '{name}' enabled and started"))
        } else {
            Err(format!("plugin '{name}' enabled but failed to start"))
        }
    }

    /// Disable a plugin by name. Kills it if running.
    pub async fn disable_plugin(
        &mut self,
        name: &str,
        store: &StateStore,
    ) -> Result<String, String> {
        let plugin = self.plugins.get_mut(name).ok_or_else(|| {
            format!("plugin '{name}' not found")
        })?;

        if plugin.status == PluginStatus::Disabled {
            return Ok(format!("plugin '{name}' is already disabled"));
        }

        // Kill the process if running.
        if let Some(child) = plugin.child.take() {
            info!("stopping plugin '{name}' for disable");
            graceful_stop(child).await;
        }

        plugin.manifest.options.enabled = false;
        plugin.status = PluginStatus::Disabled;
        self.update_plugin_store(name, store).await;

        Ok(format!("plugin '{name}' disabled"))
    }

    /// Restart a plugin by name. Kills then respawns.
    pub async fn restart_plugin(
        &mut self,
        name: &str,
        store: &StateStore,
    ) -> Result<String, String> {
        let plugin = self.plugins.get_mut(name).ok_or_else(|| {
            format!("plugin '{name}' not found")
        })?;

        if plugin.status == PluginStatus::Disabled {
            return Err(format!(
                "plugin '{name}' is disabled; enable it first"
            ));
        }

        // Kill existing process.
        if let Some(child) = plugin.child.take() {
            info!("stopping plugin '{name}' for restart");
            graceful_stop(child).await;
        }

        plugin.status = PluginStatus::Stopped;
        plugin.restarts = 0;
        self.update_plugin_store(name, store).await;

        // Respawn.
        self.spawn_plugin(name, store).await;

        let plugin = self.plugins.get(name).unwrap();
        if plugin.status == PluginStatus::Running {
            Ok(format!("plugin '{name}' restarted"))
        } else {
            Err(format!("plugin '{name}' failed to restart"))
        }
    }

    /// Get the packages directory path.
    #[allow(dead_code)]
    pub fn pkgs_dir(&self) -> &Path {
        &self.pkgs_dir
    }
}

/// Gracefully stop a child process: send SIGTERM, wait up to 5 seconds,
/// then SIGKILL if still alive.
async fn graceful_stop(mut child: Child) {
    // Try SIGTERM first (Unix only).
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        // SAFETY: sending a signal to a known PID is safe.
        unsafe {
            libc::kill(pid as libc::pid_t, libc::SIGTERM);
        }

        // Wait up to 5 seconds for graceful exit.
        match tokio::time::timeout(
            std::time::Duration::from_secs(5),
            child.wait(),
        )
        .await
        {
            Ok(Ok(status)) => {
                debug!("plugin exited gracefully: {status}");
                return;
            }
            Ok(Err(e)) => {
                warn!("error waiting for plugin: {e}");
            }
            Err(_) => {
                warn!("plugin did not exit after SIGTERM, sending SIGKILL");
            }
        }
    }

    // Fallback: SIGKILL.
    let _ = child.kill().await;
    let _ = child.wait().await;
}

/// Get the default packages directory path.
fn dirs_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from(".config"))
        .join("nxo")
        .join("pkgs")
}
