# Rabit for macOS (Apple Silicon)

A native macOS build of Rabit lives alongside the original Windows app in this
repository. All macOS-specific code is compiled only on macOS
(`#[cfg(target_os = "macos")]`), so Windows builds are unchanged — the only
shared addition is the **Logic Dark** colour theme, available as an extra
built-in theme on every platform.

## What's different on macOS

- **Native window & menu bar** — standard traffic-light window controls, a unified
  title bar, and every command in the macOS menu bar with ⌘ shortcuts
  (Undo/Redo ⌘Z / ⇧⌘Z, Settings ⌘, , Play / Play All / Stop ⇧⌘↩ / ⌘↩ / ⌘.).
  Optionally, **View ▸ Show Menus in Window** (or Settings ▸ General) also shows
  File … Help in a strip under the title bar.
- **Built-in sound** — plays through Apple's General MIDI synth (DLS Synth) out of
  the box. Any CoreMIDI destination (IAC Driver, hardware port, software
  instrument) can be chosen in Settings ▸ Playback. rSynth is not used on macOS.
- **Finder integration** — `.tbt` files open in Rabit from Finder, whether or not
  the app is already running.
- **Logic Pro–style look** — SF Pro / SF Mono system fonts, the Logic Dark theme
  by default, a centred transport with an LCD bar/tempo display, and Mac-style
  checkboxes and radio buttons.
- **Settings location** — `~/Library/Application Support/Rabit/`.

## Building

Requirements: macOS 26 or newer on Apple Silicon, [Rust](https://rustup.rs/),
and the Xcode Command Line Tools (`xcode-select --install`).

```zsh
macos/bundle.sh            # builds target/release/Rabit.app (arm64, ad-hoc signed)
macos/bundle.sh --install  # same, then copies it to /Applications
```

For quick debug runs: `cargo run -- path/to/song.tbt`.

The app is ad-hoc signed for the Mac it was built on. To share it, sign it with
your own Developer ID (change the `codesign` identity in `bundle.sh`).

## macOS files

| Path | Purpose |
| --- | --- |
| `macos/bundle.sh` | Builds `Rabit.app` (icon, Info.plist, signing) |
| `macos/Info.plist` | Bundle metadata and the `.tbt` document type |
| `macos/USER_GUIDE.html` | macOS edition of the user guide (Help ▸ Rabit User Guide) |
| `src/apple_synth.rs` | Built-in General MIDI via Apple's DLS synth Audio Unit |
| `src/macos.rs` | Finder open-document Apple Events, pasteboard |
| `src/ui/mac_menu.rs` | Native menu bar, optional in-window menu strip |
| `src/ui/widgets.rs` | Mac-style checkbox and radio controls |
