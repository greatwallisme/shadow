//! Model catalog with offline cache (contract 004 `test_model_catalog_offline_cache`).
//!
//! The catalog may be refreshed from the network; it must always be readable
//! offline from a JSON cache file so headless/CI runs never require network.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// A single model entry in the catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    #[serde(rename = "contextWindow", default)]
    pub context_window: Option<u64>,
}

/// The on-disk cache document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCatalogCache {
    pub models: Vec<ModelInfo>,
}

/// Errors from catalog load / save.
#[derive(Debug, Error)]
pub enum ModelCatalogError {
    #[error("cache file {path} unreadable: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("cache file {path} malformed: {source}")]
    Parse {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("cache file {path} unwritable: {source}")]
    Write {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// A model directory cached to a local JSON file.
#[derive(Debug, Clone)]
pub struct ModelCatalog {
    cache_path: PathBuf,
    models: Vec<ModelInfo>,
}

impl ModelCatalog {
    /// Creates an empty catalog bound to `cache_path`.
    #[must_use]
    pub fn new(cache_path: PathBuf) -> Self {
        Self {
            cache_path,
            models: Vec::new(),
        }
    }

    /// Reads the catalog from the local cache without any network access.
    ///
    /// # Errors
    ///
    /// Returns an error when the cache file is missing or malformed.
    pub fn load_offline(&mut self) -> Result<(), ModelCatalogError> {
        let bytes = std::fs::read(&self.cache_path).map_err(|source| ModelCatalogError::Read {
            path: self.cache_path.clone(),
            source,
        })?;
        let cache: ModelCatalogCache =
            serde_json::from_slice(&bytes).map_err(|source| ModelCatalogError::Parse {
                path: self.cache_path.clone(),
                source,
            })?;
        self.models = cache.models;
        Ok(())
    }

    /// Persists the current model list to the cache file.
    ///
    /// # Errors
    ///
    /// Returns an error when the cache file cannot be written.
    pub fn save(&self) -> Result<(), ModelCatalogError> {
        let cache = ModelCatalogCache {
            models: self.models.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&cache).expect("catalog serializes");
        std::fs::write(&self.cache_path, bytes).map_err(|source| ModelCatalogError::Write {
            path: self.cache_path.clone(),
            source,
        })
    }

    /// Replaces the model list (used after a network refresh).
    pub fn set_models(&mut self, models: Vec<ModelInfo>) {
        self.models = models;
    }

    /// Returns the cached model list.
    #[must_use]
    pub fn models(&self) -> &[ModelInfo] {
        &self.models
    }

    /// True when the catalog contains a model with the given id.
    #[must_use]
    pub fn contains(&self, id: &str) -> bool {
        self.models.iter().any(|m| m.id == id)
    }

    /// The cache file path.
    #[must_use]
    pub fn cache_path(&self) -> &PathBuf {
        &self.cache_path
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{ModelCatalog, ModelInfo};

    #[test]
    fn test_model_catalog_offline_cache() {
        let dir = std::env::temp_dir().join("shadow-model-catalog-tests");
        std::fs::create_dir_all(&dir).expect("dir creates");
        let path: PathBuf = dir.join("models.json");
        let mut catalog = ModelCatalog::new(path.clone());
        catalog.set_models(vec![
            ModelInfo {
                id: "deepseek-v4-flash".to_owned(),
                context_window: Some(128_000),
            },
            ModelInfo {
                id: "deepseek-v4-pro".to_owned(),
                context_window: None,
            },
        ]);
        catalog.save().expect("catalog saves");

        // Fresh instance reading offline: no network.
        let mut offline = ModelCatalog::new(path);
        offline.load_offline().expect("offline load succeeds");
        assert!(offline.contains("deepseek-v4-flash"));
        assert!(!offline.contains("gpt-4"));
        assert_eq!(offline.models().len(), 2);
    }
}
