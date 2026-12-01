mod iphone;
mod models;

use anyhow::Result;

fn main() -> Result<()> {

    let devices =
        iphone::device::detect_devices()?;

    println!(
        "Found {} device(s)\n",
        devices.len()
    );

    for device in &devices {

        println!(
            "Name : {}",
            device.name
        );

        println!(
            "Device ID : {}",
            device.device_id
        );

        println!();

        iphone::content::enumerate_root_objects(
            device,
        )?;
    }

    Ok(())
}