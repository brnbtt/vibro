//! Turning a music app down while vibro plays its sound, and making sure it never stays that way.
//!
//! The app keeps playing, but too quietly to hear: at a ten-thousandth of its volume. That's still
//! plenty for a perfect recording. It's done with the volume of the app's channels, which Windows
//! has no slider for, so the one in the volume mixer stays where it is and keeps working.
//!
//! Windows remembers that volume, even after the app or the PC was restarted. So vibro has to be
//! able to clean up after itself whatever happened. The exact number is how it recognises its own
//! doing: [`repair`] only ever touches a volume whose loudest channel is exactly [`LOWERED`].

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

use windows::Win32::Media::Audio::{
    AudioSessionState, AudioSessionStateActive, AudioSessionStateExpired, IAudioSessionControl2, IAudioSessionManager2,
    IChannelAudioVolume,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoTaskMemFree};
use windows::core::{Interface, Result};
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, RegType};

use crate::audio::{self, Stream};
use crate::line::Song;
use crate::win;

/// The volume of an app that vibro plays the sound of.
pub const LOWERED: f32 = 1e-4;

/// vibro is crashing, so nothing may be turned down anymore.
static CRASHING: AtomicBool = AtomicBool::new(false);

/// Where Windows remembers the volume of apps.
const STORE: &str = r"Software\Microsoft\Internet Explorer\LowRegistry\Audio\PolicyConfig\PropertyStore";
/// The part of it about sessions, and the value in there with the volume of each channel.
const SESSION: &str = "{219ED5A0-9CBF-4F3A-B927-37C9E5C5F14F}";
const CHANNELS: &str = "4";
/// What comes before the channels in there.
const HEADER: usize = 24;

/// Apps that do nothing but play music, by the name of their exe. Never a browser: turning that down
/// would delay videos and calls too.
///
/// (exe in lowercase, name to show)
pub const PLAYERS: &[(&str, &str)] = &[
    ("spotify.exe", "spotify"),
    ("tidal.exe", "tidal"),
    ("deezer.exe", "deezer"),
    ("applemusic.exe", "apple music"),
    ("itunes.exe", "itunes"),
    ("amazon music.exe", "amazon music"),
    ("qobuz.exe", "qobuz"),
    ("cider.exe", "cider"),
    ("youtube music.exe", "youtube music"),
    ("plexamp.exe", "plexamp"),
    ("foobar2000.exe", "foobar2000"),
    ("musicbee.exe", "musicbee"),
    ("aimp.exe", "aimp"),
    ("winamp.exe", "winamp"),
    ("strawberry.exe", "strawberry"),
];

// ---------------------------------------------------------------------------------------------
// The volume of channels
// ---------------------------------------------------------------------------------------------

fn loudest(channels: &[f32]) -> f32 {
    channels.iter().copied().fold(0.0, f32::max)
}

/// The same balance, as loud as `level`.
fn scaled(channels: &[f32], level: f32) -> Vec<f32> {
    let top = loudest(channels);
    channels.iter().map(|&v| if v == top { level } else { v / top * level }).collect()
}

/// Whether vibro did this.
fn is_lowered(channels: &[f32]) -> bool {
    loudest(channels) == LOWERED
}

/// One app on one device.
struct Session {
    /// Windows hands out a new object every time, so this is how to recognise it.
    id: String,
    pid: u32,
    device: String,
    control: IAudioSessionControl2,
}

impl Session {
    fn state(&self) -> AudioSessionState {
        // SAFETY: plain COM call.
        unsafe { self.control.GetState() }.unwrap_or(AudioSessionStateExpired)
    }

    fn channels(&self) -> Result<Vec<f32>> {
        // SAFETY: plain COM calls.
        unsafe {
            let volume: IChannelAudioVolume = self.control.cast()?;
            (0..volume.GetChannelCount()?).map(|i| volume.GetChannelVolume(i)).collect()
        }
    }

    fn set_channels(&self, channels: &[f32]) -> Result<()> {
        // SAFETY: plain COM calls; no event context is needed.
        unsafe { self.control.cast::<IChannelAudioVolume>()?.SetAllVolumes(channels, std::ptr::null()) }
    }
}

/// Every app on every device, or on every one but the controller.
fn sessions(with_controller: bool) -> Vec<Session> {
    let mut all = Vec::new();
    for (device, _) in audio::playback_devices().unwrap_or_default().iter().filter(|(_, pad)| with_controller || !pad) {
        let Some(id) = audio::id_of(device) else { continue };
        // One that's just closing shouldn't keep the others from being found.
        // SAFETY: plain COM calls.
        let _ = unsafe {
            (|| {
                let list = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None)?.GetSessionEnumerator()?;
                for i in 0..list.GetCount()? {
                    let Ok(control) = list.GetSession(i).and_then(|s| s.cast::<IAudioSessionControl2>()) else {
                        continue;
                    };
                    let Ok(pid) = control.GetProcessId() else { continue };
                    let Ok(name) = control.GetSessionInstanceIdentifier() else { continue };
                    let session = name.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(name.0.cast()));
                    all.push(Session { id: session, pid, device: id.clone(), control });
                }
                Ok::<_, windows::core::Error>(())
            })()
        };
    }
    all
}

// ---------------------------------------------------------------------------------------------
// The music app
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct Player {
    /// Which of the known ones.
    pub which: usize,
    /// The process that started all its others.
    pub pid: u32,
    /// Where it plays.
    pub device: String,
}

/// The music app, and whether it's playing. If there are more, one that's playing goes first, and
/// then the one that was used already.
pub fn find_player(names: &[(&str, &str)], current: Option<&Player>) -> Option<(Player, bool)> {
    let known = win::processes(|name| names.iter().any(|(exe, _)| *exe == name));
    if known.is_empty() {
        return None;
    }
    let player = |s: &Session| {
        let name = &known.get(&s.pid)?.name;
        let which = names.iter().position(|(exe, _)| exe == name)?;
        Some(Player { which, pid: win::root(&known, s.pid), device: s.device.clone() })
    };
    sessions(false)
        .iter()
        .filter_map(|s| Some((player(s)?, s.state())))
        .filter(|(_, state)| *state != AudioSessionStateExpired)
        .map(|(player, state)| (player, state == AudioSessionStateActive))
        .max_by_key(|(player, active)| (*active, Some(player) == current))
}

/// Turns the app down as long as it's playing through `song`. Dropping it brings the app back.
pub fn hold_down(names: &'static [(&str, &str)], player: Player, song: Arc<Song>) -> Stream {
    Stream::spawn("volume", move |stop| {
        let mut held = Held { song, sessions: Vec::new(), gain: 0.0 };
        let mut looked = None::<Instant>;
        while !stop.load(Relaxed) {
            // While crashing, someone else brings the app back.
            if !CRASHING.load(Relaxed) {
                if !held.song.is_flowing() {
                    // Never leave it turned down while nobody plays its sound.
                    held.let_go();
                    looked = None;
                } else if looked.is_none_or(|t| t.elapsed() > Duration::from_millis(250)) {
                    looked = Some(Instant::now());
                    let known = win::processes(|name| name == names[player.which].0);
                    let ours = |s: &Session| known.contains_key(&s.pid) && win::root(&known, s.pid) == player.pid;
                    held.take(sessions(false).into_iter().filter(ours));
                }
                held.check();
            }
            std::thread::sleep(Duration::from_millis(8));
        }
        Ok(())
    })
}

/// What was turned down, with the channels as they were.
struct Held {
    song: Arc<Song>,
    sessions: Vec<(Session, Vec<f32>)>,
    gain: f32,
}

impl Held {
    fn take(&mut self, found: impl Iterator<Item = Session>) {
        for session in found {
            if self.sessions.iter().any(|(s, _)| s.id == session.id) {
                continue;
            }
            let Ok(now) = session.channels() else { continue };
            // An app at zero is silent anyway.
            if loudest(&now) > 0.0 && session.state() != AudioSessionStateExpired {
                // Turned down already? Then that's left from last time, and it was at 100% before.
                let before = if is_lowered(&now) { scaled(&now, 1.0) } else { now };
                self.sessions.push((session, before));
            }
        }
    }

    /// Makes sure everything is still turned down. Something new or changed is loud, so then the
    /// sound is held back until that's over.
    fn check(&mut self) {
        self.sessions.retain(|(s, _)| s.state() != AudioSessionStateExpired);
        let mut changed = false;
        for (session, before) in &self.sessions {
            if session.channels().is_ok_and(|now| !is_lowered(&now)) {
                changed |= session.set_channels(&scaled(before, LOWERED)).is_ok();
            }
        }
        // All at 100%, normally. If not, the lowest is the safe choice.
        let lowest = self.sessions.iter().map(|(_, before)| loudest(before)).fold(f32::INFINITY, f32::min);
        let gain = if lowest.is_finite() { lowest / LOWERED } else { 0.0 };
        if changed || gain != self.gain {
            self.song.set_gain(gain);
            self.gain = gain;
        }
    }

    fn let_go(&mut self) {
        for (session, before) in self.sessions.drain(..) {
            for _ in 0..3 {
                if session.set_channels(&before).is_ok() && session.channels().is_ok_and(|now| !is_lowered(&now)) {
                    break;
                }
            }
        }
        if self.gain != 0.0 {
            self.song.set_gain(0.0);
            self.gain = 0.0;
        }
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        if !self.sessions.is_empty() {
            // First let what vibro plays fade out, so nothing is heard twice.
            self.song.close();
            std::thread::sleep(Duration::from_millis(40));
        }
        self.let_go();
    }
}

// ---------------------------------------------------------------------------------------------
// Cleaning up
// ---------------------------------------------------------------------------------------------

/// Brings back every app that vibro turned down and didn't bring back itself: because it crashed,
/// or because the app was closed first. Returns how many there were. Not while an app is held down!
pub fn repair() -> usize {
    let mut repaired = 0;
    for session in sessions(true) {
        if let Ok(channels) = session.channels()
            && is_lowered(&channels)
            && session.set_channels(&scaled(&channels, 1.0)).is_ok()
        {
            repaired += 1;
        }
    }
    repaired + RegKey::predef(HKEY_CURRENT_USER).open_subkey(STORE).map_or(0, |store| repair_closed(&store))
}

/// The same for apps that aren't running, in what Windows remembers.
fn repair_closed(store: &RegKey) -> usize {
    let mut repaired = 0;
    for key in store.enum_keys().flatten() {
        let Ok(app) = store.open_subkey_with_flags(format!(r"{key}\{SESSION}"), KEY_READ) else { continue };
        let Ok(value) = app.get_raw_value(CHANNELS) else { continue };
        let channels = channels_in(&value.bytes);
        if value.vtype != RegType::REG_BINARY || !is_lowered(&channels) {
            continue;
        }
        // Without it, Windows starts the app at 100%. The balance is all there is to lose, and only
        // special tools can even change that.
        let writable = store.open_subkey_with_flags(format!(r"{key}\{SESSION}"), KEY_READ | KEY_WRITE);
        repaired += writable.and_then(|app| app.delete_value(CHANNELS)).is_ok() as usize;
    }
    repaired
}

fn channels_in(value: &[u8]) -> Vec<f32> {
    value.get(HEADER..).unwrap_or_default().as_chunks::<4>().0.iter().map(|v| f32::from_le_bytes(*v)).collect()
}

/// The same, from a thread that can be in any state.
pub fn repair_from_anywhere() {
    if cfg!(feature = "demo") {
        return;
    }
    let _ = std::thread::spawn(|| {
        audio::init_thread();
        repair();
    })
    .join();
}

/// A crash of the agent mustn't leave the music silent until it runs again.
pub fn repair_on_panic() {
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        CRASHING.store(true, Relaxed);
        std::thread::sleep(Duration::from_millis(50));
        repair_from_anywhere();
        usual(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use winreg::RegValue;

    #[test]
    fn turning_down_keeps_the_balance_and_can_be_recognised() {
        for before in [vec![1.0, 1.0], vec![0.37, 1.0], vec![0.123], vec![0.5, 0.25, 0.0, 0.5]] {
            let down = scaled(&before, LOWERED);
            assert!(is_lowered(&down) && !is_lowered(&before));
            for (was, is) in before.iter().zip(scaled(&down, loudest(&before))) {
                assert!((was - is).abs() < 1e-6, "{before:?} came back as {is}");
            }
        }
        // Low, but not vibro's doing.
        for other in [&[0.0, 0.0][..], &[2e-4, 1e-4], &[1.1e-4, 0.0], &[]] {
            assert!(!is_lowered(other));
        }
    }

    #[test]
    fn only_vibros_own_leftovers_are_repaired() {
        let test = format!(r"Software\vibro.test.{}", std::process::id());
        let (store, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(&test).unwrap();
        let add = |name: &str, channels: &[f32]| {
            let mut bytes = vec![4u8, 0x20, 0, 0, 0, 0, 0, 0];
            bytes.resize(HEADER, 0);
            bytes.extend(channels.iter().flat_map(|v| v.to_le_bytes()));
            let (app, _) = store.create_subkey(format!(r"{name}\{SESSION}")).unwrap();
            app.set_raw_value(CHANNELS, &RegValue { bytes: bytes.into(), vtype: RegType::REG_BINARY }).unwrap();
            app.set_value("3", &"the volume slider").unwrap();
        };
        add("left down", &[LOWERED, LOWERED]);
        add("left down with balance", &[LOWERED, LOWERED / 2.0]);
        add("full", &[1.0, 1.0]);
        add("quiet on purpose", &[2e-4, 1e-4]);
        add("silent", &[0.0, 0.0]);
        store.create_subkey("something else").unwrap();

        assert_eq!(repair_closed(&store), 2);
        assert_eq!(repair_closed(&store), 0);
        let has = |name: &str, value: &str| {
            store.open_subkey(format!(r"{name}\{SESSION}")).unwrap().get_raw_value(value).is_ok()
        };
        assert!(!has("left down", CHANNELS) && !has("left down with balance", CHANNELS));
        assert!(has("left down", "3"), "the slider stays");
        assert!(["full", "quiet on purpose", "silent"].iter().all(|name| has(name, CHANNELS)));
        RegKey::predef(HKEY_CURRENT_USER).delete_subkey_all(&test).unwrap();
    }
}
