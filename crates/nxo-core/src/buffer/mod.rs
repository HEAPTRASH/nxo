use std::collections::HashMap;
use std::path::PathBuf;

use nxo_proto::types::{BufferInfo, Range, TextEdit};
use ropey::Rope;
use tracing::debug;

/// Unique buffer identifier.
pub type BufferId = u64;

/// A cursor position in a buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CursorPosition {
    pub line: u32,
    pub column: u32,
}

impl CursorPosition {
    pub fn new(line: u32, column: u32) -> Self {
        Self { line, column }
    }
}

/// A selection span.
#[derive(Debug, Clone, Copy)]
#[allow(dead_code)]
pub struct Selection {
    pub anchor: CursorPosition,
    pub head: CursorPosition,
}

/// An entry in the undo/redo stack.
#[derive(Debug, Clone)]
struct UndoEntry {
    /// The edits that were applied (for redo).
    edits: Vec<TextEdit>,
    /// The inverse edits to undo.
    inverse: Vec<TextEdit>,
    /// Cursor position before the edits were applied.
    cursor_before: CursorPosition,
    /// Cursor position after the edits were applied.
    cursor_after: CursorPosition,
}

/// A single text buffer backed by a rope.
pub struct Buffer {
    id: BufferId,
    rope: Rope,
    version: u64,
    file_path: Option<PathBuf>,
    language: String,
    modified: bool,
    /// Line ending style: "lf" or "crlf".
    line_ending: String,

    /// Primary cursor.
    pub cursor: CursorPosition,
    /// Additional cursors for multi-cursor editing.
    #[allow(dead_code)]
    pub extra_cursors: Vec<CursorPosition>,
    /// Current selection (if any).
    #[allow(dead_code)]
    pub selection: Option<Selection>,

    /// Undo stack.
    undo_stack: Vec<UndoEntry>,
    /// Redo stack.
    redo_stack: Vec<UndoEntry>,
}

impl Buffer {
    /// Create a new empty buffer.
    pub fn new(id: BufferId) -> Self {
        Self {
            id,
            rope: Rope::new(),
            version: 0,
            file_path: None,
            language: String::new(),
            modified: false,
            line_ending: default_line_ending(),
            cursor: CursorPosition::new(0, 0),
            extra_cursors: Vec::new(),
            selection: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    /// Create a buffer from a file. If the file doesn't exist, creates an
    /// empty buffer with the file path set (ready for first save).
    pub fn from_file(id: BufferId, path: PathBuf) -> Result<Self, String> {
        let (rope, line_ending) = if path.exists() {
            let content = std::fs::read_to_string(&path)
                .map_err(|e| format!("failed to read '{}': {e}", path.display()))?;
            let le = detect_line_ending(&content);
            (Rope::from_str(&content), le)
        } else {
            // New file — create empty buffer with path.
            debug!(
                "file '{}' does not exist, creating new buffer",
                path.display()
            );
            (Rope::from_str(""), default_line_ending())
        };
        Ok(Self {
            id,
            rope,
            version: 0,
            file_path: Some(path.clone()),
            language: detect_language(&path),
            modified: false,
            line_ending,
            cursor: CursorPosition::new(0, 0),
            extra_cursors: Vec::new(),
            selection: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        })
    }

    /// Create a buffer from a string.
    #[allow(dead_code)]
    pub fn from_str(id: BufferId, content: &str) -> Self {
        Self {
            id,
            rope: Rope::from_str(content),
            version: 0,
            file_path: None,
            language: String::new(),
            modified: false,
            line_ending: detect_line_ending(content),
            cursor: CursorPosition::new(0, 0),
            extra_cursors: Vec::new(),
            selection: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    // -----------------------------------------------------------------------
    // Accessors
    // -----------------------------------------------------------------------

    pub fn id(&self) -> BufferId {
        self.id
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn file_path(&self) -> Option<&PathBuf> {
        self.file_path.as_ref()
    }

    #[allow(dead_code)]
    pub fn set_file_path(&mut self, path: PathBuf) {
        self.file_path = Some(path);
    }

    #[allow(dead_code)]
    pub fn language(&self) -> &str {
        &self.language
    }

    #[allow(dead_code)]
    pub fn set_language(&mut self, lang: String) {
        self.language = lang;
    }

    #[allow(dead_code)]
    pub fn is_modified(&self) -> bool {
        self.modified
    }

    pub fn total_lines(&self) -> u32 {
        self.rope.len_lines() as u32
    }

    /// Get the length of a specific line (in chars, excluding trailing newline).
    pub fn line_length(&self, line: u32) -> u32 {
        if (line as usize) >= self.rope.len_lines() {
            return 0;
        }
        let line_slice = self.rope.line(line as usize);
        let len = line_slice.len_chars();
        // Subtract trailing newline if present.
        if len > 0 && line_slice.char(len - 1) == '\n' {
            (len - 1) as u32
        } else {
            len as u32
        }
    }

    pub fn info(&self) -> BufferInfo {
        BufferInfo {
            id: self.id,
            file_path: self
                .file_path
                .as_ref()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default(),
            language: self.language.clone(),
            modified: self.modified,
            version: self.version,
            line_ending: self.line_ending.clone(),
        }
    }

    // -----------------------------------------------------------------------
    // Content access
    // -----------------------------------------------------------------------

    /// Get the full content as a string.
    pub fn content(&self) -> String {
        self.rope.to_string()
    }

    /// Get content within a range.
    pub fn content_range(&self, range: &Range) -> Result<String, String> {
        let start = self.pos_to_char_idx(
            &range
                .start
                .as_ref()
                .unwrap_or(&nxo_proto::types::Position { line: 0, column: 0 }),
        )?;
        let end = self.pos_to_char_idx(range.end.as_ref().ok_or("range.end is required")?)?;
        if start > end {
            return Err("start is after end".to_string());
        }
        Ok(self.rope.slice(start..end).to_string())
    }

    /// Get lines in the range [start_line, end_line) (0-indexed).
    pub fn get_lines(&self, start_line: u32, end_line: u32) -> Result<Vec<String>, String> {
        let total = self.rope.len_lines();
        let start = start_line as usize;
        let end = (end_line as usize).min(total);
        if start >= total {
            // Past end of buffer — return empty rather than erroring.
            return Ok(vec![]);
        }
        let mut lines = Vec::with_capacity(end - start);
        for i in start..end {
            lines.push(self.rope.line(i).to_string());
        }
        Ok(lines)
    }

    // -----------------------------------------------------------------------
    // Editing
    // -----------------------------------------------------------------------

    /// Apply a batch of text edits with optimistic concurrency control.
    /// Returns the new version number on success.
    pub fn apply_edits(
        &mut self,
        edits: &[TextEdit],
        expected_version: u64,
    ) -> Result<u64, String> {
        if expected_version != self.version {
            return Err(format!(
                "version mismatch: expected {expected_version}, current {}",
                self.version
            ));
        }

        let cursor_before = self.cursor;

        // Compute inverse edits for undo (before applying).
        let mut inverse = Vec::with_capacity(edits.len());
        for edit in edits {
            let range = edit.range.as_ref().ok_or("edit.range is required")?;
            let start =
                self.pos_to_char_idx(range.start.as_ref().ok_or("range.start is required")?)?;
            let end = self.pos_to_char_idx(range.end.as_ref().ok_or("range.end is required")?)?;
            let old_text = self.rope.slice(start..end).to_string();

            // The inverse edit restores the old text at the position where
            // the new text will be.
            let new_text_lines: Vec<&str> = edit.new_text.split('\n').collect();
            let new_end_line = range.start.as_ref().unwrap().line
                + (new_text_lines.len() as u32).saturating_sub(1);
            let new_end_col = if new_text_lines.len() == 1 {
                range.start.as_ref().unwrap().column + edit.new_text.len() as u32
            } else {
                new_text_lines.last().unwrap().len() as u32
            };

            inverse.push(TextEdit {
                range: Some(nxo_proto::types::Range {
                    start: range.start.clone(),
                    end: Some(nxo_proto::types::Position {
                        line: new_end_line,
                        column: new_end_col,
                    }),
                }),
                new_text: old_text,
            });
        }

        // Apply edits in reverse order to preserve positions.
        let mut sorted_edits: Vec<(usize, &TextEdit)> = edits.iter().enumerate().collect();
        sorted_edits.sort_by(|a, b| {
            let a_start = a.1.range.as_ref().and_then(|r| r.start.as_ref());
            let b_start = b.1.range.as_ref().and_then(|r| r.start.as_ref());
            match (b_start, a_start) {
                (Some(b), Some(a)) => b.line.cmp(&a.line).then(b.column.cmp(&a.column)),
                _ => std::cmp::Ordering::Equal,
            }
        });

        for (_, edit) in &sorted_edits {
            let range = edit.range.as_ref().unwrap();
            let start = self.pos_to_char_idx(range.start.as_ref().unwrap())?;
            let end = self.pos_to_char_idx(range.end.as_ref().unwrap())?;
            self.rope.remove(start..end);
            if !edit.new_text.is_empty() {
                self.rope.insert(start, &edit.new_text);
            }
        }

        self.version += 1;
        self.modified = true;

        // Push onto undo stack, clear redo stack.
        self.undo_stack.push(UndoEntry {
            edits: edits.to_vec(),
            inverse,
            cursor_before,
            cursor_after: self.cursor,
        });
        self.redo_stack.clear();

        debug!("buffer {} version -> {}", self.id, self.version);
        Ok(self.version)
    }

    /// Undo the last edit batch. Returns new version or None if nothing to undo.
    pub fn undo(&mut self) -> Option<u64> {
        let entry = self.undo_stack.pop()?;

        // Apply the inverse edits.
        for edit in &entry.inverse {
            let range = edit.range.as_ref().unwrap();
            let start = self.pos_to_char_idx(range.start.as_ref().unwrap()).ok()?;
            let end = self.pos_to_char_idx(range.end.as_ref().unwrap()).ok()?;
            self.rope.remove(start..end);
            if !edit.new_text.is_empty() {
                self.rope.insert(start, &edit.new_text);
            }
        }

        self.version += 1;
        self.modified = true;
        // Restore cursor to where it was before the edit.
        self.move_cursor(entry.cursor_before.line, entry.cursor_before.column);
        self.redo_stack.push(entry);
        Some(self.version)
    }

    /// Redo the last undone edit batch. Returns new version or None.
    pub fn redo(&mut self) -> Option<u64> {
        let entry = self.redo_stack.pop()?;

        for edit in &entry.edits {
            let range = edit.range.as_ref().unwrap();
            let start = self.pos_to_char_idx(range.start.as_ref().unwrap()).ok()?;
            let end = self.pos_to_char_idx(range.end.as_ref().unwrap()).ok()?;
            self.rope.remove(start..end);
            if !edit.new_text.is_empty() {
                self.rope.insert(start, &edit.new_text);
            }
        }

        self.version += 1;
        self.modified = true;
        // Restore cursor to where it was after the original edit.
        self.move_cursor(entry.cursor_after.line, entry.cursor_after.column);
        self.undo_stack.push(entry);
        Some(self.version)
    }

    // -----------------------------------------------------------------------
    // File I/O
    // -----------------------------------------------------------------------

    /// Save the buffer to its file path. Returns error if no path set.
    pub fn save(&mut self) -> Result<(), String> {
        let path = self.file_path.as_ref().ok_or("buffer has no file path")?;
        let content = self.rope.to_string();
        std::fs::write(path, &content)
            .map_err(|e| format!("failed to write '{}': {e}", path.display()))?;
        self.modified = false;
        debug!("buffer {} saved to {}", self.id, path.display());
        Ok(())
    }

    /// Save the buffer to a specific path.
    #[allow(dead_code)]
    pub fn save_as(&mut self, path: PathBuf) -> Result<(), String> {
        self.file_path = Some(path);
        self.save()
    }

    // -----------------------------------------------------------------------
    // Cursor movement
    // -----------------------------------------------------------------------

    /// Move cursor, clamping to buffer bounds.
    pub fn move_cursor(&mut self, line: u32, column: u32) {
        let max_line = self.rope.len_lines().saturating_sub(1) as u32;
        let line = line.min(max_line);
        // Clamp column to line length (excluding trailing newline).
        // This prevents the cursor from landing past the \n and
        // appearing on (or inserting into) the next line.
        let max_col = self.line_length(line);
        let column = column.min(max_col);
        self.cursor = CursorPosition::new(line, column);
    }

    /// Move cursor relative to current position.
    pub fn move_cursor_relative(&mut self, d_line: i32, d_col: i32) {
        let new_line = (self.cursor.line as i32 + d_line).max(0) as u32;
        let new_col = (self.cursor.column as i32 + d_col).max(0) as u32;
        self.move_cursor(new_line, new_col);
    }

    /// Move cursor to the start of the current line (column 0).
    pub fn move_cursor_to_line_start(&mut self) {
        self.cursor.column = 0;
    }

    /// Move cursor to the end of the current line.
    pub fn move_cursor_to_line_end(&mut self) {
        let len = self.line_length(self.cursor.line);
        self.cursor.column = len;
    }

    /// Move cursor to the first line, first column.
    pub fn move_cursor_to_file_start(&mut self) {
        self.cursor = CursorPosition::new(0, 0);
    }

    /// Move cursor to the last line, first column.
    pub fn move_cursor_to_file_end(&mut self) {
        let last_line = self.rope.len_lines().saturating_sub(1) as u32;
        self.cursor = CursorPosition::new(last_line, 0);
    }

    /// Move cursor forward to the start of the next word.
    /// Words are sequences of word-chars (alphanumeric + '_') or sequences of
    /// non-word, non-whitespace chars. Whitespace is skipped between words.
    pub fn move_cursor_to_word_forward(&mut self) {
        let total_lines = self.rope.len_lines();
        let mut line = self.cursor.line as usize;
        let mut col = self.cursor.column as usize;

        // Collect chars from current position to end of buffer.
        loop {
            if line >= total_lines {
                break;
            }
            let line_slice = self.rope.line(line);
            let chars: Vec<char> = line_slice.chars().collect();
            let line_len = chars.len();

            // Skip past current word class.
            if col < line_len {
                let start_ch = chars[col];
                if is_word_char(start_ch) {
                    // Skip word chars.
                    while col < line_len && is_word_char(chars[col]) {
                        col += 1;
                    }
                } else if !start_ch.is_whitespace() && start_ch != '\n' {
                    // Skip punctuation chars.
                    while col < line_len
                        && !is_word_char(chars[col])
                        && !chars[col].is_whitespace()
                        && chars[col] != '\n'
                    {
                        col += 1;
                    }
                }
            }

            // Skip whitespace (including crossing line boundaries).
            loop {
                if line >= total_lines {
                    // Reached end of buffer.
                    let last_line = total_lines.saturating_sub(1);
                    let last_len = self.line_length(last_line as u32);
                    self.move_cursor(last_line as u32, last_len);
                    return;
                }
                let line_slice = self.rope.line(line);
                let chars: Vec<char> = line_slice.chars().collect();
                let line_len = chars.len();

                while col < line_len && (chars[col].is_whitespace() || chars[col] == '\n') {
                    col += 1;
                }

                if col < line_len {
                    // Found a non-whitespace char — this is our destination.
                    self.move_cursor(line as u32, col as u32);
                    return;
                }

                // Move to next line.
                line += 1;
                col = 0;
            }
        }
    }

    /// Move cursor backward to the start of the previous word.
    pub fn move_cursor_to_word_backward(&mut self) {
        let mut line = self.cursor.line as usize;
        let mut col = self.cursor.column as usize;

        // Move back one char first (so we don't stay on current word start).
        if col > 0 {
            col -= 1;
        } else if line > 0 {
            line -= 1;
            let prev_len = self.line_length(line as u32) as usize;
            col = if prev_len > 0 { prev_len - 1 } else { 0 };
        } else {
            // Already at 0,0.
            return;
        }

        // Skip whitespace backward (including crossing line boundaries).
        loop {
            let line_slice = self.rope.line(line);
            let chars: Vec<char> = line_slice.chars().collect();

            // Skip whitespace/newlines backward.
            while col < chars.len() && (chars[col].is_whitespace() || chars[col] == '\n') {
                if col > 0 {
                    col -= 1;
                } else if line > 0 {
                    line -= 1;
                    let prev_len = self.line_length(line as u32) as usize;
                    col = if prev_len > 0 { prev_len - 1 } else { 0 };
                    break; // re-enter outer loop with new line
                } else {
                    self.move_cursor(0, 0);
                    return;
                }
            }

            let line_slice = self.rope.line(line);
            let chars: Vec<char> = line_slice.chars().collect();
            if col >= chars.len() || chars[col].is_whitespace() || chars[col] == '\n' {
                continue;
            }

            // Now we're on a non-whitespace char. Walk backward through the
            // word class.
            if is_word_char(chars[col]) {
                while col > 0 && is_word_char(chars[col - 1]) {
                    col -= 1;
                }
            } else {
                while col > 0
                    && !is_word_char(chars[col - 1])
                    && !chars[col - 1].is_whitespace()
                    && chars[col - 1] != '\n'
                {
                    col -= 1;
                }
            }

            self.move_cursor(line as u32, col as u32);
            return;
        }
    }

    /// Delete the entire line the cursor is on. Cursor moves to the same line
    /// (or the previous line if the last line was deleted).
    pub fn delete_line(&mut self) -> Result<u64, String> {
        let total = self.rope.len_lines();
        let line = self.cursor.line as usize;
        if total == 0 {
            return Ok(self.version);
        }

        // Build a TextEdit that covers the whole line (including newline).
        // If this is the last line and there's a preceding newline, also
        // remove that so we don't leave a trailing blank line.
        let (start_line, start_col, end_line, end_col) = if line + 1 < total {
            // Not the last line: delete from start-of-line to start-of-next-line.
            (line as u32, 0u32, (line + 1) as u32, 0u32)
        } else if line > 0 {
            // Last line with lines above: delete from end of previous line
            // to end of buffer.
            let prev_len = self.line_length((line - 1) as u32);
            (
                (line - 1) as u32,
                prev_len,
                line as u32,
                self.line_length(line as u32),
            )
        } else {
            // Only line: clear it.
            (0u32, 0u32, 0u32, self.line_length(0))
        };

        let version = self.version;
        let edit = TextEdit {
            range: Some(Range {
                start: Some(nxo_proto::types::Position {
                    line: start_line,
                    column: start_col,
                }),
                end: Some(nxo_proto::types::Position {
                    line: end_line,
                    column: end_col,
                }),
            }),
            new_text: String::new(),
        };
        self.apply_edits(&[edit], version)?;

        // Adjust cursor: stay on same line number, clamped.
        let new_total = self.rope.len_lines();
        let new_line = (self.cursor.line as usize).min(new_total.saturating_sub(1));
        self.move_cursor(new_line as u32, 0);

        Ok(self.version)
    }

    /// Delete from the cursor to the start of the next word.
    pub fn delete_word_forward(&mut self) -> Result<u64, String> {
        let start_line = self.cursor.line;
        let start_col = self.cursor.column;

        // Save cursor, do a word-forward move, capture new position, restore.
        let saved = self.cursor;
        self.move_cursor_to_word_forward();
        let end = self.cursor;
        self.cursor = saved;

        // Build a delete edit from start to end.
        let version = self.version;
        let edit = TextEdit {
            range: Some(Range {
                start: Some(nxo_proto::types::Position {
                    line: start_line,
                    column: start_col,
                }),
                end: Some(nxo_proto::types::Position {
                    line: end.line,
                    column: end.column,
                }),
            }),
            new_text: String::new(),
        };
        self.apply_edits(&[edit], version)
    }

    // -----------------------------------------------------------------------
    // Internal helpers
    // -----------------------------------------------------------------------

    /// Convert a proto Position to a char index in the rope.
    fn pos_to_char_idx(&self, pos: &nxo_proto::types::Position) -> Result<usize, String> {
        let line = pos.line as usize;
        if line >= self.rope.len_lines() {
            return Err(format!(
                "line {} out of range (total: {})",
                line,
                self.rope.len_lines()
            ));
        }
        let line_start = self.rope.line_to_char(line);
        let line_len = self.rope.line(line).len_chars();
        let col = (pos.column as usize).min(line_len);
        Ok(line_start + col)
    }
}

/// Manages all open buffers.
pub struct BufferManager {
    buffers: HashMap<BufferId, Buffer>,
    next_id: BufferId,
    pub active_buffer: Option<BufferId>,
}

impl BufferManager {
    pub fn new() -> Self {
        Self {
            buffers: HashMap::new(),
            next_id: 1,
            active_buffer: None,
        }
    }

    /// Open a new empty buffer, returns its ID.
    pub fn open_empty(&mut self) -> BufferId {
        let id = self.next_id;
        self.next_id += 1;
        let buf = Buffer::new(id);
        self.buffers.insert(id, buf);
        if self.active_buffer.is_none() {
            self.active_buffer = Some(id);
        }
        debug!("opened empty buffer {id}");
        id
    }

    /// Open a buffer from a file, returns its ID.
    /// Always switches active_buffer to the opened/found buffer.
    pub fn open_file(&mut self, path: PathBuf) -> Result<BufferId, String> {
        // Check if already open.
        for buf in self.buffers.values() {
            if buf.file_path() == Some(&path) {
                let id = buf.id();
                self.active_buffer = Some(id);
                return Ok(id);
            }
        }

        let id = self.next_id;
        self.next_id += 1;
        let buf = Buffer::from_file(id, path)?;
        self.buffers.insert(id, buf);
        self.active_buffer = Some(id);
        debug!("opened file buffer {id}");
        Ok(id)
    }

    /// Close a buffer by ID.
    pub fn close(&mut self, id: BufferId) -> Result<(), String> {
        if self.buffers.remove(&id).is_none() {
            return Err(format!("buffer {id} not found"));
        }
        if self.active_buffer == Some(id) {
            self.active_buffer = self.buffers.keys().next().copied();
        }
        debug!("closed buffer {id}");
        Ok(())
    }

    /// Get a reference to a buffer.
    pub fn get(&self, id: BufferId) -> Option<&Buffer> {
        self.buffers.get(&id)
    }

    /// Get a mutable reference to a buffer.
    pub fn get_mut(&mut self, id: BufferId) -> Option<&mut Buffer> {
        self.buffers.get_mut(&id)
    }

    /// List all open buffers.
    pub fn list(&self) -> Vec<BufferInfo> {
        self.buffers.values().map(|b| b.info()).collect()
    }

    /// Get a sorted list of buffer IDs (for consistent ordering).
    fn sorted_ids(&self) -> Vec<BufferId> {
        let mut ids: Vec<BufferId> = self.buffers.keys().copied().collect();
        ids.sort();
        ids
    }

    /// Switch to the next buffer. Wraps around.
    pub fn next_buffer(&mut self) {
        let ids = self.sorted_ids();
        if ids.len() <= 1 {
            return;
        }
        if let Some(active) = self.active_buffer {
            let pos = ids.iter().position(|&id| id == active).unwrap_or(0);
            let next = (pos + 1) % ids.len();
            self.active_buffer = Some(ids[next]);
        }
    }

    /// Switch to the previous buffer. Wraps around.
    pub fn prev_buffer(&mut self) {
        let ids = self.sorted_ids();
        if ids.len() <= 1 {
            return;
        }
        if let Some(active) = self.active_buffer {
            let pos = ids.iter().position(|&id| id == active).unwrap_or(0);
            let prev = if pos == 0 { ids.len() - 1 } else { pos - 1 };
            self.active_buffer = Some(ids[prev]);
        }
    }
}

/// Whether a character is a "word" character (vim-style: alphanumeric + '_').
fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Detect language from file extension.
fn detect_language(path: &PathBuf) -> String {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    match ext {
        "rs" => "rust",
        "py" => "python",
        "js" | "mjs" | "cjs" => "javascript",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "typescriptreact",
        "jsx" => "javascriptreact",
        "c" | "h" => "c",
        "cpp" | "cc" | "cxx" | "hpp" | "hxx" => "cpp",
        "go" => "go",
        "java" => "java",
        "rb" => "ruby",
        "lua" => "lua",
        "sh" | "bash" | "zsh" => "shellscript",
        "html" | "htm" => "html",
        "css" => "css",
        "json" => "json",
        "yaml" | "yml" => "yaml",
        "toml" => "toml",
        "xml" => "xml",
        "md" | "markdown" => "markdown",
        "sql" => "sql",
        "zig" => "zig",
        "nix" => "nix",
        "proto" => "protobuf",
        _ => "",
    }
    .to_string()
}

/// Detect line ending style from file content.
/// Returns "crlf" if CRLF is the dominant line ending, "lf" otherwise.
fn detect_line_ending(content: &str) -> String {
    let crlf_count = content.matches("\r\n").count();
    let lf_count = content.matches('\n').count().saturating_sub(crlf_count);
    if crlf_count > lf_count {
        "crlf".to_string()
    } else {
        "lf".to_string()
    }
}

/// Default line ending for new buffers (platform-dependent).
fn default_line_ending() -> String {
    if cfg!(windows) {
        "crlf".to_string()
    } else {
        "lf".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nxo_proto::types::{Position, Range, TextEdit};

    #[test]
    fn test_buffer_insert() {
        let mut buf = Buffer::from_str(1, "hello world");
        let edit = TextEdit {
            range: Some(Range {
                start: Some(Position { line: 0, column: 5 }),
                end: Some(Position { line: 0, column: 5 }),
            }),
            new_text: ",".to_string(),
        };
        let v = buf.apply_edits(&[edit], 0).unwrap();
        assert_eq!(v, 1);
        assert_eq!(buf.content(), "hello, world");
    }

    #[test]
    fn test_buffer_undo_redo() {
        let mut buf = Buffer::from_str(1, "abc");
        let edit = TextEdit {
            range: Some(Range {
                start: Some(Position { line: 0, column: 1 }),
                end: Some(Position { line: 0, column: 2 }),
            }),
            new_text: "X".to_string(),
        };
        buf.apply_edits(&[edit], 0).unwrap();
        assert_eq!(buf.content(), "aXc");

        buf.undo().unwrap();
        assert_eq!(buf.content(), "abc");

        buf.redo().unwrap();
        assert_eq!(buf.content(), "aXc");
    }

    #[test]
    fn test_buffer_manager() {
        let mut mgr = BufferManager::new();
        let id = mgr.open_empty();
        assert_eq!(mgr.list().len(), 1);
        assert_eq!(mgr.active_buffer, Some(id));
        mgr.close(id).unwrap();
        assert!(mgr.list().is_empty());
        assert_eq!(mgr.active_buffer, None);
    }
}
