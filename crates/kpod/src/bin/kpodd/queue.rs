//! Server queue mode: commands that change the prepared queue and the search
//! results shown in Explore. Network calls run on their own threads.

use serde_json::{json, Value};
use std::sync::atomic::Ordering;

use kpodd::{lock, queue};

use super::worker::{start_job, start_queue_update, Job};
use super::{
    current_config, playlist_mutex, set_error, set_status, status_mutex, QUEUE_UPDATE_RUNNING,
    WORKER_RUNNING,
};

/// Queue an episode. The server places it after the current episode when that
/// one has been started, so it needs to know the playback state.
pub(super) fn add(id: &str) {
    let (current_id, progress) = {
        let pl = lock(playlist_mutex());
        let current = pl.current_id.clone().unwrap_or_default();
        let progress = pl.progress_of(&current);
        (current, progress)
    };
    let started = {
        let st = lock(status_mutex());
        st.current_id == current_id && (st.playing || st.play_position > 0 || progress > 0)
    };
    change(
        "add",
        json!({ "id": id, "currentId": current_id, "currentStarted": started }),
    );
}

/// Send one queue change, then update Explore and the local queue.
pub(super) fn change(action: &'static str, body: Value) {
    std::thread::spawn(
        move || match queue::change(&current_config(), action, body) {
            Ok(()) => {
                refresh_search();
                sync_soon();
            }
            Err(error) => set_error(error),
        },
    );
}

/// Put the episode that is starting first. This waits for the server, so that a
/// queue mirrored during playback already has the new order.
pub(super) fn move_to_front(id: &str) {
    let body = json!({ "id": id, "position": 1 });
    if let Err(error) = queue::change(&current_config(), "move", body) {
        set_error(error);
    }
}

/// Subscribe the server to a feed.
pub(super) fn subscribe(url: &str) {
    let body = json!({ "url": url });
    std::thread::spawn(
        move || match queue::change(&current_config(), "feeds", body) {
            Ok(()) => refresh_search(),
            Err(error) => set_error(error),
        },
    );
}

/// Ask the server to re-read its feeds, then mirror the queue.
pub(super) fn refresh_feeds() {
    std::thread::spawn(
        || match queue::change(&current_config(), "refresh", json!({})) {
            Ok(()) if !WORKER_RUNNING.load(Ordering::SeqCst) => start_job(Job::Sync),
            Ok(()) => {}
            Err(error) => set_error(error),
        },
    );
}

/// Mirror the queue with a normal sync, or beside the worker during playback.
pub(super) fn sync_soon() {
    if !WORKER_RUNNING.load(Ordering::SeqCst) && !QUEUE_UPDATE_RUNNING.load(Ordering::SeqCst) {
        start_job(Job::Sync);
    } else if lock(status_mutex()).playing {
        start_queue_update();
    }
}

/// Tell the server that an episode started or finished.
pub(super) fn report_playback(id: &str, started: bool) {
    let cfg = current_config();
    if !cfg.queue_mode() {
        return;
    }
    let body = json!({ "id": id, "started": started });
    std::thread::spawn(move || {
        let _ = queue::change(&cfg, "playback", body);
    });
}

/// Repeat the current Explore search.
pub(super) fn refresh_search() {
    let (query, feed) = {
        let st = lock(status_mutex());
        (st.explore.query.clone(), st.explore.feed.clone())
    };
    search(query, feed);
}

/// Search the server catalog. A result for a query that has since changed is
/// dropped.
pub(super) fn search(query: String, feed: String) {
    set_status(|s| {
        s.explore.query = query.clone();
        s.explore.feed = feed.clone();
        s.explore.offset = 0;
        s.last_error = None;
    });
    std::thread::spawn(move || {
        let cfg = current_config();
        let result = queue::search(&cfg, &query, &feed);
        let shows = queue::shows(&cfg);
        set_status(|s| {
            if s.explore.query != query || s.explore.feed != feed {
                return;
            }
            match result {
                Ok(view) => s.explore = view,
                Err(error) => s.last_error = Some(error),
            }
            if let Ok(shows) = shows {
                s.queue_shows = shows;
            }
        });
    });
}
