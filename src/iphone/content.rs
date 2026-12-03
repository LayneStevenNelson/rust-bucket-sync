//! Handles Windows Portable Devices (WPD) COM sessions, recursive media discovery,
//! chunked `IStream` file transfers, byte-size verification, and object deletion.

use anyhow::{bail, Context, Result};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use windows::core::w;
use windows::{
    core::*,
    Win32::{
        Devices::PortableDevices::*,
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IStream,
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, STGM_READ,
        },
        UI::Shell::PropertiesSystem::PROPERTYKEY,
    },
};

use crate::iphone::metadata::{
    resolve_destination_path, should_delete_from_iphone, DestinationAction, OutputIndex,
};
use crate::models::device::IphoneDevice;
use crate::{Cli, SyncMode, RenameFormat};
use crate::events::CliEvent;



/// Represents a single image or video discovered on the iPhone via WPD.
#[derive(Debug, Clone)]
pub struct MediaItem {
    /// Opaque WPD object identifier (e.g., `"o1A2"`) required for streaming and deletion.
    pub object_id: String,
    /// Original filename on the device (e.g., `"IMG_1042.HEIC"`).
    pub original_name: String,
    /// Expected file size in bytes reported by `WPD_OBJECT_SIZE`.
    pub size: u64,
    /// Raw creation timestamp string reported by `WPD_OBJECT_DATE_CREATED`.
    pub date_created: Option<String>,
}


/// Tracks and renders single-line terminal progress updates during recursive WPD scanning.
struct ScanProgress {
    folders_scanned: usize,
    files_checked: usize,
    matched: usize,
    json: bool,
}


impl ScanProgress {
    fn new(json: bool) -> Self {
        Self {
            folders_scanned: 0,
            files_checked: 0,
            matched: 0,
            json,
        }
    }

    fn update(&self, current_folder: &str) {
        if self.json {
            CliEvent::ScanProgress {
                folder: current_folder,
                folders_scanned: self.folders_scanned,
                items_checked: self.files_checked,
                matched: self.matched,
            }
            .emit_json();
        } else {
            print!(
                "\r\x1b[2KScanning [{}]: {} folders | {} items checked | {} matched",
                current_folder, self.folders_scanned, self.files_checked, self.matched
            );
            let _ = io::stdout().flush();
        }
    }

    fn finish(&self) {
        if self.json {
            CliEvent::ScanComplete {
                folders_scanned: self.folders_scanned,
                items_checked: self.files_checked,
                matched: self.matched,
            }
            .emit_json();
        } else {
            println!(
                "\r\x1b[2KScan complete: {} folders, {} items checked, {} matched.",
                self.folders_scanned, self.files_checked, self.matched
            );
        }
    }
}

/// Initializes COM, opens a WPD session with the target iPhone, scans for media,
/// executes verified file copies, and deletes eligible items in `transfer` mode.
pub fn process_device(device: &IphoneDevice, cli: &Cli) -> Result<()> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;

        let portable_device: IPortableDevice =
            CoCreateInstance(&PortableDevice, None, CLSCTX_INPROC_SERVER)?;
        let client_info: IPortableDeviceValues =
            CoCreateInstance(&PortableDeviceValues, None, CLSCTX_INPROC_SERVER)?;

        client_info.SetStringValue(&WPD_CLIENT_NAME, w!("RustBucketSync"))?;
        client_info.SetUnsignedIntegerValue(&WPD_CLIENT_MAJOR_VERSION, 1)?;

        let device_id: Vec<u16> = device
            .device_id
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        portable_device.Open(PCWSTR(device_id.as_ptr()), &client_info)?;

        let content = portable_device.Content()?;
        let properties = content.Properties()?;

        let keys_to_read: IPortableDeviceKeyCollection =
            CoCreateInstance(&PortableDeviceKeyCollection, None, CLSCTX_INPROC_SERVER)?;
        keys_to_read.Add(&WPD_OBJECT_CONTENT_TYPE)?;
        keys_to_read.Add(&WPD_OBJECT_ORIGINAL_FILE_NAME)?;
        keys_to_read.Add(&WPD_OBJECT_NAME)?;
        keys_to_read.Add(&WPD_OBJECT_SIZE)?;
        keys_to_read.Add(&WPD_OBJECT_DATE_CREATED)?;


        let target_file = cli.file.as_deref();
        let stop_on_first = cli.mode == SyncMode::Single;
        let mut matched_items = Vec::new();
        let mut progress = ScanProgress::new(cli.json);

        progress.update("DEVICE");
        scan_recursive(
            &content,
            &properties,
            &keys_to_read,
            w!("DEVICE"),
            "DEVICE",
            target_file,
            stop_on_first,
            &mut matched_items,
            &mut progress,
        )?;
        progress.finish();

        if matched_items.is_empty() {
            if cli.json {
                CliEvent::Summary {
                    mode: &format!("{:?}", cli.mode),
                    dry_run: cli.dry_run,
                    processed: 0,
                    deleted: 0,
                    kept: 0,
                    failed: 0,
                    total: 0,
                }
                .emit_json();
            } else {
                println!("No matching files found on iPhone.");
            }
        } else {
            let resources = content.Transfer()?;
            let mut output_index = OutputIndex::build(&cli.output);
            let skip_existing = cli.no_duplicate || cli.mode == SyncMode::Sync;
            let total = matched_items.len();
            let mut succeeded = 0;
            let mut deleted = 0;
            let mut kept = 0;
            let mut failed = 0;

            let delete_enabled = cli.mode == SyncMode::Transfer;

            for (idx, item) in matched_items.iter().enumerate() {
                let current = idx + 1;

                match execute_copy(
                    &resources,
                    item,
                    &cli.output,
                    cli.dry_run,
                    cli.rename,
                    cli.rename_format,
                    skip_existing,
                    cli.json,
                    &mut output_index,
                ) {
                    Ok(outcome) => {
                        succeeded += 1;

                        let (base_status, path_ref, bytes_written) = match &outcome {
                            CopyOutcome::Copied { dest, bytes } => ("copied", Some(dest.as_path()), *bytes),
                            CopyOutcome::Skipped { existing } => ("skipped", Some(existing.as_path()), 0),
                            CopyOutcome::DryRunWouldCopy { dest } => ("dry_run", Some(dest.as_path()), item.size),
                        };
                        let dest_str = path_ref.map(|p| p.to_string_lossy().into_owned());

                        if !cli.json {
                            match &outcome {
                                CopyOutcome::Copied { dest, bytes } => println!("[{} / {}] Verified & saved: {:?} ({} bytes)", current, total, dest, bytes),
                                CopyOutcome::Skipped { existing } => println!("[{} / {}] Skipping '{}': already exists at {:?}", current, total, item.original_name, existing),
                                CopyOutcome::DryRunWouldCopy { dest } => println!("[{} / {}] [DRY RUN] Would copy '{}' ({} bytes) -> {:?}", current, total, item.original_name, item.size, dest),
                            }
                        }

                        if delete_enabled {
                            let disk_check_path = if cli.dry_run { None } else { path_ref };
                            let can_delete = should_delete_from_iphone(
                                disk_check_path,
                                item.date_created.as_deref(),
                                cli.keep,
                            );

                            if !can_delete {
                                kept += 1;
                                if cli.json {
                                    CliEvent::FileProgress { current, total, original_name: &item.original_name, destination: dest_str.as_deref(), bytes: bytes_written, status: "kept", message: Some("Within retention period or unknown date") }.emit_json();
                                } else {
                                    println!("  -> Keeping '{}' on iPhone (within retention period or unknown date)", item.original_name);
                                }
                            } else if cli.dry_run {
                                deleted += 1;
                                if cli.json {
                                    CliEvent::FileProgress { current, total, original_name: &item.original_name, destination: dest_str.as_deref(), bytes: bytes_written, status: "dry_run_delete", message: Some("Would delete from iPhone after verification") }.emit_json();
                                } else {
                                    println!("  -> [DRY RUN] Would delete '{}' from iPhone", item.original_name);
                                }
                            } else {
                                match delete_object_from_iphone(&content, &item.object_id) {
                                    Ok(()) => {
                                        deleted += 1;
                                        if cli.json {
                                            CliEvent::FileProgress { current, total, original_name: &item.original_name, destination: dest_str.as_deref(), bytes: bytes_written, status: "deleted", message: None }.emit_json();
                                        } else {
                                            println!("  -> Deleted '{}' from iPhone", item.original_name);
                                        }
                                    }
                                    Err(e) => {
                                        failed += 1;
                                        let err_msg = format!("Copied safely, but delete failed: {:#}", e);
                                        if cli.json {
                                            CliEvent::FileProgress { current, total, original_name: &item.original_name, destination: dest_str.as_deref(), bytes: bytes_written, status: "error", message: Some(&err_msg) }.emit_json();
                                        } else {
                                            eprintln!("  -> [ERROR] {}: {}", item.original_name, err_msg);
                                        }
                                    }
                                }
                            }
                        } else if cli.json {
                            CliEvent::FileProgress { current, total, original_name: &item.original_name, destination: dest_str.as_deref(), bytes: bytes_written, status: base_status, message: None }.emit_json();
                        }
                    }
                    Err(e) => {
                        failed += 1;
                        let err_msg = format!("{:#}", e);
                        if cli.json {
                            CliEvent::FileProgress { current, total, original_name: &item.original_name, destination: None, bytes: 0, status: "error", message: Some(&err_msg) }.emit_json();
                        } else {
                            eprintln!("\n[ERROR] Failed to process '{}': {}", item.original_name, err_msg);
                        }
                    }
                }
            }

            if cli.json {
                CliEvent::Summary {
                    mode: &format!("{:?}", cli.mode),
                    dry_run: cli.dry_run,
                    processed: succeeded,
                    deleted,
                    kept,
                    failed,
                    total,
                }
                .emit_json();
            } else {
                println!(
                    "\nFinished {:?} mode: {} processed, {} deleted from iPhone, {} kept on iPhone, {} failed (total matched: {}).",
                    cli.mode, succeeded, deleted, kept, failed, total
                );
            }
        }

        drop(keys_to_read);
        drop(properties);
        drop(content);
        let _ = portable_device.Close();
        drop(portable_device);
        CoUninitialize();

        Ok(())
    }
}


/// Recursively traverses WPD folders and functional objects starting at `parent_id`,
/// collecting image and video metadata into `matched_items`.
#[allow(clippy::too_many_arguments)]
fn scan_recursive(
    content: &IPortableDeviceContent,
    properties: &IPortableDeviceProperties,
    keys_to_read: &IPortableDeviceKeyCollection,
    parent_id: PCWSTR,
    current_folder: &str,
    target_file: Option<&str>,
    stop_on_first: bool,
    matched_items: &mut Vec<MediaItem>,
    progress: &mut ScanProgress,
) -> Result<()> {
    if stop_on_first && !matched_items.is_empty() {
        return Ok(());
    }

    let enumerator = unsafe { content.EnumObjects(0, parent_id, None)? };
    let mut object_ids = [PWSTR::null(); 32];
    let mut fetched = 0;

    loop {
        if stop_on_first && !matched_items.is_empty() {
            break;
        }

        let hr = unsafe { enumerator.Next(&mut object_ids, &mut fetched) };
        if fetched == 0 {
            break;
        }

        for &ptr in &object_ids[..fetched as usize] {
            if ptr.is_null() {
                continue;
            }

            let child_pcwstr = PCWSTR(ptr.as_ptr());

            if let Ok(values) = unsafe { properties.GetValues(child_pcwstr, keys_to_read) } {
                let content_type = unsafe {
                    values
                        .GetGuidValue(&WPD_OBJECT_CONTENT_TYPE)
                        .unwrap_or_default()
                };

                let name = read_string_property(&values, &WPD_OBJECT_ORIGINAL_FILE_NAME)
                    .or_else(|| read_string_property(&values, &WPD_OBJECT_NAME))
                    .unwrap_or_else(|| String::from("Unknown"));

                if content_type == WPD_CONTENT_TYPE_FOLDER
                    || content_type == WPD_CONTENT_TYPE_FUNCTIONAL_OBJECT
                {
                    progress.folders_scanned += 1;
                    progress.update(&name);

                    let _ = scan_recursive(
                        content,
                        properties,
                        keys_to_read,
                        child_pcwstr,
                        &name,
                        target_file,
                        stop_on_first,
                        matched_items,
                        progress,
                    );
                } else if content_type == WPD_CONTENT_TYPE_IMAGE
                    || content_type == WPD_CONTENT_TYPE_VIDEO
                {
                    progress.files_checked += 1;

                    if progress.files_checked % 25 == 0 {
                        progress.update(current_folder);
                    }

                    let is_match = match target_file {
                        Some(target) => name.eq_ignore_ascii_case(target),
                        None => true,
                    };

                    if is_match {
                        progress.matched += 1;
                        progress.update(current_folder);

                        let id_str = unsafe { child_pcwstr.to_string().unwrap_or_default() };
                        let size = unsafe {
                            values
                                .GetUnsignedLargeIntegerValue(&WPD_OBJECT_SIZE)
                                .unwrap_or(0)
                        };
                        let date_created =
                            read_string_property(&values, &WPD_OBJECT_DATE_CREATED);

                        matched_items.push(MediaItem {
                            object_id: id_str,
                            original_name: name,
                            size,
                            date_created,
                        });

                        if stop_on_first {
                            unsafe { CoTaskMemFree(Some(ptr.as_ptr() as *const _)) };
                            return Ok(());
                        }
                    }
                }
            }

            unsafe { CoTaskMemFree(Some(ptr.as_ptr() as *const _)) };
        }

        if hr.is_err() {
            break;
        }
    }

    Ok(())
}

pub enum CopyOutcome {
    Copied { dest: PathBuf, bytes: u64 },
    Skipped { existing: PathBuf },
    DryRunWouldCopy { dest: PathBuf },
}

/// Streams a single `MediaItem` to a temporary `.part` file, verifies its byte count
/// against `WPD_OBJECT_SIZE`, resolves its final filename, and commits it to disk.
fn execute_copy(
    resources: &IPortableDeviceResources,
    item: &MediaItem,
    output_dir: &Path,
    dry_run: bool,
    rename: bool,
    rename_format: RenameFormat,
    skip_existing: bool,
    json: bool,
    output_index: &mut OutputIndex,
) -> Result<CopyOutcome> {
    // 1. Pre-check before streaming
    let pre_check = resolve_destination_path(
        output_dir,
        None,
        &item.original_name,
        item.date_created.as_deref(),
        item.size,
        rename,
        rename_format,
        skip_existing,
        output_index,
    );

    if let DestinationAction::SkipExisting(existing_path) = &pre_check {
        return Ok(CopyOutcome::Skipped {
            existing: existing_path.clone(),
        });
    }

    if dry_run {
        if let DestinationAction::Write(preview_dest) = pre_check {
            return Ok(CopyOutcome::DryRunWouldCopy { dest: preview_dest });
        }
    }

    fs::create_dir_all(output_dir)
        .with_context(|| format!("Failed to create output directory {:?}", output_dir))?;

    let part_path = output_dir.join(format!("{}.part", item.original_name));
    if !json {
        println!("Copying '{}' ({} bytes)...", item.original_name, item.size);
    }

    let obj_id_hstring = HSTRING::from(&item.object_id);
    let mut optimal_buffer_size: u32 = 0;
    let mut stream: Option<IStream> = None;

    unsafe {
        resources.GetStream(
            PCWSTR(obj_id_hstring.as_ptr()),
            &WPD_RESOURCE_DEFAULT,
            STGM_READ.0,
            &mut optimal_buffer_size,
            &mut stream,
        )?;
    }

    let stream = stream.context("WPD GetStream returned a null IStream")?;
    let buf_len = if optimal_buffer_size > 0 {
        optimal_buffer_size as usize
    } else {
        262_144 // 256 KB fallback buffer
    };

    let mut buffer = vec![0u8; buf_len];
    let mut out_file = File::create(&part_path)
        .with_context(|| format!("Failed to create temp file {:?}", part_path))?;
    let mut total_written: u64 = 0;

    loop {
        let mut bytes_read: u32 = 0;
        let hr = unsafe {
            stream.Read(
                buffer.as_mut_ptr() as *mut _,
                buffer.len() as u32,
                Some(&mut bytes_read),
            )
        };

        if hr.is_err() {
            let _ = fs::remove_file(&part_path);
            bail!("IStream::Read failed with HRESULT: {:?}", hr);
        }

        if bytes_read == 0 {
            break;
        }

        out_file.write_all(&buffer[..bytes_read as usize])?;
        total_written += bytes_read as u64;
    }

    out_file.sync_all()?;
    drop(out_file);

    // Verify copied size matches expected WPD_OBJECT_SIZE
    let disk_size = fs::metadata(&part_path)?.len();
    if item.size > 0 && disk_size != item.size {
        let _ = fs::remove_file(&part_path);
        bail!(
            "Verification failed for '{}': expected {} bytes, got {} bytes",
            item.original_name,
            item.size,
            disk_size
        );
    }

    // 2. Final destination resolution using EXIF DateTimeOriginal
    let final_action = resolve_destination_path(
        output_dir,
        Some(&part_path),
        &item.original_name,
        item.date_created.as_deref(),
        item.size,
        rename,
        rename_format,
        skip_existing,
        output_index,
    );

    match final_action {
        DestinationAction::SkipExisting(existing_path) => {
            let _ = fs::remove_file(&part_path);
            Ok(CopyOutcome::Skipped {
                existing: existing_path,
            })
        }
        DestinationAction::Write(dest_path) => {
            fs::rename(&part_path, &dest_path)
                .with_context(|| format!("Failed to rename {:?} to {:?}", part_path, dest_path))?;

            if let Some(final_name) = dest_path.file_name().and_then(|n| n.to_str()) {
                output_index.insert(final_name, total_written);
            }

            Ok(CopyOutcome::Copied {
                dest: dest_path,
                bytes: total_written,
            })
        }
    }
}


/// Reads a string property (`PWSTR`) from a WPD property collection, converts it
/// to an owned Rust `String`, and frees the underlying COM task memory.
fn read_string_property(values: &IPortableDeviceValues, key: &PROPERTYKEY) -> Option<String> {
    unsafe {
        let pwstr = values.GetStringValue(key).ok()?;
        let result = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.as_ptr() as *const _));
        result
    }
}


/// Permanently deletes a single object from the iPhone by its WPD `object_id`.
///
/// # Safety & Preconditions
/// Callers must verify that the file exists intact on the PC and satisfies any
/// `--keep` retention rules before invoking this function.
fn delete_object_from_iphone(content: &IPortableDeviceContent, object_id: &str) -> Result<()> {
    unsafe {
        let objects_to_delete: IPortableDevicePropVariantCollection =
            CoCreateInstance(&PortableDevicePropVariantCollection, None, CLSCTX_INPROC_SERVER)?;

        let pv = PROPVARIANT::from(object_id);
        objects_to_delete.Add(&pv)?;

        content.Delete(
            PORTABLE_DEVICE_DELETE_NO_RECURSION.0 as u32,
            &objects_to_delete,
            std::ptr::null_mut(),
        )?;
    }

    Ok(())
}

