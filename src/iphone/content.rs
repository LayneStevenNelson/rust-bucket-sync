use anyhow::Result;
use windows::core::w;
use windows::{
    core::*,
    Win32::{
        Devices::PortableDevices::*,
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
        },
        UI::Shell::PropertiesSystem::PROPERTYKEY,
    },
};


use crate::models::device::IphoneDevice;

pub fn enumerate_root_objects(device: &IphoneDevice) -> Result<()> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;

        println!("Opening device: {}", device.name);

        let portable_device: IPortableDevice =
            CoCreateInstance(&PortableDevice, None, CLSCTX_INPROC_SERVER)?;

        let client_info: IPortableDeviceValues =
            CoCreateInstance(&PortableDeviceValues, None, CLSCTX_INPROC_SERVER)?;

        let device_id: Vec<u16> = device
            .device_id
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        portable_device.Open(PCWSTR(device_id.as_ptr()), &client_info)?;
        println!("Successfully opened device");

        let content = portable_device.Content()?;
        let properties = content.Properties()?;

        // Define the metadata keys we want to read for every object
        let keys_to_read: IPortableDeviceKeyCollection =
            CoCreateInstance(&PortableDeviceKeyCollection, None, CLSCTX_INPROC_SERVER)?;
        keys_to_read.Add(&WPD_OBJECT_CONTENT_TYPE)?;
        keys_to_read.Add(&WPD_OBJECT_ORIGINAL_FILE_NAME)?;
        keys_to_read.Add(&WPD_OBJECT_NAME)?;

        println!("Scanning iPhone storage for photos...");
        let mut photo_count = 0;

        scan_recursive(
            &content,
            &properties,
            &keys_to_read,
            w!("DEVICE"),
            &mut photo_count,
        )?;

        println!("Scan complete. Total photos/videos found: {}", photo_count);

        // Clean up COM resources before uninitializing
        drop(keys_to_read);
        drop(properties);
        drop(content);
        let _ = portable_device.Close();
        drop(portable_device);
        CoUninitialize();

        Ok(())
    }
}

fn scan_recursive(
    content: &IPortableDeviceContent,
    properties: &IPortableDeviceProperties,
    keys_to_read: &IPortableDeviceKeyCollection,
    parent_id: PCWSTR,
    photo_count: &mut usize,
) -> Result<()> {
    let enumerator = unsafe { content.EnumObjects(0, parent_id, None)? };
    let mut object_ids = [PWSTR::null(); 32];
    let mut fetched = 0;

    loop {
        let hr = unsafe { enumerator.Next(&mut object_ids, &mut fetched) };
        if fetched == 0 {
            break;
        }

        for &ptr in &object_ids[..fetched as usize] {
            if ptr.is_null() {
                continue;
            }

            let child_pcwstr = PCWSTR(ptr.as_ptr());

            let values_result = unsafe { properties.GetValues(child_pcwstr, keys_to_read) };
            if let Ok(values) = values_result {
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
                    println!("[Folder] {}", name);
                    let _ = scan_recursive(
                        content,
                        properties,
                        keys_to_read,
                        child_pcwstr,
                        photo_count,
                    );
                } else if content_type == WPD_CONTENT_TYPE_IMAGE
                    || content_type == WPD_CONTENT_TYPE_VIDEO
                {
                    let id_str = unsafe { child_pcwstr.to_string().unwrap_or_default() };
                    *photo_count += 1;
                    println!("  [Media #{}] {} (ID: {})", photo_count, name, id_str);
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

// Helper to encapsulate PWSTR reading and freeing safely
fn read_string_property(values: &IPortableDeviceValues, key: &PROPERTYKEY) -> Option<String> {
    unsafe {
        let pwstr = values.GetStringValue(key).ok()?;
        let result = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.as_ptr() as *const _));
        result
    }
}
