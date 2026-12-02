//! Filters enumerated WPD devices to return only connected Apple iPhones.

use anyhow::Result;
use crate::iphone::wpd::enumerate_devices;
use crate::models::device::IphoneDevice;

/// Discovers connected portable devices and filters for Apple iPhones
/// (matching Apple's USB Vendor ID `vid_05ac` or `"iPhone"` in the friendly name).
pub fn detect_devices() -> Result<Vec<IphoneDevice>> {
    let devices = enumerate_devices()?;
    Ok(devices
        .into_iter()
        .filter(|d| {
            d.device_id.to_ascii_lowercase().contains("vid_05ac")
                || d.name.to_ascii_lowercase().contains("iphone")
        })
        .collect())
}
