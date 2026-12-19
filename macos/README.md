# Developing Downstroke

Downstroke is a Mac-focused fork of [Rabit](https://github.com/Roph/Rabit). To keep
Rabit's updates easy to merge, its original code stays in place: Mac code sits beside it
behind `#[cfg(target_os = "macos")]`, and internal names such as the `rabit` crate and
`RabitApp` are unchanged. Only what people see is renamed.

## Building

```zsh
macos/bundle.sh            # builds target/release/Downstroke.app (arm64, ad-hoc signed)
macos/bundle.sh --install  # same, then copies it to /Applications
cargo run -- song.tbt      # quick debug run
```

`bundle.sh` signs ad hoc, which is fine on the Mac that built it. To share the app, run
`macos/release.sh`: it signs with a Developer ID certificate, has Apple notarize the app,
and writes `target/release/Downstroke-<version>-arm64.zip`. The one-time setup is
described at the top of that script.

## Versions

- `macos/VERSION` is Downstroke's version.
- `version` in `Cargo.toml` is the Rabit version it is based on, shown in the About panel.

Releases are made on a Mac, so the signing key never leaves it: run `macos/release.sh`, then
attach the zip to a GitHub release tagged `downstroke-v<version>`.

## Merging a Rabit release

```zsh
git fetch https://github.com/Roph/Rabit.git tag v1.2.0   # the release to merge
git merge v1.2.0
```

Then check these by hand:

- **Control bar** - the Mac control bar in `src/ui/mod.rs` is a separate copy of Rabit's
  toolbar. Changes to his don't reach it and won't conflict, so carry them over.
- **New text** - look for "Rabit", "rSynth", "Windows" and "Ctrl" in anything new on screen.
- **New checkboxes and radio buttons** - use `checkbox(ui, …)` and `radio_value(ui, …)`
  from `src/ui/widgets.rs`.
- **New themes or theme fields** - give Logic Dark (`src/theme.rs`) a value for each.
- **New instrument icons** - macOS has no font for some emoji; see `instrument_icons` in
  `src/model.rs`.
- **`README.md` and `.github/workflows`** - keep Downstroke's versions.
- **`USER_GUIDE.html`** - copy changes into `macos/USER_GUIDE.html`.

## Mac files

| Path | Purpose |
| --- | --- |
| `macos/bundle.sh` | Builds `Downstroke.app` |
| `macos/release.sh` | Builds, signs, notarizes and zips the app for distribution |
| `macos/Info.plist` | App details and the `.tbt` document type |
| `macos/icon/` | App icon; `build-icon.sh` recompiles it (needs the full Xcode) |
| `macos/screenshots/`, `macos/USER_GUIDE.html` | README and user guide |
| `src/apple_synth.rs` | Built-in sound through Apple's DLS synth |
| `src/macos.rs` | Opening files from Finder, clipboard |
| `src/ui/mac_menu.rs` | Menu bar and the optional in-window menus |
| `src/ui/widgets.rs` | Mac-style checkboxes and radio buttons |
