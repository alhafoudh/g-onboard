//! macOS diagnostics: event taps, which processes hold a HID connection to the
//! mouse, SteerMouse health, and a live button/key watcher.

use anyhow::{Context, Result, bail};
use std::process::Command;

// ---------------------------------------------------------------------------
// Event taps (CGGetEventTapList)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CGEventTapInformation {
    event_tap_id: u32,
    tap_point: u32,
    options: u32,
    events_of_interest: u64,
    tapping_process: i32,
    process_being_tapped: i32,
    enabled: bool,
    min_usec_latency: f32,
    avg_usec_latency: f32,
    max_usec_latency: f32,
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGGetEventTapList(max: u32, list: *mut CGEventTapInformation, count: *mut u32) -> i32;
}

unsafe extern "C" {
    fn proc_name(pid: i32, buffer: *mut u8, size: u32) -> i32;
}

const OTHER_MOUSE_DOWN: u64 = 1 << 25;
const OTHER_MOUSE_UP: u64 = 1 << 26;
const KEY_DOWN: u64 = 1 << 10;

pub struct Tap {
    pub pid: i32,
    pub process: String,
    pub point: &'static str,
    pub active: bool,
    pub enabled: bool,
    pub mask: u64,
}

impl Tap {
    pub fn sees_other_mouse(&self) -> bool {
        self.mask & (OTHER_MOUSE_DOWN | OTHER_MOUSE_UP) != 0
    }
}

pub fn process_name(pid: i32) -> String {
    let mut buf = [0u8; 256];
    let n = unsafe { proc_name(pid, buf.as_mut_ptr(), buf.len() as u32) };
    if n > 0 {
        String::from_utf8_lossy(&buf[..n as usize]).into_owned()
    } else {
        format!("pid {pid}")
    }
}

pub fn event_taps() -> Result<Vec<Tap>> {
    let mut count = 0u32;
    if unsafe { CGGetEventTapList(0, std::ptr::null_mut(), &mut count) } != 0 {
        bail!("CGGetEventTapList failed");
    }
    let mut list = vec![CGEventTapInformation::default(); count as usize];
    if unsafe { CGGetEventTapList(count, list.as_mut_ptr(), &mut count) } != 0 {
        bail!("CGGetEventTapList failed");
    }
    list.truncate(count as usize);
    Ok(list
        .iter()
        .map(|t| Tap {
            pid: t.tapping_process,
            process: process_name(t.tapping_process),
            point: match t.tap_point {
                0 => "hid",
                1 => "session",
                2 => "annotated",
                _ => "?",
            },
            active: t.options == 0,
            enabled: t.enabled,
            mask: t.events_of_interest,
        })
        .collect())
}

pub fn cmd_taps(all: bool) -> Result<()> {
    let taps = event_taps()?;
    println!(
        "{:<8} {:<26} {:<9} {:<7} {:<8} events",
        "pid", "process", "point", "mode", "enabled"
    );
    for t in taps
        .iter()
        .filter(|t| all || t.sees_other_mouse() || t.mask & KEY_DOWN != 0)
    {
        let mut ev = vec![];
        if t.sees_other_mouse() {
            ev.push("other-mouse");
        }
        if t.mask & KEY_DOWN != 0 {
            ev.push("keys");
        }
        println!(
            "{:<8} {:<26} {:<9} {:<7} {:<8} {}",
            t.pid,
            t.process,
            t.point,
            if t.active { "ACTIVE" } else { "listen" },
            if t.enabled { "yes" } else { "NO" },
            if ev.is_empty() {
                "-".to_string()
            } else {
                ev.join(",")
            }
        );
    }
    if !all {
        println!("(only taps that see extra mouse buttons or keys; --all for every tap)");
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// HID connections (ioreg)
// ---------------------------------------------------------------------------

/// For each USB interface of the named device: the processes holding a HID user client.
pub fn hid_clients(product: &str) -> Result<Vec<(i64, Vec<String>)>> {
    let out = Command::new("ioreg")
        .args(["-r", "-c", "IOUSBHostDevice", "-n", product, "-l", "-w0"])
        .output()
        .context("running ioreg")?;
    let text = String::from_utf8_lossy(&out.stdout);
    let mut result: Vec<(i64, Vec<String>)> = Vec::new();
    for line in text.lines() {
        let l = line.trim_start_matches([' ', '|', '+', '-', 'o']).trim();
        if let Some(v) = l.strip_prefix("\"bInterfaceNumber\" = ") {
            result.push((v.trim().parse().unwrap_or(-1), Vec::new()));
        } else if let Some(v) = l.strip_prefix("\"IOUserClientCreator\" = ") {
            // "pid 92748, SteerMouse Manag"
            let v = v.trim_matches('"').to_string();
            if let Some(last) = result.last_mut()
                && !last.1.contains(&v)
            {
                last.1.push(v);
            }
        }
    }
    Ok(result)
}

pub fn pids_of(pattern: &str) -> Vec<i32> {
    Command::new("pgrep")
        .args(["-f", pattern])
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter_map(|l| l.trim().parse().ok())
                .collect()
        })
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// SteerMouse checks
// ---------------------------------------------------------------------------

pub const STEERMOUSE_MANAGER: &str =
    "/Applications/SteerMouse.app/Contents/Library/LoginItems/SteerMouse Manager.app";

pub struct Check {
    pub ok: bool,
    pub text: String,
}

/// Returns None when SteerMouse is not installed.
pub fn steermouse_checks(product: &str) -> Result<Option<Vec<Check>>> {
    if !std::path::Path::new(STEERMOUSE_MANAGER).exists() {
        return Ok(None);
    }
    let mut checks = Vec::new();
    let pids = pids_of("SteerMouse Manager.app/Contents/MacOS/SteerMouse Manager");
    let Some(&pid) = pids.first() else {
        checks.push(Check {
            ok: false,
            text: "SteerMouse Manager is not running".into(),
        });
        return Ok(Some(checks));
    };
    checks.push(Check {
        ok: true,
        text: format!("SteerMouse Manager running (pid {pid})"),
    });

    let clients = hid_clients(product)?;
    let attached: Vec<i64> = clients
        .iter()
        .filter(|(_, c)| c.iter().any(|s| s.starts_with(&format!("pid {pid},"))))
        .map(|(i, _)| *i)
        .collect();
    checks.push(if attached.is_empty() {
        Check {
            ok: false,
            text: "SteerMouse Manager has NO HID connection to the mouse (it cannot tell which device a click comes from, so per-device actions do not run)".into(),
        }
    } else {
        Check { ok: true, text: format!("SteerMouse Manager holds a HID connection to interface(s) {attached:?}") }
    });

    let taps = event_taps()?;
    let mine: Vec<&Tap> = taps.iter().filter(|t| t.pid == pid).collect();
    let good = mine
        .iter()
        .any(|t| t.active && t.enabled && t.sees_other_mouse());
    checks.push(if good {
        Check {
            ok: true,
            text: "SteerMouse Manager event tap is active and enabled for extra mouse buttons"
                .into(),
        }
    } else if mine.is_empty() {
        Check {
            ok: false,
            text: "SteerMouse Manager has no event tap (Accessibility permission missing?)".into(),
        }
    } else {
        Check {
            ok: false,
            text: "SteerMouse Manager event tap is disabled or listen-only".into(),
        }
    });
    Ok(Some(checks))
}

pub fn restart_steermouse_manager() -> Result<()> {
    for pid in pids_of("SteerMouse Manager.app/Contents/MacOS/SteerMouse Manager") {
        let _ = Command::new("kill").arg(pid.to_string()).status();
    }
    for _ in 0..50 {
        if pids_of("SteerMouse Manager.app/Contents/MacOS/SteerMouse Manager").is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let st = Command::new("open")
        .arg(STEERMOUSE_MANAGER)
        .status()
        .context("running open")?;
    if !st.success() {
        bail!("open {STEERMOUSE_MANAGER} failed");
    }
    std::thread::sleep(std::time::Duration::from_secs(3));
    Ok(())
}

// ---------------------------------------------------------------------------
// Live watcher
// ---------------------------------------------------------------------------

pub fn cmd_watch(all_keys: bool) -> Result<()> {
    use core_foundation::runloop::CFRunLoop;
    use core_graphics::event::{
        CGEventFlags, CGEventTap, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement,
        CGEventType, CallbackResult, EventField,
    };

    println!("watching extra mouse buttons and shortcuts (Ctrl+C to quit)");
    println!(
        "srcPID=0 means the event came from hardware; anything else was posted by that process."
    );
    if !all_keys {
        println!(
            "plain typing is hidden; only keys with Cmd/Ctrl/Opt or posted by software are shown (--all-keys to show all)"
        );
    }
    let res = CGEventTap::with_enabled(
        CGEventTapLocation::Session,
        CGEventTapPlacement::TailAppendEventTap,
        CGEventTapOptions::ListenOnly,
        vec![CGEventType::OtherMouseDown, CGEventType::KeyDown],
        move |_proxy, etype, event| {
            let src =
                event.get_integer_value_field(EventField::EVENT_SOURCE_UNIX_PROCESS_ID) as i32;
            let who = if src == 0 {
                "hardware".to_string()
            } else {
                format!("{} ({src})", process_name(src))
            };
            match etype {
                CGEventType::OtherMouseDown => {
                    let b =
                        event.get_integer_value_field(EventField::MOUSE_EVENT_BUTTON_NUMBER) + 1;
                    println!("mouse button {b:<3} from {who}");
                }
                CGEventType::KeyDown => {
                    let f = event.get_flags();
                    let mut mods = vec![];
                    if f.contains(CGEventFlags::CGEventFlagControl) {
                        mods.push("ctrl");
                    }
                    if f.contains(CGEventFlags::CGEventFlagAlternate) {
                        mods.push("opt");
                    }
                    if f.contains(CGEventFlags::CGEventFlagShift) {
                        mods.push("shift");
                    }
                    if f.contains(CGEventFlags::CGEventFlagCommand) {
                        mods.push("cmd");
                    }
                    let strong = mods.iter().any(|m| *m != "shift");
                    if all_keys || strong || src != 0 {
                        let code = event.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE)
                            as u16;
                        let mut parts: Vec<String> = mods.iter().map(|s| s.to_string()).collect();
                        parts.push(mac_key_name(code));
                        println!("key {:<20} from {who}", parts.join("+"));
                    }
                }
                _ => {}
            }
            CallbackResult::Keep
        },
        CFRunLoop::run_current,
    );
    if res.is_err() {
        bail!("cannot create event tap - grant Input Monitoring to this terminal app");
    }
    Ok(())
}

/// macOS virtual key codes (ANSI layout) to names.
pub fn mac_key_name(code: u16) -> String {
    const LETTERS: &[(u16, &str)] = &[
        (0, "A"),
        (1, "S"),
        (2, "D"),
        (3, "F"),
        (4, "H"),
        (5, "G"),
        (6, "Z"),
        (7, "X"),
        (8, "C"),
        (9, "V"),
        (11, "B"),
        (12, "Q"),
        (13, "W"),
        (14, "E"),
        (15, "R"),
        (16, "Y"),
        (17, "T"),
        (18, "1"),
        (19, "2"),
        (20, "3"),
        (21, "4"),
        (22, "6"),
        (23, "5"),
        (24, "="),
        (25, "9"),
        (26, "7"),
        (27, "-"),
        (28, "8"),
        (29, "0"),
        (30, "]"),
        (31, "O"),
        (32, "U"),
        (33, "["),
        (34, "I"),
        (35, "P"),
        (36, "Return"),
        (37, "L"),
        (38, "J"),
        (39, "'"),
        (40, "K"),
        (41, ";"),
        (42, "\\"),
        (43, ","),
        (44, "/"),
        (45, "N"),
        (46, "M"),
        (47, "."),
        (48, "Tab"),
        (49, "Space"),
        (50, "`"),
        (51, "Delete"),
        (53, "Esc"),
        (123, "Left"),
        (124, "Right"),
        (125, "Down"),
        (126, "Up"),
        (117, "ForwardDelete"),
        (115, "Home"),
        (119, "End"),
        (116, "PageUp"),
        (121, "PageDown"),
    ];
    LETTERS
        .iter()
        .find(|(c, _)| *c == code)
        .map(|(_, n)| n.to_string())
        .unwrap_or_else(|| format!("keycode {code}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tap_info_layout_matches_coregraphics() {
        // CoreGraphics: 3 x u32, (pad 4), u64, 2 x pid_t, bool, (pad 3), 3 x float -> 48 bytes.
        assert_eq!(std::mem::size_of::<CGEventTapInformation>(), 48);
        assert_eq!(
            std::mem::offset_of!(CGEventTapInformation, events_of_interest),
            16
        );
        assert_eq!(std::mem::offset_of!(CGEventTapInformation, enabled), 32);
    }

    #[test]
    fn key_names() {
        assert_eq!(mac_key_name(13), "W");
        assert_eq!(mac_key_name(48), "Tab");
    }
}
