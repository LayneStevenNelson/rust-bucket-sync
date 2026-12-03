//! `rust-bucket-sync` — A Windows CLI utility for scanning, copying, syncing,
//! and safely transferring photos and videos from an iPhone to a PC via WPD.

pub mod events;
mod iphone;
mod models;

use anyhow::{bail, Result};
use clap::{Parser, ValueEnum};
use std::path::PathBuf;

/// Defines the operational workflow for handling media discovered on the iPhone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum SyncMode {
    /// Copy selected or new files without deleting from iPhone
    Copy,
    /// Copy new files and reconcile existing ones on PC without deleting
    Sync,
    /// Copy files, verify integrity on PC, then delete from iPhone
    Transfer,
    /// Process a single specified file (great for testing)
    Single,
}

#[derive(Parser, Debug)]
#[command(name = "rust-bucket-sync", about = "Sync and transfer photos from iPhone to PC")]
pub struct Cli {
    /// Operation mode
    #[arg(long, value_enum, default_value_t = SyncMode::Single)]
    pub mode: SyncMode,

    /// Destination directory on PC
    #[arg(short, long, default_value = "./output")]
    pub output: PathBuf,

    /// Target a specific filename on the iPhone (required for --mode single, optional filter otherwise)
    #[arg(short, long)]
    pub file: Option<String>,

    /// Simulate the run without writing or deleting files
    #[arg(long, default_value_t = false)]
    pub dry_run: bool,

    /// Also delete from iPhone when using --mode single (ignored if --dry-run is set)
    #[arg(long, default_value_t = false)]
    pub delete: bool,

    /// Rename copied files using creation date (YYYY-MMM-DD_HH-MM-SS.ext)
    #[arg(long, default_value_t = false)]
    pub rename: bool,

    /// Skip copying if the target filename already exists in the output directory
    #[arg(long, default_value_t = false)]
    pub no_duplicate: bool,

    /// Retain recent photos on iPhone during --mode transfer (1m, 6m, 1y, 2y)
    #[arg(long, value_enum)]
    pub keep: Option<KeepPeriod>,

    /// Emit newline-delimited JSON events to stdout for GUI subprocess wrappers
    #[arg(long, default_value_t = false)]
    pub json: bool,

    /// Date format preset when --rename is enabled
    #[arg(long, value_enum, default_value_t = RenameFormat::YearMonthTextDayTime)]
    pub rename_format: RenameFormat,

}

/// Specifies the minimum age a photo or video must reach before `--mode transfer`
/// is permitted to delete it from the iPhone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum KeepPeriod {
    /// Keep photos from the last 1 month on iPhone
    #[value(name = "1m")]
    OneMonth,
    /// Keep photos from the last 6 months on iPhone
    #[value(name = "6m")]
    SixMonths,
    /// Keep photos from the last 1 year on iPhone
    #[value(name = "1y")]
    OneYear,
    /// Keep photos from the last 2 years on iPhone
    #[value(name = "2y")]
    TwoYears,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum RenameFormat {
    /// e.g., 2026-DEC-03-14_28-00.HEIC
    #[value(name = "YYYY-MMM-DD-HH_mm-SS")]
    YearMonthTextDayTime,
    /// e.g., 2026-12-03_14_28-00.HEIC
    #[value(name = "YYYY-MM-DD_HH_mm-SS")]
    YearMonthNumDayTime,
    /// e.g., 20261203_14_2800.HEIC
    #[value(name = "YYYYMMDD_HH_mmSS")]
    CompactDateTime,
    /// e.g., 2026-12-03.HEIC
    #[value(name = "YYYY-MM-DD")]
    DateOnly,
}

/// Parses CLI arguments, validates mode requirements, detects connected iPhones,
/// and initiates the WPD media processing pipeline.
fn main() {
    let cli = Cli::parse();
    let json_mode = cli.json;

    if let Err(err) = run(cli) {
        if json_mode {
            events::CliEvent::FatalError {
                message: &format!("{:#}", err),
            }
            .emit_json();
        } else {
            eprintln!("Error: {:#}", err);
        }
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> Result<()> {
    if cli.mode == SyncMode::Single && cli.file.is_none() {
        bail!("--file <FILENAME> is required when using --mode single (e.g., --file IMG_0001.HEIC)");
    }

    if !cli.json && cli.dry_run {
        println!("[DRY RUN] No files will be copied or deleted.\n");
    }

    let devices = iphone::device::detect_devices()?;

    let Some(device) = devices.first() else {
        if cli.json {
            events::CliEvent::FatalError {
                message: "No iPhone detected. Ensure it is unlocked and trusted.",
            }
            .emit_json();
        } else {
            println!("No iPhone detected. Make sure it is unlocked and trusted.");
        }
        return Ok(());
    };

    if cli.json {
        events::CliEvent::DeviceConnected {
            name: &device.name,
            device_id: &device.device_id,
        }
        .emit_json();
    } else {
        println!("Found {} device(s)\n", devices.len());
        println!("Name      : {}", device.name);
        println!("Device ID : {}\n", device.device_id);
        println!("Running in {:?} mode -> output: {:?}\n", cli.mode, cli.output);
    }

    iphone::content::process_device(device, &cli)?;
    Ok(())
}

