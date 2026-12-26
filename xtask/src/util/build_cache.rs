use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Serialize, Deserialize, Default)]
pub struct BuildCache {
    version: u32,
    entries: HashMap<String, CacheEntry>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct CacheEntry {
    pub fingerprint: String,
    pub outputs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_fingerprints: Option<Vec<OutputFingerprint>>,
    pub updated_unix_ms: u128,
}

#[derive(Debug, Serialize, Deserialize, Clone, Eq, PartialEq)]
pub struct OutputFingerprint {
    pub path: String,
    pub fingerprint: String,
}

impl BuildCache {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(BuildCache {
                version: 1,
                entries: HashMap::new(),
            });
        }
        let text = fs::read_to_string(path)
            .with_context(|| format!("build-cache の読み込みに失敗: {}", path.display()))?;
        let mut cache: BuildCache = serde_json::from_str(&text)
            .with_context(|| format!("build-cache の解析に失敗: {}", path.display()))?;
        if cache.version == 0 {
            cache.version = 1;
        }
        Ok(cache)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("build-cache dir 作成失敗: {}", parent.display()))?;
        }
        let text = serde_json::to_string_pretty(self)?;
        fs::write(path, text)
            .with_context(|| format!("build-cache 書き込み失敗: {}", path.display()))?;
        Ok(())
    }

    pub fn entry(&self, key: &str) -> Option<&CacheEntry> {
        self.entries.get(key)
    }

    pub fn update(
        &mut self,
        key: String,
        fingerprint: String,
        outputs: Vec<String>,
        output_fingerprints: Vec<OutputFingerprint>,
    ) {
        let entry = CacheEntry {
            fingerprint,
            outputs,
            output_fingerprints: Some(output_fingerprints),
            updated_unix_ms: now_millis(),
        };
        self.entries.insert(key, entry);
    }

    pub fn gc_missing_outputs(&mut self) -> usize {
        let mut removed = 0usize;
        self.entries.retain(|_, entry| {
            let all_exist = entry.outputs.iter().all(|p| Path::new(p).exists());
            if !all_exist {
                removed += 1;
            }
            all_exist
        });
        removed
    }

    pub fn entries(&self) -> &HashMap<String, CacheEntry> {
        &self.entries
    }
}

fn now_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::BuildCache;
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("unix epoch")
            .as_nanos();
        let path = std::env::temp_dir().join(format!("kagiroi-build-cache-{label}-{nonce}"));
        fs::create_dir_all(&path).expect("create temp dir");
        path
    }

    #[test]
    fn legacy_cache_json_without_output_fingerprints_loads_as_missable_entry() {
        let dir = unique_temp_dir("legacy-json");
        let path = dir.join("build-cache.json");
        fs::write(
            &path,
            r#"{
  "version": 1,
  "entries": {
    "kernel:aarch64-unknown-none:debug": {
      "fingerprint": "input-fp",
      "outputs": ["target/aarch64-unknown-none/debug/kagiroi_kernel"],
      "updated_unix_ms": 1
    }
  }
}"#,
        )
        .expect("write legacy cache json");

        let cache = BuildCache::load(&path).expect("load legacy cache");
        let entry = cache
            .entry("kernel:aarch64-unknown-none:debug")
            .expect("legacy entry");
        assert!(entry.output_fingerprints.is_none());

        let _ = fs::remove_dir_all(dir);
    }
}
