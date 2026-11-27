#[cfg(target_os = "macos")]
mod diag;
mod dump;
mod hidpp;
mod keys;
mod onboard;
mod profile;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use dump::Snapshot;
use hidpp::Device;
use onboard::{Description, Onboard, mode_name};
use profile::{DIRECTORY_SECTOR, MAX_BUTTONS, ProfileView, ROM_BASE, crc_valid, parse_directory};
use std::collections::BTreeMap;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;

/// Read and rewrite the on-board profiles of Logitech G mice (HID++ 2.0 feature 0x8100).
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// Pick a device by USB product id (hex, e.g. c08b) when several are connected.
    #[arg(long, global = true, value_parser = parse_hex_u16)]
    pid: Option<u16>,

    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// List Logitech HID++ interfaces found on this machine.
    List,
    /// Device, feature index, profile format, slots, buttons.
    Info,
    /// Raw backup of the on-board profile memory (to stdout or --output).
    Dump {
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// What each button sends in each profile slot.
    Show {
        /// Parse a dump file instead of reading the device.
        #[arg(short, long)]
        file: Option<PathBuf>,
        /// Also show the ROM (factory) profiles.
        #[arg(long)]
        rom: bool,
    },
    /// Make buttons send plain "mouse button N" in every user profile slot.
    Neutralize {
        /// Button table entries to patch, e.g. "4-11" or "6". Default: all buttons.
        #[arg(long, value_parser = parse_range)]
        buttons: Option<(u8, u8)>,
        /// Only print what would change.
        #[arg(long)]
        dry_run: bool,
    },
    /// Show or set the mode: "onboard" (profiles in the mouse) or "host" (software, like G HUB).
    Mode {
        #[arg(value_parser = ["onboard", "host"])]
        set: Option<String>,
    },
    /// Check the whole chain: mouse mode and bindings, SteerMouse Manager, its HID connection and event tap.
    #[cfg(target_os = "macos")]
    Doctor {
        /// Restart SteerMouse Manager if it has no HID connection to the mouse.
        #[arg(long)]
        fix: bool,
    },
    /// List macOS event taps (who can see or rewrite mouse buttons and keys).
    #[cfg(target_os = "macos")]
    Taps {
        /// Show every tap, not only those that see extra mouse buttons or keys.
        #[arg(long)]
        all: bool,
    },
    /// Button debugger: print each extra mouse button and shortcut live, with the process that sent it.
    #[cfg(target_os = "macos")]
    Watch {
        /// Also print plain typing (keys without Cmd/Ctrl/Opt).
        #[arg(long)]
        all_keys: bool,
    },
    /// Write the user sectors of a dump back to the mouse (ROM is never touched).
    Restore {
        file: PathBuf,
        /// Only print which sectors differ.
        #[arg(long)]
        dry_run: bool,
    },
}

fn parse_range(s: &str) -> Result<(u8, u8), String> {
    let (a, b) = match s.split_once('-') {
        Some((a, b)) => (a, b),
        None => (s, s),
    };
    let a: u8 = a.trim().parse().map_err(|e| format!("{e}"))?;
    let b: u8 = b.trim().parse().map_err(|e| format!("{e}"))?;
    if a == 0 || a > b {
        return Err(format!("invalid range {s}"));
    }
    Ok((a, b))
}

fn parse_hex_u16(s: &str) -> Result<u16, String> {
    u16::from_str_radix(s.trim_start_matches("0x").trim_start_matches("0X"), 16)
        .map_err(|e| e.to_string())
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::List => cmd_list(),
        Cmd::Info => cmd_info(cli.pid),
        Cmd::Dump { output } => cmd_dump(cli.pid, output),
        Cmd::Show { file, rom } => cmd_show(cli.pid, file, rom),
        Cmd::Neutralize { buttons, dry_run } => cmd_neutralize(cli.pid, buttons, dry_run),
        Cmd::Restore { file, dry_run } => cmd_restore(cli.pid, file, dry_run),
        Cmd::Mode { set } => cmd_mode(cli.pid, set),
        #[cfg(target_os = "macos")]
        Cmd::Doctor { fix } => cmd_doctor(cli.pid, fix),
        #[cfg(target_os = "macos")]
        Cmd::Taps { all } => diag::cmd_taps(all),
        #[cfg(target_os = "macos")]
        Cmd::Watch { all_keys } => diag::cmd_watch(all_keys),
    }
}

#[cfg(target_os = "macos")]
fn cmd_doctor(pid: Option<u16>, fix: bool) -> Result<()> {
    let mark = |ok: bool| if ok { "ok  " } else { "FAIL" };
    let mut problems = 0;

    // Mouse side.
    let api = hidpp::new_api()?;
    let dev = Device::open(&api, pid)?;
    println!(
        "mouse          {} ({:04X}:{:04X})",
        dev.product, dev.vid, dev.pid
    );
    let ob = Onboard::new(&dev)?;
    let d = ob.description()?;
    let mode = ob.mode()?;
    let onboard_ok = mode == onboard::MODE_ONBOARD;
    println!("[{}] mode {} ({mode})", mark(onboard_ok), mode_name(mode));
    if !onboard_ok {
        problems += 1;
        println!("       host mode is not persistent; run `g-onboard mode onboard`");
    }
    let cur = ob.current_profile()?;
    if cur != 0 && cur < ROM_BASE {
        let data = ob.read_sector(cur, d.sector_size)?;
        let p = ProfileView::new(&data);
        let n = (d.button_count as usize).min(MAX_BUTTONS);
        let odd: Vec<String> = (0..n)
            .filter(|&i| !matches!(p.button(i), profile::Binding::Mouse(_)))
            .map(|i| format!("{}: {}", i + 1, p.button(i).describe()))
            .collect();
        let ok = crc_valid(&data) && odd.is_empty();
        println!(
            "[{}] active profile {} - {}",
            mark(ok),
            sector_label(cur),
            if odd.is_empty() {
                "all buttons send plain mouse buttons".to_string()
            } else {
                "not neutral".into()
            }
        );
        for o in &odd {
            println!("       button {o}");
        }
        if !ok {
            problems += 1;
        }
    } else {
        println!(
            "[FAIL] active profile {} (ROM profiles map side buttons to DPI functions)",
            sector_label(cur)
        );
        problems += 1;
    }
    drop(dev);

    // SteerMouse side.
    let product = hidpp::list_candidates(&api)
        .into_iter()
        .find(|c| pid.is_none_or(|p| p == c.pid))
        .map(|c| c.product)
        .unwrap_or_default();
    let mut checks = diag::steermouse_checks(&product)?;
    if checks.is_none() {
        println!("SteerMouse     not installed, skipping");
    }
    if fix && checks.as_ref().is_some_and(|c| c.iter().any(|c| !c.ok)) {
        println!("restarting SteerMouse Manager...");
        diag::restart_steermouse_manager()?;
        checks = diag::steermouse_checks(&product)?;
    }
    if let Some(checks) = &checks {
        for c in checks {
            println!("[{}] {}", mark(c.ok), c.text);
            if !c.ok {
                problems += 1;
            }
        }
        if checks.iter().any(|c| !c.ok) {
            println!();
            println!("hints:");
            println!(
                " - SteerMouse Manager needs its own entries in System Settings > Privacy & Security >"
            );
            println!(
                "   Input Monitoring and Accessibility (SteerMouse.app alone is only the settings window):"
            );
            println!("   {}", diag::STEERMOUSE_MANAGER);
            println!(
                " - then `g-onboard doctor --fix`; if the HID connection is still missing, replug the mouse."
            );
        }
    }

    println!();
    if problems == 0 {
        println!("all good");
        Ok(())
    } else {
        bail!("{problems} problem(s) found")
    }
}

fn cmd_mode(pid: Option<u16>, set: Option<String>) -> Result<()> {
    let api = hidpp::new_api()?;
    let dev = Device::open(&api, pid)?;
    let ob = Onboard::new(&dev)?;
    if let Some(s) = set {
        let m = if s == "host" {
            onboard::MODE_HOST
        } else {
            onboard::MODE_ONBOARD
        };
        ob.set_mode(m)?;
    }
    let m = ob.mode()?;
    println!("mode {} ({m})", mode_name(m));
    Ok(())
}

/// Save a backup of the current state before any write.
fn auto_backup(snap: &Snapshot, tag: &str) -> Result<PathBuf> {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    std::fs::create_dir_all("backups")?;
    let p = PathBuf::from(format!("backups/{:04x}-{tag}-{ts}.bin", snap.pid));
    std::fs::write(&p, snap.to_bytes()).with_context(|| format!("writing {}", p.display()))?;
    Ok(p)
}

fn cmd_neutralize(pid: Option<u16>, buttons: Option<(u8, u8)>, dry_run: bool) -> Result<()> {
    let api = hidpp::new_api()?;
    let dev = Device::open(&api, pid)?;
    let (snap, d, current) = read_snapshot(&dev)?;
    let nbuttons = (d.button_count as usize).min(MAX_BUTTONS) as u8;
    let (from, to) = buttons.unwrap_or((1, nbuttons));
    if to > nbuttons {
        bail!("device has {nbuttons} buttons, range {from}-{to} is out of bounds");
    }

    let dir = snap
        .sector(DIRECTORY_SECTOR)
        .context("directory sector unreadable")?;
    if !crc_valid(dir) {
        bail!("directory CRC invalid; the mouse runs ROM profiles, nothing to patch");
    }
    let entries = parse_directory(dir, d.profile_count as usize);

    let mut plan: Vec<(u16, Vec<u8>)> = Vec::new();
    for e in &entries {
        if e.sector == DIRECTORY_SECTOR || e.sector >= ROM_BASE {
            println!(
                "sector 0x{:04X}: not a user profile sector, skipped",
                e.sector
            );
            continue;
        }
        let Some(orig) = snap.sector(e.sector) else {
            println!("sector 0x{:04X}: unreadable, skipped", e.sector);
            continue;
        };
        if !crc_valid(orig) {
            println!("sector 0x{:04X}: CRC invalid, skipped", e.sector);
            continue;
        }
        let mut data = orig.to_vec();
        let changes = profile::neutralize_sector(&mut data, from..=to);
        if changes.is_empty() {
            println!("sector 0x{:04X}: already neutral", e.sector);
            continue;
        }
        println!("sector 0x{:04X}:", e.sector);
        for c in &changes {
            println!(
                "   button {:>2}  {:<28} -> {}",
                c.button,
                profile::Binding::parse(c.before).describe(),
                profile::Binding::parse(c.after).describe()
            );
        }
        plan.push((e.sector, data));
    }

    if plan.is_empty() {
        println!("nothing to write");
        return Ok(());
    }
    if dry_run {
        println!("dry run: {} sector(s) would be written", plan.len());
        return Ok(());
    }

    let backup = auto_backup(&snap, "pre-neutralize")?;
    println!("backup saved to {}", backup.display());
    write_sectors(&dev, &plan, current)
}

fn write_sectors(dev: &Device, plan: &[(u16, Vec<u8>)], current: u16) -> Result<()> {
    let ob = Onboard::new(dev)?;
    for (sector, data) in plan {
        ob.write_sector_verified(*sector, data)?;
        println!("sector 0x{sector:04X}: written and verified");
    }
    if plan.iter().any(|(s, _)| *s == current) {
        ob.set_current_profile(current)?;
        println!("re-selected active profile 0x{current:04X}");
    }
    Ok(())
}

fn cmd_restore(pid: Option<u16>, file: PathBuf, dry_run: bool) -> Result<()> {
    let b = std::fs::read(&file).with_context(|| format!("reading {}", file.display()))?;
    let backup = Snapshot::from_bytes(&b)?;
    let api = hidpp::new_api()?;
    let dev = Device::open(&api, pid)?;
    if (backup.vid, backup.pid) != (dev.vid, dev.pid) {
        bail!(
            "dump is for {:04X}:{:04X}, connected device is {:04X}:{:04X}",
            backup.vid,
            backup.pid,
            dev.vid,
            dev.pid
        );
    }
    let (snap, _, current) = read_snapshot(&dev)?;
    if backup.sector_size != snap.sector_size || backup.description != snap.description {
        bail!("dump layout does not match the device (sector size or description differ)");
    }

    let mut plan: Vec<(u16, Vec<u8>)> = Vec::new();
    for (&addr, data) in &backup.sectors {
        if addr >= ROM_BASE {
            continue;
        }
        let Some(data) = data else { continue };
        if snap.sector(addr) != Some(data.as_slice()) {
            println!("sector 0x{addr:04X}: differs, will restore");
            plan.push((addr, data.clone()));
        }
    }
    if plan.is_empty() {
        println!("device already matches the dump");
        return Ok(());
    }
    if dry_run {
        println!("dry run: {} sector(s) would be written", plan.len());
        return Ok(());
    }
    let pre = auto_backup(&snap, "pre-restore")?;
    println!("backup saved to {}", pre.display());
    write_sectors(&dev, &plan, current)
}

fn cmd_list() -> Result<()> {
    let api = hidpp::new_api()?;
    let cands = hidpp::list_candidates(&api);
    if cands.is_empty() {
        println!("no Logitech HID++ interfaces (usage page 0xFF00) found");
    }
    for c in cands {
        println!(
            "{:04X}:{:04X}  {}  usage=0x{:04X} interface={}  {}",
            c.vid,
            c.pid,
            c.product,
            c.usage,
            c.interface,
            c.path.to_string_lossy()
        );
    }
    Ok(())
}

fn cmd_info(pid: Option<u16>) -> Result<()> {
    let api = hidpp::new_api()?;
    let dev = Device::open(&api, pid)?;
    println!(
        "device         {} ({:04X}:{:04X})",
        dev.product, dev.vid, dev.pid
    );
    println!("path           {}", dev.path);
    let (maj, min) = dev
        .protocol_version()
        .context("root getProtocolVersion failed")?;
    println!("HID++          {maj}.{min}");

    let feat = dev
        .feature(onboard::FEATURE_ONBOARD_PROFILES)?
        .context("feature 0x8100 not supported")?;
    println!(
        "0x8100 index   0x{:02X} (version {}, flags 0x{:02X})",
        feat.index, feat.version, feat.kind
    );

    let ob = Onboard::new(&dev)?;
    let d = ob.description()?;
    print_description(&d);

    let mode = ob.mode()?;
    println!("mode           {} ({mode})", mode_name(mode));
    let cur = ob.current_profile()?;
    println!("active profile {}", sector_label(cur));

    let dir = ob.read_sector(DIRECTORY_SECTOR, d.sector_size)?;
    if crc_valid(&dir) {
        println!("directory      CRC ok");
        for e in parse_directory(&dir, d.profile_count as usize) {
            println!(
                "  slot -> sector 0x{:04X} {}",
                e.sector,
                if e.enabled { "enabled" } else { "disabled" }
            );
        }
    } else {
        println!("directory      CRC invalid (mouse falls back to ROM profiles)");
    }
    Ok(())
}

fn print_description(d: &Description) {
    println!("memory model   0x{:02X}", d.memory_model);
    println!("profile format 0x{:02X}", d.profile_format);
    println!("macro format   0x{:02X}", d.macro_format);
    println!(
        "profiles       {} user, {} ROM",
        d.profile_count, d.profile_count_oob
    );
    println!("buttons        {}", d.button_count);
    println!(
        "sectors        {} x {} bytes",
        d.sector_count, d.sector_size
    );
    println!(
        "layout         G-shift {}, DPI shift {}, {}",
        yes_no(d.has_g_shift()),
        yes_no(d.has_dpi_shift()),
        d.connection()
    );
}

fn yes_no(b: bool) -> &'static str {
    if b { "yes" } else { "no" }
}

fn sector_label(s: u16) -> String {
    if s == 0 {
        "none (0x0000)".into()
    } else if s >= ROM_BASE {
        format!("ROM profile {} (sector 0x{s:04X})", s - ROM_BASE)
    } else {
        format!("user sector 0x{s:04X}")
    }
}

/// Read every user sector plus the ROM profiles.
fn read_snapshot(dev: &Device) -> Result<(Snapshot, Description, u16)> {
    let ob = Onboard::new(dev)?;
    let raw = dev.request(ob.index, 0, &[], false)?;
    let d = Description::parse(&raw);
    if d.memory_model != 0x01 {
        bail!("unsupported memory model 0x{:02X}", d.memory_model);
    }
    let current = ob.current_profile()?;

    let mut addrs: Vec<u16> = (0..d.sector_count as u16).collect();
    addrs.extend((1..=d.profile_count_oob as u16).map(|i| ROM_BASE + i));

    let mut sectors = BTreeMap::new();
    for a in addrs {
        let data = match ob.read_sector(a, d.sector_size) {
            Ok(v) => Some(v),
            Err(e) => {
                eprintln!("warning: sector 0x{a:04X}: {e:#}");
                None
            }
        };
        sectors.insert(a, data);
    }
    let snap = Snapshot {
        vid: dev.vid,
        pid: dev.pid,
        description: raw,
        sector_size: d.sector_size,
        sectors,
    };
    Ok((snap, d, current))
}

fn cmd_dump(pid: Option<u16>, output: Option<PathBuf>) -> Result<()> {
    if output.is_none() && std::io::stdout().is_terminal() {
        bail!("refusing to write binary data to a terminal; redirect stdout or use --output");
    }
    let api = hidpp::new_api()?;
    let dev = Device::open(&api, pid)?;
    let (snap, _, _) = read_snapshot(&dev)?;
    let bytes = snap.to_bytes();
    // Sanity check: the file must parse back to the same data.
    Snapshot::from_bytes(&bytes).context("internal error: dump does not parse back")?;
    match output {
        Some(p) => {
            std::fs::write(&p, &bytes).with_context(|| format!("writing {}", p.display()))?
        }
        None => std::io::stdout().write_all(&bytes)?,
    }
    let ok = snap.sectors.values().filter(|s| s.is_some()).count();
    eprintln!(
        "dumped {} sectors ({} readable) of {} bytes from {} ({:04X}:{:04X})",
        snap.sectors.len(),
        ok,
        snap.sector_size,
        dev.product,
        dev.vid,
        dev.pid
    );
    Ok(())
}

fn cmd_show(pid: Option<u16>, file: Option<PathBuf>, rom: bool) -> Result<()> {
    let (snap, current) = match file {
        Some(p) => {
            let b = std::fs::read(&p).with_context(|| format!("reading {}", p.display()))?;
            let s = Snapshot::from_bytes(&b)?;
            println!(
                "source         {} ({:04X}:{:04X})",
                p.display(),
                s.vid,
                s.pid
            );
            (s, None)
        }
        None => {
            let api = hidpp::new_api()?;
            let dev = Device::open(&api, pid)?;
            println!(
                "source         {} ({:04X}:{:04X})",
                dev.product, dev.vid, dev.pid
            );
            let (s, _, cur) = read_snapshot(&dev)?;
            println!("active profile {}", sector_label(cur));
            (s, Some(cur))
        }
    };
    let d = Description::parse(&snap.description);
    let nbuttons = (d.button_count as usize).min(MAX_BUTTONS);

    let dir = snap.sector(DIRECTORY_SECTOR);
    let entries = match dir {
        Some(dir) if crc_valid(dir) => parse_directory(dir, d.profile_count as usize),
        Some(_) => {
            println!("directory      CRC invalid -> mouse uses ROM profiles");
            vec![]
        }
        None => {
            println!("directory      unreadable -> mouse uses ROM profiles");
            vec![]
        }
    };

    for (slot, e) in entries.iter().enumerate() {
        let title = format!(
            "slot {} -> sector 0x{:04X} ({})",
            slot + 1,
            e.sector,
            if e.enabled { "enabled" } else { "disabled" }
        );
        print_profile(&snap, e.sector, &title, nbuttons, d.has_g_shift(), current);
    }

    if rom || entries.is_empty() {
        for i in 1..=d.profile_count_oob as u16 {
            let s = ROM_BASE + i;
            print_profile(
                &snap,
                s,
                &format!("ROM profile {i} (sector 0x{s:04X})"),
                nbuttons,
                d.has_g_shift(),
                current,
            );
        }
    }
    Ok(())
}

fn print_profile(
    snap: &Snapshot,
    sector: u16,
    title: &str,
    nbuttons: usize,
    gshift: bool,
    current: Option<u16>,
) {
    let active = if current == Some(sector) {
        "  [ACTIVE]"
    } else {
        ""
    };
    println!();
    println!("== {title}{active}");
    let Some(data) = snap.sector(sector) else {
        println!("   unreadable");
        return;
    };
    let crc = if sector >= ROM_BASE {
        "n/a (ROM sectors carry no CRC)"
    } else if crc_valid(data) {
        "ok"
    } else {
        "INVALID (firmware ignores this sector)"
    };
    let p = ProfileView::new(data);
    println!(
        "   name     {}",
        p.name().unwrap_or_else(|| "(default)".into())
    );
    println!("   crc      {crc}");
    println!(
        "   rate     {} Hz, DPI {:?} (default index {})",
        p.report_rate_hz(),
        p.dpis(),
        p.default_dpi_index()
    );
    for i in 0..nbuttons {
        let main = p.button(i).describe();
        if gshift {
            println!(
                "   button {:>2}  {:<28} G-shift: {}",
                i + 1,
                main,
                p.gshift_button(i).describe()
            );
        } else {
            println!("   button {:>2}  {}", i + 1, main);
        }
    }
}
