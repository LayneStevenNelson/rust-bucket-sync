//! Resolves media creation timestamps from embedded EXIF tags or WPD properties,
//! formats collision-safe filenames, and evaluates `--keep` retention policies.

use exif::{In, Reader, Tag};
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use chrono::{Local, Months, NaiveDateTime};
use crate::KeepPeriod;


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
    rename: bool,
    no_duplicate: bool,
) -> DestinationAction {
    let base_filename = if rename {
        build_renamed_filename(part_path, original_name, wpd_date)
    } else {
        original_name.to_string()
    };

    let candidate = output_dir.join(&base_filename);
    if no_duplicate && candidate.exists() {
        return DestinationAction::SkipExisting(candidate);
    }

    DestinationAction::Write(ensure_unique_path(output_dir, &base_filename))
}


/// Formats a filename using the media's creation timestamp (`YYYY-MMM-DD-HH-MM-SS.ext`),
/// prioritizing EXIF `DateTimeOriginal` over `WPD_OBJECT_DATE_CREATED`.
fn build_renamed_filename(
    part_path: Option<&Path>,
    original_name: &str,
    wpd_date: Option<&str>,
) -> String {
    let ext = Path::new(original_name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");

    // 1. Try reading EXIF DateTimeOriginal from the downloaded .part file
    let parsed_dt = part_path
        .and_then(read_exif_datetime)
        // 2. Fall back to WPD_OBJECT_DATE_CREATED (typically "YYYY/MM/DD:HH:MM:SS.sss")
        .or_else(|| wpd_date.and_then(parse_wpd_datetime));

    match parsed_dt {
        Some(dt) => {
            // Format: 2026-Dec-01_13-06-00 (hyphens used because Windows forbids ':' in filenames)
            let stem = dt.format("%Y-%b-%d_%H-%M-%S").to_string();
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