//! The transposition table: buckets of three entries, read and written without locks.

use std::sync::atomic::{AtomicU16, AtomicU64, AtomicU8, Ordering::Relaxed};

pub const NONE: u8 = 0;
pub const UPPER: u8 = 1;
pub const LOWER: u8 = 2;
pub const EXACT: u8 = 3;

#[repr(align(32))]
struct Bucket {
    data: [AtomicU64; 3],
    key: [AtomicU16; 3],
}

#[derive(Clone, Copy, Default)]
pub struct Hit {
    pub mv: u16,
    pub score: i32,
    pub eval: i32,
    pub depth: i32,
    pub bound: u8,
    pub pv: bool,
}

pub struct Table {
    b: Vec<Bucket>,
    age: AtomicU8,
}

pub const WON: i32 = 30000;

/// Start bringing `x` into the cache.
#[inline(always)]
pub fn fetch<T>(x: &T) {
    #[cfg(target_arch = "x86_64")]
    unsafe {
        std::arch::x86_64::_mm_prefetch((x as *const T).cast(), std::arch::x86_64::_MM_HINT_T0);
    }
}

impl Table {
    pub fn new(mb: usize) -> Table {
        let n = (mb.max(1) << 20) / 32;
        let mut b = Vec::with_capacity(n);
        b.resize_with(n, || Bucket { data: Default::default(), key: Default::default() });
        Table { b, age: AtomicU8::new(0) }
    }

    pub fn clear(&self) {
        for b in &self.b {
            for i in 0..3 {
                b.data[i].store(0, Relaxed);
                b.key[i].store(0, Relaxed);
            }
        }
    }

    pub fn next_search(&self) {
        self.age.store((self.age.load(Relaxed) + 1) & 31, Relaxed);
    }

    #[inline]
    fn at(&self, h: u64) -> &Bucket {
        &self.b[((h as u128 * self.b.len() as u128) >> 64) as usize]
    }

    #[inline]
    pub fn prefetch(&self, place: u64) {
        fetch(self.at(place));
    }

    // mv 16 | score 16 | eval 16 | depth 8 | age 5, pv 1, bound 2
    /// `place` finds the bucket, `h` (which also knows castling and en passant) tells its entries apart.
    pub fn get(&self, place: u64, h: u64, ply: i32) -> Option<Hit> {
        let b = self.at(place);
        for i in 0..3 {
            if b.key[i].load(Relaxed) == h as u16 {
                let d = b.data[i].load(Relaxed);
                let flags = (d >> 56) as u8;
                if flags & 3 == NONE && d == 0 {
                    continue;
                }
                let mut score = (d >> 16) as i16 as i32;
                if score > WON {
                    score -= ply;
                } else if score < -WON {
                    score += ply;
                }
                return Some(Hit { mv: d as u16, score, eval: (d >> 32) as i16 as i32, depth: (d >> 48) as u8 as i32, bound: flags & 3, pv: flags & 4 != 0 });
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    pub fn put(&self, place: u64, h: u64, ply: i32, mv: u16, score: i32, eval: i32, depth: i32, bound: u8, pv: bool) {
        let (b, age) = (self.at(place), self.age.load(Relaxed));
        let (mut at, mut worst) = (0, i32::MAX);
        let mut mv = mv;
        for i in 0..3 {
            let d = b.data[i].load(Relaxed);
            let old = ((age.wrapping_sub((d >> 59) as u8)) & 31) as i32;
            let dep = (d >> 48) as u8 as i32;
            if b.key[i].load(Relaxed) == h as u16 && d != 0 {
                if mv == 0 {
                    mv = d as u16;
                }
                if bound != EXACT && old == 0 && depth + 4 + 2 * pv as i32 <= dep {
                    return;
                }
                at = i;
                break;
            }
            let worth = if d == 0 { -1000 } else { dep - 6 * old };
            if worth < worst {
                (at, worst) = (i, worth);
            }
        }
        let score = if score > WON { score + ply } else if score < -WON { score - ply } else { score };
        let flags = (age << 3) | ((pv as u8) << 2) | bound;
        let d = mv as u64 | (score as i16 as u16 as u64) << 16 | (eval as i16 as u16 as u64) << 32 | (depth.clamp(0, 255) as u64) << 48 | (flags as u64) << 56;
        b.data[at].store(d, Relaxed);
        b.key[at].store(h as u16, Relaxed);
    }

    pub fn full(&self) -> usize {
        let age = self.age.load(Relaxed);
        self.b.iter().take(334).flat_map(|b| b.data.iter()).filter(|d| {
            let d = d.load(Relaxed);
            d != 0 && (d >> 59) as u8 == age
        }).count()
    }
}
