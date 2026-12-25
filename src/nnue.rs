//! AggroChess NNUE: (768 -> 256) x 2 -> SCReLU -> 1 with 8 output buckets by piece count.
//!
//! The network is trained only on AggroChess's own self-play games (see `datagen.rs`), so it
//! is AggroChess's judgement, learned. It gives the *objective* part of the evaluation; the
//! personality (extra king danger against the opponent, trade aversion and so on) is still
//! added on top in `eval.rs`, and the sacrifice bonus and contempt still live in the search.
//!
//! Accumulators are updated incrementally as the search makes moves (`Accumulator::apply`),
//! and refreshed from scratch whenever the search enters a position it has no accumulator for.

use cozy_chess::{Board, Color, Move, Piece, Square};
use std::sync::OnceLock;

/// Hidden size; NET_H at build time gives an engine for a net of another size (development).
pub const H: usize = match option_env!("NET_H") {
    Some(v) => {
        let b = v.as_bytes();
        let (mut i, mut n) = (0, 0);
        while i < b.len() {
            n = n * 10 + (b[i] - b'0') as usize;
            i += 1;
        }
        n
    }
    None => 256,
};
const INPUTS: usize = 768;
const BUCKETS: usize = 8;
const SCALE: i32 = 400;
const QA: i32 = 255;
const QB: i32 = 64;

static NET_BYTES: &[u8] = include_bytes!("../aggro.nnue");

/// Output scale in percent. The net's evaluations come out larger than the classical
/// evaluation's (it learned from game results too), so they are scaled down to the classical
/// scale that the search margins and the personality layer were tuned for.
pub static OUT_SCALE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(67);

pub struct Net {
    ft_w: Vec<i16>,
    ft_b: Vec<i16>,
    out_w: Vec<i16>,
    out_b: Vec<i32>,
}

static NET: OnceLock<Net> = OnceLock::new();

/// A second net for opposite-coloured bishop endings (one bishop a side, nothing else but
/// pawns) in which a bishop is buried behind its own pawns and cannot move. Then the game is
/// a pawn ending in all but name, one spare pawn tempo can decide it (Salai's 1.f4!!), and
/// the main net, which counts the bishop, is far off. It is the main net trained further on
/// such endings; keeping that in a net of its own leaves the main net's judgement of every
/// other position exactly as it was.
static OCB_BYTES: &[u8] = include_bytes!("../aggro-ocb.nnue");
static OCB: OnceLock<Net> = OnceLock::new();
pub static OCB_NET_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

#[inline]
fn ocb_net() -> &'static Net {
    OCB.get_or_init(|| match std::env::var("AGGRO_OCBNET") {
        Ok(f) => parse(&std::fs::read(f).expect("AGGRO_OCBNET file")),
        Err(_) => parse(OCB_BYTES),
    })
}

/// Is this an ending the second net is for?
#[inline]
pub fn is_ocb(board: &Board) -> bool {
    H == 256 && OCB_NET_ON.load(std::sync::atomic::Ordering::Relaxed) && crate::eval::ocb_scale(board).is_some() && crate::eval::buried_bishop(board)
}

/// The second net's verdict (side to move's view). Worked out from scratch: these endings
/// have few pieces, and the search keeps no accumulators for them.
pub fn evaluate_ocb(board: &Board) -> i32 {
    let n = ocb_net();
    let mut a = Accumulator::default();
    a.refresh_with(n, board);
    a.evaluate_with(n, board)
}

fn parse(v: &[u8]) -> Net {
    assert_eq!(&v[0..4], b"AGNN", "bad network file");
    let h = u32::from_le_bytes(v[4..8].try_into().unwrap()) as usize;
    assert_eq!(h, H, "network has a different hidden size");
    let mut off = 8;
    let mut rd = |n: usize| -> Vec<i16> {
        let r = (0..n).map(|i| i16::from_le_bytes([v[off + 2 * i], v[off + 2 * i + 1]])).collect();
        off += 2 * n;
        r
    };
    let ft_w = rd(INPUTS * H);
    let ft_b = rd(H);
    let out_w = rd(BUCKETS * 2 * H);
    let out_b = (0..BUCKETS).map(|i| i32::from_le_bytes(v[off + 4 * i..off + 4 * i + 4].try_into().unwrap())).collect();
    Net { ft_w, ft_b, out_w, out_b }
}

/// The endgame net: searches that start with few pieces on the board (EG_PIECES or fewer) use
/// this one throughout. It is the net of versions 4 and 5. The newer main net has seen fifteen
/// times the games and judges middlegames far better, but it is less sure of the fortresses and
/// queen-against-rook endings that studies are made of.
static EG_BYTES: &[u8] = include_bytes!("../aggro-eg.nnue");
static EG: OnceLock<Net> = OnceLock::new();
static EG_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub static EG_PIECES: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(16);

/// Called at the start of every search, before anything is evaluated.
pub fn choose_net(root: &Board) {
    let few = H == 256 && root.occupied().len() as i32 <= EG_PIECES.load(std::sync::atomic::Ordering::Relaxed);
    EG_ON.store(few, std::sync::atomic::Ordering::Relaxed);
}

#[inline]
pub fn net() -> &'static Net {
    if EG_ON.load(std::sync::atomic::Ordering::Relaxed) {
        return EG.get_or_init(|| parse(EG_BYTES));
    }
    NET.get_or_init(|| match std::env::var("AGGRO_NET") {
        Ok(f) => parse(&std::fs::read(f).expect("AGGRO_NET file")),
        Err(_) => parse(NET_BYTES),
    })
}

#[inline(always)]
fn feature(persp: usize, color: usize, piece: usize, sq: usize) -> usize {
    let s = if persp == 0 { sq } else { sq ^ 56 };
    (if color == persp { 0 } else { 384 }) + piece * 64 + s
}

#[derive(Clone)]
#[repr(C, align(64))]
pub struct Accumulator {
    /// [white perspective, black perspective]
    pub v: [[i16; H]; 2],
}

impl Default for Accumulator {
    fn default() -> Self {
        Accumulator { v: [[0; H]; 2] }
    }
}

#[inline(always)]
fn add(acc: &mut [i16; H], w: &[i16]) {
    for (a, b) in acc.iter_mut().zip(w) {
        *a = a.wrapping_add(*b);
    }
}

#[inline(always)]
fn sub(acc: &mut [i16; H], w: &[i16]) {
    for (a, b) in acc.iter_mut().zip(w) {
        *a = a.wrapping_sub(*b);
    }
}

impl Accumulator {
    pub fn refresh(&mut self, board: &Board) {
        self.refresh_with(net(), board)
    }

    fn refresh_with(&mut self, n: &Net, board: &Board) {
        for persp in 0..2 {
            self.v[persp].copy_from_slice(&n.ft_b);
        }
        for color in [Color::White, Color::Black] {
            for piece in Piece::ALL {
                for sq in board.colored_pieces(color, piece) {
                    for persp in 0..2 {
                        let f = feature(persp, color as usize, piece as usize, sq as usize);
                        add(&mut self.v[persp], &n.ft_w[f * H..f * H + H]);
                    }
                }
            }
        }
    }

    #[inline(always)]
    fn toggle(&mut self, on: bool, color: Color, piece: Piece, sq: Square) {
        let n = net();
        for persp in 0..2 {
            let f = feature(persp, color as usize, piece as usize, sq as usize);
            let w = &n.ft_w[f * H..f * H + H];
            if on {
                add(&mut self.v[persp], w);
            } else {
                sub(&mut self.v[persp], w);
            }
        }
    }

    /// Update `self` (a copy of the parent's accumulator) for `mv` played on `board` (the
    /// position *before* the move).
    pub fn apply(&mut self, board: &Board, mv: Move) {
        let src = self.clone();
        self.apply_from(&src, board, mv);
    }

    /// `self` = `parent` updated for `mv` played on `board` (the position before the move),
    /// in one pass over the weights (no separate copy, one add/sub sweep per perspective).
    pub fn apply_from(&mut self, parent: &Accumulator, board: &Board, mv: Move) {
        let us = board.side_to_move();
        let piece = match board.piece_on(mv.from) {
            Some(p) => p,
            None => {
                self.v = parent.v;
                return;
            }
        };
        // (color, piece, square) features to add and to remove
        let mut adds: [(Color, Piece, Square); 2] = [(us, piece, mv.to); 2];
        let mut subs: [(Color, Piece, Square); 2] = [(us, piece, mv.from); 2];
        let (na, ns);
        if piece == Piece::King && board.colors(us).has(mv.to) {
            // castling: cozy-chess encodes it as the king capturing its own rook
            let rank = mv.from.rank();
            let short = mv.to.file() > mv.from.file();
            let (kf, rf) = if short {
                (cozy_chess::File::G, cozy_chess::File::F)
            } else {
                (cozy_chess::File::C, cozy_chess::File::D)
            };
            subs = [(us, Piece::King, mv.from), (us, Piece::Rook, mv.to)];
            adds = [(us, Piece::King, Square::new(kf, rank)), (us, Piece::Rook, Square::new(rf, rank))];
            na = 2;
            ns = 2;
        } else {
            adds[0] = (us, mv.promotion.unwrap_or(piece), mv.to);
            na = 1;
            if let Some(cap) = board.piece_on(mv.to) {
                subs[1] = (!us, cap, mv.to);
                ns = 2;
            } else if piece == Piece::Pawn && mv.from.file() != mv.to.file() {
                subs[1] = (!us, Piece::Pawn, Square::new(mv.to.file(), mv.from.rank()));
                ns = 2;
            } else {
                ns = 1;
            }
        }
        let n = net();
        for persp in 0..2 {
            let w = |(c, p, sq): (Color, Piece, Square)| {
                let f = feature(persp, c as usize, p as usize, sq as usize);
                &n.ft_w[f * H..f * H + H]
            };
            let a0 = w(adds[0]);
            let s0 = w(subs[0]);
            let a1 = if na > 1 { Some(w(adds[1])) } else { None };
            let s1 = if ns > 1 { Some(w(subs[1])) } else { None };
            update(&mut self.v[persp], &parent.v[persp], a0, s0, a1, s1);
        }
    }

    /// Evaluation from the side to move's point of view, centipawns.
    pub fn evaluate(&self, board: &Board) -> i32 {
        self.evaluate_with(net(), board)
    }

    fn evaluate_with(&self, n: &Net, board: &Board) -> i32 {
        let stm = board.side_to_move() as usize;
        let count = board.occupied().len() as usize;
        let bucket = ((count.max(2) - 2) / 4).min(BUCKETS - 1);
        let ow = &n.out_w[bucket * 2 * H..(bucket + 1) * 2 * H];
        let sum = screlu_dot(&self.v[stm], &ow[..H]) + screlu_dot(&self.v[1 - stm], &ow[H..]);
        let y = sum / QA as i64 + n.out_b[bucket] as i64;
        let scale = OUT_SCALE.load(std::sync::atomic::Ordering::Relaxed) as i64;
        (y * SCALE as i64 * scale / (100 * (QA * QB) as i64)) as i32
    }
}

static AVX2: OnceLock<bool> = OnceLock::new();

#[inline(always)]
fn has_avx2() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        *AVX2.get_or_init(|| std::is_x86_feature_detected!("avx2"))
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        false
    }
}

#[inline(always)]
fn update_body(out: &mut [i16; H], src: &[i16; H], a0: &[i16], s0: &[i16], a1: Option<&[i16]>, s1: Option<&[i16]>) {
    let (a0, s0) = (&a0[..H], &s0[..H]);
    match (a1, s1) {
        (None, None) => {
            for i in 0..H {
                out[i] = src[i].wrapping_add(a0[i]).wrapping_sub(s0[i]);
            }
        }
        (None, Some(s1)) => {
            let s1 = &s1[..H];
            for i in 0..H {
                out[i] = src[i].wrapping_add(a0[i]).wrapping_sub(s0[i]).wrapping_sub(s1[i]);
            }
        }
        (Some(a1), Some(s1)) => {
            let (a1, s1) = (&a1[..H], &s1[..H]);
            for i in 0..H {
                out[i] = src[i].wrapping_add(a0[i]).wrapping_add(a1[i]).wrapping_sub(s0[i]).wrapping_sub(s1[i]);
            }
        }
        (Some(a1), None) => {
            let a1 = &a1[..H];
            for i in 0..H {
                out[i] = src[i].wrapping_add(a0[i]).wrapping_add(a1[i]).wrapping_sub(s0[i]);
            }
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn update_avx2(out: &mut [i16; H], src: &[i16; H], a0: &[i16], s0: &[i16], a1: Option<&[i16]>, s1: Option<&[i16]>) {
    update_body(out, src, a0, s0, a1, s1)
}

#[inline(always)]
fn update(out: &mut [i16; H], src: &[i16; H], a0: &[i16], s0: &[i16], a1: Option<&[i16]>, s1: Option<&[i16]>) {
    #[cfg(target_arch = "x86_64")]
    {
        if has_avx2() {
            // SAFETY: AVX2 support was checked at run time
            return unsafe { update_avx2(out, src, a0, s0, a1, s1) };
        }
    }
    update_body(out, src, a0, s0, a1, s1)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn screlu_dot_avx2(acc: &[i16; H], w: &[i16]) -> i64 {
    screlu_dot_body(acc, w)
}

#[inline(always)]
fn screlu_dot(acc: &[i16; H], w: &[i16]) -> i64 {
    #[cfg(target_arch = "x86_64")]
    {
        if has_avx2() {
            // SAFETY: AVX2 support was checked at run time
            return unsafe { screlu_dot_avx2(acc, w) };
        }
    }
    screlu_dot_body(acc, w)
}

#[inline(always)]
fn screlu_dot_body(acc: &[i16; H], w: &[i16]) -> i64 {
    // (v * w) fits in i16 because |w| <= 127 and v <= 255; multiply by v again in i32
    let mut total: i64 = 0;
    for (ca, cw) in acc.chunks_exact(32).zip(w.chunks_exact(32)) {
        let mut s: i32 = 0;
        for (a, b) in ca.iter().zip(cw) {
            let v = (*a).clamp(0, QA as i16);
            let vw = v.wrapping_mul(*b);
            s += vw as i32 * v as i32;
        }
        total += s as i64;
    }
    total
}

/// One-off evaluation (refreshes an accumulator from scratch).
pub fn evaluate_fresh(board: &Board) -> i32 {
    if is_ocb(board) {
        return evaluate_ocb(board);
    }
    let mut a = Accumulator::default();
    a.refresh(board);
    a.evaluate(board)
}
