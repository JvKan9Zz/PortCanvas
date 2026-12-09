//! File-backed native playback. One latest video frame, system audio, no HTTP.
use crate::{
    media::{Reader, VideoFrame},
    media_audio::Audio,
};
use anyhow::{Context, Result};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
#[cfg(windows)]
use crate::media::VideoSample as SourceFrame;
#[cfg(target_os = "macos")]
use crate::media::VideoFrame as SourceFrame;

#[cfg(windows)]
fn read_source(reader: &mut Reader) -> Result<Option<SourceFrame>> { reader.read_sample() }

#[cfg(target_os = "macos")]
fn read_source(reader: &mut Reader) -> Result<Option<SourceFrame>> { reader.next_frame() }

enum DecodedFrame {
    Raw(VideoFrame),
    #[cfg(feature = "gui")]
    Shared(slint::SharedPixelBuffer<slint::Rgba8Pixel>),
}

#[cfg(feature = "gui")]
type RecycledPixels = Option<slint::SharedPixelBuffer<slint::Rgba8Pixel>>;
#[cfg(not(feature = "gui"))]
type RecycledPixels = ();

#[cfg(windows)]
fn decode(
    reader: &Reader,
    sample: SourceFrame,
    wallpaper: bool,
    recycled: RecycledPixels,
) -> Result<DecodedFrame> {
    #[cfg(feature = "gui")]
    if wallpaper {
        let mut recycled = recycled;
        return reader
            .decode_sample(
                &sample,
                WALLPAPER_MAX_EDGE,
                |width, height| {
                    if let Some(buf) = recycled.take() {
                        if buf.width() == width && buf.height() == height {
                            return buf;
                        }
                    }
                    slint::SharedPixelBuffer::new(width, height)
                },
                slint::SharedPixelBuffer::make_mut_bytes,
            )
            .map(DecodedFrame::Shared);
    }
    #[cfg(not(feature = "gui"))]
    let _ = recycled;
    reader
        .convert(sample, if wallpaper { WALLPAPER_MAX_EDGE } else { u32::MAX })
        .map(DecodedFrame::Raw)
}

#[cfg(target_os = "macos")]
fn decode(
    _: &Reader,
    frame: SourceFrame,
    _wallpaper: bool,
    recycled: RecycledPixels,
) -> Result<DecodedFrame> {
    #[cfg(feature = "gui")]
    if _wallpaper {
        if let Some(mut buf) = recycled {
            if buf.width() == frame.width && buf.height() == frame.height {
                buf.make_mut_bytes().copy_from_slice(&frame.rgba);
                return Ok(DecodedFrame::Shared(buf));
            }
        }
        return Ok(DecodedFrame::Shared(
            slint::SharedPixelBuffer::clone_from_slice(&frame.rgba, frame.width, frame.height),
        ));
    }
    #[cfg(not(feature = "gui"))]
    let _ = recycled;
    Ok(DecodedFrame::Raw(frame))
}

#[cfg(windows)]
const WALLPAPER_MAX_EDGE: u32 = 1600;
const PRESENT_INTERVAL: i64 = 333_333;

fn next_presentation(due: i64, timestamp: i64, now: i64) -> Option<i64> {
    // One millisecond of tolerance avoids deferring a frame at common 29.97/59.94 rates.
    let slot = timestamp.saturating_add(10_000);
    if slot < due || now.saturating_sub(timestamp) > PRESENT_INTERVAL {
        return None;
    }
    Some(slot - (slot - due) % PRESENT_INTERVAL + PRESENT_INTERVAL)
}

#[derive(Clone, Copy)]
struct Controls {
    paused: bool,
    volume: u8,
}
struct Shared {
    controls: Mutex<Controls>,
    stop: Arc<AtomicBool>,
    wake: Condvar,
    state: Mutex<State>,
    recycle: Mutex<RecycledPixels>,
}
#[derive(Default)]
pub struct State {
    pub frame: Option<Arc<VideoFrame>>,
    #[cfg(feature = "gui")]
    pixels: Option<slint::SharedPixelBuffer<slint::Rgba8Pixel>>,
    pub sequence: u64,
    pub loops: u64,
    pub position: i64,
    pub has_audio: bool,
    pub audio_active: bool,
    pub audio_volume: Option<f32>,
    pub error: Option<String>,
    pub audio_error: Option<String>,
}
impl State {
    fn replace_frame(&mut self, frame: DecodedFrame) {
        match frame {
            DecodedFrame::Raw(frame) => self.frame = Some(Arc::new(frame)),
            #[cfg(feature = "gui")]
            DecodedFrame::Shared(pixels) => self.pixels = Some(pixels),
        }
        self.sequence += 1;
    }

    #[cfg(feature = "gui")]
    pub fn shared_pixels(&self) -> Option<slint::SharedPixelBuffer<slint::Rgba8Pixel>> {
        self.pixels.clone()
    }

}

pub struct Playback {
    shared: Arc<Shared>,
    job: Option<JoinHandle<()>>,
}
struct Timeline {
    base: i64,
    anchor: Instant,
}
impl Timeline {
    fn now(&self) -> i64 {
        self.base + (self.anchor.elapsed().as_nanos() / 100) as i64
    }
    fn seek(&mut self, value: i64) {
        self.base = value;
        self.anchor = Instant::now();
    }
}
struct Engine {
    audio: Option<Audio>,
    audio_failed: bool,
    level: u8,
    paused: bool,
    timeline: Timeline,
    has_audio: bool,
}
impl Engine {
    fn position(&self) -> i64 {
        self.audio
            .as_ref()
            .filter(|a| !a.ended())
            .and_then(|a| a.time().ok())
            .unwrap_or_else(|| self.timeline.now())
    }
    fn audio_action<T>(
        &mut self,
        shared: &Shared,
        action: impl FnOnce(&Audio) -> Result<T>,
    ) -> Option<T> {
        match self.audio.as_ref().map(action) {
            Some(Ok(value)) => Some(value),
            Some(Err(error)) => {
                let now = self.position();
                self.audio.take();
                self.timeline.seek(now);
                self.audio_failed = true;
                let mut state = shared.state.lock().unwrap();
                state.audio_error = Some(error.to_string());
                state.audio_active = false;
                state.audio_volume = None;
                None
            }
            None => None,
        }
    }
    fn wait(&mut self, path: &Path, shared: &Arc<Shared>, target: i64) -> Result<bool> {
        loop {
            let control = *shared.controls.lock().unwrap();
            if shared.stop.load(Ordering::SeqCst) {
                return Ok(false);
            }
            if let Some(Some(now)) = self.audio_action(shared, |a| {
                if a.pump()? {
                    Ok(Some(a.time()?))
                } else {
                    Ok(None)
                }
            }) {
                self.timeline.seek(now);
            }
            if control.volume == 0 {
                self.audio_failed = false;
                if self.audio.is_some() {
                    let now = self.position();
                    self.audio.take();
                    self.timeline.seek(now);
                    let mut state = shared.state.lock().unwrap();
                    state.audio_active = false;
                    state.audio_volume = None;
                }
            }
            if control.paused {
                if !self.paused {
                    let now = self.position();
                    self.audio_action(shared, |a| a.pause());
                    self.timeline.seek(now);
                    self.paused = true;
                    shared.state.lock().unwrap().position = now;
                }
                let lock = shared.controls.lock().unwrap();
                if lock.paused && !shared.stop.load(Ordering::SeqCst) {
                    drop(shared.wake.wait(lock).unwrap());
                }
                continue;
            }
            if self.paused {
                self.timeline.seek(self.timeline.base);
                self.audio_action(shared, |a| a.resume());
                self.paused = false;
            }
            if control.volume > 0 && self.has_audio && !self.audio_failed && self.audio.is_none() {
                let now = self.timeline.now();
                match Audio::open(path, now, control.volume, shared.stop.clone()) {
                    Ok(audio) => {
                        self.audio_failed = audio.is_none();
                        self.audio = audio;
                        self.timeline.seek(now);
                        shared.state.lock().unwrap().audio_error = None;
                    }
                    Err(error) => {
                        if shared.stop.load(Ordering::SeqCst) {
                            return Ok(false);
                        }
                        shared.state.lock().unwrap().audio_error = Some(error.to_string());
                        self.audio_failed = true;
                    }
                }
            }
            if control.volume != self.level {
                self.audio_action(shared, |a| a.set_volume(control.volume));
                self.level = control.volume;
            }
            let now = self.position();
            {
                let mut state = shared.state.lock().unwrap();
                state.position = now;
                state.audio_active = self.audio.is_some();
                state.audio_volume = self.audio.as_ref().and_then(|a| a.volume().ok());
            }
            if now >= target {
                return Ok(true);
            }
            let lock = shared.controls.lock().unwrap();
            let delay = Duration::from_nanos(((target - now) as u64 * 100).min(20_000_000));
            drop(shared.wake.wait_timeout(lock, delay).unwrap());
        }
    }
}
impl Playback {
    pub fn open(path: PathBuf, volume: u8, paused: bool) -> Self {
        Self::open_with_mode(path, volume, paused, false)
    }

    pub fn open_wallpaper(path: PathBuf, volume: u8, paused: bool) -> Self {
        Self::open_with_mode(path, volume, paused, true)
    }

    fn open_with_mode(path: PathBuf, volume: u8, paused: bool, wallpaper: bool) -> Self {
        let shared = Arc::new(Shared {
            controls: Mutex::new(Controls { paused, volume }),
            stop: Arc::new(AtomicBool::new(false)),
            wake: Condvar::new(),
            state: Mutex::new(State::default()),
            recycle: Mutex::new(Default::default()),
        });
        let worker = shared.clone();
        let job = std::thread::spawn(move || {
            let result = run(&path, &worker, wallpaper);
            let mut state = worker.state.lock().unwrap();
            state.audio_active = false;
            if !worker.stop.load(Ordering::SeqCst) {
                if let Err(error) = result {
                    state.error = Some(format!("{error:#}"));
                }
            }
        });
        Self {
            shared,
            job: Some(job),
        }
    }
    pub fn paused(&self, value: bool) {
        let mut controls = self.shared.controls.lock().unwrap();
        if controls.paused != value {
            controls.paused = value;
            drop(controls);
            self.shared.wake.notify_all();
        }
    }
    pub fn volume(&self, value: u8) {
        self.shared.controls.lock().unwrap().volume = value.min(100);
        self.shared.wake.notify_all();
    }
    pub fn read<T>(&self, read: impl FnOnce(&State) -> T) -> T {
        read(&self.shared.state.lock().unwrap())
    }
    #[cfg(feature = "gui")]
    pub fn recycle_pixels(&self, buffer: slint::SharedPixelBuffer<slint::Rgba8Pixel>) {
        *self.shared.recycle.lock().unwrap() = Some(buffer);
    }
    pub fn close(&mut self) -> Result<()> {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.shared.wake.notify_all();
        if let Some(job) = self.job.take() {
            job.join()
                .map_err(|_| anyhow::anyhow!("视频播放线程异常。"))?;
        }
        Ok(())
    }
}
impl Drop for Playback {
    fn drop(&mut self) {
        let _ = self.close();
    }
}
fn first_frame(mut reader: Reader, wallpaper: bool) -> Result<(Reader, DecodedFrame, i64, i64)> {
    let first = read_source(&mut reader)?.context("视频没有可用画面。")?;
    let timestamp = first.timestamp_100ns;
    let duration = first.duration_100ns.unwrap_or(PRESENT_INTERVAL);
    let first = decode(&reader, first, wallpaper, Default::default())?;
    Ok((reader, first, timestamp, duration))
}

fn run(path: &Path, shared: &Arc<Shared>, wallpaper: bool) -> Result<()> {
    let open = || Reader::open(path).and_then(|reader| first_frame(reader, wallpaper));
    #[cfg(windows)]
    let initial = if wallpaper {
        Reader::open_wallpaper(path, WALLPAPER_MAX_EDGE)
            .and_then(|reader| first_frame(reader, true))
            .or_else(|_| open())
    } else {
        open()
    };
    #[cfg(target_os = "macos")]
    let initial = open();
    let (mut reader, first, mut last, mut duration) = initial?;
    let has_audio = reader.has_audio();
    let mut due = last.saturating_add(PRESENT_INTERVAL);
    {
        let mut state = shared.state.lock().unwrap();
        state.replace_frame(first);
        state.has_audio = has_audio;
    }
    let mut engine = Engine {
        audio: None,
        audio_failed: false,
        level: 0,
        paused: false,
        timeline: Timeline {
            base: 0,
            anchor: Instant::now(),
        },
        has_audio,
    };
    loop {
        if !engine.wait(path, shared, 0)? {
            break;
        }
        if let Some(frame) = read_source(&mut reader)? {
            if let Some(value) = frame.duration_100ns {
                duration = value;
            } else if frame.timestamp_100ns > last {
                duration = frame.timestamp_100ns - last;
            }
            last = frame.timestamp_100ns;
            if wallpaper {
                let Some(next) = next_presentation(due, last, engine.position()) else { continue };
                due = next;
            }
            if !engine.wait(path, shared, last)? {
                break;
            }
            let recycled = std::mem::take(&mut *shared.recycle.lock().unwrap());
            let frame = decode(&reader, frame, wallpaper, recycled)?;
            let mut state = shared.state.lock().unwrap();
            state.replace_frame(frame);
        } else {
            if !engine.wait(path, shared, last + duration)? {
                break;
            }
            reader.rewind()?;
            engine.audio_action(shared, |a| a.seek(0));
            engine.timeline.seek(0);
            last = 0;
            due = 0;
            shared.state.lock().unwrap().loops += 1;
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn presentation_skips_intermediate_and_late_source_frames() {
        let mut due = 0;
        let mut shown = 0;
        for i in 0..120 {
            let timestamp = i * 167_000;
            if let Some(next) = next_presentation(due, timestamp, timestamp) {
                due = next;
                shown += 1;
            }
        }
        assert_eq!(shown, 60);
        assert_eq!(next_presentation(due, due, due + PRESENT_INTERVAL + 1), None);
        assert!(next_presentation(due, due + 2 * PRESENT_INTERVAL, due + 2 * PRESENT_INTERVAL).is_some());
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "reads the video selected by PORTCANVAS_BENCH_VIDEO"]
    fn wallpaper_decode_workload() -> Result<()> {
        let path = PathBuf::from(std::env::var_os("PORTCANVAS_BENCH_VIDEO").context("video path required")?);
        for optimize in [false, true] {
            let reader = if optimize {
                Reader::open_wallpaper(&path, WALLPAPER_MAX_EDGE)
            } else {
                Reader::open(&path)
            };
            let mut reader = reader?;
            let elapsed = Instant::now();
            let (mut due, mut input, mut output, mut bytes) = (0, 0, 0, 0u64);
            let mut size = (0, 0);
            while input < 180 {
                let Some(sample) = reader.read_sample()? else { break };
                input += 1;
                if optimize {
                    let timestamp = sample.timestamp_100ns;
                    let Some(next) = next_presentation(due, timestamp, timestamp) else { continue };
                    due = next;
                }
                let frame = reader.convert(sample, if optimize { WALLPAPER_MAX_EDGE } else { u32::MAX })?;
                size = (frame.width, frame.height);
                output += 1;
                bytes += frame.rgba.len() as u64;
                std::hint::black_box(&frame);
            }
            anyhow::ensure!(input == 180 && output > 0, "benchmark requires at least 180 video samples");
            println!(
                "wallpaper mode={} input={} converted={} size={}x{} bytes={} elapsed_ms={}",
                if optimize { "capped" } else { "full" },
                input, output, size.0, size.1, bytes, elapsed.elapsed().as_millis(),
            );
        }
        Ok(())
    }

    #[cfg(all(windows, not(feature = "gui")))]
    #[test]
    #[ignore = "requires a Windows audio output endpoint"]
    fn wallpaper_video_follows_the_audio_clock() -> Result<()> {
        let root = PathBuf::from(std::env::var_os("WCS_TEST_ROOT").context("isolated test root")?);
        let path = root.join("audio-clock.mp4");
        crate::media::write_av_fixture(&path)?;
        let mut player = Playback::open_wallpaper(path.clone(), 1, false);
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline
            && !player.read(|state| state.audio_active && state.sequence >= 6)
        {
            if let Some(error) = player.read(|state| state.audio_error.clone().or(state.error.clone())) {
                anyhow::bail!("Audio clock unavailable: {error}");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let drift = player.read(|state| {
            state.frame.as_ref().filter(|_| state.audio_active)
                .map(|frame| state.position.abs_diff(frame.timestamp_100ns))
        }).context("Audio clock never became active")?;
        assert!(drift <= 1_000_000, "A/V drift exceeds 100ms: {drift} ticks");
        player.close()?;
        std::fs::remove_file(path)?;
        Ok(())
    }

    #[test]
    fn video_loops_pauses_and_releases_its_file() -> Result<()> {
        let root =
            PathBuf::from(std::env::var_os("WCS_TEST_ROOT").unwrap()).join("background-playback");
        std::fs::create_dir_all(&root)?;
        let path = root.join("silent.mp4");
        crate::media::write_fixture(&path)?;
        let mut player = Playback::open_wallpaper(path.clone(), 0, false);
        let end = Instant::now() + Duration::from_secs(12);
        while player.read(|s| s.loops) < 1 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(player.read(|s| s.error.is_none() && s.loops >= 1));
        player.paused(true);
        std::thread::sleep(Duration::from_millis(100));
        let before = player.read(|s| s.sequence);
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(player.read(|s| s.sequence), before);
        player.paused(false);
        let resume_deadline = Instant::now() + Duration::from_secs(5);
        while player.read(|s| s.sequence) <= before && Instant::now() < resume_deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            player.read(|s| s.sequence) > before,
            "playback sequence did not advance after resume (before={before}, error={:?})",
            player.read(|s| s.error.clone())
        );
        player.close()?;
        std::fs::remove_file(path)?;
        std::fs::remove_dir(root)?;
        Ok(())
    }
}
