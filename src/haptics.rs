//! Keeps game sound flowing to the motors, and reconnects by itself when the game or the
//! controller comes and goes.
//!
//! Windows can record a single app, but over 30 ms late. A recording of the speakers is early, but has
//! every app in it. So for a game vibro uses both: the speakers, and the exact recording only while
//! another app makes a sound.
//!
//! Music mode is different: there, vibro plays the sound of the music app itself, just late enough for
//! the motors to keep up. See [`crate::line`] and [`crate::volume`].
//!
//! Streams are only open while there's something to feel: an open stream keeps the PC from going
//! to sleep.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::audio::{self, Clock, Source, Stream, Tap};
use crate::dsp::RATE;
use crate::engine::{Engine, Mix};
use crate::line::Song;
use crate::pad::Pad;
use crate::ring::Ring;
use crate::state::State;
use crate::volume::{self, LOWERED};
use crate::{music, sounds, win};

const WORKING: Duration = Duration::from_millis(400);
const IDLE: Duration = Duration::from_secs(2);
/// How long the motors stay on after the last test sound, and "all pc sound" after the last sound.
const LINGER_TEST: Duration = Duration::from_secs(5);
const LINGER_SOUND: Duration = Duration::from_secs(30);
/// How long "all pc sound" uses the exact recording after sound on a second device.
const LINGER_ELSEWHERE: Duration = Duration::from_secs(60);

/// How long the music app stays turned down after it stopped, so a short pause changes nothing.
const LINGER_MUSIC: Duration = Duration::from_secs(60);
/// Windows can write down the volume of an app a while after it closed.
const LINGER_REPAIR: Duration = Duration::from_secs(10);
const REPAIR_EVERY: Duration = Duration::from_secs(30);

/// The two recordings.
const QUICK: usize = 0;
const EXACT: usize = 1;

#[derive(Clone, Copy, PartialEq)]
pub struct Setup {
    pub enabled: bool,
    /// Listen to the whole PC instead of just the game.
    pub everything: bool,
    pub mix: Mix,
    /// Music mode, if it's on.
    pub music: Option<Music>,
}

#[derive(Clone, Copy, PartialEq)]
pub struct Music {
    pub mix: music::Mix,
    /// How much later than the sound to feel it, in ms.
    pub sync: i32,
}

/// What turns a test sound into something to feel.
enum Feel {
    Game(Engine),
    Music(music::Music),
}

impl Feel {
    /// Returns the levels for the meters.
    fn process(&mut self, setup: &Setup, x: &[f32], y: &mut [f32]) -> [f32; 4] {
        match self {
            Feel::Game(engine) => {
                engine.process(setup.mix, x, y);
                game_levels(engine)
            }
            Feel::Music(engine) => {
                if let Some(music) = setup.music {
                    engine.process(music.mix, x, y);
                }
                engine.levels
            }
        }
    }
}

fn game_levels(engine: &Engine) -> [f32; 4] {
    let l = engine.levels;
    [l.hits, l.rumble, l.detail, 0.0]
}

/// A test sound on its way to the motors, with an engine of its own so every press feels the same.
struct Clip {
    engine: Feel,
    sound: Vec<f32>,
    at: usize,
}

struct Shared {
    state: &'static State,
    setup: Mutex<Setup>,
    rings: [Mutex<Ring>; 2],
    /// Whether to play the exact recording rather than the quick one.
    exact: AtomicBool,
    clip: Mutex<Option<Clip>>,
    /// The music that's playing through vibro.
    song: Mutex<Option<Arc<Song>>>,
    /// The apps to look for in music mode, see [`volume::PLAYERS`].
    players: &'static [(&'static str, &'static str)],
    /// (something changed, please stop)
    signal: Mutex<(bool, bool)>,
    changed: Condvar,
}

pub struct Haptics {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Haptics {
    pub fn start(state: &'static State, setup: Setup, players: &'static [(&'static str, &'static str)]) -> Self {
        let shared = Arc::new(Shared {
            state,
            setup: Mutex::new(setup),
            rings: [Mutex::new(Ring::new()), Mutex::new(Ring::new())],
            exact: AtomicBool::new(true),
            clip: Mutex::new(None),
            song: Mutex::new(None),
            players,
            signal: Mutex::new((false, false)),
            changed: Condvar::new(),
        });
        let s = shared.clone();
        let thread = std::thread::Builder::new()
            .name("supervisor".into())
            .spawn(move || Supervisor::new(s).run())
            .expect("thread starts");
        Self { shared, thread: Some(thread) }
    }

    pub fn set(&self, setup: Setup) {
        *self.shared.setup.lock().unwrap() = setup;
        self.wake(false);
    }

    /// Plays one of the "try it" sounds, even while paused.
    pub fn play(&self, index: usize) {
        let (sound, engine) = if self.shared.setup.lock().unwrap().music.is_some() {
            (sounds::music_by_index(index), Feel::Music(music::Music::new()))
        } else {
            (sounds::by_index(index), Feel::Game(Engine::new()))
        };
        if let Some(sound) = sound {
            *self.shared.clip.lock().unwrap() = Some(Clip { engine, sound, at: 0 });
            self.wake(false);
        }
    }

    /// (times playback ran dry, frames waiting in line)
    #[allow(dead_code)] // examples/padtest.rs
    pub fn health(&self) -> (u32, usize) {
        let [quick, exact] = self.shared.rings.each_ref().map(|r| r.lock().unwrap());
        let used = if self.shared.exact.load(Relaxed) { &exact } else { &quick };
        (quick.gaps + exact.gaps, used.queued())
    }

    /// Whether another app is being kept out right now.
    #[allow(dead_code)] // examples/padtest.rs
    pub fn exact(&self) -> bool {
        self.shared.exact.load(Relaxed)
    }

    /// The music that's playing through vibro.
    #[allow(dead_code)] // examples/padtest.rs
    pub fn song(&self) -> Option<Arc<Song>> {
        self.shared.song.lock().unwrap().clone()
    }

    fn wake(&self, stop: bool) {
        *self.shared.signal.lock().unwrap() = (true, stop);
        self.shared.changed.notify_one();
    }
}

impl Drop for Haptics {
    fn drop(&mut self) {
        self.wake(true);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// A music app that plays through vibro.
struct Playing {
    hold: Stream,
    recording: Stream,
    speakers: Stream,
    player: volume::Player,
    song: Arc<Song>,
    /// How late its speakers are, in ms.
    lag: i32,
}

struct Supervisor {
    shared: Arc<Shared>,
    /// Second: whether Windows' own sound went to the controller when it was opened.
    motors: Option<(Stream, bool)>,
    listening: [Option<(Tap, Stream)>; 2],
    /// Listens for other apps on the game's device.
    watching: Option<((String, u32), Stream)>,
    /// The music app that's open.
    player: Option<volume::Player>,
    playing: Option<Playing>,
    pad: Option<Pad>,
    last_music: Option<Instant>,
    last_release: Option<Instant>,
    last_repair: Option<Instant>,
    last_test: Option<Instant>,
    last_sound: Option<Instant>,
    last_elsewhere: Option<Instant>,
}

impl Supervisor {
    fn new(shared: Arc<Shared>) -> Self {
        Self {
            shared,
            motors: None,
            listening: [None, None],
            watching: None,
            player: None,
            playing: None,
            pad: None,
            last_music: None,
            last_release: None,
            last_repair: None,
            last_test: None,
            last_sound: None,
            last_elsewhere: None,
        }
    }

    fn run(mut self) {
        audio::init_thread();
        // In case vibro crashed last time.
        volume::repair();
        loop {
            self.tend();
            let busy = self.motors.is_some()
                || self.player.is_some()
                || recent(self.last_release, LINGER_REPAIR)
                || self.shared.state.is_watched();
            let signal = self.shared.signal.lock().unwrap();
            let (mut signal, _) = self
                .shared
                .changed
                .wait_timeout_while(signal, if busy { WORKING } else { IDLE }, |(changed, _)| !*changed)
                .unwrap();
            if signal.1 {
                break;
            }
            signal.0 = false;
        }
        if let Some(playing) = self.playing.take() {
            self.release(playing);
        }
        volume::repair();
        self.watching = None;
        self.listening = [None, None];
        self.motors = None;
        self.shared.state.clear();
    }

    fn tend(&mut self) {
        let state = self.shared.state;
        let setup = *self.shared.setup.lock().unwrap();

        let source = if setup.music.is_some() {
            None
        } else if setup.everything {
            if audio::sound_is_playing() {
                self.last_sound = Some(Instant::now());
            }
            recent(self.last_sound, LINGER_SOUND).then(|| Source::AllBut(std::process::id()))
        } else {
            win::find_game().map(Source::App)
        };
        let music = setup.music.is_some() && self.find_music();
        if setup.music.is_none() {
            self.player = None;
            state.player.store(0, Relaxed);
            state.source.store(source.is_some() as u32, Relaxed);
        }
        let source = source.filter(|_| setup.enabled);
        let music = music && setup.enabled;

        if self.shared.clip.lock().unwrap().is_some() {
            self.last_test = Some(Instant::now());
        }
        let wanted = source.is_some() || music || recent(self.last_test, LINGER_TEST);

        // How the motors are opened depends on where Windows' own sound goes.
        let on_pad = (wanted || state.is_watched()) && audio::sound_goes_to_controller();
        state.sound_on_pad.store(on_pad as u32, Relaxed);
        if let Some((motors, _)) = self.motors.take_if(|(m, was_on_pad)| m.ended() || !wanted || *was_on_pad != on_pad)
        {
            let error = motors.finish();
            self.pad = None;
            // Unplugging the controller also ends the stream with an error, but isn't a problem.
            let error = error.filter(|_| audio::controller_connected());
            state.problem.store(error.unwrap_or(0) as u32, Relaxed);
        }
        if self.motors.is_some() {
            state.pad.store(1, Relaxed);
        } else if wanted || state.is_watched() {
            let connected = audio::controller_connected();
            state.pad.store(connected as u32, Relaxed);
            if connected && wanted {
                let shared = self.shared.clone();
                let mut player =
                    Player { shared, fade: 0.0, exact: 1.0, other: Vec::new(), x: Vec::new(), y: Vec::new() };
                self.motors = Some((audio::drive_motors(!on_pad, move |out, clock| player.fill(out, clock)), on_pad));
            }
        }

        // Any app that sends old-style rumble mutes the full haptics, so keep switching them back on.
        if self.motors.is_some() {
            if self.pad.is_none() {
                self.pad = Pad::open();
            }
            if self.pad.as_mut().is_some_and(|p| p.use_full_haptics().is_err()) {
                self.pad = None;
            }
        }

        self.play_music(setup.music.filter(|_| music && self.motors.is_some()));

        let (mut quick, mut exact, mut watch) = (None, None, None);
        match source.filter(|_| self.motors.is_some()) {
            Some(Source::App(pid)) => {
                quick = audio::speakers_of(pid);
                exact = source;
                watch = quick.clone().map(|device| (device, pid));
            }
            Some(Source::AllBut(_)) => {
                let main = audio::main_speakers();
                if main.as_ref().is_some_and(|(_, elsewhere)| *elsewhere) {
                    self.last_elsewhere = Some(Instant::now());
                }
                quick = main.map(|(device, _)| device).filter(|_| !recent(self.last_elsewhere, LINGER_ELSEWHERE));
                exact = source.filter(|_| quick.is_none());
            }
            None => {}
        }
        self.listen(QUICK, quick.map(Tap::Speakers));
        self.listen(EXACT, exact.map(Tap::Apps));

        if self.watching.take_if(|(from, s)| Some(&*from) != watch.as_ref() || s.ended()).is_some() || watch.is_none() {
            self.shared.exact.store(self.listening[QUICK].is_none(), Relaxed);
        }
        if let (None, Some(watch)) = (&self.watching, watch) {
            let shared = self.shared.clone();
            let report = move |others| shared.exact.store(others, Relaxed);
            self.watching = Some((watch.clone(), audio::watch_others(watch.0, watch.1, report)));
        }
    }

    /// Looks for the music app. Returns whether it's playing, or was until a moment ago.
    fn find_music(&mut self) -> bool {
        let state = self.shared.state;
        let found = volume::find_player(self.shared.players, self.player.as_ref());
        let active = found.as_ref().is_some_and(|(_, active)| *active);
        if active {
            self.last_music = Some(Instant::now());
        }
        self.player = found.map(|(player, _)| player);
        state.player.store(self.player.as_ref().map_or(0, |p| p.which as u32 + 1), Relaxed);
        state.source.store(active as u32, Relaxed);
        self.player.is_some() && recent(self.last_music, LINGER_MUSIC)
    }

    /// Plays the music app through vibro, or stops doing that.
    fn play_music(&mut self, music: Option<Music>) {
        let state = self.shared.state;
        let wanted = music.and(self.player.as_ref());
        if let Some(p) =
            self.playing.take_if(|p| p.recording.ended() || p.speakers.ended() || Some(&p.player) != wanted)
        {
            // Closing the app or unplugging its headphones ends the streams too, but isn't a problem.
            let same = Some(&p.player) == wanted;
            let error = self.release(p).filter(|_| same);
            state.problem.store(error.unwrap_or(0) as u32, Relaxed);
        } else if self.playing.is_some() {
            state.problem.store(0, Relaxed);
        }
        if self.playing.is_none() {
            // Clean up after an app that was closed while it was turned down.
            let due = !recent(self.last_repair, REPAIR_EVERY);
            if self.last_release.is_some() && (due || recent(self.last_release, LINGER_REPAIR)) {
                volume::repair();
                self.last_repair = Some(Instant::now());
            }
            if let (Some(music), Some(player)) = (music, self.player.clone()) {
                self.playing = Some(self.take_over(music, player));
            }
        }
        if let (Some(p), Some(music)) = (&self.playing, music) {
            p.song.set_later(p.lag + music.sync);
        }
    }

    fn take_over(&self, music: Music, player: volume::Player) -> Playing {
        let lag = audio::headset_lag(&player.device);
        let song = Arc::new(Song::new(lag + music.sync));
        *self.shared.song.lock().unwrap() = Some(song.clone());

        let (s, shared) = (song.clone(), self.shared.clone());
        let mut engine = music::Music::new();
        let recording = audio::listen(Tap::Apps(Source::App(player.pid)), move |x| {
            let mix = shared.setup.lock().unwrap().music.map_or(music.mix, |m| m.mix);
            s.record(x, LOWERED, |sound, feel| engine.process(mix, sound, feel));
            if shared.clip.lock().unwrap().is_none() {
                shared.state.set_levels(engine.levels);
            }
        });
        let s = song.clone();
        let speakers = audio::play(player.device.clone(), move |out, clock| s.play(clock.next(), out));
        let hold = volume::hold_down(self.shared.players, player.clone(), song.clone());
        Playing { hold, recording, speakers, player, song, lag }
    }

    /// Lets the music app play by itself again. Returns what went wrong, if anything did.
    fn release(&mut self, playing: Playing) -> Option<i32> {
        let Playing { hold, recording, speakers, .. } = playing;
        drop(hold); // the app has to be back before the other two stop
        let error = recording.finish().or(speakers.finish());
        *self.shared.song.lock().unwrap() = None;
        self.last_release = Some(Instant::now());
        self.shared.state.set_levels([0.0; 4]);
        error
    }

    /// Makes one of the recordings listen to `tap`, or to nothing.
    fn listen(&mut self, which: usize, tap: Option<Tap>) {
        let (state, slot) = (self.shared.state, &mut self.listening[which]);
        if let Some((_, stream)) = slot.take_if(|(from, s)| Some(&*from) != tap.as_ref() || s.ended()) {
            state.problem.store(stream.finish().unwrap_or(0) as u32, Relaxed);
            state.set_levels([0.0; 4]);
        }
        if let (None, Some(tap)) = (&slot, tap) {
            self.shared.rings[which].lock().unwrap().clear();
            let shared = self.shared.clone();
            let (mut engine, mut out) = (Engine::new(), Vec::new());
            let stream = audio::listen(tap.clone(), move |x| {
                let mix = shared.setup.lock().unwrap().mix;
                out.resize(x.len(), 0.0);
                engine.process(mix, x, &mut out);
                shared.rings[which].lock().unwrap().write(&out);
                let used = shared.exact.load(Relaxed) == (which == EXACT);
                if used && shared.clip.lock().unwrap().is_none() {
                    shared.state.set_levels(game_levels(&engine));
                }
            });
            *slot = Some((tap, stream));
        }
    }
}

fn recent(at: Option<Instant>, linger: Duration) -> bool {
    at.is_some_and(|t| t.elapsed() < linger)
}

/// Mixes the game, music and test sounds for the motors.
struct Player {
    shared: Arc<Shared>,
    fade: f32,
    /// How much of the exact recording is in the mix.
    exact: f32,
    other: Vec<f32>,
    x: Vec<f32>,
    y: Vec<f32>,
}

impl Player {
    fn fill(&mut self, out: &mut [f32], clock: &Clock) {
        let setup = *self.shared.setup.lock().unwrap();
        self.other.resize(out.len(), 0.0);
        self.shared.rings[QUICK].lock().unwrap().read(out);
        self.shared.rings[EXACT].lock().unwrap().read(&mut self.other);
        let toward = if self.shared.exact.load(Relaxed) { 1.0 } else { -1.0 } / (RATE as f32 / 200.0);
        // 50 ms, so pausing is never felt as a bump.
        let step = if setup.enabled { 1.0 } else { -1.0 } / (RATE as f32 / 20.0);
        for (f, other) in out.as_chunks_mut::<2>().0.iter_mut().zip(self.other.as_chunks::<2>().0) {
            self.fade = (self.fade + step).clamp(0.0, 1.0);
            self.exact = (self.exact + toward).clamp(0.0, 1.0);
            for (f, other) in f.iter_mut().zip(other) {
                *f = (*f + (other - *f) * self.exact) * self.fade;
            }
        }

        let song = self.shared.song.lock().unwrap().clone();
        if let Some(song) = song {
            song.feel(clock.next(), &mut self.other);
            for (o, y) in out.iter_mut().zip(&self.other) {
                *o = (*o + y).clamp(-0.98, 0.98);
            }
        }

        let mut slot = self.shared.clip.lock().unwrap();
        let Some(clip) = slot.as_mut() else { return };
        let rest = clip.sound.get(clip.at..).unwrap_or_default();
        self.x.clear();
        self.x.extend(rest.iter().copied().chain(std::iter::repeat(0.0)).take(out.len()));
        self.y.resize(out.len(), 0.0);
        self.y.fill(0.0);
        let levels = clip.engine.process(&setup, &self.x, &mut self.y);
        for (o, y) in out.iter_mut().zip(&self.y) {
            *o = (*o + y).clamp(-0.98, 0.98);
        }
        self.shared.state.set_levels(levels);
        clip.at += out.len();
        if clip.at > clip.sound.len() + RATE / 2 {
            *slot = None;
            self.shared.state.set_levels([0.0; 4]);
        }
    }
}
