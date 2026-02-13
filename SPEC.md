# nxo - Oxidized Nix Text Editor

## Project Specification v0.1.0

**nxo** (nix-oxidized) is a modular, extensible text editor written in Rust. The
architecture follows the Neovim model: a **headless core engine** that runs as a
standalone gRPC server, and **UI frontends** that connect to it as clients. The
bundled terminal UI uses Ratatui, but the core is fully UI-agnostic - anyone can
build alternative frontends (GUI, web, etc.) in any language by speaking the same
gRPC protocol. Plugins are also gRPC clients, making them indistinguishable from
UIs at the protocol level.

---

## 1. Design Principles

1. **UI-agnostic core** - The core engine is a headless server with zero
   knowledge of rendering, terminals, or any specific UI toolkit. UIs are
   external clients.
2. **Everything is a gRPC client** - Both UIs and plugins connect to the core
   over the same protocol. A UI is just a client with extra subscriptions.
3. **Language-agnostic extensibility** - Any process that speaks Protocol Buffers
   over gRPC can be a UI frontend or a plugin.
4. **Generic API** - The core exposes a small set of universal key-value RPCs.
   No proto changes needed to add new features - plugins define their own
   namespaces and semantics on top.
5. **Declarative plugin config** - Plugins declare their configurable options
   with types, defaults, and descriptions. UIs can render settings panels
   automatically without knowing anything about the plugin's domain.
6. **Performance** - Rope-based buffer, async I/O via Tokio, zero-copy where
   possible.
7. **Composability** - Small, focused subsystems that compose through message
   passing.

---

## 2. Workspace Layout

```
nxo/
├── Cargo.toml              # workspace root
├── SPEC.md
├── proto/
│   └── nxo/
│       ├── editor.proto     # the single EditorService definition
│       └── types.proto      # shared message types
├── crates/
│   ├── nxo-proto/           # generated protobuf/gRPC code (build.rs)
│   │   ├── Cargo.toml
│   │   ├── build.rs
│   │   └── src/lib.rs
│   ├── nxo-core/            # headless core engine + gRPC server (binary)
│   │   ├── Cargo.toml
│   │   └── src/
│   │       ├── main.rs      # entry point: start gRPC server, spawn plugins
│   │       ├── lib.rs       # library re-exports for testing
│   │       ├── buffer/      # rope-based text buffer
│   │       ├── editor.rs    # editor state machine
│   │       ├── command.rs   # command registry & dispatch
│   │       ├── keymap.rs    # keybinding resolution
│   │       ├── store.rs     # namespaced key-value state store
│   │       ├── server.rs    # gRPC EditorService implementation
│   │       └── packages.rs  # plugin discovery, spawning, supervision
│   └── nxo-tui/             # terminal UI frontend (binary crate, gRPC client)
│       ├── Cargo.toml
│       └── src/
│           ├── main.rs      # entry point: connect to core, run event loop
│           ├── app.rs       # application state, gRPC client, event loop
│           ├── view/        # ratatui widget implementations
│           ├── input.rs     # terminal input handling
│           └── theme.rs     # colors, styles
└── plugins/                 # example/reference plugin implementations
    └── hello/               # minimal example plugin (Rust)
```

---

## 3. Crate Responsibilities

### 3.1 `nxo-proto`

Owns all `.proto` files and generates Rust types + tonic service/client code at
build time.

- **Build dependency**: `tonic-build`, `prost-build`
- **Exports**: message types, service traits, client stubs
- No business logic lives here.

### 3.2 `nxo-core`

The headless editor engine. Runs as a standalone process exposing a gRPC server.
Has **zero knowledge** of terminals, rendering, or any UI toolkit. Analogous to
Neovim's `nvim --headless` or `nvim --embed`.

The core is a **binary crate** (`main.rs`) that starts the gRPC server and waits
for UI and plugin clients to connect. It also exposes a library (`lib.rs`) for
unit/integration testing.

| Module         | Responsibility                                       |
|----------------|------------------------------------------------------|
| `main.rs`      | Parse CLI args, load bootstrap config, start gRPC server, discover and spawn plugins |
| `buffer/`      | Rope-based text storage (`ropey`), cursors, selections, edit operations, undo/redo history |
| `editor.rs`    | Top-level editor state: open buffers, active buffer, mode (normal/insert/command) |
| `command.rs`   | Named command registry, command execution, argument parsing |
| `keymap.rs`    | Modal keybinding maps, key sequence resolution       |
| `store.rs`     | Namespaced key-value state store - the backbone of the generic API |
| `server.rs`    | gRPC `EditorService` implementation - serves both UIs and plugins identically |
| `packages.rs`  | Scans `~/.config/nxo/pkgs/`, reads manifests, spawns plugin processes, supervises them |

**Key dependencies**: `ropey`, `tokio`, `tonic`, `nxo-proto`, `serde`, `serde_json`

### 3.3 `nxo-tui`

The bundled terminal frontend. A **gRPC client** that connects to a running
`nxo-core` instance over the network (typically localhost). It is one possible UI
among many - the core does not depend on it and has no knowledge of it.

For convenience, `nxo-tui` can optionally spawn `nxo-core` as a child process
(like `nvim` embeds its server), or connect to an already-running instance.

| Module      | Responsibility                                          |
|-------------|---------------------------------------------------------|
| `main.rs`   | Parse args, optionally spawn core, connect gRPC client, run event loop |
| `app.rs`    | Owns `Terminal`, holds gRPC client, translates input to RPCs, events to redraws |
| `view/`     | Ratatui widgets: editor viewport, status line, command palette, tab bar, settings panel |
| `input.rs`  | Crossterm event reading, key event normalization        |
| `theme.rs`  | Named color schemes, style definitions                  |

**Key dependencies**: `ratatui`, `crossterm`, `nxo-proto`, `tokio`, `tonic`

**Note**: `nxo-tui` depends on `nxo-proto` (for generated client stubs), **not**
on `nxo-core`. The only coupling is the protocol.

---

## 4. Client Architecture (UIs & Plugins)

### 4.1 Architecture

The core is a standalone gRPC server. UIs and plugins are both gRPC clients -
they connect using the same `EditorService` protocol. A UI is simply a client
that subscribes to more events and renders them visually.

```
                    ┌──────────────────────┐
                    │      nxo-core        │
                    │  (headless server)    │
                    │                      │
                    │  buffers, commands,   │
                    │  keymaps, state store │
                    │                      │
                    │  ┌────────────────┐   │
                    │  │ EditorService  │   │
                    │  │ (gRPC server)  │   │
                    │  └───────┬────────┘   │
                    └──────────┼────────────┘
                               │
              gRPC / TCP / Unix socket
            ┌──────────┬───────┴───────┬──────────┐
            │          │               │          │
      ┌─────┴─────┐ ┌─┴───────┐ ┌─────┴────┐ ┌───┴───────┐
      │  nxo-tui  │ │ GUI app │ │ LSP      │ │ AI        │
      │  (Rust,   │ │ (Swift, │ │ bridge   │ │ assistant │
      │  Ratatui) │ │ GTK,etc)│ │ (Python) │ │ (any lang)│
      └───────────┘ └─────────┘ └──────────┘ └───────────┘
       gRPC client   gRPC client  gRPC client  gRPC client
```

All clients are equal at the protocol level. The distinction between a "UI" and
a "plugin" is purely conventional:

| Trait                     | UI client                  | Plugin client           |
|---------------------------|----------------------------|-------------------------|
| Subscribes to events      | All (for rendering)        | Subset (for its feature)|
| Sends input/key events    | Yes                        | Rarely                  |
| Reads buffer content      | Yes (for viewport)         | Yes (for analysis)      |
| Mutates state             | Via commands / `Set`        | Via commands / `Set`     |
| Declares config schema    | Optional                   | Typically yes           |
| Can be swapped out        | Yes (use a different UI)   | Yes                     |

### 4.2 Startup Modes

The system supports two startup modes:

1. **Embedded mode** (default for `nxo-tui`): The TUI spawns `nxo-core` as a
   child process, connects over a Unix socket or localhost TCP, and kills it on
   exit. Feels like a single process to the user.

2. **Attach mode**: `nxo-core` is already running (perhaps on a remote machine).
   The TUI (or any UI) connects to it by address. Enables remote editing and
   multiple UIs attached to the same core simultaneously.

```
# Embedded (default) - TUI spawns core internally
$ nxo file.txt

# Attach - connect to existing core
$ nxo --connect 127.0.0.1:50051

# Headless - just run the core server
$ nxo-core --listen 127.0.0.1:50051
```

### 4.3 Client Lifecycle

1. Core starts, loads bootstrap config, starts gRPC server.
2. Core scans `~/.config/nxo/pkgs/` for installed plugins, spawns each one as
   a child process (passing the gRPC address as an argument).
3. Each plugin connects to the core and calls `Register`, declaring its name,
   version, config schema, and commands.
4. Core records the client, stores its config schema, populates defaults.
5. Client calls `Subscribe` to receive events (state changes, buffer edits, etc.)
6. Client uses `Get`/`Set`/`Execute`/buffer RPCs to interact with the editor.
7. On disconnect, the core removes the client's registered commands and schema.
8. On core shutdown, all spawned child processes are terminated.

---

## 5. Plugin Packages

### 5.1 Package Directory

Plugins are installed in `~/.config/nxo/pkgs/`. Each plugin lives in its own
directory with a `manifest.toml` that tells the core how to run it.

```
~/.config/nxo/pkgs/
├── lsp/
│   ├── manifest.toml
│   └── nxo-plugin-lsp          # compiled binary
├── ai/
│   ├── manifest.toml
│   ├── main.py                 # script entry point
│   └── requirements.txt
├── theme-gruvbox/
│   ├── manifest.toml
│   └── theme.py
└── git-signs/
    ├── manifest.toml
    └── src/
        └── main.rs             # or a pre-built binary
```

### 5.2 Manifest Format

Every plugin directory must contain a `manifest.toml`:

```toml
[package]
name = "lsp"
version = "0.1.0"
description = "Language Server Protocol bridge"
authors = ["Jane Doe <jane@example.com>"]

[run]
# The command to execute. The core passes --nxo-addr <address> as an argument.
command = "./nxo-plugin-lsp"

# Alternative: interpreted languages
# command = "python3 main.py"
# command = "node index.js"
# command = "deno run main.ts"

[options]
# If true, the core will restart this plugin if it crashes (default: false).
restart_on_crash = true

# Maximum restart attempts before giving up (default: 3).
max_restarts = 3

# If false, the plugin is installed but not started (default: true).
enabled = true
```

### 5.3 Auto-Spawn Behavior

On startup, the core:

1. Scans every subdirectory in `~/.config/nxo/pkgs/`.
2. Reads `manifest.toml` from each. Skips directories without one.
3. Skips plugins where `enabled = false`.
4. Spawns each plugin's `command` as a child process, passing the core's
   gRPC listen address: `./nxo-plugin-lsp --nxo-addr 127.0.0.1:50051`
5. The plugin process connects back to the core and registers itself.
6. Core tracks the child PID and monitors it. If `restart_on_crash = true`
   and the process exits unexpectedly, the core respawns it (up to
   `max_restarts` times).
7. On core shutdown, all child processes receive SIGTERM, then SIGKILL after
   a grace period.

### 5.4 Plugin Environment

The core sets these environment variables for spawned plugins:

| Variable          | Value                          |
|-------------------|--------------------------------|
| `NXO_ADDR`        | gRPC address (e.g., `127.0.0.1:50051`) |
| `NXO_PLUGIN_DIR`  | Absolute path to the plugin's directory |
| `NXO_SOCKET`      | Unix socket path (if using socket transport) |

Plugins can use either the `--nxo-addr` CLI argument or the `NXO_ADDR`
environment variable to discover the core.

### 5.5 Plugin State in the Store

The core tracks spawned plugin status in the state store under the `_plugins.*`
namespace (reserved, read-only for clients):

```
_plugins.lsp.status          = "running"    # "running", "stopped", "crashed", "disabled"
_plugins.lsp.pid             = "12345"
_plugins.lsp.restarts        = "0"
_plugins.lsp.version         = "0.1.0"
_plugins.ai.status           = "running"
_plugins.theme-gruvbox.status = "stopped"
```

UIs can read `_plugins.*` to display a plugin manager panel. The built-in
commands `plugin.enable`, `plugin.disable`, `plugin.restart` control plugins
at runtime.

---

## 6. The Generic API

### 5.1 Philosophy

The core exposes a **small, stable set of RPCs** that never need to change. All
domain-specific functionality (diagnostics, completions, AI, LSP, themes, etc.)
is built on top using **namespaced keys** in a central state store. Think of it
like Redis: the server provides `GET`, `SET`, `SUBSCRIBE` - the semantics are
defined by key naming conventions.

This means:
- **No proto changes** to add a new plugin type or editor feature.
- **Any language** can interact with the full API using basic gRPC tooling.
- **Plugins compose** by reading each other's namespaces (an AI plugin can read
  `diagnostics.*` keys published by an LSP plugin).

### 5.2 Key Namespace Conventions

Keys are dot-separated strings. The first segment is the namespace owner.

```
# Core-owned namespaces (built-in)
editor.mode                          = "normal"
editor.theme                         = "gruvbox"
buffer.1.file_path                   = "/home/user/main.rs"
buffer.1.language                    = "rust"
buffer.1.modified                    = "true"
buffer.1.version                     = "42"
buffer.1.cursor.line                 = "10"
buffer.1.cursor.column               = "4"
keymap.normal.h                      = "cursor.move left"
keymap.normal.j                      = "cursor.move down"

# Plugin-owned namespaces (set by plugins)
lsp.rust.server_path                 = "rust-analyzer"
lsp.rust.status                      = "running"
lsp.rust.diagnostics.buffer.1        = "[{...}, {...}]"   # JSON-encoded
ai.provider                          = "openai"
ai.model                             = "gpt-4"
ai.last_response                     = "..."
theme.colors.background              = "#282828"
```

The core does not interpret plugin namespaces. It stores and retrieves them
verbatim. Namespace ownership is enforced: only the client that registered a
namespace (or `core.*`/`editor.*`/`buffer.*` for built-ins) can write to it.

### 5.3 State Store Semantics

| Operation   | Behavior                                                   |
|-------------|------------------------------------------------------------|
| `Get`       | Read one or many keys. Supports glob patterns (`lsp.*`).   |
| `Set`       | Write one or many key-value pairs. Fires change events.    |
| `Delete`    | Remove keys. Fires change events.                          |
| `Subscribe` | Stream of events filtered by key patterns and event types. |
| `Execute`   | Run a named command (resolves to built-in or plugin handler). |

Values are **strings**. Complex data is JSON-encoded. This keeps the proto
simple and language-agnostic. Clients serialize/deserialize as needed.

---

## 7. Plugin Config Schema

### 7.1 The Problem

Plugins need configuration. Without a standard, every plugin invents its own
config file, format, and location. Users can't discover what's configurable.
UIs can't render settings panels.

### 7.2 The Solution

When a plugin registers, it declares a **config schema** - a list of options
with types, defaults, descriptions, and validation rules. The core stores this
schema. UIs can query all registered schemas and render a universal settings
panel. Users edit settings through the UI, which writes them back via `Set`.

This is like a CMS schema builder: the plugin developer defines the form, the
UI renders it, the core stores the values.

### 7.3 Schema Declaration

A plugin's config schema is sent during `Register`:

```
Plugin "lsp" registers with config schema:
┌────────────────────────────────────────────────────┐
│ Option: lsp.server_path                            │
│   Type: string                                     │
│   Default: "rust-analyzer"                         │
│   Description: "Path to the LSP server binary"     │
│                                                    │
│ Option: lsp.check_on_save                          │
│   Type: bool                                       │
│   Default: true                                    │
│   Description: "Run checks when a file is saved"   │
│                                                    │
│ Option: lsp.extra_args                             │
│   Type: list                                       │
│   Default: []                                      │
│   Description: "Additional CLI args for the server" │
│                                                    │
│ Option: lsp.log_level                              │
│   Type: enum ["error","warn","info","debug"]       │
│   Default: "info"                                  │
│   Description: "LSP server log verbosity"          │
└────────────────────────────────────────────────────┘
```

### 7.4 How It Works End-to-End

```
1. Plugin connects and registers with schema
   ──► Core stores schema + populates defaults into state store

2. UI queries schemas: Get("_schema.*")
   ◄── Core returns all registered config schemas

3. UI renders settings panel:
   ┌─────────────────────────────────────────────┐
   │ Settings                                     │
   ├─────────────────────────────────────────────┤
   │                                             │
   │ ▸ Editor                                    │
   │   Tab size:        [4        ]              │
   │   Line numbers:    [✓]                      │
   │   Word wrap:       [ ]                      │
   │                                             │
   │ ▸ LSP                                       │
   │   Server path:     [rust-analyzer    ]      │
   │   Check on save:   [✓]                      │
   │   Extra args:      [                 ]      │
   │   Log level:       [info ▾]                 │
   │                                             │
   │ ▸ AI Assistant                              │
   │   Provider:        [openai ▾]               │
   │   Model:           [gpt-4          ]        │
   │   Temperature:     [0.7      ]              │
   │                                             │
   └─────────────────────────────────────────────┘

4. User changes "Log level" to "debug"
   ──► UI calls Set("lsp.log_level", "debug")
   ──► Core stores it, fires change event
   ──► LSP plugin (subscribed to "lsp.*") receives change, reconfigures
```

### 7.5 Schema Types

| Type     | Proto representation         | UI rendering hint            |
|----------|------------------------------|------------------------------|
| `string` | Free-form text               | Text input                   |
| `bool`   | `"true"` / `"false"`         | Checkbox / toggle            |
| `int`    | Integer as string            | Number input / slider        |
| `float`  | Float as string              | Number input / slider        |
| `enum`   | One of declared values       | Dropdown / radio buttons     |
| `list`   | JSON array of strings        | Editable list                |
| `object` | JSON object                  | Nested key-value editor      |

### 7.6 Built-in Config

The core itself registers a schema for its own options under the `editor.*`
namespace. It is configured the same way as any plugin - no special mechanism:

```
editor.tab_size          type=int     default=4
editor.line_numbers      type=bool    default=true
editor.word_wrap         type=bool    default=false
editor.mouse             type=bool    default=true
editor.theme             type=string  default="default"
```

### 7.7 Bootstrap Config

On startup, before any clients connect, the core loads a minimal TOML file
(`~/.config/nxo/bootstrap.toml`) that pre-populates the state store. This is
the only file the core reads directly. Everything else is set at runtime by
clients.

```toml
# ~/.config/nxo/bootstrap.toml
# Pre-populates the state store before clients connect.
# Same keys as the generic API. No special syntax.

[server]
listen = "127.0.0.1:50051"

[editor]
tab_size = 4
line_numbers = true
theme = "gruvbox"

[keymap.normal]
h = "cursor.move left"
j = "cursor.move down"
k = "cursor.move up"
l = "cursor.move right"
i = "mode.set insert"

[keymap.insert]
Escape = "mode.set normal"

# Plugin config can be pre-set here too.
# When the LSP plugin connects, it reads these instead of its defaults.
[lsp]
server_path = "rust-analyzer"
check_on_save = true
log_level = "debug"

# Note: plugins are NOT listed here. They are auto-discovered from
# ~/.config/nxo/pkgs/. Each plugin has its own manifest.toml.
# Use manifest.toml's `enabled = false` to disable a plugin.
```

The TOML sections map directly to state store namespaces: `[lsp]` becomes
`lsp.*` keys. When the LSP plugin later connects and registers, it finds its
config already populated - the bootstrap file took priority over defaults.

---

## 8. Protocol Buffers Schema

The entire API fits in two proto files. This is intentional - the surface area
is small because the key-value store carries all domain-specific data.

### 8.1 `proto/nxo/types.proto`

```protobuf
syntax = "proto3";
package nxo.types;

// --- Key-Value ---

message KeyValue {
  string key = 1;
  string value = 2;
}

// --- Buffer types ---

message Position {
  uint32 line = 1;
  uint32 column = 2;
}

message Range {
  Position start = 1;
  Position end = 2;
}

message TextEdit {
  Range range = 1;
  string new_text = 2;
}

message BufferInfo {
  uint64 id = 1;
  string file_path = 2;
  string language = 3;
  bool modified = 4;
  uint64 version = 5;
}

// --- Config schema types ---

message ConfigOption {
  string key = 1;              // e.g., "lsp.server_path"
  string type = 2;             // "string", "bool", "int", "float", "enum", "list", "object"
  string default_value = 3;    // default as string / JSON
  string description = 4;      // human-readable description
  repeated string enum_values = 5;  // only for type="enum"
  bool required = 6;
  string group = 7;            // UI grouping hint, e.g., "Server", "Diagnostics"
}

message ConfigSchema {
  string namespace = 1;        // e.g., "lsp"
  string display_name = 2;     // e.g., "Language Server Protocol"
  string description = 3;      // e.g., "LSP client configuration"
  repeated ConfigOption options = 4;
}

// --- Events ---

message Event {
  string type = 1;             // e.g., "state.changed", "buffer.modified", "command.executed"
  string source = 2;           // client_id that caused it, or "core"
  repeated KeyValue data = 3;  // event payload as key-value pairs
}
```

### 8.2 `proto/nxo/editor.proto`

```protobuf
syntax = "proto3";
package nxo.editor;

import "nxo/types.proto";

// The single service. UIs, plugins, scripts - all use this.
service EditorService {

  // --- Lifecycle ---
  rpc Register(RegisterRequest) returns (RegisterResponse);
  rpc Unregister(UnregisterRequest) returns (UnregisterResponse);

  // --- State store (generic key-value) ---
  rpc Get(GetRequest) returns (GetResponse);
  rpc Set(SetRequest) returns (SetResponse);
  rpc Delete(DeleteRequest) returns (DeleteResponse);

  // --- Events ---
  rpc Subscribe(SubscribeRequest) returns (stream types.Event);

  // --- Commands ---
  rpc Execute(ExecuteRequest) returns (ExecuteResponse);

  // --- Buffer operations (convenience RPCs over raw state) ---
  rpc BufferGetContent(BufferGetContentRequest) returns (BufferGetContentResponse);
  rpc BufferGetLines(BufferGetLinesRequest) returns (BufferGetLinesResponse);
  rpc BufferApplyEdits(BufferApplyEditsRequest) returns (BufferApplyEditsResponse);
  rpc BufferList(BufferListRequest) returns (BufferListResponse);

  // --- Input (UI → core) ---
  rpc SendInput(SendInputRequest) returns (SendInputResponse);
  rpc Resize(ResizeRequest) returns (ResizeResponse);
}

// --- Lifecycle ---

message RegisterRequest {
  string name = 1;
  string version = 2;
  string client_type = 3;             // "ui", "plugin", "script" (informational)
  repeated string namespaces = 4;     // namespaces this client owns, e.g., ["lsp"]
  repeated CommandDecl commands = 5;  // commands this client handles
  types.ConfigSchema config = 6;      // optional config schema
}

message CommandDecl {
  string name = 1;            // e.g., "lsp.goto-definition"
  string description = 2;
}

message RegisterResponse {
  string client_id = 1;       // assigned by core, used in subsequent RPCs
  bool ok = 2;
  string error = 3;
}

message UnregisterRequest {
  string client_id = 1;
}

message UnregisterResponse {
  bool ok = 1;
}

// --- State store ---

message GetRequest {
  string pattern = 1;         // exact key or glob: "lsp.*", "buffer.1.*", "editor.theme"
}

message GetResponse {
  repeated types.KeyValue items = 1;
}

message SetRequest {
  string client_id = 1;
  repeated types.KeyValue items = 2;
}

message SetResponse {
  bool ok = 1;
  string error = 2;           // e.g., "namespace not owned by this client"
}

message DeleteRequest {
  string client_id = 1;
  repeated string keys = 2;
}

message DeleteResponse {
  bool ok = 1;
  string error = 2;
}

// --- Events ---

message SubscribeRequest {
  string client_id = 1;
  repeated string event_types = 2;   // e.g., ["state.changed", "buffer.modified"], empty = all
  repeated string key_patterns = 3;  // filter state changes by key glob, e.g., ["lsp.*"]
}

// --- Commands ---

message ExecuteRequest {
  string client_id = 1;
  string command = 1;          // e.g., "buffer.open", "lsp.goto-definition"
  repeated string args = 2;
}

message ExecuteResponse {
  bool ok = 1;
  string result = 2;          // command output as string / JSON
  string error = 3;
}

// --- Buffer operations ---

message BufferGetContentRequest {
  uint64 buffer_id = 1;
  types.Range range = 2;      // optional; empty = full content
}

message BufferGetContentResponse {
  string content = 1;
  uint64 version = 2;
}

message BufferGetLinesRequest {
  uint64 buffer_id = 1;
  uint32 start_line = 2;
  uint32 end_line = 3;
}

message BufferGetLinesResponse {
  repeated string lines = 1;
  uint64 version = 2;
  uint32 total_lines = 3;
}

message BufferApplyEditsRequest {
  string client_id = 1;
  uint64 buffer_id = 2;
  repeated types.TextEdit edits = 3;
  uint64 expected_version = 4;  // optimistic concurrency
}

message BufferApplyEditsResponse {
  bool ok = 1;
  uint64 new_version = 2;
  string error = 3;
}

message BufferListRequest {}

message BufferListResponse {
  repeated types.BufferInfo buffers = 1;
}

// --- Input ---

message SendInputRequest {
  string client_id = 1;
  string key = 2;                    // e.g., "a", "Enter", "Escape"
  repeated string modifiers = 3;     // e.g., ["ctrl"], ["shift", "alt"]
}

message SendInputResponse {
  bool ok = 1;
}

message ResizeRequest {
  string client_id = 1;
  uint32 width = 2;
  uint32 height = 3;
}

message ResizeResponse {
  bool ok = 1;
}
```

---

## 9. Core Engine Design

### 9.1 Buffer (Rope)

- Built on the `ropey` crate.
- Each buffer has:
  - A `Rope` holding the text content.
  - A monotonically increasing `version: u64` (incremented on every edit).
  - A cursor set (primary cursor + optional additional cursors for multi-cursor).
  - A selection set.
  - An undo/redo stack of `TextEdit` batches.
  - Metadata: file path, language ID, modified flag, line ending style.
- Buffer metadata is mirrored into the state store under `buffer.<id>.*` keys so
  plugins can read it via `Get`.

### 9.2 State Store

The central nervous system of the editor. A namespaced, in-memory key-value
store that all RPCs operate on.

```
StateStore
├── data: HashMap<String, String>       // the key-value pairs
├── schemas: HashMap<String, ConfigSchema>  // registered config schemas
├── ownership: HashMap<String, ClientId>    // namespace → owner
└── watchers: HashMap<pattern, Vec<Sender>> // key-pattern subscriptions
```

The store enforces namespace ownership: a client can only `Set`/`Delete` keys
in namespaces it registered. The `core`, `editor`, `buffer`, `keymap`, and `_plugins` namespaces are owned
by the core itself.

State changes fire events to watchers, which feed into `Subscribe` streams.

### 9.3 Editor State

```
Editor
├── buffers: HashMap<BufferId, Buffer>
├── active_buffer: BufferId
├── mode: Mode (Normal | Insert | Command | Visual)
├── command_registry: CommandRegistry
├── keymap: KeymapResolver
├── store: StateStore
├── client_registry: ClientRegistry
├── package_manager: PackageManager
└── event_bus: broadcast::Sender<Event>
```

### 9.4 Command System

Commands are the sole mechanism for mutating editor state (inspired by VS Code's
command palette model).

```rust
// Pseudocode
trait Command: Send + Sync {
    fn name(&self) -> &str;
    fn execute(&self, ctx: &mut EditorContext, args: &[String]) -> Result<String>;
}
```

Built-in commands include: `buffer.open`, `buffer.close`, `buffer.save`,
`cursor.move`, `edit.insert`, `edit.delete`, `edit.undo`, `edit.redo`,
`mode.set`, `editor.quit`, `plugin.enable`, `plugin.disable`, `plugin.restart`.

Plugin commands are registered during `Register` and dispatched to the owning
client when invoked. The core sends an event to the plugin, the plugin executes
the logic, and the result is returned to the caller.

### 9.5 Keybindings

Modal keybinding system (vim-style by default). Keybindings are stored in the
state store under `keymap.*` keys, so they can be changed at runtime by any
client via `Set`:

```
keymap.normal.h     = "cursor.move left"
keymap.normal.j     = "cursor.move down"
keymap.normal.dd    = "edit.delete-line"
keymap.insert.Escape = "mode.set normal"
```

The `SendInput` RPC resolves keys through the keymap and dispatches the
resulting command.

### 9.6 Event Bus

The core uses a `tokio::sync::broadcast` channel to fan out `Event` messages
to all connected clients via their `Subscribe` streams. Events include:

| Event type          | Fired when                                    |
|---------------------|-----------------------------------------------|
| `state.changed`     | Any key in the state store is set or deleted   |
| `buffer.opened`     | A new buffer is created                        |
| `buffer.closed`     | A buffer is closed                             |
| `buffer.modified`   | Buffer content changes (includes edits)        |
| `cursor.moved`      | Cursor position changes                        |
| `mode.changed`      | Editor mode changes                            |
| `command.executed`   | A command finishes executing                  |
| `client.connected`  | A new client registers                         |
| `client.disconnected` | A client disconnects                          |
| `plugin.spawned`    | A plugin process was started from pkgs/         |
| `plugin.crashed`    | A plugin process exited unexpectedly            |

Clients filter events via `SubscribeRequest.event_types` and
`SubscribeRequest.key_patterns`.

---

## 10. UI Design (`nxo-tui` - Reference Terminal Frontend)

The TUI is the bundled reference frontend but is **not special**. It connects to
the core over gRPC like any other client. Alternative UIs (GTK, Qt, SwiftUI, web,
etc.) can be built in any language using the same proto definitions.

### 10.1 Layout

```
┌──────────────────────────────────────────┐
│ [Tab1] [Tab2] [Tab3]           tab bar   │
├──────────────────────────────────────────┤
│                                          │
│   1 │ fn main() {                        │
│   2 │     println!("hello");             │
│   3 │ }                                  │
│   4 │                     editor viewport│
│                                          │
├──────────────────────────────────────────┤
│ NORMAL │ src/main.rs │ ln 2, col 5 │ utf8│
│                              status line │
├──────────────────────────────────────────┤
│ :                          command line   │
└──────────────────────────────────────────┘
```

### 10.2 Rendering

- Immediate-mode rendering via Ratatui.
- The TUI subscribes to the core's event stream via `Subscribe` RPC.
- On each event (or batch), it calls `BufferGetLines` for the visible viewport
  and `Get` for status info (mode, cursor, file path), then re-renders.
- User keystrokes are forwarded to the core via `SendInput` RPC.
- Terminal resize is forwarded via `Resize` RPC.
- Crossterm backend for terminal I/O.
- Target: 60fps redraw budget, but only redraw on state change.

### 10.3 Settings Panel

The TUI can render a settings panel by querying `Get("_schema.*")` to discover
all registered config schemas. It renders each schema as a form with
appropriate widgets per type (text inputs, checkboxes, dropdowns). Saving
writes values back via `Set`. No plugin-specific UI code needed.

---

## 11. Example: Building Plugins

### 11.1 Minimal Plugin (Python)

```python
import os
import grpc
from nxo_proto import editor_pb2, editor_pb2_grpc, types_pb2

# Connect using the address provided by the core
addr = os.environ.get("NXO_ADDR", "localhost:50051")
channel = grpc.insecure_channel(addr)
stub = editor_pb2_grpc.EditorServiceStub(channel)

# Register
resp = stub.Register(editor_pb2.RegisterRequest(
    name="hello",
    version="0.1.0",
    client_type="plugin",
    namespaces=["hello"],
    commands=[editor_pb2.CommandDecl(
        name="hello.greet",
        description="Print a greeting",
    )],
    config=types_pb2.ConfigSchema(
        namespace="hello",
        display_name="Hello Plugin",
        options=[types_pb2.ConfigOption(
            key="hello.name",
            type="string",
            default_value="World",
            description="Who to greet",
        )],
    ),
))
client_id = resp.client_id

# Subscribe to command events
for event in stub.Subscribe(editor_pb2.SubscribeRequest(
    client_id=client_id,
    event_types=["command.executed"],
)):
    if event.type == "command.executed":
        cmd = dict((kv.key, kv.value) for kv in event.data)
        if cmd.get("command") == "hello.greet":
            name = stub.Get(editor_pb2.GetRequest(pattern="hello.name"))
            print(f"Hello, {name.items[0].value}!")
```

### 11.2 AI Plugin (sketch)

```python
# Register with config schema
stub.Register(RegisterRequest(
    name="ai",
    namespaces=["ai"],
    config=ConfigSchema(
        namespace="ai",
        display_name="AI Assistant",
        options=[
            ConfigOption(key="ai.provider", type="enum",
                         enum_values=["openai", "anthropic", "local"],
                         default_value="openai"),
            ConfigOption(key="ai.model", type="string",
                         default_value="gpt-4"),
            ConfigOption(key="ai.temperature", type="float",
                         default_value="0.7"),
            ConfigOption(key="ai.api_key", type="string",
                         description="API key (leave empty to use env var)"),
        ],
    ),
    commands=[
        CommandDecl(name="ai.complete", description="AI autocomplete at cursor"),
        CommandDecl(name="ai.explain", description="Explain selected code"),
        CommandDecl(name="ai.refactor", description="Refactor selected code"),
    ],
))

# Listen for commands, read buffer content, call AI API, apply edits
```

### 11.3 LSP Bridge Plugin (sketch)

```python
# Bridges LSP protocol <-> nxo API
# On buffer.modified events: send textDocument/didChange to LSP server
# On LSP diagnostics: Set("lsp.diagnostics.buffer.1", json_encode(diagnostics))
# On "lsp.goto-definition" command: call LSP, then Execute("cursor.move", [...])
```

---

## 12. Technology Stack

| Component      | Technology                          |
|----------------|-------------------------------------|
| Language       | Rust (2024 edition)                 |
| Async runtime  | Tokio                               |
| Terminal UI    | Ratatui + Crossterm (reference TUI) |
| Text buffer    | Ropey                               |
| gRPC           | Tonic + Prost                       |
| Serialization  | Protocol Buffers 3                  |
| State values   | Strings / JSON                      |
| Bootstrap config | TOML                              |
| Build          | Cargo workspace                     |
| Transport      | TCP or Unix domain sockets          |

---

## 13. Development Phases

### Phase 0 - Scaffold (current)
- [x] Initialize Cargo workspace
- [ ] Set up workspace with `nxo-proto`, `nxo-core`, `nxo-tui` crates
- [ ] Define `types.proto` and `editor.proto`
- [ ] Generate protobuf code via `tonic-build`

### Phase 1 - Core MVP
- [ ] State store with namespace ownership and glob-based `Get`
- [ ] Rope-based buffer with basic edit operations (insert, delete, newline)
- [ ] Cursor movement (character, word, line, file boundaries)
- [ ] Undo/redo
- [ ] File I/O (open, save)
- [ ] Modal state machine (Normal, Insert, Command)
- [ ] Command registry with built-in commands
- [ ] Keybinding resolution via state store keys
- [ ] gRPC server exposing `EditorService`
- [ ] `SendInput` RPC processing (key to command resolution)
- [ ] `Subscribe` event streaming with filtering
- [ ] Bootstrap config loading from TOML
- [ ] Plugin package discovery and auto-spawn from `~/.config/nxo/pkgs/`
- [ ] Plugin process supervision (restart on crash)

### Phase 2 - TUI MVP
- [ ] gRPC client connecting to core
- [ ] Embedded mode: spawn `nxo-core` as child process
- [ ] Terminal initialization and cleanup (Crossterm alternate screen, raw mode)
- [ ] Editor viewport rendering with line numbers (via `BufferGetLines`)
- [ ] Status line with mode, file name, cursor position (via `Get`)
- [ ] Command line input (`:` commands)
- [ ] Tab bar for multiple buffers
- [ ] Input forwarding to core via `SendInput`

### Phase 3 - Plugin System + Config UI
- [ ] Client registration with config schema
- [ ] Namespace ownership enforcement
- [ ] Plugin command dispatch (core routes to owning client)
- [ ] Settings panel in TUI (auto-rendered from schemas)
- [ ] Plugin manager panel in TUI (status, enable/disable/restart)
- [ ] Reference plugin in Rust (`hello` plugin with manifest.toml)
- [ ] Reference plugin in Python (`hello-py` plugin with manifest.toml)

### Phase 4 - Polish
- [ ] Theming system (theme plugin with schema)
- [ ] Mouse support (forwarded as input events)
- [ ] Search and replace
- [ ] File tree sidebar
- [ ] Multi-cursor editing
- [ ] Diagnostics display (gutter markers, inline)
- [ ] Autocompletion popup
- [ ] Plugin manager (start/stop/list plugins from within the editor)
- [ ] Attach mode: connect TUI to remote core
- [ ] Plugin install command (clone/download into ~/.config/nxo/pkgs/)

### Future
- Tree-sitter integration for syntax highlighting
- LSP bridge plugin
- AI assistant plugin
- Splits and window management
- Macro recording and playback
- Session persistence
- Multiple UIs attached to same core simultaneously
- GUI frontend reference implementation
- Web frontend reference implementation

---

## 14. Naming

| Term            | Meaning                                     |
|-----------------|---------------------------------------------|
| **nxo**         | Project name. Short for **n**ix-o**x**idized. |
| **nxo-core**    | The headless editor engine (gRPC server).   |
| **nxo-tui**     | The bundled terminal UI (gRPC client).      |
| **nxo-proto**   | The protobuf/gRPC definitions crate.        |
| **EditorService** | The single gRPC service hosted by the core. |
| **Client**      | Any gRPC client: UI frontend or plugin.     |
| **State store** | The namespaced key-value store in the core.  |
| **Buffer**      | An in-memory representation of an open file.|
| **Command**     | A named, executable action in the editor.   |
| **Config schema** | A plugin's declared configurable options.  |
| **Package**     | A plugin directory in `~/.config/nxo/pkgs/`. |
| **Manifest**    | `manifest.toml` - how to run a plugin.       |

---

## 15. License

TBD - to be decided before first public release.
