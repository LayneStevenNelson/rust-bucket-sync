//! Defines structured NDJSON events for GUI subprocess wrappers alongside
//! human-readable terminal formatting for interactive CLI usage.

use serde::Serialize;
use std::io::{self, Write};

/// Structured events emitted one-per-line to `stdout` when `--json` is enabled.
#[derive(Debug, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum CliEvent<'a> {
    /// Emitted once a connected iPhone is detected and opened.
    DeviceConnected {
        name: &'a str,
        device_id: &'a str,
    },
    /// Emitted periodically while recursively scanning folders on the iPhone.
    ScanProgress {
        folder: &'a str,
        folders_scanned: usize,
        items_checked: usize,
        matched: usize,
    },
    /// Emitted when folder traversal completes.
    ScanComplete {
        folders_scanned: usize,
        items_checked: usize,
        matched: usize,
    },
    /// Emitted for each file processed during copy, sync, or transfer.
    FileProgress {
        current: usize,
        total: usize,
        original_name: &'a str,
        destination: Option<&'a str>,
        bytes: u64,
        status: &'a str, // "copied", "skipped", "deleted", "kept", "dry_run", "error"
        message: Option<&'a str>,
    },
    /// Emitted at the end of a run with final counts.
    Summary {
        mode: &'a str,
        dry_run: bool,
        processed: usize,
        deleted: usize,
        kept: usize,
        failed: usize,
        total: usize,
    },
    /// Emitted if a fatal error aborts execution.
    FatalError {
        message: &'a str,
    },
}

impl<'a> CliEvent<'a> {
    /// Serializes the event as a single JSON line and flushes `stdout` immediately
    /// so parent GUI processes receive real-time updates without buffering delays.
    pub fn emit_json(&self) {
        if let Ok(line) = serde_json::to_string(self) {
            println!("{}", line);
            let _ = io::stdout().flush();
        }
    }
}
