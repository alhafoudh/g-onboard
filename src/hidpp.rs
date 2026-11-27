//! Minimal HID++ 2.0 transport over hidapi.
//!
//! Message layout (both short and long reports):
//!   [report_id, device_index, feature_index, function<<4 | sw_id, params...]

use anyhow::{Context, Result, anyhow, bail};
use hidapi::{DeviceInfo, HidApi, HidDevice};
use std::time::{Duration, Instant};

pub const LOGITECH_VID: u16 = 0x046D;
pub const VENDOR_USAGE_PAGE: u16 = 0xFF00;

pub const REPORT_SHORT: u8 = 0x10;
pub const REPORT_LONG: u8 = 0x11;
pub const SHORT_LEN: usize = 7;
pub const LONG_LEN: usize = 20;

/// Wired devices answer on device index 0xFF.
pub const DEVICE_INDEX_WIRED: u8 = 0xFF;
/// Arbitrary non-zero software id so we can match replies to our requests.
const SW_ID: u8 = 0x0A;
const ERROR_HIDPP20: u8 = 0xFF;
const ERROR_HIDPP10: u8 = 0x8F;

const TIMEOUT: Duration = Duration::from_millis(1500);

pub struct Device {
    dev: HidDevice,
    pub index: u8,
    pub vid: u16,
    pub pid: u16,
    pub product: String,
    pub path: String,
}

#[derive(Debug, Clone)]
pub struct Candidate {
    pub vid: u16,
    pub pid: u16,
    pub product: String,
    pub path: std::ffi::CString,
    pub usage: u16,
    pub interface: i32,
}

fn candidate(info: &DeviceInfo) -> Candidate {
    Candidate {
        vid: info.vendor_id(),
        pid: info.product_id(),
        product: info.product_string().unwrap_or("?").to_string(),
        path: info.path().to_owned(),
        usage: info.usage(),
        interface: info.interface_number(),
    }
}

/// All Logitech HID++ vendor collections (usage page 0xFF00).
pub fn list_candidates(api: &HidApi) -> Vec<Candidate> {
    let mut out: Vec<Candidate> = api
        .device_list()
        .filter(|d| d.vendor_id() == LOGITECH_VID && d.usage_page() == VENDOR_USAGE_PAGE)
        .map(candidate)
        .collect();
    // Prefer the long-report collection (usage 0x0002) if hidapi lists them separately.
    out.sort_by_key(|c| (c.pid, std::cmp::Reverse(c.usage)));
    out
}

pub fn new_api() -> Result<HidApi> {
    let api = HidApi::new().context("failed to initialise hidapi")?;
    // Do not seize the interface: the keyboard collection that shares it must keep working.
    #[cfg(target_os = "macos")]
    api.set_open_exclusive(false);
    Ok(api)
}

impl Device {
    pub fn open(api: &HidApi, pid: Option<u16>) -> Result<Device> {
        let cands = list_candidates(api);
        let c = cands
            .iter()
            .find(|c| pid.is_none_or(|p| p == c.pid))
            .ok_or_else(|| match pid {
                Some(p) => {
                    anyhow!("no Logitech HID++ interface (usage page 0xFF00) with PID 0x{p:04X}")
                }
                None => anyhow!("no Logitech HID++ interface (usage page 0xFF00) found"),
            })?;
        let dev = api.open_path(&c.path).with_context(|| {
            format!(
                "failed to open {} ({}). Is another app holding it, or is Input Monitoring permission missing?",
                c.product,
                c.path.to_string_lossy()
            )
        })?;
        Ok(Device {
            dev,
            index: DEVICE_INDEX_WIRED,
            vid: c.vid,
            pid: c.pid,
            product: c.product.clone(),
            path: c.path.to_string_lossy().into_owned(),
        })
    }

    /// Drop anything already queued (notifications etc.).
    fn drain(&self) {
        let mut buf = [0u8; 64];
        while let Ok(n) = self.dev.read_timeout(&mut buf, 0) {
            if n == 0 {
                break;
            }
        }
    }

    /// Send a request and return the 16 parameter bytes of the matching reply.
    /// Short requests are padded to long replies by the device; we always return 16 bytes.
    pub fn request(
        &self,
        feature: u8,
        function: u8,
        params: &[u8],
        long: bool,
    ) -> Result<[u8; 16]> {
        let len = if long { LONG_LEN } else { SHORT_LEN };
        if params.len() > len - 4 {
            bail!("too many parameters for report");
        }
        let mut msg = vec![0u8; len];
        msg[0] = if long { REPORT_LONG } else { REPORT_SHORT };
        msg[1] = self.index;
        msg[2] = feature;
        msg[3] = (function << 4) | SW_ID;
        msg[4..4 + params.len()].copy_from_slice(params);

        self.drain();
        self.dev.write(&msg).context("HID write failed")?;

        let deadline = Instant::now() + TIMEOUT;
        let mut buf = [0u8; 64];
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                bail!("timeout waiting for reply to feature 0x{feature:02X} fn {function}");
            }
            let n = self.dev.read_timeout(&mut buf, left.as_millis() as i32)?;
            if n < 4 || (buf[0] != REPORT_SHORT && buf[0] != REPORT_LONG) || buf[1] != self.index {
                continue;
            }
            if buf[2] == feature && buf[3] == msg[3] {
                let mut out = [0u8; 16];
                let avail = n.saturating_sub(4).min(16);
                out[..avail].copy_from_slice(&buf[4..4 + avail]);
                return Ok(out);
            }
            if (buf[2] == ERROR_HIDPP20 || buf[2] == ERROR_HIDPP10)
                && buf[3] == feature
                && buf[4] == msg[3]
            {
                let code = buf[5];
                bail!(
                    "HID++ error 0x{code:02X} ({}) for feature 0x{feature:02X} fn {function}",
                    error_name(code)
                );
            }
        }
    }
}

pub fn error_name(code: u8) -> &'static str {
    match code {
        0x00 => "no error",
        0x01 => "unknown",
        0x02 => "invalid argument",
        0x03 => "out of range",
        0x04 => "hardware error",
        0x05 => "logitech internal",
        0x06 => "invalid feature index",
        0x07 => "invalid function id",
        0x08 => "busy",
        0x09 => "unsupported",
        _ => "undocumented",
    }
}

// ---------------------------------------------------------------------------
// Root (0x0000)
// ---------------------------------------------------------------------------

pub struct FeatureRef {
    pub index: u8,
    pub kind: u8,
    pub version: u8,
}

impl Device {
    pub fn protocol_version(&self) -> Result<(u8, u8)> {
        let r = self.request(0x00, 1, &[0, 0, 0x5A], false)?;
        Ok((r[0], r[1]))
    }

    pub fn feature(&self, id: u16) -> Result<Option<FeatureRef>> {
        let r = self.request(0x00, 0, &id.to_be_bytes(), false)?;
        if r[0] == 0 {
            return Ok(None);
        }
        Ok(Some(FeatureRef {
            index: r[0],
            kind: r[1],
            version: r[2],
        }))
    }
}
