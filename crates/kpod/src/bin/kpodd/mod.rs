//! The daemon's shared state and the helpers its threads use to change it.

use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use kpodd::catalog::{self, CatalogEpisode};
use kpodd::config::{self, Config};
use kpodd::index::{self, IndexedEpisode};
use kpodd::playlist::{self, Playlist};
use kpodd::status::Status;
use kpodd::store::write_atomic;
use kpodd::sync::{self, Stores};
use kpodd::{
    lock, mutate_status, CATALOG_PATH, CONFIG_PATH, INDEX_PATH, LOG_PATH, PLAYLIST_PATH,
    STATUS_PATH,
};

mod bluetooth;
mod buttons;
mod dispatcher;
mod queue;
mod subscriptions;
mod transcript;
mod worker;

pub(super) use dispatcher::dispatch;

/// How often the server queue is mirrored.
const QUEUE_POLL: Duration = Duration::from_secs(45);

/// Start the threads that watch the page buttons and the Bluetooth speaker.
pub(super) fn spawn_watchers() {
    buttons::spawn();
    bluetooth::spawn();
}

/// A worker job (sync, refresh, download, or playback) is running.
static WORKER_RUNNING: AtomicBool = AtomicBool::new(false);
static QUEUE_UPDATE_RUNNING: AtomicBool = AtomicBool::new(false);
/// The running worker job is playback.
static PLAYING_JOB: AtomicBool = AtomicBool::new(false);
/// Stops the sync job.
static STOP: AtomicBool = AtomicBool::new(false);
static STATUS: OnceLock<Mutex<Status>> = OnceLock::new();
static INDEX: OnceLock<Mutex<Vec<IndexedEpisode>>> = OnceLock::new();
static CATALOG: OnceLock<Mutex<Vec<CatalogEpisode>>> = OnceLock::new();
static PLAYLIST: OnceLock<Mutex<Playlist>> = OnceLock::new();

fn status_mutex() -> &'static Mutex<Status> {
    STATUS.get_or_init(|| Mutex::new(Status::default()))
}

fn index_mutex() -> &'static Mutex<Vec<IndexedEpisode>> {
    INDEX.get_or_init(|| Mutex::new(index::load(Path::new(INDEX_PATH))))
}

fn catalog_mutex() -> &'static Mutex<Vec<CatalogEpisode>> {
    CATALOG.get_or_init(|| Mutex::new(catalog::load(Path::new(CATALOG_PATH))))
}

fn playlist_mutex() -> &'static Mutex<Playlist> {
    PLAYLIST.get_or_init(|| Mutex::new(playlist::load(Path::new(PLAYLIST_PATH))))
}

fn stores() -> Stores<'static> {
    Stores {
        index: index_mutex(),
        catalog: catalog_mutex(),
        playlist: playlist_mutex(),
        status: status_mutex(),
        log_path: Path::new(LOG_PATH),
        on_update: &write_status_file,
    }
}

fn write_status_file() {
    // One writer at a time, so an older snapshot cannot replace a newer one.
    static WRITER: Mutex<()> = Mutex::new(());
    let _writer = lock(&WRITER);
    let _ = write_atomic(Path::new(STATUS_PATH), status_json());
}

pub(super) fn set_status(f: impl FnOnce(&mut Status)) {
    mutate_status(status_mutex(), &write_status_file, f);
}

/// Show `message` under the player controls.
pub(super) fn set_error(message: impl Into<String>) {
    let message = message.into();
    set_status(|s| s.last_error = Some(message));
}

fn log(message: &str) {
    sync::log_line(Path::new(LOG_PATH), message);
}

fn current_config() -> Config {
    config::load(Path::new(CONFIG_PATH))
}

/// Change and save the config. A failed save is shown to the user.
fn update_config(change: impl FnOnce(&mut Config)) -> Option<Config> {
    let mut cfg = current_config();
    change(&mut cfg);
    match config::save(Path::new(CONFIG_PATH), &cfg) {
        Ok(()) => Some(cfg),
        Err(e) => {
            set_error(format!("could not save config: {e}"));
            None
        }
    }
}

/// Change the playlist and save it before anyone else can change it again.
fn update_playlist<T>(change: impl FnOnce(&mut Playlist) -> T) -> T {
    let mut playlist = lock(playlist_mutex());
    let result = change(&mut playlist);
    if let Err(e) = playlist::save(Path::new(PLAYLIST_PATH), &playlist) {
        log(&format!("warning: could not save playlist: {e}"));
    }
    result
}

/// Rebuild the WAF views from the shared state.
fn publish() {
    let feeds = lock(status_mutex()).feeds.clone();
    if feeds.is_empty() {
        // Re-read the subscriptions, in case the OPML file was just added.
        stores().refresh(&current_config());
    } else {
        stores().publish(&feeds);
    }
}

pub(super) fn status_json() -> String {
    lock(status_mutex()).to_json()
}

/// Publish the saved state, then keep the server queue mirrored if there is one.
pub(super) fn initialize() {
    let cfg = current_config();
    set_status(|s| {
        s.max_episodes = cfg.max_episodes;
        s.compact = cfg.compact;
        s.spoken_word = cfg.spoken_word;
        s.transcript_api = !cfg.transcript_api.trim().is_empty();
        s.queue_mode = cfg.queue_mode();
    });
    stores().refresh(&cfg);
    let current = {
        let pl = lock(playlist_mutex());
        pl.current_id.clone().map(|id| (pl.progress_of(&id), id))
    };
    if let Some((saved, id)) = current {
        if saved > 0 {
            set_status(|s| s.play_position = saved);
        }
        queue::report_playback(&id, saved > 0);
    }
    log("daemon start");
    if cfg.queue_mode() {
        worker::start_job(worker::Job::Sync);
        std::thread::spawn(|| loop {
            std::thread::sleep(QUEUE_POLL);
            queue::sync_soon();
            queue::refresh_search();
        });
    }
}

/// Store the current episode's position. While audio is running, skip writes
/// until the position has moved at least 10 seconds.
fn remember_progress(force: bool) {
    let (id, pos, playing) = {
        let st = lock(status_mutex());
        (st.current_id.clone(), st.play_position, st.playing)
    };
    if id.is_empty() {
        return;
    }
    let prev = lock(playlist_mutex()).progress_of(&id);
    if pos == prev || (!force && playing && pos.abs_diff(prev) < 10) {
        return;
    }
    update_playlist(|pl| pl.set_progress(&id, pos));
}
