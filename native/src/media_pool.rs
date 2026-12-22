//! Bounded parallel LIFO worker pool for Zalo CDN images and avatars.
//!
//! Fetching images over HTTPS runs concurrently across a small fixed pool (`IMAGE_WORKERS` /
//! `AVATAR_WORKERS`) so albums and sidebar avatars appear 3-4x faster than a single sequential
//! worker, while a shared `decode_gate` mutex serializes heavy RGBA decoding to prevent peak
//! RAM spikes on large photos. Stale requests from previous threads are discarded immediately
//! via `thread_gen`, and LIFO popping prioritizes media currently visible in the viewport.
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use crate::backend::ApiClient;
use crate::models::UiEvent;
use crate::ui;

const IMAGE_WORKERS: usize = 4;
const AVATAR_WORKERS: usize = 3;
const MAX_PENDING_IMAGES: usize = 96;
const MAX_PENDING_AVATARS: usize = 128;

/// Thread-safe bounded LIFO queue prioritizing the most recently requested visible items.
pub struct PriorityQueue<T> {
    state: Mutex<VecDeque<T>>,
    cvar: Condvar,
    closed: AtomicBool,
    max_len: usize,
}

impl<T> PriorityQueue<T> {
    /// Creates a bounded priority queue retaining at most `max_len` newest items.
    pub fn new(max_len: usize) -> Self {
        Self {
            state: Mutex::new(VecDeque::with_capacity(max_len.min(64))),
            cvar: Condvar::new(),
            closed: AtomicBool::new(false),
            max_len: max_len.max(1),
        }
    }

    /// Enqueues `item` at the highest-priority (LIFO) end, evicting the oldest entry if full.
    ///
    /// Returns `Some(evicted)` when the queue exceeded `max_len` so callers can clean up tracking sets.
    pub fn push_latest(&self, item: T) -> Option<T> {
        if self.closed.load(Ordering::Relaxed) {
            return Some(item);
        }
        let mut q = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let evicted = if q.len() >= self.max_len {
            q.pop_front()
        } else {
            None
        };
        q.push_back(item);
        self.cvar.notify_one();
        evicted
    }

    /// Blocks until the newest queued item is available or the queue is closed.
    pub fn pop_latest(&self) -> Option<T> {
        let mut q = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(item) = q.pop_back() {
                return Some(item);
            }
            if self.closed.load(Ordering::Relaxed) {
                return None;
            }
            q = self.cvar.wait(q).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Removes all queued items that fail `predicate`, returning removed entries.
    pub fn drain_rejected<F>(&self, mut keep: F) -> Vec<T>
    where
        F: FnMut(&T) -> bool,
    {
        let mut q = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut removed = Vec::new();
        let mut retained = VecDeque::with_capacity(q.len());
        while let Some(item) = q.pop_front() {
            if keep(&item) {
                retained.push_back(item);
            } else {
                removed.push(item);
            }
        }
        *q = retained;
        removed
    }

    /// Closes the queue and wakes all waiting workers so they exit cleanly.
    pub fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
        self.cvar.notify_all();
    }
}

/// Handle to the parallel background image and avatar download/decode pools.
pub struct MediaWorkerPool {
    img_queue: Arc<PriorityQueue<(u64, String)>>,
    avatar_queue: Arc<PriorityQueue<String>>,
}

impl MediaWorkerPool {
    /// Spawns `IMAGE_WORKERS` inline-media workers and `AVATAR_WORKERS` avatar workers.
    ///
    /// Heavy RGBA decoding is serialized behind a shared `decode_gate` mutex so parallel HTTPS
    /// transfers accelerate album loading without multiplying peak decode memory.
    pub fn spawn(
        api: ApiClient,
        tx: Sender<UiEvent>,
        thread_gen: Arc<AtomicU64>,
        egui_ctx: egui::Context,
        max_thumb_dim: u32,
        max_anim_thumb_dim: u32,
        avatar_thumb_dim: u32,
    ) -> Self {
        let img_queue = Arc::new(PriorityQueue::<(u64, String)>::new(MAX_PENDING_IMAGES));
        let avatar_queue = Arc::new(PriorityQueue::<String>::new(MAX_PENDING_AVATARS));
        let decode_gate = Arc::new(Mutex::new(()));
        // Keep a separate gate for tiny 64x64 avatars so sidebar/header avatars never stall
        // behind multi-megapixel inline photos or animated GIF frame decodes.
        let avatar_decode_gate = Arc::new(Mutex::new(()));

        for _ in 0..IMAGE_WORKERS {
            let q = Arc::clone(&img_queue);
            let gate = Arc::clone(&decode_gate);
            let worker_api = api.clone();
            let worker_tx = tx.clone();
            let worker_gen = Arc::clone(&thread_gen);
            let worker_ctx = egui_ctx.clone();
            thread::spawn(move || {
                while let Some((req_gen, target_url)) = q.pop_latest() {
                    if req_gen != worker_gen.load(Ordering::Relaxed) {
                        continue;
                    }
                    let mut active_url = target_url.clone();
                    let mut sent_anim = false;
                    let loaded = if let Some(cached) =
                        worker_api.try_read_cached_thumb(&active_url, max_thumb_dim)
                    {
                        Some(cached)
                    } else {
                        (|| -> Option<([usize; 2], Vec<u8>)> {
                            let mut bytes = worker_api.fetch_preview_image_bytes(&active_url).ok();
                            if bytes.is_none() && req_gen == worker_gen.load(Ordering::Relaxed) {
                                if let Some((msg_id, new_url, new_thumb)) =
                                    worker_api.renew_message_media_by_url(&target_url)
                                {
                                    let replacement =
                                        if !new_thumb.is_empty() && target_url != new_url {
                                            new_thumb.clone()
                                        } else if !new_url.is_empty() {
                                            new_url.clone()
                                        } else {
                                            new_thumb.clone()
                                        };
                                    if !replacement.is_empty() && replacement != target_url {
                                        let _ = worker_tx.send(UiEvent::MediaLinkRenewed {
                                            msg_id,
                                            old_url: target_url.clone(),
                                            new_url,
                                            new_thumb,
                                        });
                                        active_url = replacement;
                                        if let Some(cached) = worker_api
                                            .try_read_cached_thumb(&active_url, max_thumb_dim)
                                        {
                                            return Some(cached);
                                        }
                                        bytes = worker_api.fetch_preview_image_bytes(&active_url).ok();
                                    }
                                }
                            }
                            let bytes = bytes?;
                            if req_gen != worker_gen.load(Ordering::Relaxed) {
                                return None;
                            }
                            // Serialize full-resolution decode so parallel network fetches never spike RAM.
                            let _decode_guard = gate.lock().unwrap_or_else(|e| e.into_inner());
                            if req_gen != worker_gen.load(Ordering::Relaxed) {
                                return None;
                            }
                            if let Some(decoded) =
                                ui::anim_gif::decode_animated_media(&bytes, max_anim_thumb_dim)
                            {
                                drop(bytes);
                                drop(_decode_guard);
                                if req_gen == worker_gen.load(Ordering::Relaxed) {
                                    let _ = worker_tx.send(UiEvent::AnimatedGifLoaded {
                                        gen: req_gen,
                                        url: active_url.clone(),
                                        size: decoded.size,
                                        frames: decoded.frames,
                                    });
                                }
                                sent_anim = true;
                                return None;
                            }
                            let mut reader = image::ImageReader::new(std::io::Cursor::new(&bytes))
                                .with_guessed_format()
                                .ok()?;
                            let mut limits = image::Limits::default();
                            limits.max_image_width = Some(16_384);
                            limits.max_image_height = Some(16_384);
                            limits.max_alloc = Some(128 * 1024 * 1024);
                            reader.limits(limits);
                            let img = reader.decode().ok()?;
                            drop(bytes);
                            let thumb = if img.width() > max_thumb_dim || img.height() > max_thumb_dim {
                                img.thumbnail(max_thumb_dim, max_thumb_dim)
                            } else {
                                img
                            };
                            let rgba = thumb.to_rgba8();
                            drop(_decode_guard);
                            let size = [rgba.width() as usize, rgba.height() as usize];
                            let raw = rgba.into_raw();
                            worker_api.store_cached_thumb(&active_url, max_thumb_dim, size, &raw);
                            Some((size, raw))
                        })()
                    };

                    if req_gen != worker_gen.load(Ordering::Relaxed) {
                        continue;
                    }
                    if sent_anim {
                        worker_ctx.request_repaint();
                        continue;
                    }
                    match loaded {
                        Some((size, rgba)) => {
                            let _ = worker_tx.send(UiEvent::ImageLoaded {
                                gen: req_gen,
                                url: active_url,
                                size,
                                rgba,
                            });
                        }
                        None => {
                            let _ = worker_tx.send(UiEvent::ImageLoadFailed { url: target_url });
                        }
                    }
                    worker_ctx.request_repaint();
                }
            });
        }

        for _ in 0..AVATAR_WORKERS {
            let q = Arc::clone(&avatar_queue);
            let gate = Arc::clone(&avatar_decode_gate);
            let av_api = api.clone();
            let av_tx = tx.clone();
            let av_ctx = egui_ctx.clone();
            thread::spawn(move || {
                while let Some(target_url) = q.pop_latest() {
                    let loaded = if let Some(cached) =
                        av_api.try_read_cached_thumb(&target_url, avatar_thumb_dim)
                    {
                        Some(cached)
                    } else {
                        (|| -> Option<([usize; 2], Vec<u8>)> {
                            let bytes = av_api.fetch_image_bytes(&target_url).ok()?;
                            let _decode_guard = gate.lock().unwrap_or_else(|e| e.into_inner());
                            let mut reader = image::ImageReader::new(std::io::Cursor::new(&bytes))
                                .with_guessed_format()
                                .ok()?;
                            let mut limits = image::Limits::default();
                            limits.max_image_width = Some(8_192);
                            limits.max_image_height = Some(8_192);
                            limits.max_alloc = Some(64 * 1024 * 1024);
                            reader.limits(limits);
                            let img = reader.decode().ok()?;
                            drop(bytes);
                            let thumb =
                                if img.width() > avatar_thumb_dim || img.height() > avatar_thumb_dim {
                                    img.thumbnail(avatar_thumb_dim, avatar_thumb_dim)
                                } else {
                                    img
                                };
                            let rgba = thumb.to_rgba8();
                            drop(_decode_guard);
                            let size = [rgba.width() as usize, rgba.height() as usize];
                            let raw = rgba.into_raw();
                            av_api.store_cached_thumb(&target_url, avatar_thumb_dim, size, &raw);
                            Some((size, raw))
                        })()
                    };
                    match loaded {
                        Some((size, rgba)) => {
                            let _ = av_tx.send(UiEvent::AvatarLoaded {
                                url: target_url,
                                size,
                                rgba,
                            });
                        }
                        None => {
                            let _ = av_tx.send(UiEvent::AvatarLoadFailed { url: target_url });
                        }
                    }
                    av_ctx.request_repaint();
                }
            });
        }

        Self {
            img_queue,
            avatar_queue,
        }
    }

    /// Enqueues an inline image request at highest priority (LIFO), returning any evicted URL.
    pub fn enqueue_image(&self, gen: u64, url: String) -> Option<String> {
        self.img_queue.push_latest((gen, url)).map(|(_, u)| u)
    }

    /// Enqueues a 64x64 avatar request at highest priority (LIFO), returning any evicted URL.
    pub fn enqueue_avatar(&self, url: String) -> Option<String> {
        self.avatar_queue.push_latest(url)
    }

    /// Drops all queued inline image requests belonging to older thread generations.
    pub fn purge_stale_images(&self, current_gen: u64) -> Vec<String> {
        self.img_queue
            .drain_rejected(|(g, _)| *g == current_gen)
            .into_iter()
            .map(|(_, u)| u)
            .collect()
    }
}

impl Drop for MediaWorkerPool {
    fn drop(&mut self) {
        self.img_queue.close();
        self.avatar_queue.close();
    }
}

#[cfg(test)]
mod tests {
    use super::PriorityQueue;

    #[test]
    fn priority_queue_pops_lifo_and_evicts_oldest() {
        let q = PriorityQueue::new(2);
        assert!(q.push_latest("a").is_none());
        assert!(q.push_latest("b").is_none());
        assert_eq!(q.push_latest("c"), Some("a"));
        assert_eq!(q.pop_latest(), Some("c"));
        assert_eq!(q.pop_latest(), Some("b"));
        q.close();
        assert_eq!(q.pop_latest(), None);
    }

    #[test]
    fn priority_queue_drains_stale_entries() {
        let q = PriorityQueue::new(8);
        q.push_latest((1u64, "old1"));
        q.push_latest((2u64, "cur1"));
        q.push_latest((1u64, "old2"));
        let removed = q.drain_rejected(|(g, _)| *g == 2);
        assert_eq!(removed.len(), 2);
        assert_eq!(q.pop_latest(), Some((2, "cur1")));
    }
}
