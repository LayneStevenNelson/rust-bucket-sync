//! Resolves media creation timestamps from embedded EXIF tags or WPD properties,
//! formats collision-safe filenames, and evaluates `--keep` retention policies.

use exif::{In, Reader, Tag};
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use chrono::{Local, Months, NaiveDateTime};
use std::collections::HashMap;
use std::fs;

use crate::{KeepPeriod, RenameFormat};

/// Builds the final destination path, formatting by date if `rename` is true
/// and appending `_1`, `_2`, etc. if a file with that name already exists.
pub enum DestinationAction {
    Write(PathBuf),
    SkipExisting(PathBuf),
}


/// Determines the target destination path on disk, optionally formatting the filename
/// as `YYYY-MMM-DD-HH-MM-SS.ext` and honoring `--no-duplicate` checks.
pub fn resolve_destination_path(
    output_dir: &Path,
    part_path: Option<&Path>,
    original_name: &str,
    wpd_date: Option<&str>,
    expected_size: u64,
    rename: bool,
    rename_format: RenameFormat,
    skip_existing: bool,
    index: &OutputIndex,
) -> DestinationAction {
    let base_filename = if rename {
        build_renamed_filename(part_path, original_name, wpd_date, rename_format)
    } else {
        original_name.to_string()
    };

    if skip_existing && index.contains_valid_copy(&base_filename, expected_size) {
        return DestinationAction::SkipExisting(output_dir.join(&base_filename));
    }

    DestinationAction::Write(ensure_unique_path(output_dir, &base_filename))
}


/// Formats a `NaiveDateTime` into a string according to the specified `RenameFormat`.
fn format_datetime_preset(dt: NaiveDateTime, format: RenameFormat) -> String {
    match format {
        RenameFormat::YearMonthTextDayTime => dt
            .format("%Y-%b-%d-%H_%M-%S")
            .to_string()
            .to_ascii_uppercase(),
        RenameFormat::YearMonthNumDayTime => dt.format("%Y-%m-%d_%H_%M-%S").to_string(),
        RenameFormat::CompactDateTime => dt.format("%Y%m%d_%H_%M%S").to_string(),
        RenameFormat::DateOnly => dt.format("%Y-%m-%d").to_string(),
    }
}


/// Formats a filename using the media's creation timestamp (`YYYY-MMM-DD-HH-MM-SS.ext`),
/// prioritizing EXIF `DateTimeOriginal` over `WPD_OBJECT_DATE_CREATED`.
fn build_renamed_filename(
    part_path: Option<&Path>,
    original_name: &str,
    wpd_date: Option<&str>,
    rename_format: RenameFormat,
) -> String {
    let ext = Path::new(original_name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");

    let parsed_dt = part_path
        .and_then(read_exif_datetime)
        .or_else(|| wpd_date.and_then(parse_wpd_datetime));

    match parsed_dt {
        Some(dt) => {
            let stem = format_datetime_preset(dt, rename_format);
            if ext.is_empty() {
                stem
            } else {
                format!("{}.{}", stem, ext)
            }
        }
        None => original_name.to_string(),
    }
}


/// Extracts the capture timestamp from embedded EXIF tags (`DateTimeOriginal`,
/// `DateTimeDigitized`, or `DateTime`) in an image file on disk.
fn read_exif_datetime(file_path: &Path) -> Option<NaiveDateTime> {
    let file = File::open(file_path).ok()?;
    let mut bufreader = BufReader::new(file);
    let exif = Reader::new().read_from_container(&mut bufreader).ok()?;

    let field = exif
        .get_field(Tag::DateTimeOriginal, In::PRIMARY)
        .or_else(|| exif.get_field(Tag::DateTimeDigitized, In::PRIMARY))
        .or_else(|| exif.get_field(Tag::DateTime, In::PRIMARY))?;

    let val_str = field.display_value().to_string();
    // EXIF standard format is "YYYY-MM-DD HH:MM:SS" or "YYYY:MM:DD HH:MM:SS"
    NaiveDateTime::parse_from_str(val_str.trim(), "%Y-%m-%d %H:%M:%S")
        .or_else(|_| NaiveDateTime::parse_from_str(val_str.trim(), "%Y:%m:%d %H:%M:%S"))
        .ok()
}


/// Parses a WPD date string (e.g., `"2026/12/01:13:06:00.000"`) into a `NaiveDateTime`.
fn parse_wpd_datetime(raw: &str) -> Option<NaiveDateTime> {
    // WPD returns strings like "2026/12/01:13:06:00.000" -> strip milliseconds if present
    let clean = raw.split('.').next()?.trim();
    NaiveDateTime::parse_from_str(clean, "%Y/%m/%d:%H:%M:%S")
        .or_else(|_| NaiveDateTime::parse_from_str(clean, "%Y-%m-%d %H:%M:%S"))
        .ok()
}


/// Appends an incrementing numeric suffix (`_1`, `_2`, ...) if `filename` already
/// exists in `output_dir` so burst photos taken in the same second do not overwrite each other.
fn ensure_unique_path(output_dir: &Path, filename: &str) -> PathBuf {
    let candidate = output_dir.join(filename);
    if !candidate.exists() {
        return candidate;
    }

    let path = Path::new(filename);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(filename);
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");

    let mut counter = 1;
    loop {
        let next_name = if ext.is_empty() {
            format!("{}_{}", stem, counter)
        } else {
            format!("{}_{}.{}", stem, counter, ext)
        };
        let next_candidate = output_dir.join(next_name);
        if !next_candidate.exists() {
            return next_candidate;
        }
        counter += 1;
    }
}


/// Returns the cutoff NaiveDateTime. Any photo taken on or after this timestamp is kept on the iPhone.
pub fn calculate_keep_cutoff(period: KeepPeriod) -> Option<NaiveDateTime> {
    let now = Local::now().naive_local();
    let months = match period {
        KeepPeriod::OneMonth => 1,
        KeepPeriod::SixMonths => 6,
        KeepPeriod::OneYear => 12,
        KeepPeriod::TwoYears => 24,
    };
    now.checked_sub_months(Months::new(months))
}


/// Determines whether a photo should be deleted from the iPhone based on its timestamp and `--keep`.
pub fn should_delete_from_iphone(
    part_path: Option<&Path>,
    wpd_date: Option<&str>,
    keep: Option<KeepPeriod>,
) -> bool {
    let Some(period) = keep else {
        // No --keep flag provided -> delete everything transferred
        return true;
    };

    let Some(cutoff) = calculate_keep_cutoff(period) else {
        return false; // Fail safe if date math fails
    };

    // Check EXIF DateTimeOriginal first, then fall back to WPD_OBJECT_DATE_CREATED
    let photo_dt = part_path
        .and_then(read_exif_datetime)
        .or_else(|| wpd_date.and_then(parse_wpd_datetime));

    match photo_dt {
        Some(dt) => dt < cutoff, // Only delete if strictly older than the cutoff
        None => false,           // Fail safe: never delete if creation date cannot be determined
    }
}


/// Maps lowercase filenames in the output directory to their on-disk byte sizes
/// for fast O(1) duplicate detection during `--mode sync` and `--no-duplicate`.
#[derive(Debug, Default)]
pub struct OutputIndex {
    files: HashMap<String, u64>,
}

impl OutputIndex {
    /// Scans `output_dir` once and records all existing filenames and sizes.
    pub fn build(output_dir: &Path) -> Self {
        let mut files = HashMap::new();
        if let Ok(entries) = fs::read_dir(output_dir) {
            for entry in entries.flatten() {
                if let Ok(meta) = entry.metadata() {
                    if meta.is_file() {
                        if let Some(name) = entry.file_name().to_str() {
                            files.insert(name.to_ascii_lowercase(), meta.len());
                        }
                    }
                }
            }
        }
        Self { files }
    }

    /// Returns true if `filename` exists in the output directory with a valid
    /// (non-zero, and matching `expected_size` if known) byte count.
    pub fn contains_valid_copy(&self, filename: &str, expected_size: u64) -> bool {
        match self.files.get(&filename.to_ascii_lowercase()) {
            Some(&disk_size) => {
                if expected_size > 0 {
                    disk_size == expected_size
                } else {
                    disk_size > 0
                }
            }
            None => false,
        }
    }

    /// Records a newly saved file into the index so subsequent files in the
    /// same run see it immediately.
    pub fn insert(&mut self, filename: &str, size: u64) {
        self.files.insert(filename.to_ascii_lowercase(), size);
    }
}


