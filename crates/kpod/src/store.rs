//! Small JSON files on the device: lenient loads and atomic writes.

use serde::de::DeserializeOwned;
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};

/// Write `path + ".tmp"`, then rename it into place, so a reader never sees a
/// partial file. Creates the parent directory if needed.
pub fn write_atomic(path: &Path, bytes: impl AsRef<[u8]>) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {}", parent.display(), e))?;
    }
    let tmp = PathBuf::from(format!("{}.tmp", path.display()));
    fs::write(&tmp, bytes).map_err(|e| format!("write {}: {}", tmp.display(), e))?;
    fs::rename(&tmp, path)
        .map_err(|e| format!("rename {} -> {}: {}", tmp.display(), path.display(), e))
}

/// Read a JSON file; a missing or corrupt file yields the default value.
pub fn load_json<T: DeserializeOwned + Default>(path: &Path) -> T {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Write a value as indented JSON through [`write_atomic`].
pub fn save_json<T: Serialize + ?Sized>(path: &Path, value: &T) -> Result<(), String> {
    let json = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    write_atomic(path, json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_creates_the_directory_and_leaves_no_temp_file() {
        let dir = std::env::temp_dir().join(format!("kpod-store-{}", std::process::id()));
        let path = dir.join("nested/list.json");
        save_json(&path, &vec![1, 2]).expect("save");
        save_json(&path, &vec![3]).expect("overwrite");
        assert_eq!(load_json::<Vec<u32>>(&path), [3]);
        assert_eq!(fs::read_dir(dir.join("nested")).unwrap().count(), 1);
        fs::write(&path, "[not json").unwrap();
        assert!(load_json::<Vec<u32>>(&path).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}
