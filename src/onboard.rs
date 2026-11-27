//! Feature 0x8100 Onboard Profiles: read-only functions.

use crate::hidpp::Device;
use anyhow::{Result, bail};

pub const FEATURE_ONBOARD_PROFILES: u16 = 0x8100;

const FN_GET_DESCRIPTION: u8 = 0x0;
const FN_SET_MODE: u8 = 0x1;
const FN_GET_MODE: u8 = 0x2;

pub const MODE_ONBOARD: u8 = 1;
pub const MODE_HOST: u8 = 2;
const FN_GET_CURRENT_PROFILE: u8 = 0x4;
const FN_SET_CURRENT_PROFILE: u8 = 0x3;
const FN_MEMORY_READ: u8 = 0x5;
const FN_MEMORY_ADDR_WRITE: u8 = 0x6;
const FN_MEMORY_WRITE: u8 = 0x7;
const FN_MEMORY_WRITE_END: u8 = 0x8;

#[derive(Debug, Clone)]
pub struct Description {
    pub memory_model: u8,
    pub profile_format: u8,
    pub macro_format: u8,
    pub profile_count: u8,
    pub profile_count_oob: u8,
    pub button_count: u8,
    pub sector_count: u8,
    pub sector_size: u16,
    pub mechanical_layout: u8,
    pub various_info: u8,
}

impl Description {
    pub fn parse(r: &[u8; 16]) -> Description {
        Description {
            memory_model: r[0],
            profile_format: r[1],
            macro_format: r[2],
            profile_count: r[3],
            profile_count_oob: r[4],
            button_count: r[5],
            sector_count: r[6],
            sector_size: u16::from_be_bytes([r[7], r[8]]),
            mechanical_layout: r[9],
            various_info: r[10],
        }
    }

    pub fn has_g_shift(&self) -> bool {
        self.mechanical_layout & 0x03 == 0x02
    }

    pub fn has_dpi_shift(&self) -> bool {
        (self.mechanical_layout & 0x0C) >> 2 == 0x02
    }

    pub fn connection(&self) -> &'static str {
        match self.various_info & 0x07 {
            1 => "corded",
            2 => "wireless",
            4 => "corded + wireless",
            _ => "unknown",
        }
    }
}

pub struct Onboard<'a> {
    pub dev: &'a Device,
    pub index: u8,
}

impl<'a> Onboard<'a> {
    pub fn new(dev: &'a Device) -> Result<Onboard<'a>> {
        match dev.feature(FEATURE_ONBOARD_PROFILES)? {
            Some(f) => Ok(Onboard {
                dev,
                index: f.index,
            }),
            None => bail!("device does not support feature 0x8100 (Onboard Profiles)"),
        }
    }

    pub fn description(&self) -> Result<Description> {
        let r = self
            .dev
            .request(self.index, FN_GET_DESCRIPTION, &[], false)?;
        Ok(Description::parse(&r))
    }

    /// 1 = onboard, 2 = host.
    pub fn mode(&self) -> Result<u8> {
        Ok(self.dev.request(self.index, FN_GET_MODE, &[], false)?[0])
    }

    /// Switch between onboard (1) and host (2) mode. Not stored in flash.
    pub fn set_mode(&self, mode: u8) -> Result<()> {
        self.dev.request(self.index, FN_SET_MODE, &[mode], false)?;
        Ok(())
    }

    /// Sector address of the active profile (0x0001.. user, 0x0101.. ROM).
    pub fn current_profile(&self) -> Result<u16> {
        let r = self
            .dev
            .request(self.index, FN_GET_CURRENT_PROFILE, &[], false)?;
        Ok(u16::from_be_bytes([r[0], r[1]]))
    }

    /// Read one full sector, 16 bytes at a time. The firmware rejects reads that
    /// would run past the end, so the last chunk is read from `size - 16`.
    pub fn read_sector(&self, sector: u16, size: u16) -> Result<Vec<u8>> {
        let size = size as usize;
        if size < 16 {
            bail!("sector size {size} is too small");
        }
        let mut data = vec![0u8; size];
        let mut offset = 0usize;
        while offset < size {
            let at = offset.min(size - 16);
            let mut p = [0u8; 4];
            p[..2].copy_from_slice(&sector.to_be_bytes());
            p[2..].copy_from_slice(&(at as u16).to_be_bytes());
            let r = self.dev.request(self.index, FN_MEMORY_READ, &p, true)?;
            data[at..at + 16].copy_from_slice(&r);
            offset = at + 16;
        }
        Ok(data)
    }

    /// Write one full user sector, then read it back and compare.
    /// ROM sectors (>= 0x0100) are refused.
    pub fn write_sector_verified(&self, sector: u16, data: &[u8]) -> Result<()> {
        if sector >= crate::profile::ROM_BASE {
            bail!("refusing to write ROM sector 0x{sector:04X}");
        }
        if data.is_empty() || !data.len().is_multiple_of(16) || data.len() > u16::MAX as usize {
            bail!("sector length {} is not a multiple of 16", data.len());
        }
        let mut p = [0u8; 6];
        p[..2].copy_from_slice(&sector.to_be_bytes());
        p[2..4].copy_from_slice(&0u16.to_be_bytes());
        p[4..].copy_from_slice(&(data.len() as u16).to_be_bytes());
        self.dev
            .request(self.index, FN_MEMORY_ADDR_WRITE, &p, true)?;
        for chunk in data.as_chunks::<16>().0 {
            self.dev.request(self.index, FN_MEMORY_WRITE, chunk, true)?;
        }
        self.dev
            .request(self.index, FN_MEMORY_WRITE_END, &[], false)?;

        let back = self.read_sector(sector, data.len() as u16)?;
        if back != data {
            let first = back.iter().zip(data).position(|(a, b)| a != b).unwrap_or(0);
            bail!(
                "verify failed for sector 0x{sector:04X}: first difference at offset 0x{first:02X}"
            );
        }
        Ok(())
    }

    /// Re-select a profile (makes the firmware reload it from memory).
    pub fn set_current_profile(&self, sector: u16) -> Result<()> {
        self.dev.request(
            self.index,
            FN_SET_CURRENT_PROFILE,
            &sector.to_be_bytes(),
            false,
        )?;
        Ok(())
    }
}

pub fn mode_name(mode: u8) -> &'static str {
    match mode {
        1 => "onboard",
        2 => "host",
        _ => "unknown",
    }
}
