<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="macos/icon/dark.png">
    <img src="macos/icon/light.png" width="200" alt="Downstroke app icon">
  </picture>
</p>

<h1 align="center">Downstroke</h1>

<p align="center">A guitar tab editor and player made for the Mac.</p>

**Downstroke is a Mac-focused fork of [Rabit](https://github.com/Roph/Rabit) by [Roph](https://github.com/Roph)**, a modern tab editor with full [TabIt](https://www.tabit.net/) compatibility. The editor, the `.tbt` support, the MIDI import and most of the features below are Roph's work. Downstroke gives them a native Mac app: a Logic Pro-inspired interface, a real menu bar, Mac shortcuts, and sound that works as soon as you open it.

It is maintained independently by Barish Rocco Madanoglu, and picks up new features from Rabit as they are released. Please report Downstroke problems here, not to the Rabit project.

<p align="center"><img src="macos/screenshots/main-workspace.png" width="1280" alt="Downstroke's main window playing a song"></p>

## Made for the Mac

- **Sound out of the box** - Plays through Apple's built-in General MIDI synth, so there is nothing else to install. You can also send MIDI to any CoreMIDI device, such as the IAC Driver, a hardware port or another app.
- **Logic Pro-inspired look** - A centred transport with a bar and tempo display, Apple's system fonts, Mac-style controls and the Logic Dark theme.
- **Native menu bar and shortcuts** - Every command is in the menu bar with the ⌘ shortcuts you'd expect, and TabIt's own shortcuts work on ⌃. If you'd rather have the menus inside the window, turn on **View ▸ Show Menus in Window**.
- **Works with Finder** - Double-click a `.tbt` file, or drop it on the window or the Dock icon, to open it in a new tab. Drop a MIDI file on the window to import it.
- **Apple Silicon and Metal** - Runs natively, with no translation layer. The app icon follows your light or dark appearance.

- **Delay** - Add tempo-synced or millisecond repeats to any track, with feedback, mix and ping pong. No more duplicate tracks.
- **Real windows** - Settings and every other dialog open in their own Mac window that you can move anywhere.

## Features from Rabit

- **Full TabIt (`.tbt`) compatibility** - Reads and writes files that still open in the original TabIt.
- **MIDI import** - Turn a MIDI file into a new song, or add chosen tracks to the song you have open. It works out playable strings and frets for you, keeps hand movement and ringing strings in mind, can merge duplicate tracks and drums, adds soft notes and triplets where they fit, and tells you if a note had to be dropped.
- **MusicXML export** - Take a song to notation apps as tablature or standard notation, with a clef chosen for each track.
- **Merge tracks** - Combine two or more tracks into one, such as the left and right hands of a piano part. It works out playable strings and frets the same way MIDI import does.
- **Skills** - Run ready-made changes on a selection, a track or the whole song: fit notes to a range, snap to a scale, pull out the melody or bassline, thin out chords and more. You can add your own as small JSON files.
- **Quick note changes** - Raise or lower a note or a whole selection by one fret or one octave.
- **Up to 8 strings** - Tracks can have 8 strings, and still open, play and save in TabIt.
- **Smart copy and paste** - Paste between tracks with different tunings or string counts and keep the same pitches.
- **Fades and slides** - Write volume, pan, modulation, reverb, chorus or pitch bend changes across a selection, with linear, accelerating or decelerating curves.
- **Sections and song details** - Mark the intro, verse and chorus on the ruler, and add a genre, year or decimal tempo. Songs still open in TabIt.
- **Volume and expression** - Automate track volume and expression separately from how hard notes are struck.
- **Tabs** - Keep several songs open and reorder them like browser tabs.
- **Track controls** - Headers stay in view as you scroll. Mute, solo or collapse any track.
- **Themes** - Change every colour, and share themes as small files.
- **Quicker settings** - Search the instrument lists as you type, see tunings with flats like TabIt, set how long note previews play, and preview ASCII tab exports in a window you can resize.
- **Repeats like TabIt** - Open and close repeats sit at the start and end of the bar you're in, show a tick in the Create menu, and the same shortcut removes them.

## More screenshots

Several songs open at once:

<p align="center"><img src="macos/screenshots/multi-tab-bar.png" width="800" alt="Tab bar with four songs open"></p>

Alternate-time regions show their ratio on the track:

<p align="center"><img src="macos/screenshots/alternate-time-region.png" width="800" alt="A 3:2 triplet region on a track"></p>

All track effects in one place:

<p align="center"><img src="macos/screenshots/track-effects.png" width="742" alt="Track effects dialog"></p>

Fades and slides, with a choice of curves:

<p align="center"><img src="macos/screenshots/fade-slide-effect.png" width="462" alt="Fade and slide dialog"></p>

Tunings, with options for notes already on the track:

<p align="center"><img src="macos/screenshots/track-properties.png" width="502" alt="Track tuning settings"></p>

Themes you can edit and share:

<p align="center"><img src="macos/screenshots/options-themes-songs.png" width="824" alt="Theme settings and About panel"></p>

## Download

Get the latest version from the [Releases page](https://github.com/heyitsbarish/Downstroke/releases/latest). Unzip it and drag Downstroke to your Applications folder. It needs a Mac with Apple Silicon and macOS 26 or newer, and it is signed and notarized by Apple.

## Build it yourself

You need a Mac with Apple Silicon, macOS 26 or newer, [Rust](https://rustup.rs/) and Apple's command line tools (`xcode-select --install`).

```zsh
git clone https://github.com/heyitsbarish/Downstroke.git
cd Downstroke
macos/bundle.sh --install
```

This builds Downstroke and copies it to your Applications folder. Leave off `--install` to only build `target/release/Downstroke.app`.

Coming from the Mac version of Rabit? Your settings, themes and tunings are copied over the first time you open Downstroke.

More detail for developers is in [`macos/README.md`](macos/README.md). The [user guide](macos/USER_GUIDE.html) is also in the app under **Help ▸ Downstroke User Guide**.

## Where your settings live

`~/Library/Application Support/Downstroke/`

- `options.json` - editor, playback and MIDI preferences
- `themes/` - one file per colour theme
- `tuning/` - your saved tunings
- `skills/` - your own skills

## Credits

- [Rabit](https://github.com/Roph/Rabit), the original app, by [Roph](https://github.com/Roph).
- [TabIt](https://www.tabit.net/), the program that started it all. Community tabs are at [tabarea.net](https://tabarea.net/).
- [Brenton Bostick](https://github.com/bostick/tabit-file-format), for research into the `.tbt` file format.
- Downstroke by Barish Rocco Madanoglu.

Downstroke and Rabit are both available under the [MIT License](LICENSE). Downstroke is not affiliated with Apple, TabIt or the Rabit project.
