# How vibro works

The technical side of [vibro](../README.md): how sound becomes something to feel, how music stays in
sync, how the music app gets its volume back, the command line and how to build it.

- [The motors](#the-motors)
- [Hearing the game](#hearing-the-game)
- [From sound to feel](#from-sound-to-feel)
- [Music in sync](#music-in-sync)
- [The music app's volume](#the-music-apps-volume)
- [The window](#the-window)
- [Install details](#install-details)
- [Command line](#command-line)
- [Building](#building)

## The motors

Over USB, a DualSense is also a sound device with four channels at 48 kHz. The first two are for
its speaker and headphone jack. The other two are its left and right motors, which play whatever wave they
are sent. Measured with the controller's own motion sensor, they shake hardest near 60 Hz and barely
move at 30 Hz.

vibro opens that device for itself, in steps of about 3 ms, because Windows' mixer would add more
delay. If Windows doesn't allow that, it goes through the mixer after all.

Any app that sends old-style rumble mutes these detailed haptics. While something plays, vibro keeps
switching them back on, and leaves the lights and triggers alone.

## Hearing the game

Windows can record a single app, but over 30 ms late. A recording of the speakers is early, but has
every app in it. So for a game vibro uses both: the speakers, and the exact recording only while
another app makes a sound.

| Measured from Windows playing a sound to the controller moving | |
| --- | --- |
| Only the game makes a sound | about 60 ms |
| Another app does too | about 100 ms |
| Of that, inside the controller itself | about 45 ms |

Nothing is recorded to disk, and streams are only open while there's something to feel, so vibro
doesn't keep the PC from going to sleep.

## From sound to feel

**Games** are felt as they are. The sound is split into bands, and each is divided into what just hit
and what is still going. Everything is then moved to where the motors are strong: hits become a deep
thump, long low sounds a rumble, and sharp high edges short ticks. How loud the game usually is gets
tracked slowly, so its volume slider doesn't change the feel, and one big slam doesn't turn down
everything after it.

**Music** is taken apart instead, and each part gets a feel that can't be mistaken for another:

| In the song | In your hands |
| --- | --- |
| Kick drum | a deep, round thump |
| Snare and clap | a short, rough crack |
| Hi-hats and cymbals | a tiny tick |
| Bassline | a smooth hum that follows the notes up and down |
| Voices and melody | a soft flutter |
| A build-up | a pulse that gets faster and stronger, and one long boom when the bass drops |

This looks 40 ms ahead: a hit is recognised by how it goes on, and still starts exactly on time.

## Music in sync

The motors always need a moment, so sound that plays right away is ahead of them. In music mode it
waits instead:

1. vibro records the music app and turns it down.
2. The song goes into a line, together with what should be felt.
3. The speakers read one and the motors the other, each as early as it needs to be to arrive at the same
   time. Where both really are is read from the clocks of the two devices.

Windows can't know how late headphones are heard, so vibro guesses: 200 ms for Bluetooth, 25 ms for
other wireless ones, and nothing for the rest. The **sync** slider corrects that.

## The music app's volume

The app keeps playing, but at a ten-thousandth of its volume: too quiet to hear, and still plenty for a
clean recording. vibro uses the volume of the app's channels, which Windows has no slider for, so the
one in the volume mixer stays where it is and keeps working.

Windows remembers that volume, even after the app was closed. So vibro cleans up after itself: when it
starts, when it stops, and after a music app was closed. The exact number is how it recognises its own
doing. A volume with any other value is never touched.

If vibro is killed while music plays, the music stays silent until vibro runs again. That's when it
notices, and brings it back.

## The window

Every slider is a string that shows what the motors do right now. Nothing is drawn while nobody can see
it. Everything can be reached with the keyboard, and if Windows' **Animation effects** are off, nothing
moves by itself.

The recording in the README was made with the real window and made-up sound levels.

## Install details

Everything lives in `%LOCALAPPDATA%\Programs\vibro`, settings included. Besides that there's a Start
menu entry, an entry in Windows' list of installed apps, and one to start with Windows if you want that.

| File | What it does |
| --- | --- |
| `engine.rs` | Splits a game's sound into hits, rumble and detail. |
| `music.rs` | Finds the kicks, snares, hi-hats, bassline and melody in music. |
| `audio.rs` | Records the speakers or one app, and plays to the motors. |
| `ring.rs`, `line.rs` | Where sound waits for its turn: as short as possible for games, just long enough for music. |
| `volume.rs` | Turns the music app down while vibro plays it, and brings it back. |
| `pad.rs` | Keeps the detailed haptics switched on. |
| `haptics.rs` | Ties those together, and reconnects when the game or the controller comes and goes. |
| `agent.rs`, `tray.rs`, `menu.rs` | The background part, its tray icon and the right-click menu. |
| `ui.rs`, `strings.rs`, `fold.rs`, `theme.rs`, `chrome.rs` | The window: what is in it, the strings, the folding sections, colors and movement, and its frame. |

## Command line

```
vibro [settings]              open the window
vibro agent                   run the background part
vibro install [--quiet]
vibro uninstall [--quiet]
```

## Building

You need [Rust](https://rustup.rs) and nothing else.

```
cargo build --release
cargo test --release
cargo run --release --example padtest     # needs a DualSense on USB; its motion sensor confirms it shakes
```

Pushing a tag like `v0.3.0` builds `vibro.exe` on GitHub and attaches it to a release.
