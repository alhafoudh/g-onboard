//! Names for HID keyboard / consumer usages.

pub fn modifier_names(m: u8) -> Vec<String> {
    const NAMES: [&str; 8] = [
        "LCtrl", "LShift", "LAlt", "LCmd", "RCtrl", "RShift", "RAlt", "RCmd",
    ];
    (0..8)
        .filter(|i| m & (1 << i) != 0)
        .map(|i| NAMES[i].to_string())
        .collect()
}

pub fn key_name(k: u8) -> String {
    match k {
        0x04..=0x1D => ((b'A' + (k - 0x04)) as char).to_string(),
        0x1E..=0x26 => ((b'1' + (k - 0x1E)) as char).to_string(),
        0x27 => "0".into(),
        0x28 => "Enter".into(),
        0x29 => "Esc".into(),
        0x2A => "Backspace".into(),
        0x2B => "Tab".into(),
        0x2C => "Space".into(),
        0x2D => "-".into(),
        0x2E => "=".into(),
        0x2F => "[".into(),
        0x30 => "]".into(),
        0x31 => "\\".into(),
        0x33 => ";".into(),
        0x34 => "'".into(),
        0x35 => "`".into(),
        0x36 => ",".into(),
        0x37 => ".".into(),
        0x38 => "/".into(),
        0x39 => "CapsLock".into(),
        0x3A..=0x45 => format!("F{}", k - 0x3A + 1),
        0x46 => "PrintScreen".into(),
        0x47 => "ScrollLock".into(),
        0x48 => "Pause".into(),
        0x49 => "Insert".into(),
        0x4A => "Home".into(),
        0x4B => "PageUp".into(),
        0x4C => "Delete".into(),
        0x4D => "End".into(),
        0x4E => "PageDown".into(),
        0x4F => "Right".into(),
        0x50 => "Left".into(),
        0x51 => "Down".into(),
        0x52 => "Up".into(),
        0x68..=0x73 => format!("F{}", k - 0x68 + 13),
        _ => format!("usage 0x{k:02X}"),
    }
}

pub fn consumer_name(u: u16) -> String {
    match u {
        0x00B5 => "next track".into(),
        0x00B6 => "previous track".into(),
        0x00B7 => "stop".into(),
        0x00CD => "play/pause".into(),
        0x00E2 => "mute".into(),
        0x00E9 => "volume up".into(),
        0x00EA => "volume down".into(),
        0x0224 => "browser back".into(),
        0x0225 => "browser forward".into(),
        _ => format!("usage 0x{u:04X}"),
    }
}
