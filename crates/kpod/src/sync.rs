//! The sync engine. In OPML mode it refreshes local feed catalogs and queues
//! each feed's newest episode. In server queue mode it mirrors the prepared
//! feed. Both modes then download the queue and keep the on-disk index in step.
//! The stop flag aborts the active transfer and leaves no `.part` file behind.
//!
//! [`Stores::refresh`] rebuilds the WAF views without downloading.

use crate::catalog::{self, CatalogEpisode};
use crate::config::Config;
use crate::index::{self, IndexedEpisode};
use crate::opml::{self, FeedSpec};
use crate::playlist::{self, Playlist};
use crate::rss;
use crate::status::{self, ExploreItem, ExploreView, FeedSummary, PlaylistItem, Status};
use crate::{
    lock, mutate_status, now_epoch, CATALOG_PATH, EPISODES_ROOT, INDEX_PATH, PLAYLIST_PATH,
    SUBSCRIPTIONS_OPML,
};
use std::collections::HashSet;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

/// Accept header sent for podcast feeds.
const FEED_ACCEPT: &str = "application/rss+xml,application/atom+xml,application/xml,*/*";

/// Feed id, title, and download folder of the server queue.
const QUEUE_FEED: &str = "Kpod Queue";

/// Append a timestamped line to the sync log (created on demand).
pub fn log_line(log_path: &Path, msg: &str) {
    if let Some(parent) = log_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let line = format!("[{}] {}\n", now_epoch(), msg);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
    {
        let _ = f.write_all(line.as_bytes());
    }
}

/// Load the OPML subscription list (missing/corrupt file → empty).
fn load_subscriptions(opml_path: &Path) -> Vec<FeedSpec> {
    let Ok(body) = std::fs::read_to_string(opml_path) else {
        return Vec::new();
    };
    opml::parse_opml(&body).unwrap_or_else(|e| {
        log_line(
            Path::new(crate::LOG_PATH),
            &format!("warning: could not parse {}: {}", opml_path.display(), e),
        );
        Vec::new()
    })
}

fn no_subscriptions_message() -> String {
    format!("no subscriptions yet - copy an OPML file to {SUBSCRIPTIONS_OPML}")
}

fn feed(id: String, title: String, url: String) -> FeedSummary {
    FeedSummary {
        id,
        title,
        url,
        episode_count: 0,
        downloaded: 0,
        last_sync_at: None,
        last_error: None,
    }
}

/// Subscribed feeds from the OPML file. Counts are zero until views are published.
pub fn opml_feeds() -> Vec<FeedSummary> {
    let mut used_ids: Vec<String> = Vec::new();
    load_subscriptions(Path::new(SUBSCRIPTIONS_OPML))
        .into_iter()
        .map(|spec| {
            let id = catalog::feed_id_for(&spec.title, &used_ids);
            used_ids.push(id.clone());
            feed(id, spec.title, spec.url)
        })
        .collect()
}

fn feeds_for_config(cfg: &Config) -> Vec<FeedSummary> {
    if cfg.queue_mode() {
        vec![feed(
            QUEUE_FEED.into(),
            QUEUE_FEED.into(),
            cfg.queue_url.clone(),
        )]
    } else {
        opml_feeds()
    }
}

/// Fetch one feed, record the result on `feed`, and return its catalog rows.
fn fetch_feed(
    feed: &mut FeedSummary,
    stop: Option<&AtomicBool>,
) -> Result<Vec<CatalogEpisode>, String> {
    let result = crate::http::fetch_with_stop(&feed.url, Some(FEED_ACCEPT), stop)
        .map_err(|e| format!("could not fetch feed: {e}"))
        .and_then(|body| {
            let text = std::str::from_utf8(&body).map_err(|e| format!("feed is not UTF-8: {e}"))?;
            rss::parse_feed(text).map_err(|e| format!("could not parse feed: {e}"))
        });
    match result {
        Ok(parsed) => {
            if !parsed.title.is_empty() {
                feed.title = parsed.title;
            }
            feed.last_sync_at = Some(now_epoch());
            Ok(parsed
                .episodes
                .iter()
                .map(|ep| CatalogEpisode::from_rss(&feed.id, &feed.title, &feed.url, ep))
                .collect())
        }
        Err(e) => {
            feed.last_error = Some(e.clone());
            Err(e)
        }
    }
}

/// Point queue rows at files already downloaded for the same episode.
fn reuse_downloads(episodes: &mut [CatalogEpisode], index: &[IndexedEpisode]) {
    for ep in episodes {
        if let Some(old) = index.iter().find(|old| can_reuse_download(ep, old)) {
            ep.file = old.file.clone();
        }
    }
}

fn can_reuse_download(ep: &CatalogEpisode, old: &IndexedEpisode) -> bool {
    old.title == ep.title
        && old.feed == ep.feed
        && old.file.to_ascii_lowercase().ends_with(".mp3")
        && ep.size.is_none_or(|size| size == 0 || size == old.size)
}

/// Keep downloaded episodes visible after they leave their feed.
fn merge_index_into_catalog(catalog: &mut Vec<CatalogEpisode>, index: &[IndexedEpisode]) {
    for e in index {
        if catalog.iter().any(|c| c.id == e.id) {
            continue;
        }
        let feed_id = e
            .file
            .split('/')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or("feed")
            .to_string();
        catalog.push(CatalogEpisode {
            id: e.id.clone(),
            feed_id,
            feed: e.feed.clone(),
            title: e.title.clone(),
            url: String::new(),
            file: e.file.clone(),
            content_type: String::new(),
            size: Some(e.size),
            duration: e.duration,
            pub_date: e.pub_date,
            transcript_url: None,
            transcript_type: None,
        });
    }
}

fn playlist_item(
    id: &str,
    catalog: &[CatalogEpisode],
    index: &[IndexedEpisode],
    current_id: Option<&str>,
) -> Option<PlaylistItem> {
    let c = catalog.iter().find(|e| e.id == id);
    let idx = index.iter().find(|e| e.id == id);
    let title = c
        .map(|e| e.title.clone())
        .or_else(|| idx.map(|e| e.title.clone()))?;
    let feed = c
        .map(|e| e.feed.clone())
        .or_else(|| idx.map(|e| e.feed.clone()))
        .unwrap_or_default();
    let playable = c
        .map(|e| e.playable())
        .unwrap_or_else(|| id.to_ascii_lowercase().ends_with(".mp3"));
    Some(PlaylistItem {
        id: id.to_string(),
        feed,
        title,
        size: idx
            .map(|e| e.size)
            .or_else(|| c.and_then(|e| e.size))
            .unwrap_or(0),
        duration: c
            .and_then(|e| e.duration)
            .or_else(|| idx.and_then(|e| e.duration)),
        pub_date: c
            .and_then(|e| e.pub_date)
            .or_else(|| idx.and_then(|e| e.pub_date)),
        downloaded: idx.is_some(),
        playable,
        current: current_id == Some(id),
        has_transcript: c.and_then(|e| e.transcript_url.as_ref()).is_some(),
    })
}

/// The daemon's shared state. Methods lock each store only while they need it.
#[derive(Clone, Copy)]
pub struct Stores<'a> {
    pub index: &'a Mutex<Vec<IndexedEpisode>>,
    pub catalog: &'a Mutex<Vec<CatalogEpisode>>,
    pub playlist: &'a Mutex<Playlist>,
    pub status: &'a Mutex<Status>,
    pub log_path: &'a Path,
    /// Called after every status change (on the device: writes status.json).
    pub on_update: &'a dyn Fn(),
}

impl Stores<'_> {
    fn log(&self, msg: &str) {
        log_line(self.log_path, msg);
    }

    fn set_status(&self, f: impl FnOnce(&mut Status)) {
        mutate_status(self.status, self.on_update, f);
    }

    /// Rebuild the playlist, Explore, and feed views on the shared status.
    pub fn publish(&self, feeds: &[FeedSummary]) {
        let index = lock(self.index).clone();
        let catalog = lock(self.catalog).clone();
        let playlist = lock(self.playlist).clone();

        let current_id = playlist.current_id.as_deref();
        let playlist_items: Vec<PlaylistItem> = playlist
            .items
            .iter()
            .filter_map(|id| playlist_item(id, &catalog, &index, current_id))
            .collect();
        let downloaded: HashSet<&str> = index.iter().map(|e| e.id.as_str()).collect();
        let feeds: Vec<FeedSummary> = feeds
            .iter()
            .map(|f| {
                let ids: HashSet<&str> = catalog
                    .iter()
                    .filter(|e| e.feed_id == f.id)
                    .map(|e| e.id.as_str())
                    .collect();
                FeedSummary {
                    episode_count: ids.len() as u64,
                    downloaded: ids.intersection(&downloaded).count() as u64,
                    ..f.clone()
                }
            })
            .collect();

        self.set_status(|s| {
            s.feeds = feeds;
            s.playlist = playlist_items;
            s.current_id = playlist.current_id.clone().unwrap_or_default();
            // In queue mode Explore holds the server's search results.
            if !s.queue_mode {
                explore_catalog(&mut s.explore, &catalog, &playlist, &downloaded);
            }
        });
    }

    /// Write the locked catalog; a failure is logged, not fatal.
    fn save_catalog(&self, catalog: &[CatalogEpisode]) {
        if let Err(e) = catalog::save(Path::new(CATALOG_PATH), catalog) {
            self.log(&format!("warning: could not save catalog: {e}"));
        }
    }

    fn save_playlist(&self, playlist: &Playlist) {
        if let Err(e) = playlist::save(Path::new(PLAYLIST_PATH), playlist) {
            self.log(&format!("warning: could not save playlist: {e}"));
        }
    }

    fn save_index(&self, index: &[IndexedEpisode]) {
        if let Err(e) = index::save(Path::new(INDEX_PATH), index) {
            self.log(&format!("warning: could not save index: {e}"));
        }
    }

    /// Reconcile the index with the disk and apply the retention cap. Queued
    /// episodes are never evicted.
    fn reconcile_index(&self, max_episodes: u64) {
        let root = Path::new(EPISODES_ROOT);
        let protect: HashSet<String> = lock(self.playlist).items.iter().cloned().collect();
        let mut index = lock(self.index);
        let entries = index::sync_with_disk(root, std::mem::take(&mut *index));
        let (kept, removed) = index::apply_cap(root, entries, max_episodes, &protect);
        *index = kept;
        if removed > 0 {
            self.log(&format!(
                "retention: removed {removed} episode(s) (global cap {max_episodes})"
            ));
        }
        self.save_index(&index);
    }

    /// Re-read the feed list and rebuild views, without network access.
    pub fn refresh(&self, cfg: &Config) {
        let feeds = feeds_for_config(cfg);
        self.reconcile_index(cfg.max_episodes);
        let index = lock(self.index).clone();
        {
            let mut catalog = lock(self.catalog);
            merge_index_into_catalog(&mut catalog, &index);
            self.save_catalog(&catalog);
        }
        self.set_status(|s| {
            s.phase = status::PHASE_IDLE.to_string();
            if s.state == status::STATE_RUNNING || s.state == status::STATE_STOPPING {
                s.state = status::STATE_IDLE.to_string();
            }
            s.last_error = feeds.is_empty().then(no_subscriptions_message);
        });
        self.publish(&feeds);
    }

    /// Full sync: fetch every feed into the catalog, update the queue, download
    /// missing queue items, then reconcile the index. `on_queued` receives each
    /// automatically queued episode.
    pub fn sync(&self, cfg: &Config, stop: &AtomicBool, on_queued: &dyn Fn(&str)) {
        self.set_status(|s| {
            s.phase = status::PHASE_SYNCING.to_string();
            s.downloaded = 0;
            s.skipped = 0;
            s.failed = 0;
            s.current.clear();
            s.last_error = None;
        });

        let mut feeds = feeds_for_config(cfg);
        if feeds.is_empty() {
            self.set_status(|s| {
                s.state = status::STATE_ERROR.to_string();
                s.last_error = Some(no_subscriptions_message());
            });
            self.log(&format!(
                "sync aborted: no subscriptions in {SUBSCRIPTIONS_OPML}"
            ));
            return;
        }

        // Fetched off to the side, so the WAF keeps browsing the old catalog.
        let mut catalog = lock(self.catalog).clone();
        let mut queue_ids = None;
        for feed in &mut feeds {
            if self.stopping(stop) {
                break;
            }
            self.log(&format!("feed start: {} ({})", feed.title, feed.url));
            let mut episodes = match fetch_feed(feed, Some(stop)) {
                Ok(episodes) => episodes,
                Err(e) => {
                    self.log(&format!("warning: feed {}: {e}", feed.url));
                    continue;
                }
            };
            if cfg.queue_mode() {
                reuse_downloads(&mut episodes, &lock(self.index));
                queue_ids = Some(episodes.iter().map(|ep| ep.id.clone()).collect());
            }
            self.log(&format!(
                "feed catalogued: {} ({} episodes)",
                feed.title,
                episodes.len()
            ));
            catalog::replace_feed(&mut catalog, &feed.id, episodes);
        }
        merge_index_into_catalog(&mut catalog, &lock(self.index));
        {
            let mut shared = lock(self.catalog);
            *shared = catalog.clone();
            self.save_catalog(&shared);
        }

        let mut auto_added = Vec::new();
        {
            let mut playlist = lock(self.playlist);
            if !cfg.queue_mode() {
                let latest = catalog::latest_per_feed(&catalog);
                auto_added = playlist.auto_queue_latest(&latest, cfg.max_episodes);
            } else if let Some(ids) = queue_ids {
                playlist.mirror_prepared(ids, &catalog);
            }
            self.save_playlist(&playlist);
        }
        for id in &auto_added {
            on_queued(id);
        }
        if !auto_added.is_empty() {
            self.log(&format!(
                "auto-queued {} latest episode(s)",
                auto_added.len()
            ));
        }

        self.download_queue(&catalog, stop);
        self.reconcile_index(cfg.max_episodes);
        self.publish(&feeds);
    }

    /// Keep the server queue and its downloads current while the playback
    /// worker is busy. The playing episode stays first.
    pub fn update_queue(&self, cfg: &Config) -> Result<(), String> {
        if !cfg.queue_mode() {
            return Ok(());
        }
        let mut feeds = feeds_for_config(cfg);
        let mut episodes = fetch_feed(&mut feeds[0], None)?;
        let index = lock(self.index).clone();
        reuse_downloads(&mut episodes, &index);
        let ids = episodes.iter().map(|ep| ep.id.clone()).collect();
        let catalog = {
            let mut catalog = lock(self.catalog);
            catalog::replace_feed(&mut catalog, QUEUE_FEED, episodes);
            merge_index_into_catalog(&mut catalog, &index);
            self.save_catalog(&catalog);
            catalog.clone()
        };
        let playing_id = {
            let s = lock(self.status);
            (s.playing && !s.current_id.is_empty()).then(|| s.current_id.clone())
        };
        {
            let mut playlist = lock(self.playlist);
            playlist.mirror_prepared(ids, &catalog);
            if let Some(id) = playing_id {
                if playlist.contains(&id) {
                    playlist.move_to_front(&id);
                } else {
                    playlist.items.insert(0, id.clone());
                    playlist.current_id = Some(id);
                }
            }
            self.save_playlist(&playlist);
        }
        self.publish(&feeds);
        self.download_queue(&catalog, &AtomicBool::new(false));
        self.publish(&feeds);
        Ok(())
    }

    /// `true` once `stop` is set; also shows `stopping` in the status.
    fn stopping(&self, stop: &AtomicBool) -> bool {
        let stopping = stop.load(Ordering::SeqCst);
        if stopping {
            self.set_status(|s| s.state = status::STATE_STOPPING.to_string());
        }
        stopping
    }

    fn download_queue(&self, catalog: &[CatalogEpisode], stop: &AtomicBool) {
        let ids = lock(self.playlist).items.clone();
        for id in &ids {
            if self.stopping(stop) {
                break;
            }
            match self.download(catalog, id, Some(stop)) {
                Ok(DownloadResult::Downloaded) => {}
                Ok(DownloadResult::Skipped) => self.set_status(|s| s.skipped += 1),
                Ok(DownloadResult::Missing) => {
                    self.log(&format!("warning: catalog miss for {id}"));
                }
                Err(e) => {
                    self.set_status(|s| s.failed += 1);
                    self.log(&format!("error: {e}"));
                }
            }
        }
    }

    /// Download one catalog episode if it is not already on disk.
    pub fn download(
        &self,
        catalog: &[CatalogEpisode],
        id: &str,
        stop: Option<&AtomicBool>,
    ) -> Result<DownloadResult, String> {
        let Some(ep) = catalog.iter().find(|e| e.id == id) else {
            return Ok(DownloadResult::Missing);
        };
        let dest = Path::new(EPISODES_ROOT).join(&ep.file);
        if dest.exists() {
            self.index_download(ep, &dest);
            return Ok(DownloadResult::Skipped);
        }
        if ep.url.is_empty() {
            return Err(format!("{} has no download URL", ep.title));
        }
        self.set_status(|s| {
            if !s.playing {
                s.current = ep.title.clone();
            }
        });
        crate::http::download(&ep.url, &dest, stop)
            .map_err(|e| format!("download {} -> {}: {}", ep.title, ep.url, e))?;
        self.index_download(ep, &dest);
        self.set_status(|s| s.downloaded += 1);
        self.log(&format!("downloaded: {} ({})", ep.title, ep.url));
        Ok(DownloadResult::Downloaded)
    }

    /// Add an episode file on disk to the index, unless it is already there.
    fn index_download(&self, ep: &CatalogEpisode, file: &Path) {
        let mut index = lock(self.index);
        if index.iter().any(|e| e.id == ep.id) {
            return;
        }
        let size = std::fs::metadata(file).map(|m| m.len()).unwrap_or(0);
        index.push(index_entry_from_catalog(ep, size));
        self.save_index(&index);
    }
}

/// Fill the Explore page from the local catalog, using the view's own query,
/// filter, and offset. An offset past the last match goes back to the start.
fn explore_catalog(
    view: &mut ExploreView,
    catalog: &[CatalogEpisode],
    playlist: &Playlist,
    downloaded: &HashSet<&str>,
) {
    if view.limit == 0 {
        view.limit = catalog::EXPLORE_PAGE_SIZE;
    }
    let search = |offset: u64| {
        catalog::search(
            catalog,
            &view.query,
            &view.feed,
            offset as usize,
            view.limit as usize,
        )
    };
    let (mut page, total) = search(view.offset);
    if page.is_empty() && total > 0 && view.offset > 0 {
        page = search(0).0;
        view.offset = 0;
    }
    view.total = total as u64;
    view.items = page
        .into_iter()
        .map(|e| ExploreItem {
            id: e.id.clone(),
            feed: e.feed.clone(),
            title: e.title.clone(),
            duration: e.duration,
            pub_date: e.pub_date,
            in_playlist: playlist.contains(&e.id),
            downloaded: downloaded.contains(e.id.as_str()),
            playable: e.playable(),
            has_transcript: e.transcript_url.is_some(),
            queue_state: String::new(),
            queue_error: String::new(),
        })
        .collect();
}

pub enum DownloadResult {
    Downloaded,
    Skipped,
    Missing,
}

fn index_entry_from_catalog(ep: &CatalogEpisode, size: u64) -> IndexedEpisode {
    IndexedEpisode {
        id: ep.id.clone(),
        feed: ep.feed.clone(),
        title: ep.title.clone(),
        file: ep.file.clone(),
        size,
        duration: ep.duration,
        pub_date: ep.pub_date,
        downloaded_at: now_epoch(),
    }
}

/// Title and episodes-root-relative file of a catalog (or index) episode.
pub fn find_episode(
    catalog: &[CatalogEpisode],
    index: &[IndexedEpisode],
    id: &str,
) -> Option<(String, String)> {
    catalog
        .iter()
        .find(|e| e.id == id)
        .map(|e| (e.title.clone(), e.file.clone()))
        .or_else(|| {
            index
                .iter()
                .find(|e| e.id == id)
                .map(|e| (e.title.clone(), e.file.clone()))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, title: &str) -> CatalogEpisode {
        CatalogEpisode {
            id: id.into(),
            feed_id: "f".into(),
            feed: "Show".into(),
            title: title.into(),
            url: format!("https://example.com/{id}.mp3"),
            file: format!("f/{id}.mp3"),
            content_type: "audio/mpeg".into(),
            size: None,
            duration: None,
            pub_date: None,
            transcript_url: None,
            transcript_type: None,
        }
    }

    fn indexed(id: &str, title: &str) -> IndexedEpisode {
        index_entry_from_catalog(&row(id, title), 123)
    }

    #[test]
    fn queue_rows_reuse_matching_downloads() {
        let old = [indexed("old", "Episode")];
        let mut episodes = [
            row("new", "Episode"),
            row("other", "Another Episode"),
            row("resized", "Episode"),
        ];
        // The server sends a zero length when it does not know the size.
        episodes[0].size = Some(0);
        episodes[2].size = Some(456);
        reuse_downloads(&mut episodes, &old);
        assert_eq!(episodes[0].file, "f/old.mp3");
        assert_eq!(episodes[1].file, "f/other.mp3");
        assert_eq!(episodes[2].file, "f/resized.mp3");
    }

    #[test]
    fn merge_index_does_not_duplicate() {
        let mut cat = vec![row("a", "A")];
        merge_index_into_catalog(&mut cat, &[indexed("a", "A")]);
        assert_eq!(cat.len(), 1);
        merge_index_into_catalog(&mut cat, &[indexed("b", "B")]);
        assert_eq!(cat.len(), 2);
        assert_eq!(cat[1].id, "b");
        assert_eq!(cat[1].feed_id, "f");
        assert!(cat[1].url.is_empty());
    }

    #[test]
    fn find_episode_falls_back_to_the_index() {
        let cat = [row("a", "A")];
        let idx = [indexed("b", "B")];
        let found = |id: &str| find_episode(&cat, &idx, id);
        assert_eq!(found("a"), Some(("A".into(), "f/a.mp3".into())));
        assert_eq!(found("b"), Some(("B".into(), "f/b.mp3".into())));
        assert_eq!(found("c"), None);
    }

    #[test]
    fn publish_fills_views_and_keeps_server_search_results() {
        let index = Mutex::new(vec![indexed("a", "A")]);
        let catalog = Mutex::new(vec![row("a", "A"), row("b", "B")]);
        let mut queue = Playlist::default();
        queue.add("b");
        let playlist = Mutex::new(queue);
        let status = Mutex::new(Status::default());
        lock(&status).explore.offset = 50;
        let stores = Stores {
            index: &index,
            catalog: &catalog,
            playlist: &playlist,
            status: &status,
            log_path: Path::new("/nonexistent/kpod/log.txt"),
            on_update: &|| {},
        };
        let feeds = [feed("f".into(), "Show".into(), "https://x/f.xml".into())];
        stores.publish(&feeds);
        {
            let mut s = lock(&status);
            assert_eq!((s.feeds[0].episode_count, s.feeds[0].downloaded), (2, 1));
            assert_eq!(s.current_id, "b");
            assert_eq!(s.playlist.len(), 1);
            assert!(s.playlist[0].current && !s.playlist[0].downloaded);
            assert_eq!((s.explore.offset, s.explore.total), (0, 2));
            let queued: Vec<bool> = s.explore.items.iter().map(|e| e.in_playlist).collect();
            assert_eq!(queued, [true, false]);
            s.queue_mode = true;
            s.explore.items.truncate(1);
        }
        stores.publish(&feeds);
        assert_eq!(lock(&status).explore.items.len(), 1);
    }
}
