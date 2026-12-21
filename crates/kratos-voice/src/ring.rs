//! A wait-free single-producer / single-consumer ring of `f32` samples for
//! the realtime audio callbacks: no allocation, no locks and no syscalls on
//! either side, so a device callback can never stall behind the voice thread
//! (a held lock there used to cause audible dropouts).
//!
//! `written` and `read` are running totals (they never wrap on 64-bit
//! targets in practice); the slot of a sample is its total modulo the
//! power-of-two capacity. Samples are stored as `f32` bits in `AtomicU32`
//! slots with relaxed ordering; the `Release` store of a counter publishes
//! the slots written before it.
//!
//! [`SampleRing::clear`] may be called from the producer side: it moves a
//! floor up to everything written so far, and the consumer skips to that
//! floor on its next read, so clearing never touches the consumer's counter.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

pub struct SampleRing {
    slots: Box<[AtomicU32]>,
    mask: usize,
    /// Samples ever pushed (producer-owned).
    written: AtomicUsize,
    /// Samples ever consumed or skipped (consumer-owned).
    read: AtomicUsize,
    /// Everything before this total was cleared and is never played.
    floor: AtomicUsize,
}

impl SampleRing {
    /// A ring holding up to `capacity` samples (rounded up to a power of two).
    pub fn new(capacity: usize) -> Self {
        let size = capacity.max(2).next_power_of_two();
        Self {
            slots: (0..size).map(|_| AtomicU32::new(0)).collect(),
            mask: size - 1,
            written: AtomicUsize::new(0),
            read: AtomicUsize::new(0),
            floor: AtomicUsize::new(0),
        }
    }

    pub fn capacity(&self) -> usize {
        self.mask + 1
    }

    /// The consumer's position after honouring a pending clear.
    fn start(&self) -> usize {
        let read = self.read.load(Ordering::Acquire);
        let floor = self.floor.load(Ordering::Acquire);
        read.max(floor)
    }

    /// Samples waiting to be read.
    pub fn len(&self) -> usize {
        let written = self.written.load(Ordering::Acquire);
        written.saturating_sub(self.start())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Free room for the producer.
    pub fn free(&self) -> usize {
        let written = self.written.load(Ordering::Relaxed);
        self.capacity() - written.saturating_sub(self.start()).min(self.capacity())
    }

    /// Producer: append as many of `samples` as fit; returns how many went in.
    pub fn push(&self, samples: &[f32]) -> usize {
        let n = samples.len().min(self.free());
        let written = self.written.load(Ordering::Relaxed);
        for (i, &s) in samples[..n].iter().enumerate() {
            self.slots[(written + i) & self.mask].store(s.to_bits(), Ordering::Relaxed);
        }
        self.written.store(written + n, Ordering::Release);
        n
    }

    /// Producer: append samples produced one at a time by `fill` (the capture
    /// callback down-mixes straight into the ring without a scratch buffer).
    /// Returns how many fitted; the rest of `count` is dropped.
    pub fn push_with(&self, count: usize, mut fill: impl FnMut(usize) -> f32) -> usize {
        let n = count.min(self.free());
        let written = self.written.load(Ordering::Relaxed);
        for i in 0..n {
            self.slots[(written + i) & self.mask].store(fill(i).to_bits(), Ordering::Relaxed);
        }
        self.written.store(written + n, Ordering::Release);
        n
    }

    /// Consumer: take the next sample.
    #[inline]
    pub fn pop(&self) -> Option<f32> {
        let start = self.start();
        if start >= self.written.load(Ordering::Acquire) {
            if start != self.read.load(Ordering::Relaxed) {
                self.read.store(start, Ordering::Release);
            }
            return None;
        }
        let v = f32::from_bits(self.slots[start & self.mask].load(Ordering::Relaxed));
        self.read.store(start + 1, Ordering::Release);
        Some(v)
    }

    /// Consumer: move up to `out.len()` samples into `out`; returns how many.
    pub fn pop_into(&self, out: &mut [f32]) -> usize {
        let start = self.start();
        let available = self.written.load(Ordering::Acquire).saturating_sub(start);
        let n = available.min(out.len());
        for (i, slot) in out[..n].iter_mut().enumerate() {
            *slot = f32::from_bits(self.slots[(start + i) & self.mask].load(Ordering::Relaxed));
        }
        self.read.store(start + n, Ordering::Release);
        n
    }

    /// Producer side: drop everything queued so far.
    pub fn clear(&self) {
        self.floor.store(self.written.load(Ordering::Relaxed), Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn pushes_pops_and_wraps_in_order() {
        let ring = SampleRing::new(8);
        assert_eq!(ring.capacity(), 8);
        for round in 0..5 {
            let base = round as f32 * 10.0;
            assert_eq!(ring.push(&[base, base + 1.0, base + 2.0, base + 3.0, base + 4.0]), 5);
            assert_eq!(ring.len(), 5);
            let mut out = [0.0; 3];
            assert_eq!(ring.pop_into(&mut out), 3);
            assert_eq!(out, [base, base + 1.0, base + 2.0]);
            assert_eq!(ring.pop(), Some(base + 3.0));
            assert_eq!(ring.pop(), Some(base + 4.0));
            assert_eq!(ring.pop(), None);
        }
    }

    #[test]
    fn a_full_ring_takes_what_fits_and_never_overwrites() {
        let ring = SampleRing::new(4);
        assert_eq!(ring.push(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0]), 4);
        assert_eq!(ring.free(), 0);
        assert_eq!(ring.push(&[7.0]), 0);
        assert_eq!(ring.pop(), Some(1.0), "the oldest audio is intact");
        assert_eq!(ring.push_with(3, |i| 10.0 + i as f32), 1);
        let mut out = [0.0; 8];
        assert_eq!(ring.pop_into(&mut out), 4);
        assert_eq!(&out[..4], &[2.0, 3.0, 4.0, 10.0]);
    }

    #[test]
    fn clear_from_the_producer_skips_everything_queued() {
        let ring = SampleRing::new(16);
        ring.push(&[1.0; 10]);
        assert_eq!(ring.pop(), Some(1.0));
        ring.clear();
        assert_eq!(ring.len(), 0);
        assert_eq!(ring.free(), 16, "cleared room is free again");
        assert_eq!(ring.pop(), None);
        ring.push(&[2.0, 3.0]);
        assert_eq!(ring.pop(), Some(2.0), "audio after a clear plays");
        assert_eq!(ring.pop(), Some(3.0));
    }

    #[test]
    fn a_producer_and_a_consumer_thread_lose_and_reorder_nothing() {
        let ring = Arc::new(SampleRing::new(256));
        let total = 200_000usize;
        let producer = {
            let ring = ring.clone();
            std::thread::spawn(move || {
                let mut next = 0usize;
                while next < total {
                    let chunk: Vec<f32> = (next..(next + 37).min(total)).map(|v| v as f32).collect();
                    let mut sent = 0;
                    while sent < chunk.len() {
                        sent += ring.push(&chunk[sent..]);
                        std::hint::spin_loop();
                    }
                    next += chunk.len();
                }
            })
        };
        let mut expect = 0usize;
        let mut buf = [0.0f32; 64];
        while expect < total {
            let n = ring.pop_into(&mut buf);
            for &v in &buf[..n] {
                assert_eq!(v as usize, expect);
                expect += 1;
            }
            if n == 0 {
                std::hint::spin_loop();
            }
        }
        producer.join().unwrap();
        assert!(ring.is_empty());
    }
}
