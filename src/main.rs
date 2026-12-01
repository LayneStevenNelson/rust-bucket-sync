mod iphone;
mod models;

fn main() {
    match iphone::device::detect_devices() {
        Ok(devices) => {
            println!("Found {} device(s)", devices.len());

            for device in devices {
                println!("Name      : {}", device.name);
                println!("Device ID : {}", device.device_id);
            }
        }
        Err(e) => {
            println!("ERROR:");
            println!("{:#?}", e);
        }
    }

}