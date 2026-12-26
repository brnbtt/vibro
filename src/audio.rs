//! Windows audio: listening to one app, and playing to the DualSense's motors.

use std::cell::Cell;
use std::mem::ManuallyDrop;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{E_FAIL, HANDLE, PROPERTYKEY, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED, AUDCLNT_E_UNSUPPORTED_FORMAT,
    AUDCLNT_SHAREMODE_EXCLUSIVE, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
    AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
    AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, ActivateAudioInterfaceAsync, DEVICE_STATE_ACTIVE,
    IActivateAudioInterfaceAsyncOperation, IActivateAudioInterfaceCompletionHandler,
    IActivateAudioInterfaceCompletionHandler_Impl, IAudioCaptureClient, IAudioClient, IAudioClock, IAudioRenderClient,
    IAudioSessionControl, IAudioSessionControl2, IAudioSessionManager2, IMMDevice, IMMDeviceEnumerator,
    ISimpleAudioVolume, MMDeviceEnumerator, PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, WAVEFORMATEX,
    WAVEFORMATEXTENSIBLE, eConsole, eRender,
};
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0};
use windows::Win32::System::Com::{
    BLOB, CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, STGM_READ,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::System::Variant::{VT_BLOB, VT_LPWSTR};
use windows::core::{Error, GUID, HSTRING, IUnknown, Interface, Owned, Ref, Result, implement};

use crate::dsp::RATE;

const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
/// KSDATAFORMAT_SUBTYPE_PCM
const SUBTYPE_PCM: GUID = GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);
/// PKEY_Device_FriendlyName
const FRIENDLY_NAME: PROPERTYKEY =
    PROPERTYKEY { fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0), pid: 14 };
/// PKEY_Device_EnumeratorName: what a device is connected with.
const CONNECTION: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0), pid: 24 };
/// 20 ms, in 100 ns units.
const BUFFER: i64 = 200_000;

/// 48 kHz stereo.
const STEREO: WAVEFORMATEX = WAVEFORMATEX {
    wFormatTag: WAVE_FORMAT_IEEE_FLOAT,
    nChannels: 2,
    nSamplesPerSec: RATE as u32,
    nAvgBytesPerSec: RATE as u32 * 8,
    nBlockAlign: 8,
    wBitsPerSample: 32,
    cbSize: 0,
};

/// Whose sound to listen to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Source {
    /// A process and everything it started.
    App(u32),
    /// Everything except a process and what it started.
    AllBut(u32),
}

/// Where to listen.
#[derive(Clone, Debug, PartialEq)]
pub enum Tap {
    /// At a playback device, by its ID. Sound gets here 9 ms before it's played.
    Speakers(String),
    /// At chosen apps. Works whatever else is playing, but Windows takes over 30 ms longer.
    Apps(Source),
}

// ---------------------------------------------------------------------------------------------
// Devices
// ---------------------------------------------------------------------------------------------

/// Every thread that talks to Windows audio has to call this first.
pub fn init_thread() {
    // SAFETY: plain COM setup; an "already initialised" result is fine.
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
}

fn enumerator() -> Result<IMMDeviceEnumerator> {
    // SAFETY: creating a documented COM object.
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

fn property(device: &IMMDevice, key: &PROPERTYKEY) -> Result<String> {
    // SAFETY: the union is only read as a string after checking its type.
    unsafe {
        let value = device.OpenPropertyStore(STGM_READ)?.GetValue(key)?;
        let v = &value.Anonymous.Anonymous;
        Ok(if v.vt == VT_LPWSTR { v.Anonymous.pwszVal.to_string().unwrap_or_default() } else { String::new() })
    }
}

fn is_dualsense(device: &IMMDevice) -> Result<bool> {
    Ok(property(device, &FRIENDLY_NAME)?.contains("DualSense"))
}

/// How many ms later than Windows thinks a device is heard. Windows can't know, so this is a guess
/// from what kind of device it is.
pub fn headset_lag(device: &str) -> i32 {
    // SAFETY: plain COM call.
    let device = enumerator().and_then(|e| unsafe { e.GetDevice(&HSTRING::from(device)) });
    let get = |key| device.as_ref().ok().and_then(|d| property(d, key).ok()).unwrap_or_default().to_lowercase();
    if get(&CONNECTION).starts_with("bth") {
        200
    } else if get(&FRIENDLY_NAME).contains("wireless") {
        25
    } else {
        0
    }
}

/// Active playback devices, and whether each one is the controller.
pub fn playback_devices() -> Result<Vec<(IMMDevice, bool)>> {
    // SAFETY: plain COM calls.
    unsafe {
        let list = enumerator()?.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        (0..list.GetCount()?)
            .map(|i| {
                let device = list.Item(i)?;
                let pad = is_dualsense(&device).unwrap_or(false);
                Ok((device, pad))
            })
            .collect()
    }
}

fn controller() -> Option<IMMDevice> {
    playback_devices().ok()?.into_iter().find(|(_, pad)| *pad).map(|(device, _)| device)
}

/// Whether a DualSense is plugged in with USB (over Bluetooth it has no audio device).
pub fn controller_connected() -> bool {
    controller().is_some()
}

/// Windows likes to make a newly plugged controller the default speakers.
pub fn sound_goes_to_controller() -> bool {
    // SAFETY: plain COM call.
    enumerator()
        .and_then(|e| unsafe { e.GetDefaultAudioEndpoint(eRender, eConsole) })
        .and_then(|d| is_dualsense(&d))
        .unwrap_or(false)
}

fn audible(meter: &IAudioMeterInformation) -> bool {
    // SAFETY: plain COM call.
    unsafe { meter.GetPeakValue() }.is_ok_and(|peak| peak > 0.001)
}

pub fn id_of(device: &IMMDevice) -> Option<String> {
    // SAFETY: plain COM call; the text is freed after it's copied.
    unsafe {
        let text = device.GetId().ok()?;
        let copy = text.to_string().ok();
        CoTaskMemFree(Some(text.0.cast()));
        copy
    }
}

/// Every app that has used a device, with its volume meter.
fn apps_on(device: &IMMDevice) -> Result<Vec<(u32, IAudioMeterInformation)>> {
    // SAFETY: plain COM calls.
    unsafe {
        let list = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None)?.GetSessionEnumerator()?;
        (0..list.GetCount()?)
            .map(|i| {
                let app = list.GetSession(i)?;
                Ok((app.cast::<IAudioSessionControl2>()?.GetProcessId()?, app.cast()?))
            })
            .collect()
    }
}

/// The device an app plays on, other than the controller.
pub fn speakers_of(pid: u32) -> Option<String> {
    let mut found = None;
    for (device, _) in playback_devices().ok()?.iter().filter(|(_, pad)| !pad) {
        for (_, meter) in apps_on(device).unwrap_or_default().iter().filter(|(owner, _)| *owner == pid) {
            if found.is_none() || audible(meter) {
                found = id_of(device);
            }
        }
    }
    found
}

/// Windows' default device, unless that's the controller, and whether sound also plays elsewhere.
pub fn main_speakers() -> Option<(String, bool)> {
    // SAFETY: plain COM call.
    let main = id_of(&unsafe { enumerator().ok()?.GetDefaultAudioEndpoint(eRender, eConsole) }.ok()?)?;
    let (mut found, mut elsewhere) = (false, false);
    for (device, _) in playback_devices().ok()?.iter().filter(|(_, pad)| !pad) {
        if id_of(device).as_ref() == Some(&main) {
            found = true;
        } else {
            // SAFETY: plain COM call.
            elsewhere |= unsafe { device.Activate(CLSCTX_ALL, None) }.is_ok_and(|m| audible(&m));
        }
    }
    found.then_some((main, elsewhere))
}

/// Keeps reporting whether any app but `pid` is audible on a device: is all of it together louder
/// than that app?
///
/// Asking the other apps one by one doesn't work. Those that record the speakers, like vibro itself
/// or Discord to remove echo, show up as if they play everything they hear.
pub fn watch_others(device: String, pid: u32, report: impl Fn(bool) + Send + 'static) -> Stream {
    // SAFETY: plain COM calls.
    let peak = |meter: &IAudioMeterInformation| unsafe { meter.GetPeakValue() }.unwrap_or(0.0);
    // Meters show an app before its slider in Windows' volume mixer.
    let slider = |meter: &IAudioMeterInformation| unsafe {
        let slider = meter.cast::<ISimpleAudioVolume>()?;
        Ok::<_, Error>(if slider.GetMute()?.as_bool() { 0.0 } else { slider.GetMasterVolume()? })
    };
    Stream::spawn("others", move |stop| {
        // SAFETY: plain COM calls.
        let device = unsafe { enumerator()?.GetDevice(&HSTRING::from(device))? };
        let all: IAudioMeterInformation = unsafe { device.Activate(CLSCTX_ALL, None)? };
        let (mut game, mut looked) = (Vec::new(), None::<Instant>);
        let (mut louder, mut heard) = (0, None::<Instant>);
        while !stop.load(Ordering::Relaxed) {
            if looked.is_none_or(|t| t.elapsed() > Duration::from_millis(500)) {
                looked = Some(Instant::now());
                game = apps_on(&device)?;
                game.retain(|(owner, _)| *owner == pid);
            }
            let game = || game.iter().map(|(_, meter)| peak(meter) * slider(meter).unwrap_or(1.0)).sum::<f32>();
            let (before, all, after) = (game(), peak(&all), game());
            // Only comparable if the meters didn't move on in between.
            if before == after {
                louder = if all > before * 1.1 + 0.001 { louder + 1 } else { 0 };
            }
            if louder >= 2 {
                heard = Some(Instant::now());
            }
            // Speech is full of short pauses.
            report(heard.is_some_and(|t| t.elapsed() < Duration::from_millis(300)));
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    })
}
/// Whether anything is audible on any device but the controller. Reads the volume meters, so
/// unlike an open stream it doesn't keep the PC awake.
pub fn sound_is_playing() -> bool {
    // SAFETY: plain COM call.
    let heard = |d: &IMMDevice| unsafe { d.Activate(CLSCTX_ALL, None) }.is_ok_and(|m| audible(&m));
    playback_devices().is_ok_and(|all| all.iter().any(|(d, pad)| !pad && heard(d)))
}

// ---------------------------------------------------------------------------------------------
// Streams
// ---------------------------------------------------------------------------------------------

/// An audio stream on its own thread. Runs until dropped or until its device goes away.
pub struct Stream {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<Result<()>>>,
}

impl Stream {
    pub fn spawn(name: &str, body: impl FnOnce(&AtomicBool) -> Result<()> + Send + 'static) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let thread = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                init_thread();
                boost_thread();
                body(&flag)
            })
            .expect("thread starts");
        Self { stop, thread: Some(thread) }
    }

    pub fn ended(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// Stops it and returns the error it ended with, if any, as an HRESULT.
    pub fn finish(mut self) -> Option<i32> {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.take()?.join().ok()?.err().map(|e| e.code().0)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Tells Windows this thread does audio, so games can't starve it.
fn boost_thread() {
    use windows_sys::Win32::System::Threading::AvSetMmThreadCharacteristicsW;
    let mut task = 0;
    // SAFETY: valid name and out-pointer; the boost ends with the thread.
    unsafe { AvSetMmThreadCharacteristicsW(crate::win::wide("Pro Audio").as_ptr(), &mut task) };
}

/// Hears what goes through `tap`, as 48 kHz stereo, without touching it.
pub fn listen(tap: Tap, mut on_sound: impl FnMut(&[f32]) + Send + 'static) -> Stream {
    Stream::spawn("listen", move |stop| {
        let client = match tap {
            // SAFETY: plain COM calls.
            Tap::Speakers(id) => unsafe { enumerator()?.GetDevice(&HSTRING::from(id))?.Activate(CLSCTX_ALL, None)? },
            Tap::Apps(source) => open_loopback(source)?,
        };
        let flags = AUDCLNT_STREAMFLAGS_LOOPBACK
            | AUDCLNT_STREAMFLAGS_EVENTCALLBACK
            | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        let silence = [0.0f32; 1920];
        // SAFETY: WASAPI's documented capture loop; `data` holds `frames` stereo floats until released.
        unsafe {
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, BUFFER, 0, &STEREO, None)?;
            let ready: Owned<HANDLE> = Owned::new(CreateEventW(None, false, false, None)?);
            client.SetEventHandle(*ready)?;
            let capture: IAudioCaptureClient = client.GetService()?;
            client.Start()?;
            while !stop.load(Ordering::Relaxed) {
                WaitForSingleObject(*ready, 100);
                while capture.GetNextPacketSize()? > 0 {
                    let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
                    capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                    let len = frames as usize * 2;
                    if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 == 0 {
                        on_sound(std::slice::from_raw_parts(data.cast::<f32>(), len));
                    } else {
                        let mut left = len;
                        while left > 0 {
                            let n = left.min(silence.len());
                            on_sound(&silence[..n]);
                            left -= n;
                        }
                    }
                    capture.ReleaseBuffer(frames)?;
                }
            }
            client.Stop()
        }
    })
}

/// Knows when the next piece of a playback stream will be played.
pub struct Clock {
    clock: IAudioClock,
    /// Frames handed over so far.
    written: Cell<u64>,
}

impl Clock {
    fn new(client: &IAudioClient) -> Result<Self> {
        // SAFETY: plain COM call.
        Ok(Self { clock: unsafe { client.GetService()? }, written: Cell::new(0) })
    }

    /// In 100 ns, on the clock of `QueryPerformanceCounter`.
    pub fn next(&self) -> Option<i64> {
        let (mut position, mut at) = (0, 0);
        // SAFETY: plain COM calls with valid out-pointers.
        let played = unsafe {
            self.clock.GetPosition(&mut position, Some(&mut at)).ok()?;
            position as f64 / self.clock.GetFrequency().ok()?.max(1) as f64
        };
        Some(at as i64 + ((self.written.get() as f64 / RATE as f64 - played) * 1e7) as i64)
    }
}

/// Plays 48 kHz stereo on a device, through Windows' mixer.
pub fn play(device: String, mut fill: impl FnMut(&mut [f32], &Clock) + Send + 'static) -> Stream {
    Stream::spawn("speakers", move |stop| {
        let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK
            | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        // SAFETY: WASAPI's documented render loop; `data` has room for `frames` stereo floats until released.
        unsafe {
            let client: IAudioClient = enumerator()?.GetDevice(&HSTRING::from(device))?.Activate(CLSCTX_ALL, None)?;
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, BUFFER, 0, &STEREO, None)?;
            // Windows turns music down during calls. It does that to the app already.
            if let Ok(session) = client.GetService::<IAudioSessionControl>() {
                let _ = session.cast::<IAudioSessionControl2>().and_then(|s| s.SetDuckingPreference(true));
            }
            let ready: Owned<HANDLE> = Owned::new(CreateEventW(None, false, false, None)?);
            client.SetEventHandle(*ready)?;
            let size = client.GetBufferSize()?;
            let render: IAudioRenderClient = client.GetService()?;
            let clock = Clock::new(&client)?;
            render.GetBuffer(size)?;
            render.ReleaseBuffer(size, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)?;
            clock.written.set(size as u64);
            client.Start()?;
            while !stop.load(Ordering::Relaxed) {
                if WaitForSingleObject(*ready, 1000) != WAIT_OBJECT_0 {
                    return Err(E_FAIL.into()); // the device stopped responding
                }
                let frames = size - client.GetCurrentPadding()?;
                if frames == 0 {
                    continue;
                }
                let data = render.GetBuffer(frames)?.cast::<f32>();
                fill(std::slice::from_raw_parts_mut(data, frames as usize * 2), &clock);
                render.ReleaseBuffer(frames, 0)?;
                clock.written.set(clock.written.get() + frames as u64);
            }
            client.Stop()
        }
    })
}

/// An open playback stream to the controller.
struct Motors {
    client: IAudioClient,
    channels: usize,
    /// Straight to the controller in 3 ms steps, past Windows' mixer and its 10 ms ones.
    direct: bool,
}

impl Motors {
    fn open_direct() -> Result<Self> {
        let device = controller().ok_or(E_FAIL)?;
        // SAFETY: plain COM calls; the mix format is only read as the extended kind if it says it is.
        unsafe {
            let mut client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            let mix = client.GetMixFormat()?;
            let extended = (*mix).cbSize as usize >= size_of::<WAVEFORMATEXTENSIBLE>() - size_of::<WAVEFORMATEX>();
            let format = extended.then(|| mix.cast::<WAVEFORMATEXTENSIBLE>().read_unaligned());
            CoTaskMemFree(Some(mix.cast()));
            let mut format = format.filter(|f| f.Format.nChannels >= 4 && f.Format.nSamplesPerSec == RATE as u32);
            let format = format.as_mut().ok_or(AUDCLNT_E_UNSUPPORTED_FORMAT)?;
            format.Format.wBitsPerSample = 16;
            format.Format.nBlockAlign = format.Format.nChannels * 2;
            format.Format.nAvgBytesPerSec = RATE as u32 * format.Format.nBlockAlign as u32;
            format.Samples.wValidBitsPerSample = 16;
            format.SubFormat = SUBTYPE_PCM;

            let mut period = 0;
            client.GetDevicePeriod(None, Some(&mut period))?;
            let open = |client: &IAudioClient, period| {
                let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK;
                client.Initialize(AUDCLNT_SHAREMODE_EXCLUSIVE, flags, period, period, (&raw const *format).cast(), None)
            };
            if let Err(e) = open(&client, period) {
                if e.code() != AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED {
                    return Err(e);
                }
                // The driver wants a slightly different size, and says which.
                let frames = client.GetBufferSize()? as i64;
                client = device.Activate(CLSCTX_ALL, None)?;
                open(&client, (frames * 10_000_000 + RATE as i64 / 2) / RATE as i64)?;
            }
            Ok(Self { client, channels: format.Format.nChannels as usize, direct: true })
        }
    }

    fn open_shared() -> Result<Self> {
        let device = controller().ok_or(E_FAIL)?;
        // SAFETY: plain COM calls; the format is freed after its last use.
        unsafe {
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            let format = client.GetMixFormat()?;
            let (channels, bits, rate) = ((*format).nChannels, (*format).wBitsPerSample, (*format).nSamplesPerSec);
            let opened = if channels >= 4 && bits == 32 && rate == RATE as u32 {
                client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, 0, 0, format, None)
            } else {
                Err(AUDCLNT_E_UNSUPPORTED_FORMAT.into())
            };
            CoTaskMemFree(Some(format.cast()));
            opened?;
            Ok(Self { client, channels: channels as usize, direct: false })
        }
    }

    fn run(&self, stop: &AtomicBool, mut fill: impl FnMut(&mut [f32], &Clock)) -> Result<()> {
        let (client, channels) = (&self.client, self.channels);
        // SAFETY: WASAPI's documented render loop; `data` has room for `frames` frames until released.
        unsafe {
            let ready: Owned<HANDLE> = Owned::new(CreateEventW(None, false, false, None)?);
            client.SetEventHandle(*ready)?;
            let size = client.GetBufferSize()?;
            // Filling a shared buffer to the top would only add delay: one step is enough.
            let step = if self.direct { size } else { size.min(RATE as u32 / 100) };
            let render: IAudioRenderClient = client.GetService()?;
            let clock = Clock::new(client)?;
            let mut stereo = vec![0.0f32; step as usize * 2];
            render.GetBuffer(step)?;
            render.ReleaseBuffer(step, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)?;
            clock.written.set(step as u64);
            client.Start()?;
            while !stop.load(Ordering::Relaxed) {
                if WaitForSingleObject(*ready, 1000) != WAIT_OBJECT_0 {
                    return Err(E_FAIL.into()); // the controller stopped responding
                }
                let frames = if self.direct { step } else { step.saturating_sub(client.GetCurrentPadding()?) };
                if frames == 0 {
                    continue;
                }
                let stereo = &mut stereo[..frames as usize * 2];
                fill(stereo, &clock);
                let data = render.GetBuffer(frames)?;
                let stereo = stereo.as_chunks::<2>().0;
                if self.direct {
                    let out = std::slice::from_raw_parts_mut(data.cast::<i16>(), frames as usize * channels);
                    for (out, s) in out.chunks_exact_mut(channels).zip(stereo) {
                        out.fill(0);
                        out[2..4].copy_from_slice(&s.map(|v| (v * 32767.0) as i16));
                    }
                } else {
                    let out = std::slice::from_raw_parts_mut(data.cast::<f32>(), frames as usize * channels);
                    for (out, s) in out.chunks_exact_mut(channels).zip(stereo) {
                        out.fill(0.0);
                        out[2..4].copy_from_slice(s);
                    }
                }
                render.ReleaseBuffer(frames, 0)?;
                clock.written.set(clock.written.get() + frames as u64);
            }
            client.Stop()
        }
    }
}

/// Plays stereo motor signals on channels 3 and 4 of a wired DualSense, which are its left and
/// right motors. Its speaker channels stay silent.
///
/// `direct` saves almost 20 ms, but silences whatever else plays on the controller. If another app
/// got there first, it goes through Windows' mixer after all.
pub fn drive_motors(direct: bool, fill: impl FnMut(&mut [f32], &Clock) + Send + 'static) -> Stream {
    Stream::spawn("motors", move |stop| {
        let motors =
            if direct { Motors::open_direct().or_else(|_| Motors::open_shared())? } else { Motors::open_shared()? };
        motors.run(stop, fill)
    })
}
/// Opens Windows' "process loopback" device: a recording of what chosen apps play.
fn open_loopback(source: Source) -> Result<IAudioClient> {
    let (pid, mode) = match source {
        Source::App(pid) => (pid, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE),
        Source::AllBut(pid) => (pid, PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE),
    };
    let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: mode,
            },
        },
    };
    // The blob points at `params` on the stack, so its destructor (which would free it) mustn't run.
    let variant = ManuallyDrop::new(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BLOB,
                Anonymous: PROPVARIANT_0_0_0 {
                    blob: BLOB {
                        cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                        pBlobData: (&raw mut params).cast(),
                    },
                },
                ..Default::default()
            }),
        },
    });
    let (done, finished) = mpsc::channel();
    let handler: IActivateAudioInterfaceCompletionHandler = Activated(done).into();
    // SAFETY: `params` and `variant` outlive the activation: we wait for it, and Windows copies them
    // before the call returns.
    unsafe {
        let operation = ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&*variant),
            &handler,
        )?;
        finished.recv_timeout(Duration::from_secs(5)).map_err(|_| E_FAIL)?;
        let (mut result, mut client): (_, Option<IUnknown>) = (E_FAIL, None);
        operation.GetActivateResult(&mut result, &mut client)?;
        result.ok()?;
        client.ok_or(E_FAIL)?.cast()
    }
}

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Activated(mpsc::Sender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Activated_Impl {
    fn ActivateCompleted(&self, _: Ref<IActivateAudioInterfaceAsyncOperation>) -> Result<()> {
        let _ = self.0.send(());
        Ok(())
    }
}
