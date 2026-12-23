//! Runs the commands queued by the LIPC `cmd` property, one at a time.

use serde_json::json;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Receiver;

use kpodd::command::Op;
use kpodd::{lock, playback, status};

use super::worker::{self, start_job, Job};
use super::{
    bluetooth, current_config, index_mutex, log, playlist_mutex, publish, queue, remember_progress,
    set_error, set_status, status_mutex, subscriptions, transcript, update_config, update_playlist,
    STOP, WORKER_RUNNING,
};

pub(crate) fn dispatch(rx: Receiver<Op>) {
    for op in rx {
        run(op);
    }
}

fn run(op: Op) {
    match op {
        Op::SyncNow if current_config().queue_mode() => queue::refresh_feeds(),
        Op::SyncNow => start_job(Job::Sync),
        Op::Refresh => start_job(Job::Refresh),
        Op::SyncStop => {
            STOP.store(true, Ordering::SeqCst);
            set_status(|s| s.state = status::STATE_STOPPING.to_string());
            log("stop requested");
        }
        Op::ConfigSet { max_episodes } => set_max_episodes(max_episodes),
        Op::ExploreQuery {
            query,
            feed,
            offset,
        } => explore(query, feed, offset),
        Op::PlaylistAdd { id } => add_to_playlist(id),
        Op::PlaylistMove { id, dir, position } => {
            if current_config().queue_mode() {
                queue::change(
                    "move",
                    json!({ "id": id, "dir": dir, "position": position }),
                );
                return;
            }
            update_playlist(|pl| match position {
                Some(position) => pl.move_to(&id, position),
                None => pl.move_by(&id, dir),
            });
            publish();
            log("playlist move");
        }
        Op::PlaylistRemove { id } => {
            if current_config().queue_mode() {
                queue::change("remove", json!({ "id": id }));
                return;
            }
            update_playlist(|pl| pl.remove(&id));
            publish();
            log("playlist remove");
        }
        Op::TranscriptOpen { id } => transcript::open(id),
        Op::PlayStart { id } => play(id),
        Op::PlayStop => worker::stop_playback(),
        Op::PlayNext => play_neighbor(1),
        Op::PlayPrev => play_neighbor(-1),
        Op::PlaySeek { delta } => seek_by(delta),
        Op::BtToggle => bluetooth::toggle(),
        Op::UiSet { compact } => {
            if update_config(|cfg| cfg.compact = compact).is_some() {
                set_status(|s| s.compact = compact);
            }
        }
        Op::EqSet { spoken_word } => {
            if update_config(|cfg| cfg.spoken_word = spoken_word).is_some() {
                set_status(|s| s.spoken_word = spoken_word);
            }
        }
        Op::LibraryQuery { query } => subscriptions::search(query),
        Op::FeedAdd { url, title } => subscriptions::add(&url, &title),
    }
}

fn set_max_episodes(max_episodes: u64) {
    let max_episodes = max_episodes.clamp(1, 1000);
    if update_config(|cfg| cfg.max_episodes = max_episodes).is_some() {
        set_status(|s| s.max_episodes = max_episodes);
        log(&format!("max episodes set to {max_episodes}"));
        start_job(Job::Refresh);
    }
}

fn explore(query: String, feed: String, offset: u64) {
    if current_config().queue_mode() {
        queue::search(query, feed);
        return;
    }
    set_status(|s| {
        s.explore.query = query;
        s.explore.feed = feed;
        s.explore.offset = offset;
        s.last_error = None;
    });
    publish();
}

fn add_to_playlist(id: String) {
    if id.is_empty() {
        set_error("playlist_add needs an episode id");
        return;
    }
    if current_config().queue_mode() {
        queue::add(&id);
        return;
    }
    let added = update_playlist(|pl| pl.add(&id));
    publish();
    log("playlist add");
    if !added {
        return;
    }
    transcript::prefetch(&id);
    let on_disk = lock(index_mutex()).iter().any(|e| e.id == id);
    if !on_disk && !WORKER_RUNNING.load(Ordering::SeqCst) {
        start_job(Job::Download(id));
    }
}

/// Play `requested`, or the current (else first) queue entry when it is empty.
fn play(requested: String) {
    let id = if requested.is_empty() {
        let pl = lock(playlist_mutex());
        pl.current_id.clone().or_else(|| pl.items.first().cloned())
    } else {
        Some(requested)
    };
    let Some(id) = id else {
        set_error("playlist is empty");
        return;
    };
    // Playing an episode that is not queued also queues it.
    if update_playlist(|pl| pl.add(&id)) {
        transcript::prefetch(&id);
    }
    worker::request_play(id);
}

/// Play the queue entry before (`-1`) or after (`1`) the current one.
fn play_neighbor(dir: i32) {
    let id = {
        let pl = lock(playlist_mutex());
        pl.current_id
            .as_ref()
            .or_else(|| pl.items.first())
            .and_then(|current| pl.neighbor(current, dir))
    };
    if let Some(id) = id {
        worker::request_play(id);
    }
}

fn seek_by(delta: i64) {
    let (position, duration, playing) = {
        let st = lock(status_mutex());
        let duration = st
            .playlist
            .iter()
            .find(|item| item.id == st.current_id)
            .and_then(|item| item.duration)
            .filter(|&duration| duration > 0);
        (st.play_position, duration, st.playing)
    };
    let target = position
        .saturating_add_signed(delta)
        .min(duration.unwrap_or(u64::MAX));
    if playing {
        playback::request_seek(target);
    }
    set_status(|s| s.play_position = target);
    remember_progress(true);
}
