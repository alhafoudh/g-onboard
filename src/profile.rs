//! Pure parsing of on-board profile sectors (no device I/O).
//!
//! Layout (profile formats 0x01..0x05, after libratbag `hidpp20_internal_profile`):
//!   0x00 report rate, 0x01 default DPI index, 0x02 shifted DPI index,
//!   0x03 5 x DPI (u16 LE), 0x0D profile color, 0x10 power mode,
//!   0x11 angle snapping, 0x12 reserved, 0x1C powersave timeout,
//!   0x1E poweroff timeout, 0x20 16 x button binding, 0x60 16 x G-shift
//!   binding, 0xA0 name (48 bytes), ..., last 2 bytes CRC-CCITT (BE).

use crate::keys;

pub const BUTTONS_OFFSET: usize = 0x20;
pub const GSHIFT_OFFSET: usize = 0x60;
pub const NAME_OFFSET: usize = 0xA0;
pub const NAME_LEN: usize = 48;
pub const MAX_BUTTONS: usize = 16;

pub const DIRECTORY_SECTOR: u16 = 0x0000;
pub const ROM_BASE: u16 = 0x0100;

/// CRC-16/CCITT-FALSE (poly 0x1021, init 0xFFFF), as used by HID++ onboard memory.
pub fn crc_ccitt(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &b in data {
        crc ^= (b as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc
}

pub fn stored_crc(sector: &[u8]) -> u16 {
    let n = sector.len();
    u16::from_be_bytes([sector[n - 2], sector[n - 1]])
}

pub fn crc_valid(sector: &[u8]) -> bool {
    sector.len() >= 2 && crc_ccitt(&sector[..sector.len() - 2]) == stored_crc(sector)
}

pub fn set_crc(sector: &mut [u8]) {
    let n = sector.len();
    let c = crc_ccitt(&sector[..n - 2]).to_be_bytes();
    sector[n - 2] = c[0];
    sector[n - 1] = c[1];
}

/// A button entry that `neutralize_sector` changed (button is 1-based).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub button: u8,
    pub before: [u8; 4],
    pub after: [u8; 4],
}

/// Make table entries `buttons` (1-based) send "mouse button N", then fix the CRC.
/// Only the main button table is touched; DPI, LEDs, name and G-shift table stay as they are.
pub fn neutralize_sector(sector: &mut [u8], buttons: std::ops::RangeInclusive<u8>) -> Vec<Change> {
    let mut changes = Vec::new();
    for n in buttons {
        let i = (n - 1) as usize;
        let before = binding_at(sector, BUTTONS_OFFSET, i);
        let after = Binding::mouse_button(n);
        if before != after {
            let o = BUTTONS_OFFSET + 4 * i;
            sector[o..o + 4].copy_from_slice(&after);
            changes.push(Change {
                button: n,
                before,
                after,
            });
        }
    }
    if !changes.is_empty() {
        set_crc(sector);
    }
    changes
}

// ---------------------------------------------------------------------------
// Directory (sector 0x0000)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntry {
    pub sector: u16,
    pub enabled: bool,
}

pub fn parse_directory(data: &[u8], max_profiles: usize) -> Vec<DirEntry> {
    let mut out = Vec::new();
    for chunk in data.as_chunks::<4>().0.iter().take(max_profiles) {
        let sector = u16::from_be_bytes([chunk[0], chunk[1]]);
        if sector == 0xFFFF {
            break;
        }
        out.push(DirEntry {
            sector,
            enabled: chunk[2] != 0,
        });
    }
    out
}

// ---------------------------------------------------------------------------
// Button bindings
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Binding {
    /// Mouse button bitmask (bit 0 = button 1).
    Mouse(u16),
    Keyboard {
        modifiers: u8,
        key: u8,
    },
    Consumer(u16),
    HidNoop,
    Special {
        code: u8,
        profile: u8,
    },
    Macro {
        page: u8,
        offset: u8,
    },
    Disabled,
    Unknown([u8; 4]),
}

impl Binding {
    pub fn parse(b: [u8; 4]) -> Binding {
        match b[0] {
            0x80 => match b[1] {
                0x00 => Binding::HidNoop,
                0x01 => Binding::Mouse(u16::from_be_bytes([b[2], b[3]])),
                0x02 => Binding::Keyboard {
                    modifiers: b[2],
                    key: b[3],
                },
                0x03 => Binding::Consumer(u16::from_be_bytes([b[2], b[3]])),
                _ => Binding::Unknown(b),
            },
            0x90 => Binding::Special {
                code: b[1],
                profile: b[3],
            },
            0x00 => Binding::Macro {
                page: b[1],
                offset: b[3],
            },
            0xFF => Binding::Disabled,
            _ => Binding::Unknown(b),
        }
    }

    /// Plain "mouse button n" binding (n is 1-based).
    pub fn mouse_button(n: u8) -> [u8; 4] {
        let mask: u16 = 1u16 << (n - 1);
        let m = mask.to_be_bytes();
        [0x80, 0x01, m[0], m[1]]
    }

    pub fn describe(&self) -> String {
        match self {
            Binding::Mouse(mask) => {
                let buttons: Vec<String> = (0..16)
                    .filter(|i| mask & (1 << i) != 0)
                    .map(|i| (i + 1).to_string())
                    .collect();
                match buttons.len() {
                    0 => "mouse (no button)".into(),
                    1 => format!("mouse button {}", buttons[0]),
                    _ => format!("mouse buttons {}", buttons.join("+")),
                }
            }
            Binding::Keyboard { modifiers, key } => {
                let mut parts = keys::modifier_names(*modifiers);
                if *key != 0 {
                    parts.push(keys::key_name(*key));
                }
                format!("key {}", parts.join("+"))
            }
            Binding::Consumer(u) => format!("consumer {}", keys::consumer_name(*u)),
            Binding::HidNoop => "no-op".into(),
            Binding::Special { code, profile } => {
                let name = special_name(*code);
                // The profile byte only matters for "profile select"; elsewhere it is 0xFF filler.
                if *code == 0x0D {
                    format!("{name} {profile}")
                } else {
                    name
                }
            }
            // Sector 0 is the directory, so a macro pointing there is an empty slot.
            Binding::Macro { page: 0, .. } => "unassigned (empty macro pointer)".into(),
            Binding::Macro { page, offset } => {
                format!("macro @ sector 0x{page:02X} offset 0x{offset:02X}")
            }
            Binding::Disabled => "disabled".into(),
            Binding::Unknown(b) => format!(
                "unknown {:02X} {:02X} {:02X} {:02X}",
                b[0], b[1], b[2], b[3]
            ),
        }
    }
}

pub fn special_name(code: u8) -> String {
    match code {
        0x00 => "special no-op",
        0x01 => "tilt left",
        0x02 => "tilt right",
        0x03 => "DPI next",
        0x04 => "DPI previous",
        0x05 => "DPI cycle",
        0x06 => "DPI default",
        0x07 => "DPI shift",
        0x08 => "profile next",
        0x09 => "profile previous",
        0x0A => "profile cycle",
        0x0B => "G-shift",
        0x0C => "battery indicator",
        0x0D => "profile select",
        0x0E => "performance switch",
        0x0F => "host switch",
        0x10 => "scroll down",
        0x11 => "scroll up",
        _ => return format!("special 0x{code:02X}"),
    }
    .to_string()
}

pub fn binding_at(sector: &[u8], table_offset: usize, i: usize) -> [u8; 4] {
    let o = table_offset + 4 * i;
    [sector[o], sector[o + 1], sector[o + 2], sector[o + 3]]
}

// ---------------------------------------------------------------------------
// Profile summary
// ---------------------------------------------------------------------------

pub struct ProfileView<'a> {
    pub data: &'a [u8],
}

impl<'a> ProfileView<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        ProfileView { data }
    }

    pub fn report_rate_hz(&self) -> u32 {
        1000 / (self.data[0].max(1) as u32)
    }

    pub fn dpis(&self) -> Vec<u16> {
        (0..5)
            .map(|i| u16::from_le_bytes([self.data[3 + 2 * i], self.data[4 + 2 * i]]))
            .filter(|&d| d != 0 && d != 0xFFFF)
            .collect()
    }

    pub fn default_dpi_index(&self) -> u8 {
        self.data[1]
    }

    pub fn name(&self) -> Option<String> {
        let raw = &self.data[NAME_OFFSET..NAME_OFFSET + NAME_LEN];
        if raw.iter().all(|&b| b == 0xFF) || raw.iter().all(|&b| b == 0) {
            return None;
        }
        // G HUB writes UTF-16LE; older tools wrote plain ASCII. Try UTF-16 first.
        let pairs = raw.as_chunks::<2>().0;
        let units: Vec<u16> = pairs
            .iter()
            .map(|&c| u16::from_le_bytes(c))
            .take_while(|&u| u != 0 && u != 0xFFFF)
            .collect();
        let looks_utf16 = pairs.iter().take(units.len()).all(|c| c[1] == 0);
        if looks_utf16 && !units.is_empty() {
            return String::from_utf16(&units).ok();
        }
        let bytes: Vec<u8> = raw
            .iter()
            .copied()
            .take_while(|&b| b != 0 && b != 0xFF)
            .collect();
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }

    pub fn button(&self, i: usize) -> Binding {
        Binding::parse(binding_at(self.data, BUTTONS_OFFSET, i))
    }

    pub fn gshift_button(&self, i: usize) -> Binding {
        Binding::parse(binding_at(self.data, GSHIFT_OFFSET, i))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_matches_ccitt_false_check_value() {
        assert_eq!(crc_ccitt(b"123456789"), 0x29B1);
    }

    #[test]
    fn crc_validation_round_trip() {
        let mut s = vec![0x11u8; 255];
        let c = crc_ccitt(&s[..253]).to_be_bytes();
        s[253] = c[0];
        s[254] = c[1];
        assert!(crc_valid(&s));
        s[10] ^= 1;
        assert!(!crc_valid(&s));
    }

    #[test]
    fn parses_ctrl_w() {
        let b = Binding::parse([0x80, 0x02, 0x01, 0x1A]);
        assert_eq!(
            b,
            Binding::Keyboard {
                modifiers: 0x01,
                key: 0x1A
            }
        );
        assert_eq!(b.describe(), "key LCtrl+W");
    }

    #[test]
    fn parses_mouse_button() {
        assert_eq!(
            Binding::parse([0x80, 0x01, 0x00, 0x20]).describe(),
            "mouse button 6"
        );
        assert_eq!(
            Binding::parse(Binding::mouse_button(6)),
            Binding::Mouse(0x0020)
        );
        assert_eq!(Binding::mouse_button(1), [0x80, 0x01, 0x00, 0x01]);
        assert_eq!(Binding::mouse_button(16), [0x80, 0x01, 0x80, 0x00]);
    }

    #[test]
    fn parses_special_and_disabled() {
        assert_eq!(
            Binding::parse([0x90, 0x05, 0x00, 0x00]).describe(),
            "DPI cycle"
        );
        assert_eq!(
            Binding::parse([0x90, 0x07, 0xFF, 0xFF]).describe(),
            "DPI shift"
        );
        assert_eq!(
            Binding::parse([0x00, 0x00, 0x00, 0xFF]).describe(),
            "unassigned (empty macro pointer)"
        );
        assert_eq!(Binding::parse([0xFF, 0xFF, 0xFF, 0xFF]), Binding::Disabled);
    }

    #[test]
    fn neutralize_patches_only_requested_buttons() {
        let mut s = vec![0xEEu8; 256];
        for i in 0..11 {
            s[BUTTONS_OFFSET + 4 * i..BUTTONS_OFFSET + 4 * i + 4]
                .copy_from_slice(&[0x90, 0x05, 0xFF, 0xFF]);
        }
        s[BUTTONS_OFFSET + 20..BUTTONS_OFFSET + 24].copy_from_slice(&[0x80, 0x02, 0x01, 0x1A]); // button 6
        s[BUTTONS_OFFSET + 12..BUTTONS_OFFSET + 16].copy_from_slice(&Binding::mouse_button(4)); // already ok
        set_crc(&mut s);
        let orig = s.clone();

        let ch = neutralize_sector(&mut s, 4..=11);
        assert_eq!(ch.len(), 7); // 5..=11, button 4 unchanged
        assert_eq!(
            ch[1],
            Change {
                button: 6,
                before: [0x80, 0x02, 0x01, 0x1A],
                after: [0x80, 0x01, 0x00, 0x20]
            }
        );
        assert!(crc_valid(&s));
        for n in 4..=11u8 {
            assert_eq!(
                ProfileView::new(&s).button(n as usize - 1),
                Binding::Mouse(1 << (n - 1))
            );
        }
        // Buttons 1..3, everything outside the button table except the CRC: untouched.
        assert_eq!(s[..BUTTONS_OFFSET + 12], orig[..BUTTONS_OFFSET + 12]);
        assert_eq!(s[BUTTONS_OFFSET + 44..254], orig[BUTTONS_OFFSET + 44..254]);

        // Idempotent.
        let again = s.clone();
        assert!(neutralize_sector(&mut s, 4..=11).is_empty());
        assert_eq!(s, again);
    }

    #[test]
    fn directory_stops_at_end_marker() {
        let mut d = vec![0xFFu8; 64];
        d[..8].copy_from_slice(&[0x00, 0x01, 0x01, 0x00, 0x00, 0x02, 0x00, 0x00]);
        let e = parse_directory(&d, 5);
        assert_eq!(
            e,
            vec![
                DirEntry {
                    sector: 1,
                    enabled: true
                },
                DirEntry {
                    sector: 2,
                    enabled: false
                }
            ]
        );
    }
}
