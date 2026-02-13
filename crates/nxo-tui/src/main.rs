use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use clap::Parser;
use nxo_proto::editor::editor_service_client::EditorServiceClient;
use tokio::process::{Child, Command};
use tonic::transport::Channel;
use tracing::info;

mod app;
mod input;
mod theme;
mod view;

use app::App;

/// nxo - a modular text editor
#[derive(Parser, Debug)]
#[command(name = "nxo", version, about)]
struct Cli {
    /// Connect to an existing nxo-core instance instead of spawning one.
    #[arg(long)]
    connect: Option<String>,

    /// Files to open.
    files: Vec<PathBuf>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Initialize tracing to a file so it doesn't interfere with the TUI.
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .with_writer(std::io::stderr)
        .init();

    let cli = Cli::parse();

    let (addr, _child) = if let Some(ref connect_addr) = cli.connect {
        // Attach mode: connect to existing core.
        info!("attaching to core at {connect_addr}");
        (connect_addr.clone(), None)
    } else {
        // Embedded mode: spawn nxo-core as a child process.
        let (addr, child) = spawn_core(&cli.files).await?;
        (addr, Some(child))
    };

    // Connect gRPC client with retries.
    let channel = connect_with_retry(&addr, 20, Duration::from_millis(200)).await?;
    let client = EditorServiceClient::new(channel);

    // Create and run the app.
    let mut app = App::new(client).await?;

    let result = app.run().await;

    // Cleanup.
    app.unregister().await;

    // If we spawned the core, ask it to quit gracefully (gives plugins SIGTERM).
    if _child.is_some() {
        app.request_quit().await;
    }

    app.cleanup();

    // If we spawned the core, wait for it to exit (with timeout).
    if let Some(mut child) = _child {
        info!("waiting for embedded core to exit");
        match tokio::time::timeout(
            Duration::from_secs(8),
            child.wait(),
        )
        .await
        {
            Ok(_) => {}
            Err(_) => {
                info!("core did not exit in time, killing");
                let _ = child.kill().await;
            }
        }
    }

    result
}

/// Spawn nxo-core as a child process in embedded mode.
async fn spawn_core(
    files: &[PathBuf],
) -> Result<(String, Child), Box<dyn std::error::Error>> {
    // Find nxo-core binary: look next to our own binary first, then PATH.
    let core_bin = find_core_binary();

    // Bind to port 0 to get a random available port.
    let listener = std::net::TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("failed to find available port: {e}"))?;
    let port = listener.local_addr()?.port();
    drop(listener); // Release the port so nxo-core can bind to it.
    let addr = format!("127.0.0.1:{port}");

    let mut cmd = Command::new(&core_bin);
    cmd.arg("--listen").arg(&addr);

    for file in files {
        cmd.arg(file);
    }

    cmd.stdout(Stdio::null())
        .stderr(Stdio::piped());

    info!("spawning core: {} --listen {}", core_bin, addr);
    let child = cmd.spawn().map_err(|e| {
        format!(
            "failed to spawn nxo-core (tried '{}'): {e}\n\
             Make sure nxo-core is built: cargo build -p nxo-core",
            core_bin,
        )
    })?;

    Ok((addr, child))
}

/// Try to find the nxo-core binary.
fn find_core_binary() -> String {
    // Check next to our own binary.
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("nxo-core");
            if sibling.exists() {
                return sibling.to_string_lossy().to_string();
            }
        }
    }
    // Fall back to PATH.
    "nxo-core".to_string()
}

/// Connect to the gRPC server with retries.
async fn connect_with_retry(
    addr: &str,
    max_retries: u32,
    delay: Duration,
) -> Result<Channel, Box<dyn std::error::Error>> {
    let endpoint = format!("http://{addr}");

    for attempt in 1..=max_retries {
        match Channel::from_shared(endpoint.clone())?
            .connect()
            .await
        {
            Ok(channel) => {
                info!("connected to core at {addr}");
                return Ok(channel);
            }
            Err(e) => {
                if attempt == max_retries {
                    return Err(
                        format!("failed to connect to core at {addr}: {e}").into()
                    );
                }
                tokio::time::sleep(delay).await;
            }
        }
    }

    unreachable!()
}
