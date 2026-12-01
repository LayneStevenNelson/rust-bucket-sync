use chrono::NaiveDateTime;
use exif::{In, Reader, Tag};
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};

/// Builds the final destination path, formatting by date if `rename` is true
/// and appending `_1`, `_2`, etc. if a file with that name already exists.
pub enum DestinationAction {
    Write(PathBuf),
    SkipExisting(PathBuf),
}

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
            // Format: 2026-Dec-01-13-06-00 (hyphens used because Windows forbids ':' in filenames)
            let stem = dt.format("%Y-%b-%d-%H-%M-%S").to_string();
            if ext.is_empty() {
                stem
            } else {
                format!("{}.{}", stem, ext)
            }
        }
        None => original_name.to_string(),
    }
}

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

fn parse_wpd_datetime(raw: &str) -> Option<NaiveDateTime> {
    // WPD returns strings like "2026/12/01:13:06:00.000" -> strip milliseconds if present
    let clean = raw.split('.').next()?.trim();
    NaiveDateTime::parse_from_str(clean, "%Y/%m/%d:%H:%M:%S")
        .or_else(|_| NaiveDateTime::parse_from_str(clean, "%Y-%m-%d %H:%M:%S"))
        .ok()
}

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


