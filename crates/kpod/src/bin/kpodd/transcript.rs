//! Loads the open transcript into `transcript.json` for the WAF, and asks the
//! transcript service to prepare queued episodes that have none.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use kpodd::http::{self, TranscriptFetch};
use kpodd::store::write_atomic;
use kpodd::{is_http_url, lock, transcript};

use super::{catalog_mutex, current_config, log, set_status};

/// How long to wait before asking again while the transcript service is still working.
const POLL: Duration = Duration::from_secs(20);
/// Give up after two hours of polling.
const MAX_POLLS: u32 = 360;
/// Bumped on every open so a previous wait stops.
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Where a transcript comes from.
enum Source {
    /// A transcript linked from the feed, with its declared type.
    Feed { url: String, kind: String },
    /// The transcript service, which answers 503 until the job is done.
    Service { url: String },
}

/// Load one episode's transcript in the background.
pub(super) fn open(id: String) {
    // Any earlier request is obsolete, even if this one has no source.
    let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    let source = match find_source(&id) {
        Ok(source) => source,
        Err(error) => {
            set_status(|s| {
                s.transcript.id = id;
                s.transcript.state = "error".into();
                s.transcript.error = error;
            });
            return;
        }
    };
    set_status(|s| {
        s.transcript.id = id.clone();
        s.transcript.state = "loading".into();
        s.transcript.error.clear();
    });
    std::thread::spawn(move || {
        if let Some(result) = load(&source, generation) {
            finish(generation, result);
        }
    });
}

fn find_source(id: &str) -> Result<Source, String> {
    let episode = lock(catalog_mutex()).iter().find(|e| e.id == id).cloned();
    if let Some(ep) = episode {
        if let (Some(url), Some(kind)) = (ep.transcript_url, ep.transcript_type) {
            if is_http_url(&url) {
                return Ok(Source::Feed { url, kind });
            }
        }
        let api = current_config().transcript_api;
        if !api.trim().is_empty() && is_http_url(&ep.url) {
            let url = transcript::api_request_url(&api, &ep.url, id)?;
            return Ok(Source::Service { url });
        }
    }
    Err("No text transcript is available for this episode.".into())
}

/// Fetch and store the transcript. `None` when another open replaced this one.
fn load(source: &Source, generation: u64) -> Option<Result<(), String>> {
    let url = match source {
        Source::Feed { url, kind } => {
            return Some(
                http::fetch_limited(url, transcript::MAX_BYTES)
                    .and_then(|body| store(&body, kind, generation)),
            );
        }
        Source::Service { url } => url,
    };
    for _ in 0..=MAX_POLLS {
        if !is_current(generation) {
            return None;
        }
        match http::fetch_transcript(url, transcript::MAX_BYTES) {
            Ok(TranscriptFetch::Ready(body)) => {
                return Some(store(&body, transcript::sniff_kind(&body), generation));
            }
            Ok(TranscriptFetch::Pending(_)) => set_status(|s| {
                if is_current(generation) {
                    s.transcript.error = "Transcript is being prepared.".into();
                }
            }),
            Err(error) => return Some(Err(error)),
        }
        std::thread::sleep(POLL);
    }
    Some(Err("Transcript is still being prepared.".into()))
}

fn is_current(generation: u64) -> bool {
    GENERATION.load(Ordering::SeqCst) == generation
}

/// Write the document the WAF loads once the state is `ready`.
fn store(body: &[u8], kind: &str, generation: u64) -> Result<(), String> {
    let text = transcript::format(body, kind)?;
    let cues = transcript::cues(body, kind);
    let document = serde_json::json!({ "text": text, "cues": cues }).to_string();
    if !is_current(generation) {
        return Ok(());
    }
    write_atomic(
        &Path::new(kpodd::STATUS_DIR).join("transcript.json"),
        document,
    )
}

fn finish(generation: u64, result: Result<(), String>) {
    set_status(|s| {
        if !is_current(generation) {
            return;
        }
        match result {
            Ok(()) => {
                s.transcript.state = "ready".into();
                s.transcript.error.clear();
            }
            Err(error) => {
                s.transcript.state = "error".into();
                s.transcript.error = error;
            }
        }
    });
}

/// Ask the transcript service to prepare an episode that has no feed
/// transcript. This only starts the remote job; the open transcript is unchanged.
pub(super) fn prefetch(id: &str) {
    let Some((audio, transcript_url)) = lock(catalog_mutex())
        .iter()
        .find(|e| e.id == id)
        .map(|e| (e.url.clone(), e.transcript_url.clone()))
    else {
        return;
    };
    let api = current_config().transcript_api;
    if !transcript::needs_api_transcript(&api, transcript_url.as_deref(), &audio) {
        return;
    }
    let url = match transcript::api_request_url(&api, &audio, id) {
        Ok(url) => url,
        Err(error) => {
            log(&format!("transcript {id}: {error}"));
            return;
        }
    };
    let id = id.to_string();
    std::thread::spawn(move || {
        let note = match http::fetch_transcript(&url, transcript::MAX_BYTES) {
            Ok(TranscriptFetch::Ready(_)) => "ready".to_string(),
            Ok(TranscriptFetch::Pending(message)) => message,
            Err(error) => error,
        };
        log(&format!("transcript {id}: {note}"));
    });
}
