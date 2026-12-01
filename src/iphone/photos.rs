use anyhow::Result;

use crate::models::device::IphoneDevice;
use crate::models::photo::PhotoFile;

pub fn list_photos(
    _device: &IphoneDevice,
) -> Result<Vec<PhotoFile>> {

    // TODO: WPD implementation

    Ok(vec![
        PhotoFile {
            name: "IMG_0001.HEIC".to_string(),
            path: "DCIM/IMG_0001.HEIC".to_string(),
            size: 1_234_567,
        },
        PhotoFile {
            name: "IMG_0002.HEIC".to_string(),
            path: "DCIM/IMG_0002.HEIC".to_string(),
            size: 2_345_678,
        },
    ])
}