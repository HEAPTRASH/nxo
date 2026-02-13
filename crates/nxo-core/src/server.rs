use std::pin::Pin;
use std::sync::Arc;

use nxo_proto::editor::editor_service_server::EditorService;
use nxo_proto::editor::*;
use nxo_proto::types::Event;
use tokio::sync::Mutex;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::{Stream, StreamExt};
use tonic::{Request, Response, Status};
use tracing::{debug, warn};

use crate::editor::Editor;
use crate::packages::PackageManager;
use crate::store::SubscriptionFilter;

/// The gRPC service implementation wrapping the Editor.
pub struct EditorServiceImpl {
    editor: Arc<Mutex<Editor>>,
    packages: Option<Arc<Mutex<PackageManager>>>,
}

impl EditorServiceImpl {
    pub fn new(editor: Arc<Mutex<Editor>>) -> Self {
        Self {
            editor,
            packages: None,
        }
    }

    /// Set the package manager reference (for plugin.enable/disable/restart).
    pub fn with_packages(mut self, packages: Arc<Mutex<PackageManager>>) -> Self {
        self.packages = Some(packages);
        self
    }
}

#[tonic::async_trait]
impl EditorService for EditorServiceImpl {
    // -----------------------------------------------------------------------
    // Client lifecycle
    // -----------------------------------------------------------------------

    async fn register(
        &self,
        request: Request<RegisterRequest>,
    ) -> Result<Response<RegisterResponse>, Status> {
        let req = request.into_inner();
        let mut editor = self.editor.lock().await;

        match editor
            .register_client(
                req.name,
                req.version,
                req.client_type,
                req.namespaces,
            )
            .await
        {
            Ok(client_id) => {
                // Register plugin commands.
                for cmd in &req.commands {
                    let cmd_name = cmd.name.clone();
                    let cmd_desc = cmd.description.clone();
                    let cid = client_id.clone();
                    // Register with a placeholder handler. Plugin commands are
                    // actually dispatched via the async path in Execute, which
                    // checks is_plugin_command() and uses event-based dispatch.
                    // This handler is only called if someone invokes the command
                    // via the synchronous execute_command() path (e.g. keybinding).
                    let name_for_handler = cmd.name.clone();
                    editor.commands.register_plugin_command(
                        cmd_name.clone(),
                        cmd_desc,
                        cid,
                        Box::new(move |_ctx, _args| {
                            Err(format!(
                                "plugin command '{}' must be invoked via gRPC Execute",
                                name_for_handler
                            ))
                        }),
                    );
                }

                // Register config schema.
                if let Some(config) = req.config {
                    editor.store.register_schema(config).await;
                }

                Ok(Response::new(RegisterResponse {
                    client_id,
                    ok: true,
                    error: String::new(),
                }))
            }
            Err(e) => Ok(Response::new(RegisterResponse {
                client_id: String::new(),
                ok: false,
                error: e,
            })),
        }
    }

    async fn unregister(
        &self,
        request: Request<UnregisterRequest>,
    ) -> Result<Response<UnregisterResponse>, Status> {
        let req = request.into_inner();
        let mut editor = self.editor.lock().await;

        match editor.unregister_client(&req.client_id).await {
            Ok(()) => Ok(Response::new(UnregisterResponse { ok: true })),
            Err(e) => {
                warn!("unregister failed: {e}");
                Ok(Response::new(UnregisterResponse { ok: false }))
            }
        }
    }

    // -----------------------------------------------------------------------
    // Generic state store
    // -----------------------------------------------------------------------

    async fn get(
        &self,
        request: Request<GetRequest>,
    ) -> Result<Response<GetResponse>, Status> {
        let req = request.into_inner();
        let editor = self.editor.lock().await;
        let items = editor.store.get(&req.pattern).await;
        Ok(Response::new(GetResponse { items }))
    }

    async fn set(
        &self,
        request: Request<SetRequest>,
    ) -> Result<Response<SetResponse>, Status> {
        let req = request.into_inner();
        let editor = self.editor.lock().await;

        match editor.store.set(&req.client_id, &req.items).await {
            Ok(()) => Ok(Response::new(SetResponse {
                ok: true,
                error: String::new(),
            })),
            Err(e) => Ok(Response::new(SetResponse {
                ok: false,
                error: e,
            })),
        }
    }

    async fn delete(
        &self,
        request: Request<DeleteRequest>,
    ) -> Result<Response<DeleteResponse>, Status> {
        let req = request.into_inner();
        let editor = self.editor.lock().await;

        match editor
            .store
            .delete(&req.client_id, &req.keys)
            .await
        {
            Ok(()) => Ok(Response::new(DeleteResponse {
                ok: true,
                error: String::new(),
            })),
            Err(e) => Ok(Response::new(DeleteResponse {
                ok: false,
                error: e,
            })),
        }
    }

    type SubscribeStream =
        Pin<Box<dyn Stream<Item = Result<Event, Status>> + Send>>;

    async fn subscribe(
        &self,
        request: Request<SubscribeRequest>,
    ) -> Result<Response<Self::SubscribeStream>, Status> {
        let req = request.into_inner();
        let editor = self.editor.lock().await;
        let rx = editor.store.subscribe();

        let filter = SubscriptionFilter {
            event_types: req.event_types,
            key_patterns: req.key_patterns,
        };

        let stream = BroadcastStream::new(rx).filter_map(move |result| {
            match result {
                Ok(event) => {
                    if filter.matches(&event) {
                        Some(Ok(event))
                    } else {
                        None
                    }
                }
                Err(e) => {
                    warn!("broadcast lag: {e}");
                    None
                }
            }
        });

        Ok(Response::new(Box::pin(stream)))
    }

    // -----------------------------------------------------------------------
    // Command execution
    // -----------------------------------------------------------------------

    async fn execute(
        &self,
        request: Request<ExecuteRequest>,
    ) -> Result<Response<ExecuteResponse>, Status> {
        let req = request.into_inner();

        // Handle plugin management commands (need async PackageManager access).
        match req.command.as_str() {
            "plugin.enable" | "plugin.disable" | "plugin.restart" => {
                let plugin_name = req
                    .args
                    .first()
                    .cloned()
                    .unwrap_or_default();
                if plugin_name.is_empty() {
                    return Ok(Response::new(ExecuteResponse {
                        ok: false,
                        result: String::new(),
                        error: format!(
                            "{} requires a plugin name argument",
                            req.command
                        ),
                    }));
                }

                let packages = match &self.packages {
                    Some(p) => p.clone(),
                    None => {
                        return Ok(Response::new(ExecuteResponse {
                            ok: false,
                            result: String::new(),
                            error: "package manager not available"
                                .to_string(),
                        }));
                    }
                };

                // Get store ref, then drop editor lock before async pkg ops.
                let store = {
                    let editor = self.editor.lock().await;
                    editor.store.clone()
                };

                let mut pkg_mgr = packages.lock().await;
                let result = match req.command.as_str() {
                    "plugin.enable" => {
                        pkg_mgr
                            .enable_plugin(&plugin_name, &store)
                            .await
                    }
                    "plugin.disable" => {
                        pkg_mgr
                            .disable_plugin(&plugin_name, &store)
                            .await
                    }
                    "plugin.restart" => {
                        pkg_mgr
                            .restart_plugin(&plugin_name, &store)
                            .await
                    }
                    _ => unreachable!(),
                };

                return match result {
                    Ok(msg) => Ok(Response::new(ExecuteResponse {
                        ok: true,
                        result: msg,
                        error: String::new(),
                    })),
                    Err(e) => Ok(Response::new(ExecuteResponse {
                        ok: false,
                        result: String::new(),
                        error: e,
                    })),
                };
            }
            _ => {}
        }

        // Check if this is a plugin command that needs async dispatch.
        let is_plugin = {
            let editor = self.editor.lock().await;
            editor.is_plugin_command(&req.command)
        };

        if is_plugin {
            // Plugin commands need special handling: we send an event to the
            // plugin and await its response. We must drop the editor lock
            // while waiting so the plugin can call _command.respond.
            let (name, args) = {
                (req.command.clone(), req.args.clone())
            };

            // Prepare the dispatch (sets up oneshot channel and sends event).
            let rx = {
                let mut editor = self.editor.lock().await;
                editor.prepare_plugin_dispatch(&name, &args)
                    .map_err(|e| Status::internal(e))?
            };

            // Await the plugin's response WITHOUT holding the editor lock.
            let result = match tokio::time::timeout(
                std::time::Duration::from_secs(10),
                rx,
            )
            .await
            {
                Ok(Ok(result)) => result,
                Ok(Err(_)) => Err(format!(
                    "plugin command '{}' handler dropped without responding",
                    name
                )),
                Err(_) => {
                    // Timeout — clean up.
                    let mut editor = self.editor.lock().await;
                    editor.pending_plugin_commands.remove(&name);
                    Err(format!(
                        "plugin command '{}' timed out after 10s",
                        name
                    ))
                }
            };

            // Sync state after plugin command.
            {
                let editor = self.editor.lock().await;
                editor.sync_state_to_store().await;
            }

            match result {
                Ok(result) => Ok(Response::new(ExecuteResponse {
                    ok: true,
                    result,
                    error: String::new(),
                })),
                Err(e) => Ok(Response::new(ExecuteResponse {
                    ok: false,
                    result: String::new(),
                    error: e,
                })),
            }
        } else {
            // Built-in command — execute synchronously.
            let mut editor = self.editor.lock().await;

            match editor.execute_command(&req.command, &req.args) {
                Ok(result) => {
                    editor.sync_state_to_store().await;
                    Ok(Response::new(ExecuteResponse {
                        ok: true,
                        result,
                        error: String::new(),
                    }))
                }
                Err(e) => Ok(Response::new(ExecuteResponse {
                    ok: false,
                    result: String::new(),
                    error: e,
                })),
            }
        }
    }

    // -----------------------------------------------------------------------
    // Buffer RPCs
    // -----------------------------------------------------------------------

    async fn buffer_get_content(
        &self,
        request: Request<BufferGetContentRequest>,
    ) -> Result<Response<BufferGetContentResponse>, Status> {
        let req = request.into_inner();
        let editor = self.editor.lock().await;

        let buf = editor
            .buffers
            .get(req.buffer_id)
            .ok_or_else(|| {
                Status::not_found(format!(
                    "buffer {} not found",
                    req.buffer_id
                ))
            })?;

        let content = if let Some(range) = req.range {
            buf.content_range(&range).map_err(Status::invalid_argument)?
        } else {
            buf.content()
        };

        Ok(Response::new(BufferGetContentResponse {
            content,
            version: buf.version(),
        }))
    }

    async fn buffer_get_lines(
        &self,
        request: Request<BufferGetLinesRequest>,
    ) -> Result<Response<BufferGetLinesResponse>, Status> {
        let req = request.into_inner();
        let editor = self.editor.lock().await;

        let buf = editor
            .buffers
            .get(req.buffer_id)
            .ok_or_else(|| {
                Status::not_found(format!(
                    "buffer {} not found",
                    req.buffer_id
                ))
            })?;

        let lines = buf
            .get_lines(req.start_line, req.end_line)
            .map_err(Status::invalid_argument)?;
        let total_lines = buf.total_lines();

        Ok(Response::new(BufferGetLinesResponse {
            lines,
            version: buf.version(),
            total_lines,
        }))
    }

    async fn buffer_apply_edits(
        &self,
        request: Request<BufferApplyEditsRequest>,
    ) -> Result<Response<BufferApplyEditsResponse>, Status> {
        let req = request.into_inner();
        let mut editor = self.editor.lock().await;

        let buf = editor
            .buffers
            .get_mut(req.buffer_id)
            .ok_or_else(|| {
                Status::not_found(format!(
                    "buffer {} not found",
                    req.buffer_id
                ))
            })?;

        match buf.apply_edits(&req.edits, req.expected_version) {
            Ok(new_version) => {
                // Emit buffer.modified event.
                let _ = editor.event_tx.send(Event {
                    r#type: "buffer.modified".to_string(),
                    source: req.client_id,
                    data: vec![
                        nxo_proto::types::KeyValue {
                            key: "buffer_id".to_string(),
                            value: req.buffer_id.to_string(),
                        },
                        nxo_proto::types::KeyValue {
                            key: "version".to_string(),
                            value: new_version.to_string(),
                        },
                    ],
                });

                // Sync buffer metadata to store.
                editor.sync_state_to_store().await;

                Ok(Response::new(BufferApplyEditsResponse {
                    ok: true,
                    new_version,
                    error: String::new(),
                }))
            }
            Err(e) => Ok(Response::new(BufferApplyEditsResponse {
                ok: false,
                new_version: 0,
                error: e,
            })),
        }
    }

    async fn buffer_list(
        &self,
        _request: Request<BufferListRequest>,
    ) -> Result<Response<BufferListResponse>, Status> {
        let editor = self.editor.lock().await;
        let buffers = editor.buffers.list();
        Ok(Response::new(BufferListResponse { buffers }))
    }

    // -----------------------------------------------------------------------
    // Input forwarding
    // -----------------------------------------------------------------------

    async fn send_input(
        &self,
        request: Request<SendInputRequest>,
    ) -> Result<Response<SendInputResponse>, Status> {
        let req = request.into_inner();
        let mut editor = self.editor.lock().await;

        match editor.handle_input(&req.key, &req.modifiers) {
            Ok(()) => {
                editor.sync_state_to_store().await;
                Ok(Response::new(SendInputResponse { ok: true }))
            }
            Err(e) => {
                warn!("input handling error: {e}");
                Ok(Response::new(SendInputResponse { ok: false }))
            }
        }
    }

    async fn resize(
        &self,
        request: Request<ResizeRequest>,
    ) -> Result<Response<ResizeResponse>, Status> {
        let req = request.into_inner();
        let mut editor = self.editor.lock().await;
        editor.width = req.width;
        editor.height = req.height;
        editor.sync_state_to_store().await;
        debug!("resized to {}x{}", req.width, req.height);
        Ok(Response::new(ResizeResponse { ok: true }))
    }
}
