//! Discovers connected Windows Portable Devices (WPD) via `IPortableDeviceManager`
//! and resolves their device IDs and human-readable friendly names.

use anyhow::Result;
use windows::{
    core::*,
    Win32::{
        Devices::PortableDevices::*,
        System::Com::{
            CoCreateInstance,
            CoInitializeEx,
            CLSCTX_INPROC_SERVER,
            COINIT_APARTMENTTHREADED,
        },
    },
};

use crate::models::device::IphoneDevice;

/// Initializes COM, queries the Windows Portable Device Manager for all connected
/// portable devices, and returns a list of `IphoneDevice` descriptors containing
/// each device's PnP `device_id` and friendly display `name`.
///
/// # Note
/// Leaves COM initialized on the current thread so subsequent WPD calls
/// (`IPortableDevice::Open`) can reuse the apartment without re-initializing.
pub fn enumerate_devices() -> Result<Vec<IphoneDevice>> {
    let mut devices = Vec::new();

    unsafe {
        CoInitializeEx(
            None,
            COINIT_APARTMENTTHREADED,
        )
        .ok()?;

        let manager: IPortableDeviceManager =
            CoCreateInstance(
                &PortableDeviceManager,
                None,
                CLSCTX_INPROC_SERVER,
            )?;

        let mut count = 0u32;

        manager.GetDevices(
            std::ptr::null_mut(),
            &mut count,
        )?;

        let mut device_ids = vec![PWSTR::null(); count as usize];

        manager.GetDevices(
            device_ids.as_mut_ptr(),
            &mut count,
        )?;

        for id in device_ids.iter() {
            let device_id = PCWSTR(id.0).to_string()?;

            let mut name_len = 0u32;

            manager.GetDeviceFriendlyName(
                *id,
                PWSTR::null(),
                &mut name_len,
            )?;

            let mut buffer = vec![0u16; name_len as usize];

            manager.GetDeviceFriendlyName(
                *id,
                PWSTR(buffer.as_mut_ptr()),
                &mut name_len,
            )?;

            let friendly_name = String::from_utf16_lossy(
                &buffer[..name_len.saturating_sub(1) as usize]
            );

            devices.push(IphoneDevice {
                name: friendly_name,
                device_id,
            });
        }

        //CoUninitialize();
    }

    Ok(devices)
}