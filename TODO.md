# nxo — Remaining Work

## P1 — Core Architecture Gaps

- [x] **1. Plugin command dispatch** — Plugin commands registered during `Register` are stubbed with an error. Need mechanism to route `Execute` calls back to the owning plugin client and await a response. (`server.rs`, `command.rs`, `editor.rs`)
- [x] **2. TUI uses polling, not Subscribe** — TUI now subscribes to the event stream at startup. Main loop uses `tokio::select!` between terminal input and server events; only refetches state when dirty. (`nxo-tui/src/app.rs`)
- [x] **3. `plugin.enable/disable/restart` commands** — `PackageManager` has `enable_plugin()`, `disable_plugin()`, `restart_plugin()` methods. Server intercepts these commands in `execute()` before normal dispatch. `main.rs` calls `.with_packages()`. (`packages.rs`, `server.rs`, `main.rs`)
- [x] **4. `main.rs` duplicates `lib.rs` modules** — Binary re-declares all modules instead of importing from the library crate. (`nxo-core/src/main.rs`, `nxo-core/src/lib.rs`)

## P2 — Missing Spec Features

- [x] **5. Buffer metadata not synced after `BufferApplyEdits`** — Added `sync_state_to_store()` call after successful edit in `buffer_apply_edits`. (`server.rs`)
- [x] **6. Shutdown: no SIGTERM grace period** — `graceful_stop()` sends SIGTERM, waits 5s, then SIGKILL. TUI sends `editor.quit` to core before cleanup in embedded mode. (`packages.rs`, `nxo-tui/src/main.rs`, `nxo-tui/src/app.rs`)
- [x] **7. `NXO_SOCKET` set to TCP address** — Removed `NXO_SOCKET` from plugin env; only `NXO_ADDR` is set for TCP. (`packages.rs`)
- [x] **8. Config schema type names wrong** — Fixed `"integer"`→`"int"`, `"boolean"`→`"bool"`. (`editor.rs`)
- [x] **9. No `line_ending` metadata** — Added `line_ending` field to Buffer, detect CRLF vs LF on file load, added to proto `BufferInfo`, synced to store. (`buffer/mod.rs`, `types.proto`, `editor.rs`)
- [ ] **10. Multi-cursor support** — `extra_cursors` field exists but is dead code. (`buffer/mod.rs`)
- [ ] **11. Visual mode / selections** — `selection` field exists but visual mode does nothing. (`buffer/mod.rs`, `editor.rs`, `viewport.rs`)

## P3 — Phase 3 Features

- [ ] **12. No reference plugins** — No `plugins/hello/` (Rust) or `hello-py/` (Python) examples.
- [ ] **13. No settings panel in TUI** — No UI to browse/edit `_schema.*` config.
- [ ] **14. No plugin manager panel** — No UI to view `_plugins.*` status or enable/disable.

## P4 — Phase 4 / Minor

- [ ] **15. Attach mode untested** — `--connect` flag exists but edge cases unhandled.
- [ ] **16. No Unix domain socket transport** — TCP only.
- [ ] **17. No mouse support** — Mouse events silently discarded.
- [ ] **18. Page movement hardcoded to 20 lines** — Should use actual viewport height. (`editor.rs`)
- [ ] **19. `editor.mouse` default mismatch** — `false` vs spec's `true`. (`editor.rs`)
- [ ] **20. `editor.theme` default inconsistency** — `"gruvbox"` vs spec's `"default"`. (`editor.rs` or `SPEC.md`)
