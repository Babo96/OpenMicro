//! Bounded in-memory ring buffer of recent frames (instant replay / freeze).
//!
//! The buffer keeps the most recent compressed frames (typically UVC MJPEG, so
//! no re-encoding is needed) together with the [`Instant`] at which each one
//! was pushed. Frames hold their payload as [`bytes::Bytes`], so pushing into
//! the buffer only clones a reference-counted handle; the JPEG bytes are never
//! copied.
//!
//! Eviction is performed when a frame is pushed:
//!
//! * frames at the front whose age exceeds `max_duration` are dropped, and
//! * the buffer is trimmed from the front until at most `max_frames` remain.
//!
//! Ordering is always oldest → newest.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use om_core::Frame;

/// One stored frame together with the instant it entered the buffer.
#[derive(Clone, Debug)]
struct Entry {
    frame: Frame,
    arrival: Instant,
}

/// Ring buffer retaining the last `max_duration` / `max_frames` pushed frames.
///
/// `push` is O(1) amortised (a [`VecDeque`] push plus front eviction) and cheap:
/// the frame payload is shared via [`bytes::Bytes`], not copied.
///
/// # Example
///
/// ```
/// use std::time::Duration;
/// use om_core::{Frame, PixelFormat};
/// use om_record::ReplayBuffer;
///
/// let mut replay = ReplayBuffer::new(Duration::from_secs(10), 300);
/// let frame = Frame::new("cam", 0, 0, 2, 2, PixelFormat::Mjpeg, vec![0xFF, 0xD8, 0xFF, 0xD9]);
/// replay.push(&frame);
/// assert_eq!(replay.len(), 1);
/// assert_eq!(replay.latest().unwrap().seq, 0);
/// ```
#[derive(Clone, Debug)]
pub struct ReplayBuffer {
    max_duration: Duration,
    max_frames: usize,
    /// Oldest entry at the front, newest at the back.
    entries: VecDeque<Entry>,
    /// Sum of `data.len()` over all retained frames (for memory accounting).
    total_bytes: usize,
}

impl ReplayBuffer {
    /// Create an empty buffer.
    ///
    /// * `max_duration` — maximum age of a retained frame relative to the
    ///   arrival time of the newest pushed frame. Use a large value (e.g.
    ///   `Duration::MAX`) to bound only by frame count.
    /// * `max_frames` — hard cap on the number of retained frames. `0` disables
    ///   retention entirely (every push is dropped immediately).
    pub fn new(max_duration: Duration, max_frames: usize) -> Self {
        // Pre-allocate the common case, but do not trust huge caps blindly.
        let capacity = max_frames.min(1024);
        Self {
            max_duration,
            max_frames,
            entries: VecDeque::with_capacity(capacity),
            total_bytes: 0,
        }
    }

    /// Maximum age of a retained frame.
    pub fn max_duration(&self) -> Duration {
        self.max_duration
    }

    /// Maximum number of retained frames.
    pub fn max_frames(&self) -> usize {
        self.max_frames
    }

    /// Append `frame`, stamped with the current [`Instant`], and evict old
    /// frames. Cheap: the payload is shared, not copied.
    pub fn push(&mut self, frame: &Frame) {
        self.push_at(frame, Instant::now());
    }

    /// Like [`Self::push`], but with an explicit arrival timestamp.
    ///
    /// Useful when the caller already knows when the frame arrived (and for
    /// deterministic tests). `now` must be monotonic with respect to previously
    /// pushed timestamps.
    pub fn push_at(&mut self, frame: &Frame, now: Instant) {
        if self.max_frames == 0 {
            return;
        }
        self.total_bytes += frame.data.len();
        self.entries.push_back(Entry {
            frame: frame.clone(),
            arrival: now,
        });
        self.evict(now);
    }

    /// Drop frames that are too old relative to `now`, then enforce `max_frames`.
    fn evict(&mut self, now: Instant) {
        while let Some(front) = self.entries.front() {
            if now.saturating_duration_since(front.arrival) > self.max_duration {
                self.pop_front();
            } else {
                break;
            }
        }
        while self.entries.len() > self.max_frames {
            self.pop_front();
        }
    }

    fn pop_front(&mut self) {
        if let Some(removed) = self.entries.pop_front() {
            self.total_bytes = self.total_bytes.saturating_sub(removed.frame.data.len());
        }
    }

    /// Number of retained frames.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True if no frame is retained.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Total payload bytes currently retained (approximate memory footprint).
    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    /// Drop all retained frames.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.total_bytes = 0;
    }

    /// The most recently pushed frame, if any.
    ///
    /// Note: frames are only evicted on push, so if the stream has been idle
    /// for longer than `max_duration` this can be an "old" frame. Use
    /// [`Self::frames_in_last`] when age matters.
    pub fn latest(&self) -> Option<&Frame> {
        self.entries.back().map(|entry| &entry.frame)
    }

    /// All retained frames, oldest → newest.
    pub fn all(&self) -> Vec<Frame> {
        self.entries
            .iter()
            .map(|entry| entry.frame.clone())
            .collect()
    }

    /// Iterate over the retained frames, oldest → newest.
    pub fn iter(&self) -> impl Iterator<Item = &Frame> + '_ {
        self.entries.iter().map(|entry| &entry.frame)
    }

    /// Frames whose arrival is within the last `window` relative to now,
    /// oldest → newest.
    pub fn frames_in_last(&self, window: Duration) -> Vec<Frame> {
        self.frames_in_last_at(window, Instant::now())
    }

    /// Like [`Self::frames_in_last`], but relative to an explicit `now`
    /// (deterministic for tests and for replaying a recorded clock).
    ///
    /// A frame that arrived exactly `window` ago is included.
    pub fn frames_in_last_at(&self, window: Duration, now: Instant) -> Vec<Frame> {
        let Some(cutoff) = now.checked_sub(window) else {
            // Window reaches before the clock's epoch: everything qualifies.
            return self.all();
        };
        self.entries
            .iter()
            .filter(|entry| entry.arrival >= cutoff)
            .map(|entry| entry.frame.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use om_core::PixelFormat;

    /// Small synthetic frame: 16-byte payload derived from `seq`.
    fn frame(seq: u64) -> Frame {
        let payload: Vec<u8> = (0..16).map(|i| (seq as u8).wrapping_add(i)).collect();
        Frame::new(
            "synthetic",
            seq,
            seq * 33_333_333,
            4,
            2,
            PixelFormat::Mjpeg,
            payload,
        )
    }

    fn seqs(frames: &[Frame]) -> Vec<u64> {
        frames.iter().map(|f| f.seq).collect()
    }

    #[test]
    fn new_buffer_is_empty() {
        let buf = ReplayBuffer::new(Duration::from_secs(10), 8);
        assert!(buf.is_empty());
        assert_eq!(buf.len(), 0);
        assert_eq!(buf.total_bytes(), 0);
        assert!(buf.latest().is_none());
        assert!(buf.all().is_empty());
        assert_eq!(buf.max_duration(), Duration::from_secs(10));
        assert_eq!(buf.max_frames(), 8);
    }

    #[test]
    fn evicts_oldest_beyond_max_frames() {
        let mut buf = ReplayBuffer::new(Duration::from_secs(60), 3);
        let t0 = Instant::now();
        for seq in 0..5 {
            buf.push_at(&frame(seq), t0 + Duration::from_millis(seq * 10));
        }
        assert_eq!(buf.len(), 3);
        assert_eq!(buf.total_bytes(), 3 * 16);
        assert_eq!(seqs(&buf.all()), vec![2, 3, 4]);
        assert_eq!(
            seqs(&buf.frames_in_last(Duration::from_secs(60))),
            vec![2, 3, 4]
        );
        assert_eq!(buf.latest().unwrap().seq, 4);
        assert_eq!(
            seqs(&buf.iter().cloned().collect::<Vec<_>>()),
            vec![2, 3, 4]
        );
    }

    #[test]
    fn evicts_frames_older_than_max_duration() {
        let mut buf = ReplayBuffer::new(Duration::from_secs(3), 100);
        let t0 = Instant::now();
        let at = |secs: u64| t0 + Duration::from_secs(secs);

        buf.push_at(&frame(0), at(0));
        buf.push_at(&frame(1), at(1));
        buf.push_at(&frame(2), at(2));
        buf.push_at(&frame(3), at(3));
        // Frame 0 is exactly 3 s old: not *older* than max_duration, retained.
        assert_eq!(seqs(&buf.all()), vec![0, 1, 2, 3]);

        // At t=4 the oldest frame (t=0) is 4 s old and evicted; t=1 is exactly 3 s
        // old and still retained.
        buf.push_at(&frame(4), at(4));
        assert_eq!(seqs(&buf.all()), vec![1, 2, 3, 4]);
        assert_eq!(buf.total_bytes(), 4 * 16);

        // A long gap evicts everything except the new frame.
        buf.push_at(&frame(5), at(10));
        assert_eq!(seqs(&buf.all()), vec![5]);
        assert_eq!(buf.len(), 1);
        assert_eq!(buf.total_bytes(), 16);
    }

    #[test]
    fn frames_in_last_filters_by_arrival_time() {
        let mut buf = ReplayBuffer::new(Duration::from_secs(60), 100);
        let now = Instant::now();
        buf.push_at(&frame(0), now - Duration::from_secs(10));
        buf.push_at(&frame(1), now - Duration::from_secs(5)); // exactly the 5 s edge
        buf.push_at(&frame(2), now - Duration::from_secs(4));
        buf.push_at(&frame(3), now - Duration::from_secs(1));
        buf.push_at(&frame(4), now);

        // Deterministic: relative to `now`.
        assert_eq!(
            seqs(&buf.frames_in_last_at(Duration::from_secs(5), now)),
            vec![1, 2, 3, 4]
        );
        assert_eq!(
            seqs(&buf.frames_in_last_at(Duration::from_secs(2), now)),
            vec![3, 4]
        );
        // Frame 3 is exactly 1 s old: the window is inclusive on the old edge.
        assert_eq!(
            seqs(&buf.frames_in_last_at(Duration::from_secs(1), now)),
            vec![3, 4]
        );
        assert_eq!(
            seqs(&buf.frames_in_last_at(Duration::from_millis(999), now)),
            vec![4]
        );
        assert_eq!(
            seqs(&buf.frames_in_last_at(Duration::from_secs(3600), now)),
            vec![0, 1, 2, 3, 4]
        );

        // Window larger than the clock's epoch returns everything.
        assert_eq!(
            seqs(&buf.frames_in_last_at(Duration::MAX, now)),
            vec![0, 1, 2, 3, 4]
        );

        // Real-time variant: margins are wide enough to avoid clock jitter.
        assert_eq!(
            seqs(&buf.frames_in_last(Duration::from_secs(60))),
            vec![0, 1, 2, 3, 4]
        );
        // (4.5 s keeps a 0.5 s margin on both sides of the clock jitter.)
        assert_eq!(
            seqs(&buf.frames_in_last(Duration::from_millis(4500))),
            vec![2, 3, 4]
        );
    }

    #[test]
    fn reads_do_not_evict_but_next_push_does() {
        let mut buf = ReplayBuffer::new(Duration::from_secs(1), 100);
        let t0 = Instant::now();
        buf.push_at(&frame(0), t0);
        buf.push_at(&frame(1), t0 + Duration::from_millis(500));

        // No push for a long time: entries stay, but age-based views are empty.
        let much_later = t0 + Duration::from_secs(10);
        assert_eq!(buf.len(), 2);
        assert_eq!(buf.latest().unwrap().seq, 1);
        assert!(buf
            .frames_in_last_at(Duration::from_secs(1), much_later)
            .is_empty());

        // The next push evicts the stale frames.
        buf.push_at(&frame(2), much_later);
        assert_eq!(seqs(&buf.all()), vec![2]);
        assert_eq!(buf.total_bytes(), 16);
    }

    #[test]
    fn zero_limits_are_respected() {
        // max_frames = 0 retains nothing.
        let mut none = ReplayBuffer::new(Duration::from_secs(5), 0);
        none.push(&frame(0));
        none.push(&frame(1));
        assert!(none.is_empty());
        assert!(none.latest().is_none());
        assert_eq!(none.total_bytes(), 0);

        // max_duration = 0 keeps only frames arriving at the same instant.
        let mut instant = ReplayBuffer::new(Duration::ZERO, 10);
        let t0 = Instant::now();
        instant.push_at(&frame(0), t0);
        instant.push_at(&frame(1), t0);
        assert_eq!(seqs(&instant.all()), vec![0, 1]);
        instant.push_at(&frame(2), t0 + Duration::from_millis(1));
        assert_eq!(seqs(&instant.all()), vec![2]);
    }

    #[test]
    fn clear_resets_state_and_allows_reuse() {
        let mut buf = ReplayBuffer::new(Duration::from_secs(10), 4);
        let t0 = Instant::now();
        buf.push_at(&frame(0), t0);
        buf.push_at(&frame(1), t0);
        buf.clear();
        assert!(buf.is_empty());
        assert_eq!(buf.total_bytes(), 0);
        assert!(buf.latest().is_none());
        assert!(buf
            .frames_in_last_at(Duration::from_secs(10), t0)
            .is_empty());

        buf.push_at(&frame(7), t0 + Duration::from_secs(1));
        assert_eq!(seqs(&buf.all()), vec![7]);
        assert_eq!(buf.total_bytes(), 16);
    }

    #[test]
    fn push_shares_payload_bytes() {
        let mut buf = ReplayBuffer::new(Duration::from_secs(10), 4);
        let f = frame(9);
        buf.push(&f);
        let stored = buf.latest().unwrap();
        assert_eq!(
            stored.data.as_ptr(),
            f.data.as_ptr(),
            "Bytes clone shares the allocation"
        );
        assert_eq!(stored.data.len(), f.data.len());
        assert_eq!(buf.all()[0].data.as_ptr(), f.data.as_ptr());
    }
}
