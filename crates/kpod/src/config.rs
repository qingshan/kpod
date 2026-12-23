//! Daemon settings at `/mnt/us/kpod/var/config.json`.
//!
//! `maxEpisodes` caps auto-queue and how many downloaded files are kept
//! outside the play queue. `compact` is the player chrome. `spokenWord` turns
//! on the speech equalizer. `transcriptApi` is the optional transcript service.
//! `queueUrl` and `queueToken` select the server queue. A missing or corrupt
//! file loads defaults.

use crate::store;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Default global episode cap (newest N across all feeds).
pub fn default_max_episodes() -> u64 {
    20
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    #[serde(default = "default_max_episodes")]
    pub max_episodes: u64,
    /// Player chrome: true shows only the button row.
    #[serde(default)]
    pub compact: bool,
    /// Play through the "Spoken Word" equalizer.
    #[serde(default)]
    pub spoken_word: bool,
    /// Base URL of an online transcript service. Empty disables it.
    /// kpod calls `GET {transcriptApi}?url={audio}&id={episode}`.
    #[serde(default)]
    pub transcript_api: String,
    /// Private RSS feed containing only episodes prepared by the server.
    #[serde(default)]
    pub queue_url: String,
    /// Bearer token for changing the server-owned queue.
    #[serde(default)]
    pub queue_token: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            max_episodes: default_max_episodes(),
            compact: false,
            spoken_word: false,
            transcript_api: String::new(),
            queue_url: String::new(),
            queue_token: String::new(),
        }
    }
}

impl Config {
    /// `true` when the server owns the play queue; otherwise OPML feeds do.
    pub fn queue_mode(&self) -> bool {
        !self.queue_url.trim().is_empty()
    }
}

/// Read the config; a missing or corrupt file yields defaults.
pub fn load(path: &Path) -> Config {
    store::load_json(path)
}

pub fn save(path: &Path, config: &Config) -> Result<(), String> {
    store::save_json(path, config)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn default_and_missing_file() {
        assert_eq!(Config::default().max_episodes, 20);
        let cfg = load(Path::new("/nonexistent/kpod/config.json"));
        assert_eq!(cfg.max_episodes, 20);
    }

    #[test]
    fn queue_mode_needs_a_url() {
        let mut cfg = Config::default();
        assert!(!cfg.queue_mode());
        cfg.queue_url = "  ".into();
        assert!(!cfg.queue_mode());
        cfg.queue_url = "https://kpod.example/private/queue.xml".into();
        assert!(cfg.queue_mode());
    }

    #[test]
    fn corrupt_file_yields_defaults() {
        let dir = std::env::temp_dir().join(format!("kpod-config-test-{}", crate::now_epoch()));
        let path = dir.join("config.json");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&path, "{not json").unwrap();
        assert_eq!(load(&path).max_episodes, 20);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_load_roundtrip_and_camel_case() {
        let dir = std::env::temp_dir().join(format!("kpod-config-test-{}", crate::now_epoch() + 1));
        let path = dir.join("config.json");
        let cfg = Config {
            max_episodes: 7,
            compact: true,
            spoken_word: true,
            transcript_api: String::new(),
            queue_url: String::new(),
            queue_token: String::new(),
        };
        save(&path, &cfg).expect("save");
        assert_eq!(load(&path), cfg);
        // Hand-edited keys are camelCase.
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"maxEpisodes\": 7"), "{}", text);
        assert!(text.contains("\"compact\": true"), "{}", text);
        assert!(text.contains("\"spokenWord\": true"), "{}", text);
        // Unknown keys are tolerated.
        fs::write(&path, "{\"maxEpisodes\": 3, \"future\": true}").unwrap();
        assert_eq!(load(&path).max_episodes, 3);
        let _ = fs::remove_dir_all(&dir);
    }
}
