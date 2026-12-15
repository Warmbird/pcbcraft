//! Exact 3D model bytes that an installed library can supply, found by the record's hash.

use super::{Catalog, NativeSource};
use crate::library::parts::ModelRecord;
use sha2::{Digest, Sha256};
use std::sync::Arc;

/// A function returning one model's bytes, or why it cannot.
type ReadModel = dyn Fn(&ModelRecord) -> Result<Vec<u8>, String> + Send + Sync;

/// Reads one model's exact bytes from where its library keeps them. A folder library installs
/// one; sources loaded from documents alone have none.
#[derive(Clone)]
pub struct ModelReader(Arc<ReadModel>);

impl std::fmt::Debug for ModelReader {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("ModelReader")
    }
}

impl NativeSource {
    /// Let Embed read model bytes through `read`. The catalog verifies what it returns.
    pub fn with_model_reader(mut self, read: impl Fn(&ModelRecord) -> Result<Vec<u8>, String> + Send + Sync + 'static) -> Self {
        self.model_reader = Some(ModelReader(Arc::new(read)));
        self
    }
}

/// Result of looking up a linked model's exact bytes across installed libraries.
#[derive(Clone, Debug)]
pub enum ModelAssetLookup {
    /// Exact bytes matching the record's `size_bytes` and `sha256`.
    Found(Arc<[u8]>),
    /// Bytes were found at a library, but their size or SHA-256 differs from the record.
    HashMismatch(String),
    /// No installed library supplied the bytes.
    Unavailable(String),
}

/// Cloneable, thread-safe snapshot of available library model asset readers for background
/// consumers such as the 3D render workspace.
#[derive(Clone, Debug, Default)]
pub struct ModelAssetResolver(Vec<(String, ModelReader)>);

impl ModelAssetResolver {
    /// Identity fingerprint of the currently loaded model asset readers so background render
    /// caches notice when linked library sources are loaded or removed.
    pub fn fingerprint(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.0.len().hash(&mut hasher);
        for (library, ModelReader(read)) in &self.0 {
            library.hash(&mut hasher);
            (Arc::as_ptr(read) as *const () as usize).hash(&mut hasher);
        }
        hasher.finish()
    }

    /// Look up a model record's exact bytes across the captured library readers.
    pub fn lookup(&self, record: &ModelRecord) -> ModelAssetLookup {
        let mut mismatch = Vec::new();
        let mut unavailable = Vec::new();
        for (library, ModelReader(read)) in &self.0 {
            match read(record) {
                Ok(bytes)
                    if bytes.len() as u64 == record.geometry.size_bytes && format!("{:x}", Sha256::digest(&bytes)) == record.geometry.sha256 =>
                {
                    return ModelAssetLookup::Found(Arc::from(bytes));
                }
                Ok(_) => mismatch.push(format!("{library} has bytes that differ from the record")),
                Err(error) => unavailable.push(format!("{library}: {error}")),
            }
        }
        if !mismatch.is_empty() {
            return ModelAssetLookup::HashMismatch(mismatch.join("; "));
        }
        ModelAssetLookup::Unavailable(if unavailable.is_empty() {
            "no installed library folder holds them".into()
        } else {
            unavailable.join("; ")
        })
    }
}

impl Catalog {
    /// Capture a thread-safe resolver for the catalog's currently available library model readers.
    pub fn model_asset_resolver(&self) -> ModelAssetResolver {
        ModelAssetResolver(
            self.sources
                .iter()
                .filter(|(id, _)| self.source_available(id))
                .filter_map(|(_, source)| source.model_reader.clone().map(|reader| (source.library().to_owned(), reader)))
                .collect(),
        )
    }

    /// Look up a model's bytes, distinguishing hash/size mismatch from unavailable geometry.
    pub fn model_asset_lookup(&self, record: &ModelRecord) -> ModelAssetLookup {
        self.model_asset_resolver().lookup(record)
    }

    /// Read a model's bytes from the first available library that supplies bytes matching the
    /// record's size and SHA-256. Bytes that differ are refused, never substituted.
    pub fn model_asset(&self, record: &ModelRecord) -> Result<Arc<[u8]>, String> {
        match self.model_asset_lookup(record) {
            ModelAssetLookup::Found(bytes) => Ok(bytes),
            ModelAssetLookup::HashMismatch(reason) | ModelAssetLookup::Unavailable(reason) => Err(reason),
        }
    }
}
