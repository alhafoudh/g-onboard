# g-onboard

A small macOS CLI that reads and rewrites the on-board button bindings of Logitech G
mice (HID++ 2.0 feature `0x8100`, Onboard Profiles), without G HUB.

The main use: make every button send a plain "mouse button N" in every on-board
profile, so the mouse is neutral and button mapping happens in software
(SteerMouse, Keyboard Maestro, BetterTouchTool, ...). Without this, a profile saved
by G HUB can make a button send a keyboard shortcut straight from the hardware, which
no macOS remapper can see or change.

Tested on a G502 HERO (046D:C08B). It should work on any Logitech mouse with feature
0x8100 and memory model 0x01, but only the G502 HERO has been tried.

## Install

Download the universal macOS binary from the
[releases](https://github.com/alhafoudh/g-onboard/releases), or build from source:

```sh
cargo install --git https://github.com/alhafoudh/g-onboard
```

A binary downloaded with a browser is quarantined by macOS. Clear that with
`xattr -d com.apple.quarantine ./g-onboard`.

The terminal app needs **Input Monitoring** permission (System Settings > Privacy &
Security) to open the mouse and for `watch`.

## Usage

```sh
g-onboard list                      # Logitech HID++ interfaces found
g-onboard info                      # device, profile format, slots, active profile
g-onboard dump -o backup.bin        # back up the on-board profile memory
g-onboard show                      # what each button sends, per slot
g-onboard show --file backup.bin    # same, from a backup

g-onboard neutralize --dry-run      # preview
g-onboard neutralize                # all buttons -> mouse button N, every slot
g-onboard neutralize --buttons 4-11 # only some buttons
g-onboard restore backup.bin        # write a backup back

g-onboard mode [onboard|host]       # show or switch the profile mode
```

Debugging the button chain (macOS):

```sh
g-onboard doctor        # mouse mode + bindings, SteerMouse Manager, its HID connection and event tap
g-onboard doctor --fix  # also restart SteerMouse Manager if needed
g-onboard taps          # which processes can see or rewrite mouse buttons and keys
g-onboard watch         # live: each extra mouse button / shortcut and the process that sent it
```

## Safety

- Only the 4-byte button entries of the user profile sectors are changed, and the
  sector CRC is recomputed. DPI, report rate, LEDs, names and the G-shift table stay
  as they are.
- ROM (factory) profiles and firmware are never written.
- Every write is read back and compared. `neutralize` and `restore` save a backup
  of the current state to `backups/` before writing.
- If a user sector ends up with a bad CRC, the firmware falls back to the ROM profile.

Writing to device memory is still at your own risk.

## SteerMouse note

SteerMouse runs its actions in a separate helper, `SteerMouse Manager.app`
(`/Applications/SteerMouse.app/Contents/Library/LoginItems/`). That helper needs its
own Input Monitoring and Accessibility entries. With only `SteerMouse.app` allowed,
the settings window highlights the buttons but no action runs. `g-onboard doctor`
checks this.

## How it works

HID++ 2.0 over the vendor HID interface (usage page `0xFF00`) through
[hidapi](https://github.com/libusb/hidapi). The profile directory is sector `0x0000`,
user profiles are sectors `0x0001..`, ROM profiles are `0x0101..`. Button bindings are
16 x 4 bytes at offset `0x20` of a profile sector, and the sector ends with a
CRC-CCITT (`0xFFFF` seed, big endian).

The protocol details follow [libratbag](https://github.com/libratbag/libratbag)
(MIT), `src/hidpp20.c`.

## License

MIT
