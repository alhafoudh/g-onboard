//! Backup container for on-board memory sectors.
//!
//! Layout (all integers little endian):
//!   "GONBOARD" magic, u8 format version (1), u16 vid, u16 pid,
//!   16 bytes raw 0x8100 getDescription reply, u16 sector size, u16 sector count,
//!   then per sector: u16 address, u8 status (0 ok, 1 read failed), sector bytes.

use anyhow::{Result, bail};
use std::collections::BTreeMap;

const MAGIC: &[u8; 8] = b"GONBOARD";
const VERSION: u8 = 1;

#[derive(Debug, Clone)]
pub struct Snapshot {
    pub vid: u16,
    pub pid: u16,
    pub description: [u8; 16],
    pub sector_size: u16,
    /// None = the device refused to read this sector.
    pub sectors: BTreeMap<u16, Option<Vec<u8>>>,
}

impl Snapshot {
    pub fn sector(&self, addr: u16) -> Option<&[u8]> {
        self.sectors.get(&addr).and_then(|s| s.as_deref())
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        out.push(VERSION);
        out.extend_from_slice(&self.vid.to_le_bytes());
        out.extend_from_slice(&self.pid.to_le_bytes());
        out.extend_from_slice(&self.description);
        out.extend_from_slice(&self.sector_size.to_le_bytes());
        out.extend_from_slice(&(self.sectors.len() as u16).to_le_bytes());
        for (addr, data) in &self.sectors {
            out.extend_from_slice(&addr.to_le_bytes());
            match data {
                Some(d) => {
                    out.push(0);
                    out.extend_from_slice(d);
                }
                None => {
                    out.push(1);
                    out.extend(std::iter::repeat_n(0u8, self.sector_size as usize));
                }
            }
        }
        out
    }

    pub fn from_bytes(b: &[u8]) -> Result<Snapshot> {
        let mut r = Reader { b, pos: 0 };
        if r.take(8)? != MAGIC {
            bail!("not a g-onboard dump (bad magic)");
        }
        let version = r.u8()?;
        if version != VERSION {
            bail!("unsupported dump version {version}");
        }
        let vid = r.u16()?;
        let pid = r.u16()?;
        let mut description = [0u8; 16];
        description.copy_from_slice(r.take(16)?);
        let sector_size = r.u16()?;
        let count = r.u16()?;
        let mut sectors = BTreeMap::new();
        for _ in 0..count {
            let addr = r.u16()?;
            let status = r.u8()?;
            let data = r.take(sector_size as usize)?.to_vec();
            sectors.insert(addr, if status == 0 { Some(data) } else { None });
        }
        if r.pos != b.len() {
            bail!("trailing data in dump ({} bytes)", b.len() - r.pos);
        }
        Ok(Snapshot {
            vid,
            pid,
            description,
            sector_size,
            sectors,
        })
    }
}

struct Reader<'a> {
    b: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.pos + n > self.b.len() {
            bail!("dump is truncated");
        }
        let s = &self.b[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16> {
        let s = self.take(2)?;
        Ok(u16::from_le_bytes([s[0], s[1]]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let mut sectors = BTreeMap::new();
        sectors.insert(0x0000, Some(vec![1u8; 32]));
        sectors.insert(0x0005, None);
        sectors.insert(0x0101, Some(vec![7u8; 32]));
        let s = Snapshot {
            vid: 0x046D,
            pid: 0xC08B,
            description: [3; 16],
            sector_size: 32,
            sectors,
        };
        let b = s.to_bytes();
        let t = Snapshot::from_bytes(&b).unwrap();
        assert_eq!(t.pid, 0xC08B);
        assert_eq!(t.sector(0x0101), Some(&[7u8; 32][..]));
        assert_eq!(t.sector(0x0005), None);
        assert_eq!(t.to_bytes(), b);
        assert!(Snapshot::from_bytes(&b[..b.len() - 1]).is_err());
    }
}
