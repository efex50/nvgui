//! Bellek sınırlı LRU çözülmüş resim önbelleği (varsayılan 256 MiB).

use std::collections::{BTreeMap, HashMap};
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

/// Varsayılan önbellek bellek sınırı (256 MiB).
pub const CACHE_MAX_BYTES: usize = 256 * 1024 * 1024;

/// Diskteki dosya değişimini yakalamak için boyut + değişiklik zamanı damgası.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileStamp {
    pub len: u64,
    pub modified: Option<SystemTime>,
}

impl FileStamp {
    pub fn from_metadata(meta: &Metadata) -> Self {
        Self {
            len: meta.len(),
            modified: meta.modified().ok(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct CacheKey {
    path: PathBuf,
    stamp: FileStamp,
}

struct CacheEntry<T> {
    value: Arc<T>,
    bytes: usize,
    seq: u64,
}

/// Bayt sınırı olan generic LRU önbellek.
///
/// Tek başına `max_bytes` değerini aşan kayıtlar önbelleğe alınmaz; böylece
/// `total_bytes() <= max_bytes()` değişmezi her zaman korunur.
pub struct ImageCache<T> {
    max_bytes: usize,
    total_bytes: usize,
    next_seq: u64,
    entries: HashMap<CacheKey, CacheEntry<T>>,
    lru: BTreeMap<u64, CacheKey>,
}

impl<T> ImageCache<T> {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            total_bytes: 0,
            next_seq: 0,
            entries: HashMap::new(),
            lru: BTreeMap::new(),
        }
    }

    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    pub fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.lru.clear();
        self.total_bytes = 0;
    }

    fn bump_seq(&mut self) -> u64 {
        self.next_seq = self.next_seq.wrapping_add(1);
        self.next_seq
    }

    pub fn get(&mut self, path: &Path, stamp: FileStamp) -> Option<Arc<T>> {
        let key = CacheKey {
            path: path.to_path_buf(),
            stamp,
        };
        let new_seq = self.bump_seq();
        let entry = self.entries.get_mut(&key)?;
        self.lru.remove(&entry.seq);
        entry.seq = new_seq;
        self.lru.insert(new_seq, key);
        Some(Arc::clone(&entry.value))
    }

    pub fn insert(&mut self, path: PathBuf, stamp: FileStamp, value: Arc<T>, bytes: usize) {
        if self.max_bytes == 0 || bytes > self.max_bytes {
            return;
        }
        let key = CacheKey { path, stamp };
        if let Some(old) = self.entries.remove(&key) {
            self.lru.remove(&old.seq);
            self.total_bytes = self.total_bytes.saturating_sub(old.bytes);
        }
        while self.total_bytes.saturating_add(bytes) > self.max_bytes {
            let Some((&oldest_seq, _)) = self.lru.iter().next() else {
                break;
            };
            let Some(oldest_key) = self.lru.remove(&oldest_seq) else {
                break;
            };
            if let Some(removed) = self.entries.remove(&oldest_key) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.bytes);
            }
        }
        let seq = self.bump_seq();
        self.lru.insert(seq, key.clone());
        self.entries.insert(key, CacheEntry { value, bytes, seq });
        self.total_bytes = self.total_bytes.saturating_add(bytes);
    }
}

impl<T> Default for ImageCache<T> {
    fn default() -> Self {
        Self::new(CACHE_MAX_BYTES)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp(len: u64) -> FileStamp {
        FileStamp {
            len,
            modified: None,
        }
    }

    #[test]
    fn lru_eviction_and_max_bytes_invariant() {
        let mut cache: ImageCache<Vec<u8>> = ImageCache::new(100);
        let a = PathBuf::from("/a");
        let b = PathBuf::from("/b");
        let c = PathBuf::from("/c");
        let huge = PathBuf::from("/huge");

        cache.insert(a.clone(), stamp(1), Arc::new(vec![1; 40]), 40);
        cache.insert(b.clone(), stamp(1), Arc::new(vec![2; 40]), 40);
        assert_eq!(cache.total_bytes(), 80);

        // `a` en son kullanılan olur; `b` çıkarılmalı.
        assert!(cache.get(&a, stamp(1)).is_some());
        cache.insert(c.clone(), stamp(1), Arc::new(vec![3; 40]), 40);
        assert_eq!(cache.total_bytes(), 80);
        assert!(cache.get(&a, stamp(1)).is_some());
        assert!(cache.get(&b, stamp(1)).is_none());
        assert!(cache.get(&c, stamp(1)).is_some());

        // Sınırı tek başına aşan kayıt önbelleğe girmez.
        cache.insert(huge.clone(), stamp(1), Arc::new(vec![9; 101]), 101);
        assert_eq!(cache.total_bytes(), 80);
        assert!(cache.get(&huge, stamp(1)).is_none());
    }

    #[test]
    fn stamp_change_invalidates_lookup() {
        let mut cache: ImageCache<u8> = ImageCache::new(64);
        let p = PathBuf::from("/x.png");
        cache.insert(p.clone(), stamp(10), Arc::new(1), 16);
        assert!(cache.get(&p, stamp(10)).is_some());
        assert!(cache.get(&p, stamp(20)).is_none());
    }
}
