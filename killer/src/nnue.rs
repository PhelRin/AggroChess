//! The network: (768 x 4 king buckets, mirrored) -> H, two views, SCReLU, 8 outputs by piece count.
//! Trained by `trainer/` on AggroChess's own self-play games only.

use cozy_chess::{BitBoard, Board, Color, Piece, Square};
use std::sync::OnceLock;

pub const H: usize = 768;
const KB: usize = 4;
const F: usize = 768;
const OB: usize = 8;
const QA: i32 = 255;
const QB: i32 = 64;

static BYTES: &[u8] = include_bytes!("../killer.nnue");

#[repr(C, align(64))]
#[derive(Clone, Copy)]
pub struct Row([i16; H]);

pub struct Net {
    ft: Vec<Row>,
    bias: Row,
    out: Vec<[Row; 2]>,
    out_bias: [i32; OB],
}

fn parse(v: &[u8]) -> Net {
    assert!(&v[..4] == b"EKN1" && u32::from_le_bytes(v[4..8].try_into().unwrap()) as usize == H, "wrong network file");
    let mut at = 8;
    let mut row = || {
        let mut r = Row([0; H]);
        for x in r.0.iter_mut() {
            *x = i16::from_le_bytes([v[at], v[at + 1]]);
            at += 2;
        }
        r
    };
    let ft = (0..KB * F).map(|_| row()).collect();
    let bias = row();
    let out = (0..OB).map(|_| [row(), row()]).collect();
    let mut out_bias = [0; OB];
    for x in out_bias.iter_mut() {
        *x = i32::from_le_bytes(v[at..at + 4].try_into().unwrap());
        at += 4;
    }
    Net { ft, bias, out, out_bias }
}

static NET: OnceLock<Net> = OnceLock::new();

pub fn net() -> &'static Net {
    NET.get_or_init(|| match std::env::var("KILLER_NET") {
        Ok(f) => parse(&std::fs::read(f).expect("KILLER_NET")),
        Err(_) => parse(BYTES),
    })
}

/// One piece appearing on or leaving a square.
#[derive(Clone, Copy)]
pub struct Change {
    pub color: Color,
    pub piece: Piece,
    pub sq: Square,
}

#[derive(Clone, Copy, Default)]
pub struct Changes {
    pub add: [Option<Change>; 2],
    pub sub: [Option<Change>; 2],
}

/// Which copy of the input weights a view uses: (king bucket, square flips).
#[inline]
fn view(king: Square, persp: usize) -> (usize, usize) {
    let mut x = if persp == 0 { 0 } else { 56 };
    if king as usize & 7 > 3 {
        x ^= 7;
    }
    let k = king as usize ^ x;
    let b = match (k >> 3, k & 7) {
        (0, 0..=1) => 0,
        (0, _) => 1,
        (1, _) => 2,
        _ => 3,
    };
    (b, x)
}

#[inline]
fn input((b, x): (usize, usize), persp: usize, c: Change) -> usize {
    b * F + if c.color as usize == persp { 0 } else { 384 } + c.piece as usize * 64 + (c.sq as usize ^ x)
}

#[derive(Clone)]
pub struct Frame {
    acc: [Row; 2],
    ready: [bool; 2],
    view: [(usize, usize); 2],
    ch: Changes,
}

#[derive(Clone)]
struct Cached {
    acc: Row,
    have: [[BitBoard; 6]; 2],
}

pub struct Stack {
    pub f: Vec<Frame>,
    pub at: usize,
    cache: Vec<Cached>, // [view][mirrored][bucket]
}

impl Stack {
    pub fn new() -> Stack {
        let fr = Frame { acc: [net().bias; 2], ready: [false; 2], view: [(0, 0); 2], ch: Changes::default() };
        let c = Cached { acc: net().bias, have: [[BitBoard::EMPTY; 6]; 2] };
        Stack { f: vec![fr; 260], at: 0, cache: vec![c; 4 * KB] }
    }

    pub fn reset(&mut self, b: &Board) {
        self.at = 0;
        self.f[0].ready = [false; 2];
        self.f[0].view = [view(b.king(Color::White), 0), view(b.king(Color::Black), 1)];
    }

    /// `b` is the position after the move.
    #[inline]
    pub fn push(&mut self, b: &Board, ch: Changes) {
        self.at += 1;
        let f = &mut self.f[self.at];
        f.ready = [false; 2];
        f.view = [view(b.king(Color::White), 0), view(b.king(Color::Black), 1)];
        f.ch = ch;
    }

    #[inline]
    pub fn pop(&mut self) {
        self.at -= 1;
    }

    fn refresh(&mut self, b: &Board, p: usize) {
        let n = net();
        let v = self.f[self.at].view[p];
        let c = &mut self.cache[(p * 2 + (v.1 & 7 != 0) as usize) * KB + v.0];
        for (ci, color) in [Color::White, Color::Black].into_iter().enumerate() {
            for (pi, piece) in Piece::ALL.into_iter().enumerate() {
                let now = b.colored_pieces(color, piece);
                let had = c.have[ci][pi];
                for sq in now & !had {
                    let w = &n.ft[input(v, p, Change { color, piece, sq })].0;
                    for i in 0..H {
                        c.acc.0[i] = c.acc.0[i].wrapping_add(w[i]);
                    }
                }
                for sq in had & !now {
                    let w = &n.ft[input(v, p, Change { color, piece, sq })].0;
                    for i in 0..H {
                        c.acc.0[i] = c.acc.0[i].wrapping_sub(w[i]);
                    }
                }
                c.have[ci][pi] = now;
            }
        }
        let f = &mut self.f[self.at];
        f.acc[p] = c.acc;
        f.ready[p] = true;
    }

    fn ready(&mut self, b: &Board, p: usize) {
        if self.f[self.at].ready[p] {
            return;
        }
        // walk back to a frame that is worked out, unless the own king changed its view on the way
        let mut i = self.at;
        while !self.f[i].ready[p] {
            if i == 0 || self.f[i - 1].view[p] != self.f[i].view[p] || self.at - i > 6 {
                return self.refresh(b, p);
            }
            i -= 1;
        }
        let n = net();
        for k in i + 1..=self.at {
            let (lo, hi) = self.f.split_at_mut(k);
            let (from, to) = (&lo[k - 1], &mut hi[0]);
            let v = to.view[p];
            let w = |c: Change| &n.ft[input(v, p, c)].0;
            let (src, dst) = (&from.acc[p].0, &mut to.acc[p].0);
            match (to.ch.add, to.ch.sub) {
                ([Some(a), None], [Some(s), None]) => {
                    let (a, s) = (w(a), w(s));
                    for i in 0..H {
                        dst[i] = src[i].wrapping_add(a[i]).wrapping_sub(s[i]);
                    }
                }
                ([Some(a), None], [Some(s), Some(t)]) => {
                    let (a, s, t) = (w(a), w(s), w(t));
                    for i in 0..H {
                        dst[i] = src[i].wrapping_add(a[i]).wrapping_sub(s[i]).wrapping_sub(t[i]);
                    }
                }
                ([Some(a), Some(b)], [Some(s), Some(t)]) => {
                    let (a, b, s, t) = (w(a), w(b), w(s), w(t));
                    for i in 0..H {
                        dst[i] = src[i].wrapping_add(a[i]).wrapping_add(b[i]).wrapping_sub(s[i]).wrapping_sub(t[i]);
                    }
                }
                _ => *dst = *src, // a null move
            }
            to.ready[p] = true;
        }
    }

    /// Centipawns for the side to move.
    pub fn evaluate(&mut self, b: &Board) -> i32 {
        self.ready(b, 0);
        self.ready(b, 1);
        let n = net();
        let f = &self.f[self.at];
        let us = b.side_to_move() as usize;
        let k = ((b.occupied().len() as usize - 2) / 4).min(OB - 1);
        let sum = dot(&f.acc[us], &n.out[k][0]) + dot(&f.acc[1 - us], &n.out[k][1]);
        ((sum / QA + n.out_bias[k]) as i64 * 400 / (QA * QB) as i64) as i32
    }
}

#[cfg(target_feature = "avx2")]
#[inline]
fn dot(a: &Row, w: &Row) -> i32 {
    use std::arch::x86_64::*;
    // v * w fits 16 bits (255 * 127), so v * v * w is one widening multiply-add
    unsafe {
        let (zero, one) = (_mm256_setzero_si256(), _mm256_set1_epi16(QA as i16));
        let (mut s, mut t) = (zero, zero);
        for i in (0..H).step_by(32) {
            let step = |j: usize| {
                let v = _mm256_min_epi16(_mm256_max_epi16(_mm256_load_si256(a.0.as_ptr().add(j).cast()), zero), one);
                _mm256_madd_epi16(v, _mm256_mullo_epi16(v, _mm256_load_si256(w.0.as_ptr().add(j).cast())))
            };
            s = _mm256_add_epi32(s, step(i));
            t = _mm256_add_epi32(t, step(i + 16));
        }
        let s = _mm256_add_epi32(s, t);
        let s = _mm_add_epi32(_mm256_castsi256_si128(s), _mm256_extracti128_si256(s, 1));
        let s = _mm_add_epi32(s, _mm_shuffle_epi32(s, 0b01_00_11_10));
        _mm_cvtsi128_si32(_mm_add_epi32(s, _mm_shuffle_epi32(s, 0b10_11_00_01)))
    }
}

#[cfg(not(target_feature = "avx2"))]
#[inline]
fn dot(a: &Row, w: &Row) -> i32 {
    a.0.iter().zip(&w.0).map(|(&x, &w)| {
        let v = (x as i32).clamp(0, QA);
        v * v * w as i32
    }).sum()
}
