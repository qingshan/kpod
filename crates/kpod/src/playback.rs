//! On-device playback: decode an mp3 with `minimp3` and stream raw PCM into the
//! device's GStreamer `mixersink`, which feeds audiomgrd and the connected
//! Bluetooth speaker (the Oasis has no internal speaker). The WAF's WebKit has
//! no HTML5 media backend, so it only sends `play_start` / `play_stop`.
//!
//! Pipeline: `gst-launch-0.10 fdsrc ! audio/x-raw-int,rate=..,channels=..,width=16,depth=16,signed=true,endianness=1234 ! mixersink`

use minimp3::{Decoder, Frame};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::status::Status;
use crate::voice::SpokenWord;
use crate::{lock, mutate_status};

/// The device's GStreamer pipeline, consuming raw s16le PCM on stdin. Dropping
/// it closes stdin (end of stream) and waits for the process to exit.
struct Sink(Child);

impl Sink {
    fn spawn(rate: u32, channels: u16) -> Result<Self, String> {
        let caps = format!(
            "audio/x-raw-int,rate={rate},channels={channels},width=16,depth=16,signed=true,endianness=1234"
        );
        Command::new("gst-launch-0.10")
            .args(["fdsrc", "!", &caps, "!", "mixersink"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(Self)
            .map_err(|e| format!("could not start gst-launch-0.10 ({e}): {GST_HINT}"))
    }

    fn write(&mut self, frame: &Frame) -> std::io::Result<()> {
        match self.0.stdin.as_mut() {
            Some(stdin) => stdin.write_all(frame_bytes(frame)),
            None => Err(std::io::ErrorKind::BrokenPipe.into()),
        }
    }

    /// Drop audio that is already queued in the pipeline.
    fn kill(&mut self) {
        let _ = self.0.kill();
    }
}

impl Drop for Sink {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let _ = self.0.wait();
    }
}

const GST_HINT: &str =
    "playback needs the device's GStreamer; install a package that ships gst-launch-0.10";

fn frame_bytes(f: &Frame) -> &[u8] {
    // Frame.data is Vec<i16> (interleaved, native endian — little on ARM).
    let ptr = f.data.as_ptr() as *const u8;
    // SAFETY: i16 slice viewed as bytes; length = 2 * data.len().
    unsafe { std::slice::from_raw_parts(ptr, f.data.len() * 2) }
}

/// Keep the decoder from filling the sink with seconds of audio ahead of playback.
fn pace_output(started: Instant, samples_written: u64, rate: u32, stop: &AtomicBool) {
    let audio_time = Duration::from_secs_f64(samples_written as f64 / rate as f64);
    let allowed_ahead = Duration::from_millis(250);
    let target = audio_time.saturating_sub(allowed_ahead);
    while !stop.load(Ordering::SeqCst) {
        let now = started.elapsed();
        if now >= target {
            break;
        }
        std::thread::sleep((target - now).min(Duration::from_millis(50)));
    }
}

/// How a `play_file` call ended. `Seek` means reopen the same file at that second.
pub enum PlayEnd {
    Finished,
    Stopped,
    Seek(u64),
}

/// What the playback job does when an episode ends.
#[derive(Debug, PartialEq, Eq)]
pub enum After {
    /// The user picked another episode while this one was playing.
    Switch(String),
    Stop,
    Advance,
}

/// Stop and switch requests for the playback job.
pub struct Control {
    stop: AtomicBool,
    next: Mutex<Option<String>>,
}

impl Control {
    pub const fn new() -> Self {
        Self {
            stop: AtomicBool::new(false),
            next: Mutex::new(None),
        }
    }

    /// Forget old requests. Call before starting a playback job.
    pub fn reset(&self) {
        self.request(None, false);
    }

    /// End the playback job.
    pub fn stop(&self) {
        self.request(None, true);
        kill_sink();
    }

    /// End the current episode and play `id` instead.
    pub fn switch_to(&self, id: String) {
        self.request(Some(id), true);
        kill_sink();
    }

    fn request(&self, next: Option<String>, stop: bool) {
        let mut slot = lock(&self.next);
        *slot = next;
        self.stop.store(stop, Ordering::SeqCst);
    }

    /// Set while the current episode has been asked to end.
    pub fn stop_flag(&self) -> &AtomicBool {
        &self.stop
    }

    pub fn is_stopping(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    /// Take the pending request once the current episode has ended.
    pub fn after_episode(&self) -> After {
        let mut slot = lock(&self.next);
        let stopped = self.stop.swap(false, Ordering::SeqCst);
        match slot.take() {
            Some(id) => After::Switch(id),
            None if stopped => After::Stop,
            None => After::Advance,
        }
    }
}

impl Default for Control {
    fn default() -> Self {
        Self::new()
    }
}

/// Kill the sink so a blocked write returns.
fn kill_sink() {
    let _ = Command::new("pkill")
        .args(["-f", "gst-launch-0.10 fdsrc"])
        .output();
}

static SEEK_TO: AtomicI64 = AtomicI64::new(-1);

/// Ask the active playback loop to move to an absolute position, in seconds.
pub fn request_seek(seconds: u64) {
    SEEK_TO.store(seconds as i64, Ordering::SeqCst);
}

fn take_seek() -> Option<u64> {
    let v = SEEK_TO.swap(-1, Ordering::SeqCst);
    if v >= 0 {
        Some(v as u64)
    } else {
        None
    }
}

/// Byte offset of each second of one mp3, extended as later seconds are needed.
struct Mp3Index {
    path: String,
    offsets: Vec<u64>,
    next_pos: u64,
    samples: u64,
    rate: u32,
}

impl Mp3Index {
    fn new(path: String) -> Self {
        Self {
            path,
            offsets: Vec::new(),
            next_pos: 0,
            samples: 0,
            rate: 0,
        }
    }
}

static MP3_INDEX: Mutex<Option<Mp3Index>> = Mutex::new(None);

/// Byte offset of the MPEG frame that begins `target_secs` into `path`.
fn mp3_byte_at(path: &Path, target_secs: u64) -> Option<u64> {
    let key = path.to_string_lossy().into_owned();
    let mut guard = lock(&MP3_INDEX);
    let stale = !matches!(guard.as_ref(), Some(idx) if idx.path == key);
    if stale {
        *guard = Some(Mp3Index::new(key));
    }
    let idx = guard.as_mut()?;
    extend_mp3_index(path, idx, target_secs)?;
    idx.offsets.get(target_secs as usize).copied()
}

/// Enough buffered bytes to hold the largest Layer III frame (1441) and the
/// next header.
const MIN_BUFFERED: usize = 2048;

fn extend_mp3_index(path: &Path, idx: &mut Mp3Index, target_secs: u64) -> Option<()> {
    let mut file = std::fs::File::open(path).ok()?;
    if idx.offsets.is_empty() {
        let mut hdr = [0u8; 10];
        let n = file.read(&mut hdr).unwrap_or(0);
        idx.next_pos = if n >= 10 { id3v2_end(&hdr) } else { 0 };
    }
    file.seek(SeekFrom::Start(idx.next_pos)).ok()?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 64 * 1024];
    let mut eof = false;
    while idx.offsets.len() <= target_secs as usize {
        if buf.len() < MIN_BUFFERED && !eof {
            let n = file.read(&mut chunk).unwrap_or(0);
            buf.extend_from_slice(&chunk[..n]);
            eof = n == 0;
            continue;
        }
        if buf.len() < 4 {
            return None;
        }
        let mut i = 0usize;
        while i + 4 <= buf.len() && idx.offsets.len() <= target_secs as usize {
            let Some((len, rate, spf)) = mpeg_frame(&buf[i..i + 4]) else {
                i += 1;
                continue;
            };
            let next = i + len;
            if next + 4 > buf.len() && !eof {
                break;
            }
            // A real frame is complete and followed by another header.
            let complete = match buf.get(next..next + 4) {
                Some(header) => mpeg_frame(header).is_some(),
                None => next <= buf.len(),
            };
            if !complete {
                i += 1;
                continue;
            }
            if idx.rate == 0 {
                idx.rate = rate;
            }
            let second = idx.samples / u64::from(idx.rate);
            while idx.offsets.len() as u64 <= second {
                idx.offsets.push(idx.next_pos + i as u64);
            }
            idx.samples += u64::from(spf);
            i = next;
        }
        idx.next_pos += i as u64;
        buf.drain(..i);
    }
    Some(())
}

fn id3v2_end(hdr: &[u8]) -> u64 {
    if hdr.len() >= 10 && &hdr[0..3] == b"ID3" {
        let size = ((hdr[6] as u64 & 0x7f) << 21)
            | ((hdr[7] as u64 & 0x7f) << 14)
            | ((hdr[8] as u64 & 0x7f) << 7)
            | (hdr[9] as u64 & 0x7f);
        10 + size
    } else {
        0
    }
}

/// `(frame_bytes, sample_rate, samples_per_frame)` for a Layer III header.
fn mpeg_frame(h: &[u8]) -> Option<(usize, u32, u32)> {
    if h.len() < 4 || h[0] != 0xff || h[1] & 0xe0 != 0xe0 {
        return None;
    }
    let version = (h[1] >> 3) & 0x3;
    let layer = (h[1] >> 1) & 0x3;
    if version == 1 || layer != 1 {
        return None;
    }
    let br_idx = (h[2] >> 4) & 0xf;
    let sr_idx = (h[2] >> 2) & 0x3;
    let pad = ((h[2] >> 1) & 1) as usize;
    if br_idx == 0 || br_idx == 15 || sr_idx == 3 {
        return None;
    }
    let (bitrate, rate, spf, scale) = if version == 3 {
        (
            MPEG1_L3_BITRATE[br_idx as usize],
            MPEG1_RATE[sr_idx as usize],
            1152u32,
            144u32,
        )
    } else {
        (
            MPEG2_L3_BITRATE[br_idx as usize],
            if version == 2 {
                MPEG2_RATE[sr_idx as usize]
            } else {
                MPEG25_RATE[sr_idx as usize]
            },
            576u32,
            72u32,
        )
    };
    let len = ((scale as usize) * (bitrate as usize) * 1000) / (rate as usize) + pad;
    if len < 24 {
        return None;
    }
    Some((len, rate, spf))
}

const MPEG1_L3_BITRATE: [u32; 16] = [
    0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0,
];
const MPEG2_L3_BITRATE: [u32; 16] = [
    0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0,
];
const MPEG1_RATE: [u32; 3] = [44100, 48000, 32000];
const MPEG2_RATE: [u32; 3] = [22050, 24000, 16000];
const MPEG25_RATE: [u32; 3] = [11025, 12000, 8000];

/// Decode `path` (mp3) and stream PCM to the device's audio sink until the
/// file ends, `stop` is set, or a seek asks to reopen at another second.
pub fn play_file(
    path: &Path,
    start_secs: u64,
    stop: &AtomicBool,
    status: &Mutex<Status>,
    log_path: &Path,
    on_update: &dyn Fn(),
) -> Result<PlayEnd, String> {
    let file = std::fs::File::open(path)
        .map_err(|e| format!("could not open {}: {}", path.display(), e))?;
    let mut decoder = Decoder::new(std::io::BufReader::new(file));

    // First frame: validates the file and gives us the sample rate/channels
    // the sink caps must match.
    let first = decoder
        .next_frame()
        .map_err(|e| format!("could not decode {}: {:?}", path.display(), e))?;
    let rate = first.sample_rate;
    let channels = first.channels;
    let mut frames_played: u64 = 0;
    let mut samples_written: u64 = 0;
    let mut output_started: Option<Instant> = None;
    let mut preload = Some(first);
    if start_secs > 0 {
        if let Some(off) = mp3_byte_at(path, start_secs) {
            let mut f = std::fs::File::open(path)
                .map_err(|e| format!("could not open {}: {}", path.display(), e))?;
            f.seek(SeekFrom::Start(off))
                .map_err(|e| format!("could not seek {}: {}", path.display(), e))?;
            decoder = Decoder::new(std::io::BufReader::new(f));
            frames_played = start_secs.saturating_mul(rate as u64);
            preload = None;
        }
    }
    let skip_until = if preload.is_some() {
        start_secs.saturating_mul(rate as u64)
    } else {
        frames_played
    };

    let mut voice = SpokenWord::new(rate as u32, channels, lock(status).spoken_word);
    let mut sink = Sink::spawn(rate as u32, channels as u16)?;
    mutate_status(status, on_update, |s| {
        s.playing = true;
        s.play_position = frames_played / rate as u64;
    });

    let end = loop {
        if stop.load(Ordering::SeqCst) {
            break PlayEnd::Stopped;
        }
        if let Some(target) = take_seek() {
            mutate_status(status, on_update, |s| {
                s.play_position = target;
            });
            break PlayEnd::Seek(target);
        }
        let mut frame = match preload.take().map_or_else(|| decoder.next_frame(), Ok) {
            Ok(frame) => frame,
            Err(minimp3::Error::Eof) => break PlayEnd::Finished,
            Err(e) => return Err(format!("decode error: {:?}", e)),
        };
        let n = frame.data.len() as u64 / channels as u64;
        if frames_played >= skip_until {
            let spoken_word = lock(status).spoken_word;
            voice.process(&mut frame.data, spoken_word);
            if let Err(e) = sink.write(&frame) {
                if stop.load(Ordering::SeqCst) {
                    break PlayEnd::Stopped;
                }
                // The output went away (speaker disconnected). Playback simply
                // ends; the user does not need an error.
                if e.kind() == std::io::ErrorKind::BrokenPipe && samples_written > 0 {
                    break PlayEnd::Finished;
                }
                return Err(format!("gst write failed: {}", e));
            }
            let started = *output_started.get_or_insert_with(Instant::now);
            samples_written += n;
            pace_output(started, samples_written, rate as u32, stop);
        }
        frames_played += n;
        // About once a second, so the transcript can follow playback.
        if frames_played % (rate as u64) < n {
            mutate_status(status, on_update, |s| {
                s.play_position = frames_played / rate as u64;
            });
        }
    };

    if matches!(end, PlayEnd::Seek(_)) {
        // The caller reopens the file. Audio queued from the old position must
        // not play after the transcript has moved.
        sink.kill();
        return Ok(end);
    }
    drop(sink);
    mutate_status(status, on_update, |s| {
        s.playing = false;
    });
    crate::sync::log_line(
        log_path,
        &format!(
            "playback {}: {} ({}s of {}Hz/{}ch)",
            if matches!(end, PlayEnd::Stopped) {
                "stopped"
            } else {
                "done"
            },
            path.display(),
            frames_played / rate as u64,
            rate,
            channels
        ),
    );
    Ok(end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_bytes_length_matches() {
        let f = Frame {
            data: vec![0i16; 2304],
            sample_rate: 44100,
            channels: 2,
            layer: 3,
            bitrate: 128,
        };
        assert_eq!(frame_bytes(&f).len(), 2304 * 2);
    }

    #[test]
    fn a_switch_plays_the_chosen_episode_and_a_stop_ends_the_job() {
        let control = Control::new();
        assert_eq!(control.after_episode(), After::Advance);
        control.request(Some("b".into()), true);
        assert!(control.is_stopping());
        assert_eq!(control.after_episode(), After::Switch("b".into()));
        assert!(
            !control.is_stopping(),
            "the new episode must not be stopped"
        );
        control.request(Some("c".into()), true);
        control.request(None, true);
        assert_eq!(control.after_episode(), After::Stop);
        assert_eq!(control.after_episode(), After::Advance);
    }

    #[test]
    fn mpeg1_layer3_frame_is_417_bytes() {
        // 128 kbps, 44100 Hz, no padding.
        let header = [0xff, 0xfb, 0x90, 0x00];
        let (len, rate, spf) = mpeg_frame(&header).expect("frame");
        assert_eq!(len, 417);
        assert_eq!(rate, 44100);
        assert_eq!(spf, 1152);
    }

    #[test]
    fn index_finds_a_later_second() {
        let header = [0xff, 0xfb, 0x90, 0x00];
        let frame = vec![header[0], header[1], header[2], header[3]];
        let body = vec![0u8; 417 - 4];
        let mut data = Vec::new();
        // ~39 frames per second. Two seconds is enough.
        for _ in 0..80 {
            data.extend_from_slice(&frame);
            data.extend_from_slice(&body);
        }
        let path = std::env::temp_dir().join(format!("kpod-mp3-{}", crate::now_epoch()));
        std::fs::write(&path, &data).unwrap();
        let off = mp3_byte_at(&path, 1).expect("offset");
        assert!(off > 400, "{off}");
        assert!(off < 40 * 417, "{off}");
        let _ = std::fs::remove_file(&path);
        MP3_INDEX.lock().unwrap().take();
    }

    #[test]
    fn index_does_not_drift_across_read_chunks() {
        let mut frame = vec![0xff, 0xfb, 0x90, 0x00];
        frame.resize(417, 0);
        let path = std::env::temp_dir().join(format!("kpod-mp3-long-{}", std::process::id()));
        std::fs::write(&path, frame.repeat(5000)).unwrap();
        // The first frame that starts at or after 60 seconds.
        let expected = (60u64 * 44100).div_ceil(1152) * 417;
        let mut idx = Mp3Index::new(String::new());
        extend_mp3_index(&path, &mut idx, 60).expect("index");
        assert_eq!(idx.offsets[60], expected);
        let _ = std::fs::remove_file(&path);
    }
}
