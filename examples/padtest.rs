//! Checks vibro against a real DualSense on USB: it vibrates, and the controller's own motion
//! sensor confirms it moved. Leave the controller on a table while it runs.
//!
//!   cargo run --release --example padtest            motors, rumble takeover, and a pretend game end to end
//!   cargo run --release --example padtest -- agent   the pretend game against the vibro that's running
//!   cargo run --release --example padtest -- delay   how long after a sound the controller moves
//!   cargo run --release --example padtest -- music   a pretend music app: how well sound and motors line up,
//!                                                    and that its volume always comes back
//!   cargo run --release --example padtest -- watch 15   print how much the controller shakes for 15 s

use std::io::{Read, Write};
use std::os::windows::io::AsRawHandle;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[path = "../src/audio.rs"]
mod audio;
#[path = "../src/dsp.rs"]
mod dsp;
#[path = "../src/engine.rs"]
mod engine;
#[path = "../src/haptics.rs"]
#[allow(dead_code)]
mod haptics;
#[path = "../src/line.rs"]
mod line;
#[path = "../src/music.rs"]
mod music;
#[path = "../src/pad.rs"]
mod pad;
#[path = "../src/paths.rs"]
#[allow(dead_code)]
mod paths;
#[path = "../src/ring.rs"]
mod ring;
#[path = "../src/sounds.rs"]
mod sounds;
#[path = "../src/state.rs"]
#[allow(dead_code)]
mod state;
#[path = "../src/volume.rs"]
#[allow(dead_code)]
mod volume;
#[path = "../src/win.rs"]
#[allow(dead_code)]
mod win;

use dsp::RATE;
use pad::Pad;
use windows::core::Interface;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("game") => return pretend_game(),
        Some("song") => return pretend_song(),
        Some("music and crash") => {
            let _haptics = music_haptics();
            std::thread::sleep(Duration::from_secs(60));
            return;
        }
        Some("watch") => {
            let mut sensor = Sensor::open();
            for _ in 0..args.get(1).and_then(|s| s.parse().ok()).unwrap_or(10) * 4 {
                println!("{:.0}", jolt(&sensor.record(250)));
            }
            return;
        }
        Some("agent") => {
            assert!(win::agent_running(), "vibro isn't running");
            let mut sensor = Sensor::open();
            game_shakes_the_controller(&mut sensor, None);
            return;
        }
        _ => {}
    }
    assert!(!win::agent_running(), "quit vibro first, or use `-- agent`");
    audio::init_thread();
    assert!(audio::controller_connected(), "no DualSense on USB");
    if args.first().is_some_and(|a| a == "music") {
        return music_mode();
    }
    let delay_only = args.first().is_some_and(|a| a == "delay");
    if !delay_only {
        motors_and_takeover();
    }

    let state: &'static state::State = Box::leak(Box::default());
    let mix = engine::Mix { strength: 1.0, hits: 1.0, rumble: 0.8, detail: 0.8 };
    let setup = haptics::Setup { enabled: true, everything: false, mix, music: None };
    let haptics = haptics::Haptics::start(state, setup, &[]);
    if delay_only {
        return measure_delay(&haptics);
    }
    let mut sensor = Sensor::open();
    game_shakes_the_controller(&mut sensor, Some(&haptics));

    for (i, name) in ["slam", "thunder", "crackle", "left, right"].into_iter().enumerate() {
        haptics.play(i);
        println!("     try it, {name}: {:.0}", loudest(&sensor.record(2600)));
    }
}

fn check(name: &str, ok: bool, detail: String) {
    println!("{} {name}: {detail}", if ok { "ok  " } else { "FAIL" });
}

// ---------------------------------------------------------------------------------------------
// The motion sensor
// ---------------------------------------------------------------------------------------------

struct Sample {
    /// The sensor's own clock, in seconds.
    time: f64,
    accel: [f64; 3],
}

struct Sensor(Pad, Vec<u8>);

impl Sensor {
    fn open() -> Self {
        let pad = Pad::open().expect("DualSense on USB");
        let buffer = vec![0; pad.input_len];
        Self(pad, buffer)
    }

    fn record(&mut self, ms: u64) -> Vec<Sample> {
        // Throw away reports that piled up while nobody was reading.
        // SAFETY: valid HID handle.
        unsafe {
            windows_sys::Win32::Devices::HumanInterfaceDevice::HidD_FlushQueue(self.0.file.as_raw_handle());
        }
        let (start, mut out) = (Instant::now(), Vec::new());
        while start.elapsed() < Duration::from_millis(ms) {
            let n = self.0.file.read(&mut self.1).expect("controller answers");
            let b = &self.1;
            if n >= 32 && b[0] == 1 {
                let axis = |i: usize| i16::from_le_bytes([b[i], b[i + 1]]) as f64;
                let time = u32::from_le_bytes([b[28], b[29], b[30], b[31]]) as f64 / 3e6;
                out.push(Sample { time, accel: [axis(22), axis(24), axis(26)] });
            }
        }
        out
    }

    /// Size of the shaking at exactly one frequency, so moving the controller doesn't count.
    fn at(&mut self, hz: f64, ms: u64) -> f64 {
        let v = self.record(ms);
        let n = v.len() as f64;
        let power = |axis: usize| {
            let mean = v.iter().map(|s| s.accel[axis]).sum::<f64>() / n;
            let (mut re, mut im) = (0.0, 0.0);
            for s in &v {
                let w = std::f64::consts::TAU * hz * s.time;
                re += (s.accel[axis] - mean) * w.cos();
                im += (s.accel[axis] - mean) * w.sin();
            }
            (re * re + im * im) * 4.0 / (n * n)
        };
        (0..3).map(power).sum::<f64>().sqrt()
    }
}

/// Fast shaking of any kind: the change from sample to sample.
fn jolt(v: &[Sample]) -> f64 {
    let sum: f64 = v.windows(2).map(|w| (0..3).map(|i| (w[1].accel[i] - w[0].accel[i]).powi(2)).sum::<f64>()).sum();
    (sum / (v.len().max(2) - 1) as f64).sqrt()
}

/// The strongest tenth of a second.
fn loudest(v: &[Sample]) -> f64 {
    v.chunks(25).map(jolt).fold(0.0, f64::max)
}

// ---------------------------------------------------------------------------------------------
// Checks
// ---------------------------------------------------------------------------------------------

fn motors_and_takeover() {
    let mut sensor = Sensor::open();
    let tone = Arc::new(Mutex::new((0.0f32, 0.0f32))); // (Hz, level)
    let (shared, mut phase) = (tone.clone(), 0.0f32);
    let motors = audio::drive_motors(true, move |out, _| {
        let (hz, level) = *shared.lock().unwrap();
        for f in out.as_chunks_mut::<2>().0 {
            phase = (phase + hz / RATE as f32).fract();
            f.fill((std::f32::consts::TAU * phase).sin() * level);
        }
    });
    let play = |sensor: &mut Sensor, hz: f32, level: f32| {
        *tone.lock().unwrap() = (hz, level);
        std::thread::sleep(Duration::from_millis(90));
        let got = sensor.at(hz as f64, 300);
        *tone.lock().unwrap() = (hz, 0.0);
        std::thread::sleep(Duration::from_millis(60));
        got
    };
    std::thread::sleep(Duration::from_millis(300));
    sensor.0.use_full_haptics().unwrap();
    let (rest, full) = (play(&mut sensor, 70.0, 0.0), play(&mut sensor, 70.0, 0.4));
    check("motors move the controller", full > rest * 5.0, format!("{full:.0} vs {rest:.0} at rest"));

    sensor.0.send(0x03).unwrap(); // what other apps do when they send ordinary rumble
    std::thread::sleep(Duration::from_millis(50));
    let muted = play(&mut sensor, 70.0, 0.4);
    sensor.0.use_full_haptics().unwrap();
    std::thread::sleep(Duration::from_millis(50));
    let back = play(&mut sensor, 70.0, 0.4);
    check("takes over from old-style rumble", back > full * 0.6, format!("{muted:.0} muted, then {back:.0}"));
    check("motor stream is healthy", !motors.ended(), format!("{:?}", motors.finish()));
}

/// Runs a copy of this program named like the game: vibro has to find it, hear it and play it.
fn game_shakes_the_controller(sensor: &mut Sensor, haptics: Option<&haptics::Haptics>) {
    let exe = std::env::temp_dir().join("PathOfExilePretend.exe");
    std::fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
    std::thread::sleep(Duration::from_millis(700));
    let rest = loudest(&sensor.record(600));
    let mut game: Child = Command::new(&exe).arg("game").stdout(Stdio::null()).spawn().unwrap();
    let mut felt = loudest(&sensor.record(3500));
    let before = haptics.map(|h| h.health().0);
    felt = felt.max(loudest(&sensor.record(3500)));
    check("the game shakes the controller", felt > rest * 4.0, format!("{felt:.0} vs {rest:.0} at rest"));
    if let (Some(h), Some(before)) = (haptics, before) {
        let (gaps, queued) = h.health();
        let ms = queued * 1000 / RATE;
        check("smooth while it plays", gaps == before, format!("{} gaps, {ms} ms waiting in line", gaps - before));
    }
    game.wait().unwrap();
    std::thread::sleep(Duration::from_millis(3000));
    let after = loudest(&sensor.record(600));
    check("calm again after it closes", after < felt / 4.0, format!("{after:.0}"));
    let _ = std::fs::remove_file(exe);
}

/// Milliseconds on a clock every process agrees on.
fn now() -> f64 {
    use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    let (mut count, mut per_second) = (0, 0);
    // SAFETY: valid out-pointers.
    unsafe {
        QueryPerformanceCounter(&mut count);
        QueryPerformanceFrequency(&mut per_second);
    }
    count as f64 * 1000.0 / per_second as f64
}

/// How long after each sound the controller started to move, from (when, how much it changed).
fn lateness(sounds: &[f64], moves: &[(f64, f64)]) -> Vec<f64> {
    let mut late = Vec::new();
    for at in sounds {
        let during = |from: f64, to: f64| moves.iter().filter(move |(t, _)| (at + from..at + to).contains(t));
        let calm = during(-250.0, -60.0).map(|m| m.1).fold(0.0, f64::max);
        let most = during(-50.0, 200.0).map(|m| m.1).fold(0.0, f64::max);
        if most > calm * 3.0 {
            let threshold = (calm * 1.5).max(most * 0.15);
            late.extend(during(-50.0, 200.0).find(|m| m.1 > threshold).map(|m| m.0 - at));
        }
    }
    late
}

/// Compares when each slam leaves Windows for the speakers with when the controller moves.
fn measure_delay(haptics: &haptics::Haptics) {
    let exe = std::env::temp_dir().join("PathOfExilePretend.exe");
    std::fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
    let mut sensor = Sensor::open();
    let mut game = Command::new(&exe).arg("game").stdout(Stdio::piped()).spawn().unwrap();
    let mut moves = Vec::<(f64, f64)>::new();
    let mut exact = Vec::<bool>::new();
    let mut last = [0.0; 3];
    while game.try_wait().unwrap().is_none() {
        let Ok(n) = sensor.0.file.read(&mut sensor.1) else { break };
        let b = &sensor.1;
        if n >= 32 && b[0] == 1 {
            let accel = [22, 24, 26].map(|i| i16::from_le_bytes([b[i], b[i + 1]]) as f64);
            let change = (0..3).map(|i| (accel[i] - last[i]).powi(2)).sum::<f64>().sqrt();
            moves.push((now(), change));
            exact.push(haptics.exact());
            last = accel;
        }
    }
    let mut played = String::new();
    game.stdout.take().unwrap().read_to_string(&mut played).unwrap();
    let _ = std::fs::remove_file(exe);

    let late = lateness(&played.lines().filter_map(|l| l.parse().ok()).collect::<Vec<_>>(), &moves);
    let late: Vec<String> = late.iter().map(|ms| format!("{ms:.0}")).collect();
    println!("controller moves, ms after the speakers get the sound: {}", late.join(", "));
    let kept_out = exact.iter().filter(|e| **e).count() * 100 / exact.len().max(1);
    println!("another app was kept out {kept_out}% of the time");
    let (gaps, queued) = haptics.health();
    println!("{gaps} gaps, {:.1} ms waiting in line", queued as f64 * 1000.0 / RATE as f64);
}

// ---------------------------------------------------------------------------------------------
// Music mode
// ---------------------------------------------------------------------------------------------

/// Never a real one.
const PRETEND: &[(&str, &str)] = &[("pretendmusic.exe", "pretend")];

fn music_setup() -> haptics::Setup {
    let mix = engine::Mix { strength: 1.0, hits: 1.0, rumble: 0.8, detail: 0.8 };
    let feel = music::Mix { strength: 1.0, kicks: 1.0, snares: 1.0, bass: 0.8, melody: 0.6 };
    haptics::Setup { enabled: true, everything: false, mix, music: Some(haptics::Music { mix: feel, sync: 0 }) }
}

fn music_haptics() -> haptics::Haptics {
    haptics::Haptics::start(Box::leak(Box::default()), music_setup(), PRETEND)
}

struct App(Child);

impl App {
    fn start() -> Self {
        let exe = std::env::temp_dir().join("PretendMusic.exe");
        let mut song = Command::new(exe);
        Self(song.arg("song").stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap())
    }

    fn pause_or_play(&mut self) {
        self.0.stdin.as_mut().unwrap().write_all(b"x").unwrap();
    }

    /// The volume of its loudest channel.
    fn volume(&self) -> f32 {
        use windows::Win32::Media::Audio::IChannelAudioVolume;
        let Some(session) = session(self.0.id()) else { return -1.0 };
        // SAFETY: plain COM calls.
        unsafe {
            let c = session.cast::<IChannelAudioVolume>().unwrap();
            (0..c.GetChannelCount().unwrap()).map(|i| c.GetChannelVolume(i).unwrap()).fold(0.0, f32::max)
        }
    }

    /// Waits for that. Returns how long it took in ms.
    fn reaches(&self, volume: f32, within: u64) -> Option<u128> {
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(within) {
            if self.volume() == volume {
                return Some(start.elapsed().as_millis());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        None
    }

    fn close(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn session(pid: u32) -> Option<windows::Win32::Media::Audio::IAudioSessionControl2> {
    use windows::Win32::Media::Audio::*;
    use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
    // SAFETY: plain COM calls.
    unsafe {
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let device = all.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
        let list = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None).ok()?.GetSessionEnumerator().ok()?;
        (0..list.GetCount().ok()?)
            .filter_map(|i| list.GetSession(i).ok()?.cast::<IAudioSessionControl2>().ok())
            .find(|s| s.GetProcessId().unwrap_or(0) == pid)
    }
}

/// The volume slider of this program.
fn set_own_volume(volume: f32) {
    set_slider(std::process::id(), volume);
}

fn set_slider(pid: u32, volume: f32) {
    use windows::Win32::Media::Audio::ISimpleAudioVolume;
    let own = session(pid).expect("it makes sound");
    // SAFETY: plain COM calls.
    unsafe { own.cast::<ISimpleAudioVolume>().unwrap().SetMasterVolume(volume, std::ptr::null()).unwrap() };
}

/// The loudest an app got while `during` ran.
fn peak(pid: u32, during: impl FnOnce()) -> f32 {
    use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let meter = scope.spawn(|| {
            audio::init_thread();
            let mut most = 0.0f32;
            while !done.load(Relaxed) {
                let meter = session(pid).and_then(|s| s.cast::<IAudioMeterInformation>().ok());
                // SAFETY: plain COM call.
                most = most.max(meter.map_or(0.0, |m| unsafe { m.GetPeakValue() }.unwrap_or(0.0)));
                std::thread::sleep(Duration::from_millis(5));
            }
            most
        });
        during();
        done.store(true, Relaxed);
        meter.join().unwrap()
    })
}

/// Starts with everything this program plays turned down to 2%, in case something is wrong. That goes
/// for what it records too, so there's nothing to feel until it's back at 100%.
fn music_mode() {
    const CAREFUL: f32 = 0.02;
    let wait = |ms| std::thread::sleep(Duration::from_millis(ms));
    let exe = std::env::temp_dir().join("PretendMusic.exe");
    std::fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
    // Everything a program plays shares one slider, so this silent stream sets the rest up too.
    let (device, _) = audio::main_speakers().unwrap();
    let _silence = audio::play(device.clone(), |out, _| out.fill(0.0));
    wait(300);
    set_own_volume(CAREFUL);
    let own = std::process::id();

    let mut app = App::start();
    wait(1500);
    let alone = peak(app.0.id(), || wait(2000));
    println!("     the app alone: {alone:.4} on the speakers, volume {}", app.volume());
    let haptics = music_haptics();
    let mut took = None;
    let most = peak(own, || {
        took = app.reaches(volume::LOWERED, 3000);
        wait(3000);
    });
    check("turns the app down", took.is_some(), format!("after {took:?} ms"));
    let as_loud = |most: f32, volume: f32| (0.7..1.3).contains(&(most / alone / volume));
    check("nothing is too loud", as_loud(most, CAREFUL), format!("{most:.4} vs {:.4}", alone * CAREFUL));
    if !as_loud(most, CAREFUL) {
        return app.close();
    }
    set_own_volume(1.0);
    wait(1000);
    let most = peak(own, || wait(2000));
    check("plays it just as loud", as_loud(most, 1.0), format!("{most:.4} vs {alone:.4}"));
    line_up(&haptics, audio::headset_lag(&device));

    app.pause_or_play();
    wait(1000);
    println!("     paused for 1 s: volume {}", app.volume());
    wait(4000);
    println!("     paused for 5 s: volume {}", app.volume());
    let most = peak(own, || {
        app.pause_or_play();
        wait(3000);
    });
    let ok = app.volume() == volume::LOWERED && as_loud(most, 1.0);
    check("goes on after a pause", ok, format!("volume {}, {most:.4} vs {alone:.4}", app.volume()));

    haptics.set(haptics::Setup { music: None, ..music_setup() });
    let took = app.reaches(1.0, 3000);
    check("game mode brings the app back", took.is_some(), format!("after {took:?} ms"));
    haptics.set(music_setup());
    check("and music mode takes it again", app.reaches(volume::LOWERED, 3000).is_some(), String::new());
    haptics.set(haptics::Setup { enabled: false, ..music_setup() });
    check("pausing brings it back", app.reaches(1.0, 3000).is_some(), String::new());
    haptics.set(music_setup());
    app.reaches(volume::LOWERED, 3000);
    wait(1500);

    app.close();
    wait(4000);
    haptics.set(haptics::Setup { enabled: false, ..music_setup() });
    app = App::start();
    wait(1000);
    check("closing the app turned down is repaired", app.volume() == 1.0, format!("starts at {}", app.volume()));
    haptics.set(music_setup());
    app.reaches(volume::LOWERED, 3000);
    drop(haptics);
    check("quitting brings it back", app.volume() == 1.0, format!("volume {}", app.volume()));

    for closed in [false, true] {
        let mut other = Command::new(std::env::current_exe().unwrap()).arg("music and crash").spawn().unwrap();
        app.reaches(volume::LOWERED, 5000);
        wait(1500);
        other.kill().unwrap();
        other.wait().unwrap();
        wait(500);
        let left = app.volume();
        if closed {
            app.close();
            wait(1500);
        }
        let repaired = volume::repair();
        if closed {
            app = App::start();
            wait(1000);
        }
        let ok = left == volume::LOWERED && app.volume() == 1.0;
        let what = if closed { "crash, then the app closed" } else { "crash" };
        check(what, ok, format!("left at {left}, {repaired} repaired, now {}", app.volume()));
    }
    app.close();
    wait(1500);
    check("nothing is left turned down", volume::repair() == 0, String::new());
    set_own_volume(1.0);
    wait(300);
    let _ = std::fs::remove_file(exe);
}

/// Compares when each beat comes out of the headphones with when the controller moves.
fn line_up(haptics: &haptics::Haptics, headset: i32) {
    let song = haptics.song().expect("music is playing");
    let mut sensor = Sensor::open();
    let (mut moves, mut beats) = (Vec::<(f64, f64)>::new(), Vec::<f64>::new());
    let mut last = [0.0; 3];
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(12) {
        let Ok(n) = sensor.0.file.read(&mut sensor.1) else { break };
        let b = &sensor.1;
        if n < 32 || b[0] != 1 {
            continue;
        }
        let accel = [22, 24, 26].map(|i| i16::from_le_bytes([b[i], b[i + 1]]) as f64);
        moves.push((now(), (0..3).map(|i| (accel[i] - last[i]).powi(2)).sum::<f64>().sqrt()));
        last = accel;
        let beat = song.next_loud((now() * 1e4) as i64, 0.005).map(|t| t as f64 / 1e4);
        if let Some(t) = beat.filter(|t| *t > now() + 15.0 && beats.last().is_none_or(|b| t - b > 300.0)) {
            beats.push(t);
        }
    }
    let late = lateness(&beats, &moves);
    let middle = late.get(late.len() / 2).copied().unwrap_or(f64::NAN);
    let (waiting, off) = song.health();
    println!("     {} beats, controller moves after Windows plays them, ms: {late:.0?}", beats.len());
    println!("     {waiting:.0} ms waiting in line, motors {off:.1} ms from where they should be");
    let ok = (middle - headset as f64).abs() < 8.0;
    check("sound and motors line up", ok, format!("{middle:.1} ms, and the headset takes about {headset}"));
}

/// Kick drums, quietly. Stops and goes on with every byte that comes in.
fn pretend_song() {
    let kick = sounds::kick();
    let top = kick.iter().fold(0.0f32, |a, v| a.max(v.abs()));
    let every = RATE * 7 / 10 * 2;
    let (playing, mut at) = (Arc::new(AtomicBool::new(true)), 0);
    let toggle = playing.clone();
    std::thread::spawn(move || {
        let mut byte = [0];
        while std::io::stdin().read_exact(&mut byte).is_ok() {
            toggle.fetch_xor(true, Relaxed);
        }
        std::process::exit(0);
    });
    audio::init_thread();
    let (device, _) = audio::main_speakers().unwrap();
    let mut stream = None;
    loop {
        if !playing.load(Relaxed) {
            stream = None;
        } else if stream.is_none() {
            let kick = kick.clone();
            stream = Some(audio::play(device.clone(), move |out, _| {
                for v in out {
                    *v = kick.get(at % every).map_or(0.0, |v| v / top * 0.05);
                    at += 1;
                }
            }));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}
/// A window, and eleven seconds of quiet slams. Prints when each one leaves Windows.
fn pretend_game() {
    use windows::Win32::Media::Audio::*;
    use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, WS_POPUP, WS_VISIBLE};
    let slam: Vec<f32> = sounds::slam(0.05, 0.05);
    let first = slam.iter().position(|v| v.abs() > 0.004).unwrap() / 2;
    let every = slam.len() / 2 + RATE * 3 / 10;
    let mut sound = vec![0.0f32; every * 2 * 10];
    for start in sound.chunks_mut(every * 2) {
        start[..slam.len()].copy_from_slice(&slam);
    }
    audio::init_thread();
    // SAFETY: a plain system-class window far off screen, then WASAPI's documented render loop.
    unsafe {
        let none = std::ptr::null_mut();
        let class = win::wide("STATIC");
        let style = WS_POPUP | WS_VISIBLE;
        CreateWindowExW(0, class.as_ptr(), class.as_ptr(), style, -9000, -9000, 50, 50, none, none, none, none);

        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).unwrap();
        let device = all.GetDefaultAudioEndpoint(eRender, eConsole).unwrap();
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None).unwrap();
        let format = WAVEFORMATEX {
            wFormatTag: 3,
            nChannels: 2,
            nSamplesPerSec: RATE as u32,
            nAvgBytesPerSec: RATE as u32 * 8,
            nBlockAlign: 8,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        let flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 500_000, 0, &format, None).unwrap();
        let (render, clock): (IAudioRenderClient, IAudioClock) =
            (client.GetService().unwrap(), client.GetService().unwrap());
        let size = client.GetBufferSize().unwrap();
        let per_second = clock.GetFrequency().unwrap() as f64;
        let (mut left, mut slams) = (&sound[..], (0..10).map(|i| i * every + first).peekable());
        client.Start().unwrap();
        while let Some(&next) = slams.peek() {
            let frames = (size - client.GetCurrentPadding().unwrap()).min(left.len() as u32 / 2);
            if frames > 0 {
                let (now, later) = left.split_at(frames as usize * 2);
                let data = render.GetBuffer(frames).unwrap().cast::<f32>();
                std::ptr::copy_nonoverlapping(now.as_ptr(), data, now.len());
                render.ReleaseBuffer(frames, 0).unwrap();
                left = later;
            }
            let (mut position, mut at) = (0, 0);
            clock.GetPosition(&mut position, Some(&mut at)).unwrap();
            let ahead = next as f64 / RATE as f64 - position as f64 / per_second;
            if ahead < 0.0 {
                println!("{:.2}", at as f64 / 1e4 + ahead * 1000.0);
                slams.next();
            }
            std::thread::sleep(Duration::from_millis(4));
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}
