use std::collections::{HashMap, VecDeque};

/// Minimum allowed LRU cache size (pages).
pub const MIN_CACHE_CAPACITY: usize = 5;
/// Default LRU cache size (pages), keeping RSS low on large documents.
pub const DEFAULT_CACHE_CAPACITY: usize = 6;
/// Maximum allowed LRU cache size (pages).
pub const MAX_CACHE_CAPACITY: usize = 7;

/// Cache lookup key isolating document reloads, page indices, zoom, physical DPI, and HiDPI scale.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PageCacheKey {
    pub doc_generation: u64,
    pub page_index: usize,
    pub zoom_milli: u32,
    pub base_scale_milli: u32,
    pub scale_factor: i32,
}

/// Rendered HiDPI Cairo image surface paired with logical widget dimensions.
#[derive(Clone)]
pub struct CachedPage {
    pub surface: cairo::ImageSurface,
    #[expect(dead_code, reason = "Retained for Phase 4 SyncTeX coordinate mapping")]
    pub logical_width: f64,
    #[expect(dead_code, reason = "Retained for Phase 4 SyncTeX coordinate mapping")]
    pub logical_height: f64,
}

/// Bounded Least-Recently-Used page cache (`5..=7` entries) for rendered PDF pages.
pub struct LruPageCache<V = CachedPage> {
    capacity: usize,
    entries: HashMap<PageCacheKey, V>,
    recency: VecDeque<PageCacheKey>,
}

impl<V> LruPageCache<V> {
    /// Creates an LRU cache clamped to `[MIN_CACHE_CAPACITY, MAX_CACHE_CAPACITY]`.
    pub fn new(capacity: usize) -> Self {
        let clamped = capacity.clamp(MIN_CACHE_CAPACITY, MAX_CACHE_CAPACITY);
        Self {
            capacity: clamped,
            entries: HashMap::with_capacity(clamped),
            recency: VecDeque::with_capacity(clamped),
        }
    }

    /// Returns the configured maximum number of cached pages.
    #[cfg_attr(not(test), expect(dead_code, reason = "Used in tests and diagnostics"))]
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Returns the number of pages currently stored in the cache.
    #[cfg_attr(not(test), expect(dead_code, reason = "Used in tests and diagnostics"))]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when the cache holds no entries.
    #[cfg_attr(not(test), expect(dead_code, reason = "Standard container predicate"))]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Looks up a cached entry by `key`, promoting it to Most-Recently-Used on hit.
    pub fn get(&mut self, key: &PageCacheKey) -> Option<&V> {
        if !self.entries.contains_key(key) {
            return None;
        }
        self.promote_key(key);
        self.entries.get(key)
    }

    /// Inserts or replaces an entry, evicting the Least-Recently-Used entry if at capacity.
    pub fn insert(&mut self, key: PageCacheKey, value: V) {
        if let std::collections::hash_map::Entry::Occupied(mut occupied) = self.entries.entry(key) {
            occupied.insert(value);
            self.promote_key(&key);
            return;
        }

        while self.entries.len() >= self.capacity {
            let Some(oldest) = self.recency.pop_front() else {
                break;
            };
            self.entries.remove(&oldest);
        }

        self.recency.push_back(key);
        self.entries.insert(key, value);
    }

    /// Drops all cached entries whose `doc_generation` differs from `current_gen`.
    pub fn invalidate_stale_generations(&mut self, current_gen: u64) {
        self.entries.retain(|k, _| k.doc_generation == current_gen);
        self.recency.retain(|k| k.doc_generation == current_gen);
    }

    /// Removes all cached entries immediately.
    #[cfg_attr(not(test), expect(dead_code, reason = "Used when closing document"))]
    pub fn clear(&mut self) {
        self.entries.clear();
        self.recency.clear();
    }

    fn promote_key(&mut self, key: &PageCacheKey) {
        if let Some(pos) = self.recency.iter().position(|existing| existing == key) {
            self.recency.remove(pos);
        }
        self.recency.push_back(*key);
    }
}

impl<V> Default for LruPageCache<V> {
    fn default() -> Self {
        Self::new(DEFAULT_CACHE_CAPACITY)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(doc_gen: u64, page: usize) -> PageCacheKey {
        PageCacheKey {
            doc_generation: doc_gen,
            page_index: page,
            zoom_milli: 1000,
            base_scale_milli: 1333,
            scale_factor: 2,
        }
    }

    #[test]
    fn clamps_capacity_to_five_through_seven_pages() {
        assert_eq!(LruPageCache::<u8>::new(1).capacity(), MIN_CACHE_CAPACITY);
        assert_eq!(LruPageCache::<u8>::new(6).capacity(), 6);
        assert_eq!(LruPageCache::<u8>::new(20).capacity(), MAX_CACHE_CAPACITY);
    }

    #[test]
    fn evicts_least_recently_used_entry_and_promotes_on_get() {
        let mut cache = LruPageCache::new(5);
        for page in 0..5 {
            cache.insert(key(1, page), format!("p{page}"));
        }
        assert_eq!(cache.len(), 5);

        // Touch page 0 so page 1 becomes the least recently used.
        assert_eq!(cache.get(&key(1, 0)).map(String::as_str), Some("p0"));

        // Inserting page 5 must evict page 1, keeping page 0.
        cache.insert(key(1, 5), "p5".to_string());
        assert_eq!(cache.len(), 5);
        assert!(cache.get(&key(1, 1)).is_none());
        assert_eq!(cache.get(&key(1, 0)).map(String::as_str), Some("p0"));
        assert_eq!(cache.get(&key(1, 5)).map(String::as_str), Some("p5"));
    }

    #[test]
    fn replaces_existing_key_without_growing_or_evicting() {
        let mut cache = LruPageCache::new(5);
        for page in 0..5 {
            cache.insert(key(1, page), page);
        }
        cache.insert(key(1, 0), 99);
        assert_eq!(cache.len(), 5);
        assert_eq!(cache.get(&key(1, 0)), Some(&99));
        assert_eq!(cache.get(&key(1, 1)), Some(&1));
    }

    #[test]
    fn invalidates_stale_generations_and_clears_cleanly() {
        let mut cache = LruPageCache::new(6);
        cache.insert(key(1, 0), 10);
        cache.insert(key(1, 1), 11);
        cache.insert(key(2, 0), 20);

        cache.invalidate_stale_generations(2);
        assert_eq!(cache.len(), 1);
        assert!(cache.get(&key(1, 0)).is_none());
        assert_eq!(cache.get(&key(2, 0)), Some(&20));

        cache.clear();
        assert!(cache.is_empty());
    }
}
