use anyhow::Result;

use crate::models::device::IphoneDevice;
use crate::iphone::wpd::enumerate_devices;

pub fn detect_devices() -> Result<Vec<IphoneDevice>> {
    enumerate_devices()
}