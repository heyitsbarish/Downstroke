<p align="center">
  <img src="https://raw.githubusercontent.com/Roph/Rabit/refs/heads/main/assets/logo.png" width="280px" alt="Rabit Logo" />
</p>

# Rabit v1.0.1 - [Download latest](https://github.com/Roph/Rabit/releases/latest)

**Rabit** is a modern guitar tab editor/player, inspired by and with full [TabIt](https://www.tabit.net/) compatibility. It adds the features I always wanted from TabIt like automatic slide/fade effect creation (SuperTabit), intelligent MIDI import with auto string/fret placement, and a tabbed UI.

![Rabit Main Workspace](screenshots/main-workspace.png)

---

## Main Features

- **Full TabIt (`.tbt`) Compatibility** - Reads and writes `.tbt` files that remain compatible with the original TabIt. Some exciting extensions to the format are planned, but comptaibility will never be broken.
- **MIDI import** - Import regular MIDI files, either as a whole new song or pick and choose tracks from a MIDI to add to your existing Rabit song - either replacing tracks, adding as new ones, or even appending in-place.
- - **Smart Tab writing algorithm** - Rabit will scan your imported midi and try to write the most faithful guitarist finger and fret-accurate tab from its notes for you. If you don't care about it being playable IRL and just want the raw notes or to write MIDI songs, this algorithm can be customised with looser restrictions that near-guarantee successful input. If a note is ever dropped or breaks fret boundaries, you are told where and why.
- **Smart Cross-Track Copy & Paste** - When pasting between tracks with different string counts or tunings, Rabit offers to retarget notes to preserve sounding pitches or replicate TabIt's raw paste behaviour.
- **Fade/Slide Controller Automation** - SuperTabit, right inside Rabit! Smoothly write a range of Volume, Pan, Modulation, Reverb, Chorus, or Pitch Bend markers across a selection. *But additionally*, you can increase the resolution (places an alternate time region and fills it) and choose a plain linear or a logarithmic accelerating or decelerating curve ♥.
- **Tabbed UI** - Open multiple songs simultaneously and flick between them, reorder them, close them etc just as you would with web browser tabs.
- **Extra info, but less info, or more info?** - Tracks receive sticky headers that scroll with you; no more scrolling back to the beginning or checking properties to remember what's what. Tracks can also be individually soloed or muted. Hide the top/bottom text lines to save space, or collapse tracks entirely to fit more useful tracks on screen. Zoom is also supported, as is customisable horizontal padding. 
- **Native macOS app** - Runs natively on Apple Silicon with a Logic Pro–style interface, the macOS menu bar with ⌘ shortcuts, Finder integration for `.tbt` files, and built-in General MIDI playback through the Apple DLS Synth (or any CoreMIDI destination).

## More Screenshots
<p align="center">


Some sample .tbt songs are embedded to get you started:
<br><img width="551" height="468" alt="image" src="https://github.com/user-attachments/assets/6523196b-8032-48d8-ac6f-fd989398e645" />

The MIDI import algorithm can be tweaked:
<br><img width="552" height="386" alt="image" src="https://github.com/user-attachments/assets/e92e069b-4426-4426-bfd4-ea4ee2f9cf77" />

Remap notes for pastes between incompatible tracks:
<br><img width="459" height="133" alt="image" src="https://github.com/user-attachments/assets/fdb60ddb-dede-4e94-88c5-7fe801473317" />

Alternate Time Regions display their ratios right on tracks:
<br><img width="343" height="148" alt="alternate-time-region" src="https://github.com/user-attachments/assets/71f1fd95-52b4-4bfe-a5a4-c6cd59633fdb" />

Track effects all show at once:
<br><img width="721" height="292" alt="track-effects" src="https://github.com/user-attachments/assets/c0b1166c-c097-47aa-8538-0abe327c6cea" />

Full theme support, in a shareable format:
<br><img width="835" height="494" alt="options-themes-songs" src="https://github.com/user-attachments/assets/238155b6-4426-46fc-9593-4e0dc0ddc347" />

Yes, a blinding TabIt inspired theme is included...
<br><img width="608" height="245" alt="multi-tab-bar" src="https://github.com/user-attachments/assets/187b6951-f7f0-463a-92ac-804811b2dcf1" />

SuperTabit, built in and enhanced.
<br><img width="459" height="251" alt="fade-slide-effect" src="https://github.com/user-attachments/assets/c490a4dc-bb1c-4fea-86c9-7410f98e5d59" />

</p>

---

## Build & Run on macOS (Apple Silicon)

### Prerequisites
- macOS 26 or newer on an Apple Silicon Mac
- [Rust & Cargo](https://rustup.rs/) (2021 edition) and the Xcode Command Line Tools (`xcode-select --install`)

### Building the app

```zsh
git clone https://github.com/roph/rabit.git
cd rabit
macos/bundle.sh            # builds target/release/Rabit.app (arm64, ad-hoc signed)
macos/bundle.sh --install  # same, then copies it to /Applications
```

For quick debug iterations you can run the bare binary (documents then arrive as command-line arguments rather than Finder events):

```zsh
cargo run -- path/to/song.tbt
```

The bundle is ad-hoc signed. If you copy it to another Mac, macOS may block it the first time: right-click it and choose **Open**, or sign it with your own Developer ID by changing the `codesign` identity in `macos/bundle.sh`.

### Bundling Sample `.tbt` Files (Optional)
Drop any `.tbt` files into `assets/tbt/` (nested subfolders supported) before compiling. `build.rs` automatically discovers and embeds them into the binary, making them clickable under **Help → Sample Songs…**.

---

## Project Structure & User Data

```text
rabit/
├── assets/
│   ├── logo.ico           # Windows icon (legacy)
│   ├── logo.png           # App icon source & About dialog artwork
│   └── tbt/               # Optional compile-time bundled sample .tbt songs
├── macos/
│   ├── Info.plist         # App bundle metadata & .tbt document type
│   └── bundle.sh          # Builds Rabit.app (icon, signing)
├── src/
│   ├── main.rs            # Window setup (native macOS chrome, Metal renderer), embedded assets
│   ├── ipc.rs             # Document-open plumbing & clipboard helper
│   ├── macos.rs           # Finder open-document Apple Events, pasteboard
│   ├── apple_synth.rs     # Built-in General MIDI via Apple's DLS synth Audio Unit
│   ├── model.rs           # Song/Track/BarLine structs, ATR math, GM lists & emojis
│   ├── tbt.rs             # .tbt binary reader/writer, MIDI & ASCII exporters
│   ├── midi.rs            # Playback engine, metronome, CoreMIDI (midir) & built-in synth output
│   ├── midi2tab.rs        # Standard MIDI (.mid) importer & cross-track pitch retargeting
│   ├── theme.rs           # Options, JSON themes & user tuning preset persistence
│   ├── editor.rs          # Undo/Redo, Fade/Slide FX, smart paste & MIDI song import
│   └── ui/
│       ├── mod.rs         # Title bar, Logic-style control bar, multi-tab strip & shortcuts
│       ├── mac_menu.rs    # Native macOS menu bar & command dispatch
│       ├── widgets.rs     # macOS-style checkbox & radio controls
│       ├── canvas.rs      # Tablature grid rendering, beat ticks & context menus
│       └── dialogs.rs     # Track Props/FX, MIDI Import, Fade/Slide, Options & modals
├── USER_GUIDE.html        # Detailed single-file HTML documentation
├── RBT_EXTENDED_SPEC.md   # Draft spec for .tbt comment-embedded extended data
├── rbt_ext.js             # JavaScript reference encoder/decoder for .tbt extensions
├── build.rs
└── Cargo.toml
```

User configuration and shareable presets live in `~/Library/Application Support/Rabit/`:
- `options.json` — Editor, playback, metronome, and MIDI preferences (`"debug": true` writes `.tbt` diagnostics to `debug\`)
- `themes/*.json` — Individual color theme files
- `tuning/*.json` — Custom and default tunings per instrument type

---

## Credits & Acknowledgements

- Built for [TabIt](https://www.tabit.net/) (`.tbt`) interoperability — community tabs available at [tabarea.net](https://tabarea.net/).
- `.tbt` binary format research thanks to [Brenton Bostick](https://github.com/bostick/tabit-file-format).
