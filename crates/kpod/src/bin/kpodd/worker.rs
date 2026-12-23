//! The single worker: runs one sync, refresh, download, or playback job at a
//! time. The server queue can also be mirrored beside a playback job.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use kpodd::playback::{self, After, PlayEnd};
use kpodd::{lock, status, sync, EPISODES_ROOT, LOG_PATH};

use super::{
    catalog_mutex, current_config, index_mutex, log, playlist_mutex, publish, queue,
    remember_progress, set_error, set_status, status_mutex, stores, transcript, update_playlist,
    write_status_file, PLAYING_JOB, QUEUE_UPDATE_RUNNING, STOP, WORKER_RUNNING,
};

static PLAYER: playback::Control = playback::Control::new();

const SUSPEND_LEASE_SECS: &str = "30";
const SUSPEND_RENEW_AFTER: Duration = Duration::from_secs(15);

/// Holds off system suspend while audio plays. The lease expires by itself if
/// the daemon dies.
struct SuspendDeferral {
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl SuspendDeferral {
    fn start() -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let done = Arc::clone(&stop);
        let worker = std::thread::spawn(move || {
            let mut last_renewal: Option<Instant> = None;
            while !done.load(Ordering::SeqCst) {
                let playing = lock(status_mutex()).playing;
                let ready = (playing || last_renewal.is_some()) && powerd_ready_to_suspend();
                if playing
                    && ready
                    && last_renewal.is_none_or(|at| at.elapsed() >= SUSPEND_RENEW_AFTER)
                    && set_suspend_deferral(SUSPEND_LEASE_SECS)
                {
                    last_renewal = Some(Instant::now());
                }
                if !playing && last_renewal.is_some() && ready {
                    let _ = set_suspend_deferral("0");
                }
                if !playing || !ready {
                    last_renewal = None;
                }
                for _ in 0..10 {
                    if done.load(Ordering::SeqCst) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
            if last_renewal.is_some() && powerd_ready_to_suspend() {
                let _ = set_suspend_deferral("0");
            }
        });
        Self {
            stop,
            worker: Some(worker),
        }
    }
}

impl Drop for SuspendDeferral {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn powerd_ready_to_suspend() -> bool {
    Command::new("lipc-get-prop")
        .args(["com.lab126.powerd", "state"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .is_some_and(|output| {
            String::from_utf8_lossy(&output.stdout)
                .trim()
                .eq_ignore_ascii_case("readyToSuspend")
        })
}

fn set_suspend_deferral(seconds: &str) -> bool {
    Command::new("lipc-set-prop")
        .args(["-i", "com.lab126.powerd", "deferSuspend", seconds])
        .status()
        .is_ok_and(|status| status.success())
}

pub(crate) enum Job {
    /// Fetch OPML feeds, auto-queue latest, download queued files.
    Sync,
    /// Re-read OPML + rebuild views; no downloads.
    Refresh,
    /// Stream one episode (then auto-advance) to the audio sink.
    Play(String),
    /// Download one queued episode.
    Download(String),
}

pub(super) fn start_job(job: Job) {
    if WORKER_RUNNING.swap(true, Ordering::SeqCst) {
        set_status(|s| {
            s.state = status::STATE_ERROR.to_string();
            s.last_error = Some("a sync or play is already running".to_string());
        });
        return;
    }
    STOP.store(false, Ordering::SeqCst);
    std::thread::spawn(move || run_job(job));
}

pub(super) fn start_queue_update() {
    if QUEUE_UPDATE_RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        if let Err(error) = stores().update_queue(&current_config()) {
            set_error(error);
        }
        QUEUE_UPDATE_RUNNING.store(false, Ordering::SeqCst);
    });
}

/// Play `id` now. While something else is playing, stop it and switch over; the
/// worker makes `id` current once the old episode's position is saved.
pub(super) fn request_play(id: String) {
    if PLAYING_JOB.load(Ordering::SeqCst) {
        let same = lock(status_mutex()).current_id == id;
        if !same || PLAYER.is_stopping() {
            PLAYER.switch_to(id);
        }
    } else if WORKER_RUNNING.load(Ordering::SeqCst) {
        set_error("busy - stop sync before playing");
    } else {
        PLAYER.reset();
        start_job(Job::Play(id));
    }
}

pub(super) fn stop_playback() {
    set_status(|s| s.state = status::STATE_STOPPING.to_string());
    PLAYER.stop();
    log("playback stop requested");
}

fn run_job(job: Job) {
    match job {
        Job::Sync => {
            log("sync start");
            set_status(|s| {
                s.state = status::STATE_RUNNING.to_string();
                s.started_at = Some(kpodd::now_epoch());
            });
            stores().sync(&current_config(), &STOP, &transcript::prefetch);
            if STOP.load(Ordering::SeqCst) {
                log("sync stopped by user");
            }
        }
        Job::Refresh => {
            log("refresh start");
            stores().refresh(&current_config());
        }
        Job::Download(id) => {
            log(&format!("download: {id}"));
            let catalog = lock(catalog_mutex()).clone();
            if let Err(error) = stores().download(&catalog, &id, None) {
                set_error(error);
            }
            publish();
        }
        Job::Play(id) => {
            PLAYING_JOB.store(true, Ordering::SeqCst);
            let deferral = SuspendDeferral::start();
            play_queue(id);
            drop(deferral);
            set_status(|s| s.playing = false);
            PLAYING_JOB.store(false, Ordering::SeqCst);
        }
    }
    STOP.store(false, Ordering::SeqCst);
    WORKER_RUNNING.store(false, Ordering::SeqCst);
    set_status(|s| {
        s.phase = status::PHASE_DONE.to_string();
        if s.state != status::STATE_ERROR {
            s.state = status::STATE_DONE.to_string();
        }
        s.finished_at = Some(kpodd::now_epoch());
    });
    log("task end");
}

/// Play `id`, then the rest of the queue, until it ends or playback is stopped.
fn play_queue(mut id: String) {
    let mut played = HashSet::new();
    loop {
        played.insert(id.clone());
        select(&id);
        match prepare_episode(&id) {
            Ok((title, path)) => {
                log(&format!("play start: {title} ({id})"));
                queue::report_playback(&id, true);
                play_episode(&id, &title, &path);
            }
            // Stopping or switching also cancels a download.
            Err(_) if PLAYER.is_stopping() => {}
            Err(error) => {
                log(&format!("play failed: {error}"));
                set_error(error);
                return;
            }
        }
        id = match PLAYER.after_episode() {
            After::Switch(next) => next,
            After::Stop => return,
            After::Advance => match lock(playlist_mutex()).next_unplayed(&id, &played) {
                Some(next) => next,
                None => return,
            },
        };
    }
}

/// Make `id` the current episode at its saved position, and move it to the front
/// here and on the server queue.
fn select(id: &str) {
    if lock(status_mutex()).current_id != id {
        let saved = lock(playlist_mutex()).progress_of(id);
        set_status(|s| {
            s.current_id = id.to_string();
            s.play_position = saved;
        });
    }
    let moved = update_playlist(|pl| {
        if !pl.contains(id) {
            return false;
        }
        pl.current_id = Some(id.to_string());
        pl.move_to_front(id)
    });
    publish();
    if moved && current_config().queue_mode() {
        queue::move_to_front(id);
    }
}

/// Resolve an episode to a playable file, downloading it first if needed.
fn prepare_episode(id: &str) -> Result<(String, PathBuf), String> {
    let catalog = lock(catalog_mutex()).clone();
    let (title, file) = sync::find_episode(&catalog, &lock(index_mutex()), id)
        .ok_or_else(|| format!("episode not found: {id}"))?;
    if !file.to_ascii_lowercase().ends_with(".mp3") {
        return Err(format!(
            "cannot play {title}: only mp3 episodes are playable on-device"
        ));
    }
    let path = Path::new(EPISODES_ROOT).join(&file);
    if !path.is_file() {
        log(&format!("play download: {title} ({id})"));
        stores().download(&catalog, id, Some(PLAYER.stop_flag()))?;
        if !path.is_file() {
            return Err(format!("could not download {title}"));
        }
    }
    Ok((title, path))
}

/// Play one file from the saved position until it ends, reopening it on a seek.
fn play_episode(id: &str, title: &str, path: &Path) {
    let on_play = || {
        write_status_file();
        remember_progress(false);
    };
    let mut start = lock(status_mutex()).play_position;
    loop {
        set_status(|s| {
            s.current = title.to_string();
            s.current_id = id.to_string();
            s.last_error = None;
            s.play_position = start;
            s.state = status::STATE_RUNNING.to_string();
        });
        publish();
        let end = playback::play_file(
            path,
            start,
            PLAYER.stop_flag(),
            status_mutex(),
            Path::new(LOG_PATH),
            &on_play,
        );
        match end {
            Ok(PlayEnd::Seek(at)) => {
                start = at;
                remember_progress(true);
                continue;
            }
            // Pause kills the sink, which can look like end-of-stream.
            Ok(PlayEnd::Finished) if !PLAYER.is_stopping() => {
                set_status(|s| s.play_position = 0);
                remember_progress(true);
                queue::report_playback(id, false);
            }
            Ok(_) => remember_progress(true),
            Err(error) => {
                log(&format!("playback error: {error}"));
                set_status(|s| {
                    s.playing = false;
                    s.last_error = Some(error);
                });
            }
        }
        return;
    }
}
