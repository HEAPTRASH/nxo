use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use clap::Parser;
use nxo_core::editor::Editor;
use nxo_core::packages::PackageManager;
use nxo_core::server::EditorServiceImpl;
use nxo_proto::editor::editor_service_server::EditorServiceServer;
use tokio::sync::{broadcast, Mutex};
use tonic::transport::Server;
use tracing::{error, info};

/// nxo-core: headless editor engine
#[derive(Parser, Debug)]
#[command(name = "nxo-core", version, about)]
struct Cli {
    /// Address to listen on.
    #[arg(long, default_value = "127.0.0.1:50051")]
    listen: String,

    /// Files to open on startup.
    files: Vec<PathBuf>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Initialize tracing.
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| {
                    tracing_subscriber::EnvFilter::new("info")
                }),
        )
        .init();

    let cli = Cli::parse();

    info!("nxo-core starting");

    // Create event bus.
    let (event_tx, _) = broadcast::channel::<nxo_proto::types::Event>(1024);

    // Create editor.
    let mut editor = Editor::new(event_tx.clone());

    // Load bootstrap config.
    let listen_addr = load_bootstrap_config(&mut editor, &cli.listen).await;

    // Open files from CLI args.
    for path in &cli.files {
        match editor.buffers.open_file(path.clone()) {
            Ok(id) => {
                info!("opened buffer {id}: {}", path.display());
                // Emit buffer.opened event.
                let _ = event_tx.send(nxo_proto::types::Event {
                    r#type: "buffer.opened".to_string(),
                    source: "core".to_string(),
                    data: vec![
                        nxo_proto::types::KeyValue {
                            key: "buffer_id".to_string(),
                            value: id.to_string(),
                        },
                        nxo_proto::types::KeyValue {
                            key: "file_path".to_string(),
                            value: path.display().to_string(),
                        },
                    ],
                });
            }
            Err(e) => error!("failed to open {}: {e}", path.display()),
        }
    }

    // If no files given or all opens failed, open an empty scratch buffer.
    if editor.buffers.active_buffer.is_none() {
        editor.buffers.open_empty();
    }

    // Sync initial state to store.
    editor.register_core_schema().await;
    editor.sync_state_to_store().await;
    editor.sync_keybindings_from_store().await;

    let editor = Arc::new(Mutex::new(editor));

    // Discover and spawn plugins.
    let packages = Arc::new(Mutex::new(PackageManager::new(
        listen_addr.clone(),
        event_tx.clone(),
    )));
    {
        let mut pkg_mgr = packages.lock().await;
        let discovered = pkg_mgr.discover();
        if !discovered.is_empty() {
            info!("discovered {} plugins", discovered.len());
            let ed = editor.lock().await;
            pkg_mgr.spawn_all(&ed.store).await;
        }
    }

    // Spawn plugin supervision task.
    let pkg_clone = packages.clone();
    let editor_clone = editor.clone();
    tokio::spawn(async move {
        let mut interval =
            tokio::time::interval(tokio::time::Duration::from_secs(5));
        loop {
            interval.tick().await;
            let mut pkg_mgr = pkg_clone.lock().await;
            let ed = editor_clone.lock().await;
            pkg_mgr.check_and_respawn(&ed.store).await;
        }
    });

    // Start gRPC server.
    let addr: SocketAddr = listen_addr.parse()?;
    let service = EditorServiceImpl::new(editor.clone())
        .with_packages(packages.clone());

    info!("listening on {addr}");

    // Handle shutdown gracefully.
    let packages_shutdown = packages.clone();
    let mut shutdown_rx = {
        let ed = editor.lock().await;
        ed.shutdown_tx.subscribe()
    };
    let shutdown_signal = async {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                info!("ctrl+c received");
            }
            _ = async {
                // Wait for the shutdown watch to become true.
                while !*shutdown_rx.borrow_and_update() {
                    if shutdown_rx.changed().await.is_err() {
                        // Sender dropped — treat as shutdown.
                        break;
                    }
                }
            } => {
                info!("editor.quit received");
            }
        }
        info!("shutdown signal received");
        let mut pkg_mgr = packages_shutdown.lock().await;
        pkg_mgr.shutdown_all().await;
    };

    Server::builder()
        .add_service(EditorServiceServer::new(service))
        .serve_with_shutdown(addr, shutdown_signal)
        .await?;

    info!("nxo-core stopped");
    Ok(())
}

/// Load bootstrap config from `~/.config/nxo/bootstrap.toml`.
/// Returns the listen address to use.
async fn load_bootstrap_config(
    editor: &mut Editor,
    cli_listen: &str,
) -> String {
    let config_path = dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from(".config"))
        .join("nxo")
        .join("bootstrap.toml");

    if !config_path.exists() {
        info!(
            "no bootstrap config at {}",
            config_path.display()
        );
        return cli_listen.to_string();
    }

    info!("loading bootstrap config from {}", config_path.display());

    let content = match std::fs::read_to_string(&config_path) {
        Ok(c) => c,
        Err(e) => {
            error!("failed to read bootstrap config: {e}");
            return cli_listen.to_string();
        }
    };

    let table: toml::Table = match content.parse() {
        Ok(t) => t,
        Err(e) => {
            error!("failed to parse bootstrap config: {e}");
            return cli_listen.to_string();
        }
    };

    // Flatten TOML into dotted key-value pairs and insert into store.
    let mut flat = Vec::new();
    flatten_toml("", &toml::Value::Table(table.clone()), &mut flat);

    for (key, value) in &flat {
        editor.store.core_set(key, value).await;
    }

    info!("loaded {} config entries from bootstrap", flat.len());

    // Check for listen address override.
    table
        .get("server")
        .and_then(|s| s.get("listen"))
        .and_then(|v| v.as_str())
        .map(String::from)
        .unwrap_or_else(|| cli_listen.to_string())
}

/// Recursively flatten a TOML value into dot-separated key-value pairs.
fn flatten_toml(
    prefix: &str,
    value: &toml::Value,
    out: &mut Vec<(String, String)>,
) {
    match value {
        toml::Value::Table(table) => {
            for (k, v) in table {
                let key = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                flatten_toml(&key, v, out);
            }
        }
        toml::Value::Array(arr) => {
            // Store arrays as JSON.
            let json = serde_json::to_string(arr).unwrap_or_default();
            out.push((prefix.to_string(), json));
        }
        toml::Value::String(s) => {
            out.push((prefix.to_string(), s.clone()));
        }
        toml::Value::Integer(i) => {
            out.push((prefix.to_string(), i.to_string()));
        }
        toml::Value::Float(f) => {
            out.push((prefix.to_string(), f.to_string()));
        }
        toml::Value::Boolean(b) => {
            out.push((prefix.to_string(), b.to_string()));
        }
        toml::Value::Datetime(dt) => {
            out.push((prefix.to_string(), dt.to_string()));
        }
    }
}
