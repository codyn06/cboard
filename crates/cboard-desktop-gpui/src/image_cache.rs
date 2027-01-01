//! A byte-bounded cache of server images, keyed by what they show. It decides what to load and what
//! to let go; the view does the fetching. PDF pages use it, and any image named by a hash can.

use std::collections::{HashMap, HashSet};

/// One image: what it shows (`id`, such as an asset hash and a page) and how large it was rendered
/// (`variant`, 0 for a stored image).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ImageKey {
    pub id: String,
    pub variant: u32,
}

/// Why an image could not be loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadError {
    /// This computer does not have it (404).
    pub missing: bool,
    pub message: String,
}

struct Entry<V> {
    /// The image and its bytes.
    image: Option<(V, usize)>,
    /// The last failure, shown until a load succeeds.
    error: Option<LoadError>,
    /// Loading now, or waiting to be asked for.
    loading: bool,
    /// Frame it was last wanted or shown.
    used: u64,
}

pub struct ImageCache<V> {
    budget: usize,
    max_loading: usize,
    used: usize,
    frame: u64,
    entries: HashMap<ImageKey, Entry<V>>,
    /// Failed entries that may run again.
    retry: HashSet<ImageKey>,
    /// What this frame asked for, the urgent ones first, with where to load it from.
    first: Vec<(ImageKey, String)>,
    then: Vec<(ImageKey, String)>,
}

impl<V: Clone> ImageCache<V> {
    pub fn new(budget: usize, max_loading: usize) -> Self {
        Self {
            budget,
            max_loading,
            used: 0,
            frame: 0,
            entries: HashMap::new(),
            retry: HashSet::new(),
            first: Vec::new(),
            then: Vec::new(),
        }
    }

    /// Starts a frame: what was wanted before is not wanted until asked for again. Returns the images
    /// let go to stay within the budget.
    pub fn begin(&mut self) -> Vec<V> {
        let out = self.evict(None);
        self.frame += 1;
        self.first.clear();
        self.then.clear();
        out
    }

    /// Marks `key` as on screen, to be loaded from `path`. `first` goes ahead of the others.
    pub fn want(&mut self, key: ImageKey, path: String, first: bool) {
        // What stands in for it is on screen too.
        for shown in [Some(key.clone()), self.best_key(&key)]
            .into_iter()
            .flatten()
        {
            if let Some(e) = self.entries.get_mut(&shown) {
                e.used = self.frame;
            }
        }
        if first {
            self.first.push((key, path));
        } else {
            self.then.push((key, path));
        }
    }

    /// The loads to start now, marked as running.
    pub fn start(&mut self) -> Vec<(ImageKey, String)> {
        let mut free = self
            .max_loading
            .saturating_sub(self.entries.values().filter(|e| e.loading).count());
        let mut out = Vec::new();
        for (key, path) in self.first.iter().chain(&self.then) {
            if free == 0 {
                break;
            }
            let idle = self.entries.get(key).is_none_or(|e| {
                !e.loading && e.image.is_none() && (e.error.is_none() || self.retry.contains(key))
            });
            if !idle {
                continue;
            }
            let e = self.entries.entry(key.clone()).or_insert(Entry {
                image: None,
                error: None,
                loading: false,
                used: 0,
            });
            e.loading = true;
            e.used = self.frame;
            self.retry.remove(key);
            out.push((key.clone(), path.clone()));
            free -= 1;
        }
        out
    }

    /// Takes the answer of a load and returns the images let go to stay within the budget.
    pub fn finish(&mut self, key: &ImageKey, result: Result<(V, usize), LoadError>) -> Vec<V> {
        let Some(e) = self.entries.get_mut(key) else {
            // Drained meanwhile: the image goes straight back to the caller.
            return result.into_iter().map(|(v, _)| v).collect();
        };
        e.loading = false;
        match result {
            Ok((value, bytes)) => {
                e.error = None;
                self.retry.remove(key);
                e.image = Some((value, bytes));
                self.used += bytes;
            }
            Err(error) => e.error = Some(error),
        }
        self.evict(Some(key))
    }

    /// Lets go of the images unused longest, keeping what the current frame shows and `keep`, the
    /// one that just arrived.
    fn evict(&mut self, keep: Option<&ImageKey>) -> Vec<V> {
        let mut out = Vec::new();
        while self.used > self.budget {
            let oldest = self
                .entries
                .iter()
                .filter(|(k, e)| e.image.is_some() && e.used < self.frame && Some(*k) != keep)
                .min_by_key(|(_, e)| e.used)
                .map(|(k, _)| k.clone());
            let Some((value, bytes)) = oldest
                .and_then(|k| self.entries.remove(&k))
                .and_then(|e| e.image)
            else {
                break;
            };
            self.used -= bytes;
            out.push(value);
        }
        out
    }

    /// The image to show for `key`: that variant, else the closest other one held, a larger one
    /// before a smaller.
    pub fn best(&self, key: &ImageKey) -> Option<V> {
        let (value, _) = self.entries.get(&self.best_key(key)?)?.image.as_ref()?;
        Some(value.clone())
    }

    fn best_key(&self, key: &ImageKey) -> Option<ImageKey> {
        self.entries
            .iter()
            .filter(|(k, e)| k.id == key.id && e.image.is_some())
            .map(|(k, _)| k)
            .min_by_key(|k| (k.variant < key.variant, k.variant.abs_diff(key.variant)))
            .cloned()
    }

    pub fn error(&self, key: &ImageKey) -> Option<&LoadError> {
        self.entries.get(key)?.error.as_ref()
    }

    /// Lets failed loads run again; their message stays until the answer.
    pub fn retry_failed(&mut self) {
        self.retry = self
            .entries
            .iter()
            // A load under way may have been answered before what it needs arrived.
            .filter(|(_, e)| e.error.is_some() || e.loading)
            .map(|(k, _)| k.clone())
            .collect();
    }

    /// Bytes held.
    pub fn bytes(&self) -> usize {
        self.used
    }

    /// Everything held, emptying the cache.
    pub fn drain(&mut self) -> Vec<V> {
        self.used = 0;
        self.retry.clear();
        self.entries
            .drain()
            .filter_map(|(_, e)| e.image.map(|(v, _)| v))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(id: &str, variant: u32) -> ImageKey {
        ImageKey {
            id: id.into(),
            variant,
        }
    }

    fn frame(c: &mut ImageCache<u32>, ids: &[&str]) -> Vec<String> {
        c.begin();
        for id in ids {
            c.want(key(id, 1), format!("/{id}"), false);
        }
        c.start().into_iter().map(|(k, _)| k.id).collect()
    }

    /// A file can arrive while the request that will say "not here" is still under way.
    #[test]
    fn a_retry_asked_for_during_a_load_runs_after_it_fails() {
        let mut c: ImageCache<u32> = ImageCache::new(100, 2);
        let key = ImageKey {
            id: "a".into(),
            variant: 0,
        };
        c.begin();
        c.want(key.clone(), "/a".into(), true);
        assert_eq!(c.start().len(), 1);
        c.retry_failed();
        assert!(c.start().is_empty(), "not twice at once");
        let gone = LoadError {
            missing: true,
            message: "404".into(),
        };
        c.finish(&key, Err(gone));
        assert_eq!(c.start().len(), 1);
    }

    #[test]
    fn only_what_is_wanted_is_loaded_a_few_at_a_time() {
        let mut c = ImageCache::new(100, 2);
        assert_eq!(frame(&mut c, &["a", "b", "c"]), ["a", "b"]);
        // Running loads are not started again, and no third runs beside them.
        assert!(frame(&mut c, &["a", "b", "c"]).is_empty());
        c.finish(&key("a", 1), Ok((1, 10)));
        // "c" scrolled away before it started: it is never loaded.
        assert!(frame(&mut c, &["a", "b"]).is_empty());
        assert_eq!(frame(&mut c, &["a", "d"]), ["d"]);
        // What must be seen first goes first.
        c.finish(&key("b", 1), Ok((2, 10)));
        c.finish(&key("d", 1), Ok((4, 10)));
        c.begin();
        c.want(key("x", 1), "/x".into(), false);
        c.want(key("y", 1), "/y".into(), false);
        c.want(key("z", 1), "/z".into(), true);
        let started: Vec<String> = c.start().into_iter().map(|(k, _)| k.id).collect();
        assert_eq!(started, ["z", "x"]);
    }

    #[test]
    fn a_long_document_stays_within_the_budget() {
        let mut c = ImageCache::new(30, 2);
        let mut let_go = Vec::new();
        for page in 0..100u32 {
            let id = page.to_string();
            frame(&mut c, &[&id]);
            let_go.extend(c.finish(&key(&id, 1), Ok((page, 10))));
            assert!(c.bytes() <= 30, "{} after page {page}", c.bytes());
        }
        // The pages passed longest ago went, one for each new one past the third.
        assert_eq!(let_go, (0..97).collect::<Vec<_>>());
        assert_eq!(c.best(&key("99", 1)), Some(99));
        assert_eq!(c.best(&key("0", 1)), None);
        let mut held = c.drain();
        held.sort_unstable();
        assert_eq!((held, c.bytes()), (vec![97, 98, 99], 0));
    }

    #[test]
    fn what_is_on_screen_is_kept_even_over_the_budget() {
        let mut c = ImageCache::new(10, 2);
        frame(&mut c, &["a", "b"]);
        assert!(c.finish(&key("a", 1), Ok((1, 10))).is_empty());
        assert!(c.finish(&key("b", 1), Ok((2, 10))).is_empty());
        assert_eq!(c.bytes(), 20);
    }

    /// Nothing new may arrive for a long time.
    #[test]
    fn what_left_the_screen_goes_without_waiting_for_the_next_image() {
        let mut c = ImageCache::new(10, 2);
        frame(&mut c, &["a", "b"]);
        c.finish(&key("a", 1), Ok((1, 10)));
        c.finish(&key("b", 1), Ok((2, 10)));
        // Both are still on screen in this frame, and "a" is not in the next.
        assert!(c.begin().is_empty());
        c.want(key("b", 1), "/b".into(), false);
        assert_eq!(c.begin(), [1]);
        assert_eq!((c.bytes(), c.best(&key("b", 1))), (10, Some(2)));
    }

    #[test]
    fn the_stand_in_on_screen_is_not_let_go() {
        let mut c = ImageCache::new(15, 2);
        frame(&mut c, &["a"]);
        c.finish(&key("a", 1), Ok((1, 10)));
        // The page is shown at another zoom: its old image stands in while the new one loads.
        c.begin();
        c.want(key("a", 4), "/a4".into(), false);
        c.want(key("b", 1), "/b".into(), false);
        assert_eq!(c.start().len(), 2);
        assert!(c.finish(&key("b", 1), Ok((2, 10))).is_empty());
        assert_eq!(c.best(&key("a", 4)), Some(1));
        // Once the sharp one is here the old one can go.
        c.finish(&key("a", 4), Ok((4, 4)));
        c.begin();
        c.want(key("a", 4), "/a4".into(), false);
        c.want(key("c", 1), "/c".into(), false);
        c.start();
        // Room is needed for more than one image, so both unused ones go.
        assert!(c.finish(&key("c", 1), Ok((3, 5))).contains(&1));
    }

    #[test]
    fn another_zoom_shows_while_the_sharp_one_loads() {
        let mut c = ImageCache::new(100, 2);
        frame(&mut c, &["a"]);
        c.finish(&key("a", 1), Ok((1, 10)));
        assert_eq!(c.best(&key("a", 4)), Some(1));
        c.begin();
        c.want(key("a", 4), "/a4".into(), false);
        assert_eq!(c.start().len(), 1);
        c.finish(&key("a", 4), Ok((4, 20)));
        assert_eq!(c.best(&key("a", 4)), Some(4));
        assert_eq!(c.best(&key("a", 1)), Some(1));
        // The closest one, preferring the sharper.
        assert_eq!(c.best(&key("a", 2)), Some(4));
        assert_eq!(c.best(&key("b", 1)), None);
    }

    #[test]
    fn a_failure_is_shown_and_not_retried_until_asked() {
        let mut c: ImageCache<u32> = ImageCache::new(100, 2);
        frame(&mut c, &["a"]);
        let gone = LoadError {
            missing: true,
            message: "no such PDF".into(),
        };
        c.finish(&key("a", 1), Err(gone.clone()));
        assert_eq!(c.error(&key("a", 1)), Some(&gone));
        assert!(frame(&mut c, &["a"]).is_empty());
        c.retry_failed();
        assert_eq!(frame(&mut c, &["a"]), ["a"]);
        assert_eq!(c.error(&key("a", 1)), Some(&gone), "shown until answered");
        c.finish(&key("a", 1), Ok((1, 10)));
        assert_eq!(c.error(&key("a", 1)), None);
    }
}
