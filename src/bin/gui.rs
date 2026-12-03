#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui;
use serde::Deserialize;
use std::io::{BufRead, BufReader};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum CliEvent {
    DeviceConnected {
        name: String,
    },
    ScanProgress {
        folder: String,
        items_checked: usize,
        matched: usize,
    },
    ScanComplete {
        folders_scanned: usize,
        matched: usize,
    },
    FileProgress {
        current: usize,
        total: usize,
        original_name: String,
        destination: Option<String>,
        status: String,
        message: Option<String>,
    },
    Summary {
        mode: String,
        processed: usize,
        deleted: usize,
        kept: usize,
        failed: usize,
    },
    FatalError {
        message: String,
    },
}

enum UiMessage {
    Event(CliEvent),
    RawLine(String),
    Finished,
}

struct SyncApp {
    cli_path: String,
    output_dir: String,
    mode: String,
    keep: String,
    target_file: String,
    rename: bool,
    rename_format: String,
    no_duplicate: bool,
    dry_run: bool,

    is_running: bool,
    show_confirm_modal: bool,
    status_text: String,
    progress_fraction: f32,
    logs: Vec<String>,
    rx: Option<mpsc::Receiver<UiMessage>>,
    child_handle: Arc<Mutex<Option<Child>>>,
}

impl Default for SyncApp {
    fn default() -> Self {
        let mut default_cli = std::env::current_exe()
            .unwrap_or_else(|_| PathBuf::from("."))
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."))
            .join("rust-bucket-sync.exe");

        if !default_cli.exists() {
            default_cli = PathBuf::from("target/release/rust-bucket-sync.exe");
        }

        let default_out = std::env::var("USERPROFILE")
            .map(|p| format!("{}\\Pictures\\iPhoneSync", p))
            .unwrap_or_else(|_| "./output".to_string());

        Self {
            cli_path: default_cli.to_string_lossy().into_owned(),
            output_dir: default_out,
            mode: "sync".to_string(),
            keep: "none".to_string(),
            target_file: String::new(),
            rename: true,
            rename_format: "YYYY-MMM-DD-HH_mm-SS".to_string(),
            no_duplicate: true,
            dry_run: true,
            is_running: false,
            show_confirm_modal: false,
            status_text: "Ready".to_string(),
            progress_fraction: 0.0,
            logs: Vec::new(),
            rx: None,
            child_handle: Arc::new(Mutex::new(None)),
        }
    }
}

impl SyncApp {
    fn start_sync(&mut self, ctx: &egui::Context) {
        if self.mode == "single" && self.target_file.trim().is_empty() {
            self.logs
                .push("[ERROR] Target file is required for Single mode.".to_string());
            return;
        }

        let mut args = vec![
            "--mode".to_string(),
            self.mode.clone(),
            "--output".to_string(),
            self.output_dir.clone(),
            "--json".to_string(),
        ];

        if self.mode == "transfer" && self.keep != "none" {
            args.push("--keep".to_string());
            args.push(self.keep.clone());
        }
        if self.mode == "single" && !self.target_file.trim().is_empty() {
            args.push("--file".to_string());
            args.push(self.target_file.trim().to_string());
        }
        if self.rename {
            args.push("--rename".to_string());
            args.push("--rename-format".to_string());
            args.push(self.rename_format.clone());
        }
        if self.no_duplicate {
            args.push("--no-duplicate".to_string());
        }
        if self.dry_run {
            args.push("--dry-run".to_string());
        }

        self.logs.clear();
        self.logs
            .push(format!("Running: {} {}", self.cli_path, args.join(" ")));
        self.is_running = true;
        self.progress_fraction = 0.0;
        self.status_text = "Scanning iPhone...".to_string();

        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);

        let cli_path = self.cli_path.clone();
        let child_arc = Arc::clone(&self.child_handle);
        let repaint_ctx = ctx.clone();

        thread::spawn(move || {
            let spawn_res = Command::new(&cli_path)
                .args(&args)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .creation_flags(CREATE_NO_WINDOW)
                .spawn();

            match spawn_res {
                Ok(mut child) => {
                    let stdout = child.stdout.take();
                    if let Ok(mut guard) = child_arc.lock() {
                        *guard = Some(child);
                    }

                    if let Some(out) = stdout {
                        let reader = BufReader::new(out);
                        for line in reader.lines().map_while(Result::ok) {
                            let trimmed = line.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            if let Ok(ev) = serde_json::from_str::<CliEvent>(trimmed) {
                                let _ = tx.send(UiMessage::Event(ev));
                            } else {
                                let _ = tx.send(UiMessage::RawLine(trimmed.to_string()));
                            }
                            repaint_ctx.request_repaint();
                        }
                    }

                    if let Ok(mut guard) = child_arc.lock() {
                        if let Some(mut c) = guard.take() {
                            let _ = c.wait();
                        }
                    }
                }
                Err(e) => {
                    let _ = tx.send(UiMessage::RawLine(format!("[SPAWN ERROR] {}", e)));
                }
            }

            let _ = tx.send(UiMessage::Finished);
            repaint_ctx.request_repaint();
        });
    }

    fn cancel_sync(&mut self) {
        if let Ok(mut guard) = self.child_handle.lock() {
            if let Some(mut child) = guard.take() {
                let _ = child.kill();
                self.logs.push("[CANCELLED] Stopped by user.".to_string());
            }
        }
        self.is_running = false;
        self.status_text = "Cancelled".to_string();
    }

    fn poll_messages(&mut self) {
        let Some(rx) = &self.rx else { return };

        while let Ok(msg) = rx.try_recv() {
            match msg {
                UiMessage::Event(ev) => match ev {
                    CliEvent::DeviceConnected { name } => {
                        self.logs.push(format!("Connected: {}", name));
                    }
                    CliEvent::ScanProgress {
                        folder,
                        items_checked,
                        matched,
                    } => {
                        self.status_text = format!(
                            "Scanning [{}]: {} checked, {} matched",
                            folder, items_checked, matched
                        );
                    }
                    CliEvent::ScanComplete {
                        folders_scanned,
                        matched,
                    } => {
                        self.status_text = format!("Found {} items", matched);
                        self.logs.push(format!(
                            "Scan complete: {} folders, {} items matched.",
                            folders_scanned, matched
                        ));
                    }
                    CliEvent::FileProgress {
                        current,
                        total,
                        original_name,
                        destination,
                        status,
                        message,
                    } => {
                        if total > 0 {
                            self.progress_fraction = current as f32 / total as f32;
                        }
                        self.status_text = format!("Processing {} / {}", current, total);

                        if status != "skipped" {
                            let dest_part = destination
                                .map(|d| format!(" -> {}", d))
                                .unwrap_or_default();
                            let msg_part = message
                                .map(|m| format!(" ({})", m))
                                .unwrap_or_default();
                            self.logs.push(format!(
                                "[{}/{}] [{}] {}{}{}",
                                current,
                                total,
                                status.to_uppercase(),
                                original_name,
                                dest_part,
                                msg_part
                            ));
                        }
                    }
                    CliEvent::Summary {
                        mode,
                        processed,
                        deleted,
                        kept,
                        failed,
                    } => {
                        self.logs.push(format!(
                            "\nSummary ({}): {} processed, {} deleted, {} kept, {} failed.",
                            mode, processed, deleted, kept, failed
                        ));
                    }
                    CliEvent::FatalError { message } => {
                        self.logs.push(format!("[FATAL ERROR] {}", message));
                    }
                },
                UiMessage::RawLine(line) => self.logs.push(line),
                UiMessage::Finished => {
                    self.is_running = false;
                    self.status_text = "Done".to_string();
                    self.progress_fraction = 1.0;
                }
            }
        }
    }
}



impl eframe::App for SyncApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_messages();

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading(
                egui::RichText::new("Rust Bucket Sync")
                    .color(egui::Color32::from_rgb(180, 130, 240)),
            );
            ui.add_space(6.0);


            if self.show_confirm_modal {
            egui::Window::new("Confirm Permanent Deletion")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    let retention_msg = match self.keep.as_str() {
                        "1m" => "Photos older than 1 month will be deleted from your iPhone.",
                        "6m" => "Photos older than 6 months will be deleted from your iPhone.",
                        "1y" => "Photos older than 1 year will be deleted from your iPhone.",
                        "2y" => "Photos older than 2 years will be deleted from your iPhone.",
                        _ => "ALL transferred photos will be deleted from your iPhone (no retention filter selected).",
                    };

                    ui.label(
                        egui::RichText::new("Warning: Transfer mode permanently deletes photos from your iPhone after verifying them on your PC.")
                            .strong(),
                    );
                    ui.add_space(6.0);
                    ui.label(retention_msg);
                    ui.label(format!("Destination: {}", self.output_dir));
                    ui.add_space(12.0);

                    ui.horizontal(|ui| {
                        if ui.button("Yes, Start Transfer").clicked() {
                            self.show_confirm_modal = false;
                            self.start_sync(ctx);
                        }
                        if ui.button("Cancel").clicked() {
                            self.show_confirm_modal = false;
                        }
                    });
                });
        }

            // --- Output Folder Row ---
            ui.horizontal(|ui| {
                ui.label("Output Folder:");
                ui.add(egui::TextEdit::singleline(&mut self.output_dir).desired_width(460.0));
                if ui.button("Browse...").clicked() {
                    if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                        self.output_dir = folder.to_string_lossy().into_owned();
                    }
                }
            });

            ui.add_space(8.0);

            // --- Split Top Section: Left (Mode & Target) | Right (Vertical Options) ---
            ui.columns(2, |columns| {
                // Left Box: Mode, Keep Recent, Target File
                columns[0].group(|ui| {
                    ui.set_min_height(105.0);
                    ui.set_width(ui.available_width());
                    ui.strong("Operation");
                    ui.add_space(4.0);

                    egui::Grid::new("mode_grid")
                        .num_columns(2)
                        .spacing([8.0, 6.0])
                        .show(ui, |ui| {
                            ui.label("Mode:");
                            egui::ComboBox::from_id_salt("mode_combo")
                                .selected_text(&self.mode)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(&mut self.mode, "sync".to_string(), "sync");
                                    ui.selectable_value(&mut self.mode, "copy".to_string(), "copy");
                                    ui.selectable_value(&mut self.mode, "transfer".to_string(), "transfer");
                                    ui.selectable_value(&mut self.mode, "single".to_string(), "single");
                                });
                            ui.end_row();

                            if self.mode == "transfer" {
                                ui.label("Keep Recent:");
                                egui::ComboBox::from_id_salt("keep_combo")
                                    .selected_text(&self.keep)
                                    .show_ui(ui, |ui| {
                                        ui.selectable_value(&mut self.keep, "none".to_string(), "None (Delete All)");
                                        ui.selectable_value(&mut self.keep, "1m".to_string(), "1 Month (1m)");
                                        ui.selectable_value(&mut self.keep, "6m".to_string(), "6 Months (6m)");
                                        ui.selectable_value(&mut self.keep, "1y".to_string(), "1 Year (1y)");
                                        ui.selectable_value(&mut self.keep, "2y".to_string(), "2 Years (2y)");
                                    });
                                ui.end_row();
                            }

                            if self.mode == "single" {
                                ui.label("Target File:");
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.target_file)
                                        .hint_text("e.g., IMG_1234.HEIC")
                                        .desired_width(180.0),
                                );
                                ui.end_row();
                            }
                        });
                });

                // Right Box: Vertically Stacked Checkboxes
                columns[1].group(|ui| {
                    ui.set_min_height(105.0);
                    ui.set_width(ui.available_width());
                    ui.strong("Options");
                    ui.add_space(4.0);

                    ui.vertical(|ui| {
                        ui.checkbox(&mut self.rename, "Rename by Date");
                        if self.rename {
                            egui::ComboBox::from_id_salt("rename_fmt_combo")
                                .selected_text(&self.rename_format)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(
                                        &mut self.rename_format,
                                        "YYYY-MMM-DD-HH_mm-SS".to_string(),
                                        "YYYY-MMM-DD-HH_mm-SS",
                                    );
                                    ui.selectable_value(
                                        &mut self.rename_format,
                                        "YYYY-MM-DD_HH_mm-SS".to_string(),
                                        "YYYY-MM-DD_HH_mm-SS",
                                    );
                                    ui.selectable_value(
                                        &mut self.rename_format,
                                        "YYYYMMDD_HH_mmSS".to_string(),
                                        "YYYYMMDD_HH_mmSS",
                                    );
                                    ui.selectable_value(
                                        &mut self.rename_format,
                                        "YYYY-MM-DD".to_string(),
                                        "YYYY-MM-DD",
                                    );
                                });
                        }
                        ui.add_space(2.0);
                        ui.checkbox(&mut self.no_duplicate, "Skip Duplicates (Match Name & Size)");
                        ui.add_space(2.0);
                        ui.checkbox(&mut self.dry_run, "Dry Run (Preview Only, No Changes)");
                    });
                });
            });

            ui.add_space(6.0);

            // --- Mode Description Box ---
            let mode_desc = match self.mode.as_str() {
                "sync" => "SYNC MODE: Scans your output folder first and copies only new or missing photos/videos from your iPhone. Nothing is deleted from the iPhone.",
                "copy" => "COPY MODE: Copies all matching photos/videos from your iPhone to the output folder (skips existing files only if 'Skip Duplicates' is checked). Nothing is deleted from the iPhone.",
                "transfer" => "TRANSFER MODE: Copies and verifies each file on your PC, then permanently DELETES eligible files older than the 'Keep Recent' window from your iPhone.",
                "single" => "SINGLE MODE: Searches for the exact 'Target File' name on your iPhone and copies that single file to test your settings safely.",
                _ => "",
            };

            egui::Frame::group(ui.style())
                .inner_margin(egui::Margin::symmetric(10.0, 8.0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(
                        egui::Label::new(egui::RichText::new(mode_desc).size(14.5))
                            .wrap(),
                    );
                });

            ui.add_space(8.0);

            // --- Start / Cancel & Progress Bar ---
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(!self.is_running, egui::Button::new("Start"))
                    .clicked()
                {
                    if self.mode == "transfer" && !self.dry_run {
                        self.show_confirm_modal = true;
                    } else {
                        self.start_sync(ctx);
                    }
                }
                if ui
                    .add_enabled(self.is_running, egui::Button::new("Cancel"))
                    .clicked()
                {
                    self.cancel_sync();
                }
                ui.label(&self.status_text);
            });

            ui.add_space(6.0);
            ui.add(
                egui::ProgressBar::new(self.progress_fraction)
                    .fill(egui::Color32::from_rgb(147, 83, 211))
                    .show_percentage(),
            );
            ui.add_space(8.0);

            // --- Activity Log ---
            ui.separator();
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    for line in &self.logs {
                        ui.monospace(line);
                    }
                });
        });
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([720.0, 540.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Rust Bucket Sync",
        options,
        Box::new(|cc| {
            let mut visuals = egui::Visuals::dark();

            // Purple palette
            let purple_primary = egui::Color32::from_rgb(147, 83, 211);   // Vibrant purple (#9353D3)
            let purple_hover = egui::Color32::from_rgb(168, 108, 230);    // Lighter purple on hover
            let purple_active = egui::Color32::from_rgb(120, 60, 185);    // Deeper purple when clicked
            let purple_subtle = egui::Color32::from_rgba_unmultiplied(147, 83, 211, 45);

            // Selection highlights (dropdowns, text selection, active checkboxes)
            visuals.selection.bg_fill = purple_primary;
            visuals.selection.stroke = egui::Stroke::new(1.5_f32, egui::Color32::WHITE);

            // Widget hover and active borders/fills
            visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0_f32, purple_hover);
            visuals.widgets.active.bg_fill = purple_active;
            visuals.widgets.active.bg_stroke = egui::Stroke::new(1.5_f32, purple_hover);
            visuals.widgets.open.bg_fill = purple_subtle;
            visuals.widgets.open.bg_stroke = egui::Stroke::new(1.0_f32, purple_primary);

            cc.egui_ctx.set_visuals(visuals);
            Ok(Box::new(SyncApp::default()))
        }),
    )
}
