//! The recording thread: paces frames, polls the mouse buttons and writes video
//! and mixed audio to one MP4.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering::SeqCst};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use windows::Win32::Foundation::POINT;
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

use super::frame::{Grabber, RIPPLE_SECONDS, Ripple};
use super::keys::{self, Watcher};
use super::mp4::{SAMPLE_RATE, SECOND, Writer};
use super::sound::{self, Capture, Track};
use crate::screen::Area;

#[derive(Clone, Copy)]
pub struct Options {
    pub fps: u32,
    pub quality: u8,
    pub system_audio: bool,
    pub microphone: bool,
    pub cursor: bool,
    pub clicks: bool,
    pub keys: bool,
    pub scale: f32,
}

/// What a finished (or failed) recording left behind.
pub struct Outcome {
    /// Length of the video in 100 ns units; 0 means nothing was written.
    pub duration: i64,
    pub error: Option<String>,
}

#[derive(Default)]
struct Shared {
    go: AtomicBool,
    stop: AtomicBool,
    paused: AtomicBool,
    /// Recorded time so far, pauses excluded.
    elapsed: AtomicI64,
    /// The thread has left its loop on its own.
    ended: AtomicBool,
}

pub struct Recorder {
    shared: Arc<Shared>,
    join: Option<JoinHandle<Outcome>>,
    /// Sources that could not be opened.
    pub audio_errors: Vec<String>,
}

impl Recorder {
    /// Opens the devices and the file, then waits for `begin`.
    pub fn prepare(path: PathBuf, area: Area, options: Options) -> Result<Self, String> {
        let shared = Arc::new(Shared::default());
        let (ready, result) = mpsc::channel();
        let thread_shared = shared.clone();
        let join = std::thread::spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                timeBeginPeriod(1);
            }
            let outcome = run(&path, area, options, &thread_shared, ready);
            thread_shared.ended.store(true, SeqCst);
            unsafe {
                timeEndPeriod(1);
                CoUninitialize();
            }
            outcome
        });
        let audio_errors = result
            .recv()
            .map_err(|_| "录制线程异常退出".to_string())??;
        Ok(Self {
            shared,
            join: Some(join),
            audio_errors,
        })
    }

    pub fn begin(&self) {
        self.shared.go.store(true, SeqCst);
    }

    pub fn set_paused(&self, paused: bool) {
        self.shared.paused.store(paused, SeqCst);
    }

    pub fn paused(&self) -> bool {
        self.shared.paused.load(SeqCst)
    }

    pub fn elapsed(&self) -> i64 {
        self.shared.elapsed.load(SeqCst)
    }

    pub fn ended(&self) -> bool {
        self.shared.ended.load(SeqCst)
    }

    /// Stops and finalizes the file. Blocks until it is written.
    pub fn stop(mut self) -> Outcome {
        self.finish()
    }

    fn finish(&mut self) -> Outcome {
        self.shared.stop.store(true, SeqCst);
        self.shared.go.store(true, SeqCst);
        let lost = || Outcome {
            duration: 0,
            error: Some("录制线程异常退出".into()),
        };
        match self.join.take() {
            Some(join) => join.join().unwrap_or_else(|_| lost()),
            None => lost(),
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        if self.join.is_some() {
            self.finish();
        }
    }
}

/// Recording time that stands still while paused.
struct Clock {
    start: i64,
    paused_at: Option<i64>,
    paused_total: i64,
}

impl Clock {
    fn tick(&mut self, paused: bool) -> i64 {
        let now = sound::now();
        match (paused, self.paused_at) {
            (true, None) => self.paused_at = Some(now),
            (false, Some(at)) => {
                self.paused_total += now - at;
                self.paused_at = None;
            }
            _ => {}
        }
        self.paused_at.unwrap_or(now) - self.start - self.paused_total
    }
}

/// Audio sources and how far the mix has been written, in frames.
struct Mixer {
    sources: Vec<(Capture, Track)>,
    written: i64,
}

impl Mixer {
    fn pump(
        &mut self,
        writer: &Writer,
        elapsed: i64,
        until: i64,
        paused: bool,
    ) -> windows::core::Result<()> {
        let rate = SAMPLE_RATE as i64;
        for (capture, track) in &mut self.sources {
            // A source that stops working (device unplugged) just goes quiet.
            let _ = capture.read(|frames, captured| {
                if !paused {
                    let age = (sound::now() - captured).clamp(0, SECOND);
                    track.push(frames, (elapsed - age) * rate / SECOND);
                }
            });
        }
        if self.sources.is_empty() {
            return Ok(());
        }
        let target = until * rate / SECOND;
        while target - self.written >= rate / 100 {
            let count = (target - self.written).min(rate) as usize;
            let mut mix = vec![[0.0f32; 2]; count];
            for (_, track) in &mut self.sources {
                track.mix(self.written, &mut mix);
            }
            let pcm: Vec<i16> = mix
                .iter()
                .flatten()
                .map(|v| (v.clamp(-1.0, 1.0) * 32767.0) as i16)
                .collect();
            writer.audio(&pcm, self.written * SECOND / rate)?;
            self.written += count as i64;
        }
        Ok(())
    }
}

fn run(
    path: &std::path::Path,
    area: Area,
    options: Options,
    shared: &Shared,
    ready: mpsc::Sender<Result<Vec<String>, String>>,
) -> Outcome {
    let mut audio_errors = Vec::new();
    let mut mixer = Mixer {
        sources: Vec::new(),
        written: 0,
    };
    for (wanted, microphone, name) in [
        (options.system_audio, false, "系统声音"),
        (options.microphone, true, "麦克风"),
    ] {
        if wanted {
            match Capture::open(microphone) {
                Ok(capture) => mixer.sources.push((capture, Track::default())),
                Err(e) => audio_errors.push(format!("{name}：{}", e.message())),
            }
        }
    }
    let opened = Writer::new(
        path,
        area.w as u32,
        area.h as u32,
        options.fps,
        options.quality,
        !mixer.sources.is_empty(),
    )
    .and_then(|writer| Ok((writer, Grabber::new(area, options.scale)?)));
    let (writer, mut grabber) = match opened {
        Ok(pair) => pair,
        Err(e) => {
            let _ = ready.send(Err(format!("无法开始录制：{}", e.message())));
            return Outcome {
                duration: 0,
                error: None,
            };
        }
    };
    let _ = ready.send(Ok(audio_errors));
    let watcher = options.keys.then(Watcher::start);
    while !shared.go.load(SeqCst) {
        std::thread::sleep(Duration::from_millis(5));
    }

    // Sound captured before the start is thrown away.
    for (capture, _) in &mut mixer.sources {
        let _ = capture.read(|_, _| {});
    }
    let fps = options.fps as i64;
    let period = SECOND / fps;
    let mut clock = Clock {
        start: sound::now(),
        paused_at: None,
        paused_total: 0,
    };
    let (mut index, mut recorded) = (0i64, 0i64);
    let mut ripples: Vec<Ripple> = Vec::new();
    let mut down = [true; 2];
    let mut error = None;

    'record: while !shared.stop.load(SeqCst) {
        let target = index * SECOND / fps;
        let elapsed = loop {
            let paused = shared.paused.load(SeqCst);
            let elapsed = clock.tick(paused);
            shared.elapsed.store(elapsed, SeqCst);
            for (slot, key) in down.iter_mut().zip([1, 2]) {
                let pressed = unsafe { GetAsyncKeyState(key) } < 0;
                if pressed && !*slot && options.clicks && !paused {
                    let mut point = POINT::default();
                    if unsafe { GetCursorPos(&mut point) }.is_ok() {
                        ripples.push(Ripple {
                            x: point.x - area.x,
                            y: point.y - area.y,
                            start: elapsed as f64 / SECOND as f64,
                            right: key == 2,
                        });
                    }
                }
                *slot = pressed;
            }
            if shared.stop.load(SeqCst) {
                break 'record;
            }
            if elapsed >= target && !paused {
                break elapsed;
            }
            // Keeps the device buffers drained while waiting.
            if let Err(e) = mixer.pump(&writer, elapsed, elapsed - SECOND / 10, paused) {
                error = Some(e.message());
                break 'record;
            }
            let wait = ((target - elapsed) / 10_000).clamp(1, 5) as u64;
            std::thread::sleep(Duration::from_millis(wait));
        };

        let seconds = elapsed as f64 / SECOND as f64;
        ripples.retain(|r| seconds - r.start < RIPPLE_SECONDS);
        let text = watcher.as_ref().and_then(|_| keys::current());
        let written = grabber
            .grab(&ripples, seconds, text.as_deref(), options.cursor)
            .and_then(|frame| writer.frame(frame, target, period))
            .and_then(|()| mixer.pump(&writer, elapsed, elapsed - SECOND / 10, false));
        if let Err(e) = written {
            error = Some(e.message());
            break;
        }
        recorded = target + period;
        index = (index + 1).max(clock.tick(false) * fps / SECOND);
    }

    let elapsed = clock.tick(true);
    let end = elapsed.max(recorded);
    if error.is_none()
        && let Err(e) = mixer.pump(&writer, elapsed, end, true)
    {
        error = Some(e.message());
    }
    if let Err(e) = writer.finish() {
        let message = error.unwrap_or_else(|| e.message());
        return Outcome {
            duration: 0,
            error: Some(message),
        };
    }
    Outcome {
        duration: recorded,
        error,
    }
}

#[cfg(test)]
mod device_tests {
    use super::{Options, Recorder};
    use crate::screen::Area;

    /// Records the SeedToolBox window for 4 s with system sound while a Windows sound plays.
    #[test]
    #[ignore]
    fn records_window_with_system_sound() {
        use windows::Win32::Foundation::RECT;
        use windows::Win32::UI::WindowsAndMessaging::*;
        let mut rect = RECT::default();
        unsafe {
            let window = FindWindowW(None, windows::core::w!("SeedToolBox")).expect("window");
            let _ = SetWindowPos(
                window,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE,
            );
            std::thread::sleep(std::time::Duration::from_millis(500));
            GetWindowRect(window, &mut rect).expect("rect");
            let path = std::path::PathBuf::from(std::env::var("STB_REC").expect("STB_REC"));
            let area = Area {
                x: rect.left,
                y: rect.top,
                w: (rect.right - rect.left) & !1,
                h: (rect.bottom - rect.top) & !1,
            };
            let options = Options {
                fps: 30,
                quality: 70,
                system_audio: true,
                microphone: false,
                cursor: false,
                clicks: false,
                keys: false,
                scale: 1.0,
            };
            let recorder = Recorder::prepare(path.clone(), area, options).expect("prepare");
            assert!(
                recorder.audio_errors.is_empty(),
                "{:?}",
                recorder.audio_errors
            );
            recorder.begin();
            let mut player = std::process::Command::new("powershell")
                .args(["-NoProfile", "-Command"])
                .arg("(New-Object Media.SoundPlayer 'C:\\Windows\\Media\\Alarm01.wav').PlaySync()")
                .spawn()
                .expect("play");
            std::thread::sleep(std::time::Duration::from_secs(4));
            let outcome = recorder.stop();
            let _ = player.kill();
            let _ = player.wait();
            let _ = SetWindowPos(
                window,
                Some(HWND_NOTOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE,
            );
            assert!(outcome.error.is_none(), "{:?}", outcome.error);
            let mut reader =
                super::super::reader::Reader::open(&path, area.w as u32, area.h as u32, true)
                    .expect("open");
            let mut peak = 0u16;
            while let Some((_, pcm)) = reader.audio().expect("audio") {
                peak = pcm.iter().fold(peak, |m, v| m.max(v.unsigned_abs()));
            }
            println!(
                "duration {} ms, audio peak {peak}/32767",
                outcome.duration / 10_000
            );
            assert!(peak > 500);
        }
    }
}
