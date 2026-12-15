//! Names for the USB serial chips and debug probes an engineer is likely to have on the desk.

/// The chip or probe family behind a USB vendor and product number, if it is a known one.
pub(super) fn family(vendor_id: u16, product_id: u16) -> Option<&'static str> {
    Some(match vendor_id {
        0x0403 => "FTDI",
        0x0451 => "Texas Instruments",
        0x0483 => "STMicroelectronics (ST-Link VCP)",
        0x04B4 => "Cypress / Infineon",
        0x04D8 => "Microchip",
        0x0525 => "Linux USB Gadget",
        0x0557 => "ATEN",
        0x067B => "Prolific PL2303",
        0x06CD => "Keyspan",
        0x0D28 => "Arm DAPLink",
        0x10C4 => match product_id {
            0xEA60 => "Silicon Labs CP210x",
            0xEA70 => "Silicon Labs CP2105",
            0xEA71 => "Silicon Labs CP2108",
            0xEA80 => "Silicon Labs CP2110 (HID)",
            _ => "Silicon Labs",
        },
        0x110A => "Moxa",
        0x1366 => "SEGGER J-Link VCOM",
        0x1915 => "Nordic Semiconductor",
        0x1A86 => "WCH CH34x",
        0x1FC9 => "NXP",
        0x2341 | 0x2A03 => "Arduino",
        0x239A => "Adafruit",
        0x2E8A => "Raspberry Pi",
        0x303A => "Espressif (USB CDC/JTAG)",
        0x9710 => "MosChip",
        _ => return None,
    })
}
