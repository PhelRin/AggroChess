//! The small network that sits on top of the hand-made features (eval.rs). It sees the board from
//! both sides: one row of numbers per (piece, square), summed up, and one output layer for the kind
//! of position. Trained together with the features, only on this engine's own games (tune.rs).

use crate::bb::Bits;
use crate::pos::{Variant::*, *};

/// Numbers per point of view.
pub const H: usize = 128;
/// In hand: own/their, five pieces, first to eighth copy; then checks given: own/their, one and two.
const EXTRA: usize = 80 + 4;
/// Fixed-point scales.
pub const QA: i32 = 255;
pub const QB: i32 = 64;
/// Centipawns for an output of one.
pub const SCALE: f32 = 400.0;

/// How many kinds of king position the first layer tells apart.
pub fn king_kinds(v: Variant) -> usize {
    if crate::search::knob(7) == 0 {
        return 1;
    }
    match v {
        Antichess | Horde => 1,
        _ => 4,
    }
}

/// The horde and the pieces are different armies and get rows of their own.
pub fn armies(v: Variant) -> usize {
    1 + (v == Horde) as usize
}

pub fn army_rows(v: Variant) -> usize {
    king_kinds(v) * 768 + EXTRA
}

pub fn rows(v: Variant) -> usize {
    armies(v) * army_rows(v)
}

/// How many kinds of position have an output layer of their own.
pub fn outputs(v: Variant) -> usize {
    match v {
        ThreeCheck => 9,
        Horde => 8,
        _ => 4,
    }
}

pub fn output(p: &Pos) -> usize {
    let men = p.occ().count_ones() as usize;
    match p.v {
        ThreeCheck => p.checks[p.stm].min(2) as usize * 3 + p.checks[p.stm ^ 1].min(2) as usize,
        Horde => p.stm * 4 + ((men.max(1) - 1) / 13).min(3),
        Crazyhouse => {
            let hand: usize = p.pocket.iter().flatten().map(|&n| n as usize).sum();
            [0, 0, 1, 1, 1, 2, 2, 2, 2][hand.min(8)] + (hand > 8) as usize
        }
        _ => ((men.max(1) - 1) / 8).min(3),
    }
}

/// How side `c` looks at the board: what to xor squares with, and its kind of king position.
#[inline(always)]
pub fn view(p: &Pos, c: usize) -> (usize, usize) {
    // (racing kings: both armies run the same way)
    let turn = if c == 1 && p.v != RacingKings { 56 } else { 0 };
    let Some(k) = (if p.v == Antichess { None } else { p.king(c) }) else { return (turn, 0) };
    // the king is always seen on the left half
    let turn = if k & 7 > 3 { turn ^ 7 } else { turn };
    if king_kinds(p.v) == 1 {
        return (turn, 0);
    }
    let k = k ^ turn;
    let (f, r) = (k & 7, k >> 3);
    let kind = match p.v {
        RacingKings => r / 2,
        _ => if r == 0 { (f > 1) as usize } else if r == 1 { 2 } else { 3 },
    };
    (turn, kind)
}

#[inline(always)]
fn row(kind: usize, mine: bool, q: usize, s: usize) -> usize {
    kind * 768 + (!mine) as usize * 384 + q * 64 + s
}
#[inline(always)]
fn base(v: Variant, c: usize) -> usize {
    if v == Horde && c == 1 { army_rows(v) } else { 0 }
}

/// Every active row of side `c`'s view (for training).
pub fn active(p: &Pos, c: usize, mut f: impl FnMut(usize)) {
    let (turn, kind) = view(p, c);
    let b = base(p.v, c);
    for side in 0..2 {
        for q in 0..6 {
            for s in Bits(p.by[side][q]) {
                f(b + row(kind, side == c, q, s ^ turn));
            }
        }
        let x = b + king_kinds(p.v) * 768;
        for q in 0..5 {
            for n in 0..p.pocket[side][q].min(8) as usize {
                f(x + (side != c) as usize * 40 + q * 8 + n);
            }
        }
        for n in 0..p.checks[side].min(2) as usize {
            f(x + 80 + (side != c) as usize * 2 + n);
        }
    }
}

/// The whole-number network the engine plays with.
pub struct Brain {
    pub first: Vec<[i16; H]>,
    pub bias: [i16; H],
    pub out: Vec<[[i16; H]; 2]>,
    pub out_bias: Vec<i32>,
}

impl Brain {
    pub fn bytes(v: Variant) -> usize {
        2 * (rows(v) * H + H + outputs(v) * 2 * H + outputs(v))
    }

    pub fn from_bytes(v: Variant, b: &[u8]) -> Option<Brain> {
        if b.len() != Self::bytes(v) {
            return None;
        }
        let mut it = b.chunks(2).map(|c| i16::from_le_bytes([c[0], c[1]]));
        let mut arr = || std::array::from_fn::<i16, H, _>(|_| it.next().unwrap());
        let first = (0..rows(v)).map(|_| arr()).collect();
        let bias = arr();
        let out = (0..outputs(v)).map(|_| [arr(), arr()]).collect();
        Some(Brain { first, bias, out, out_bias: it.map(|x| x as i32).collect() })
    }
}

/// The sums of one point of view, and the board they stand for.
#[derive(Clone)]
struct Sum {
    acc: [i16; H],
    by: [[u64; 6]; 2],
    pocket: [[u8; 5]; 2],
    checks: [u8; 2],
}

/// Sums already worked out. Positions looked at one after the other differ by a few pieces only,
/// so each new one is reached from the last one of its kind.
pub struct Memory {
    v: Option<Variant>,
    sums: Vec<Sum>,
}

impl Memory {
    pub fn new() -> Memory {
        Memory { v: None, sums: Vec::new() }
    }

    pub fn eval(&mut self, p: &Pos, n: &Brain) -> i32 {
        if self.v != Some(p.v) {
            self.v = Some(p.v);
            let empty = Sum { acc: n.bias, by: [[0; 6]; 2], pocket: [[0; 5]; 2], checks: [0; 2] };
            self.sums = vec![empty; 2 * 2 * king_kinds(p.v)];
        }
        let o = output(p);
        let mut x = n.out_bias[o] * QA;
        for c in 0..2 {
            let (turn, kind) = view(p, c);
            let s = &mut self.sums[(c * 2 + (turn & 7 != 0) as usize) * king_kinds(p.v) + kind];
            s.follow(p, n, c, turn, kind);
            x += flow(&s.acc, &n.out[o][(c != p.stm) as usize]);
        }
        // x is out * QA * QA * QB
        (x as i64 * SCALE as i64 / (QA * QA * QB) as i64) as i32
    }
}

#[inline(always)]
fn flow(a: &[i16; H], w: &[i16; H]) -> i32 {
    let mut x = 0i32;
    for i in 0..H {
        let v = a[i].clamp(0, QA as i16);
        x += v.wrapping_mul(w[i]) as i32 * v as i32;
    }
    x
}

#[inline(always)]
fn plus(a: &mut [i16; H], b: &[i16; H]) {
    for i in 0..H {
        a[i] = a[i].wrapping_add(b[i]);
    }
}
#[inline(always)]
fn minus(a: &mut [i16; H], b: &[i16; H]) {
    for i in 0..H {
        a[i] = a[i].wrapping_sub(b[i]);
    }
}

impl Sum {
    #[inline(always)]
    fn follow(&mut self, p: &Pos, n: &Brain, c: usize, turn: usize, kind: usize) {
        let b = base(p.v, c);
        for side in 0..2 {
            for q in 0..6 {
                let (old, new) = (self.by[side][q], p.by[side][q]);
                if old == new {
                    continue;
                }
                for s in Bits(new & !old) {
                    plus(&mut self.acc, &n.first[b + row(kind, side == c, q, s ^ turn)]);
                }
                for s in Bits(old & !new) {
                    minus(&mut self.acc, &n.first[b + row(kind, side == c, q, s ^ turn)]);
                }
                self.by[side][q] = new;
            }
        }
        if p.v == Crazyhouse && self.pocket != p.pocket {
            let x = b + king_kinds(p.v) * 768;
            for side in 0..2 {
                for q in 0..5 {
                    let (old, new) = (self.pocket[side][q].min(8) as usize, p.pocket[side][q].min(8) as usize);
                    let at = x + (side != c) as usize * 40 + q * 8;
                    for i in old..new {
                        plus(&mut self.acc, &n.first[at + i]);
                    }
                    for i in new..old {
                        minus(&mut self.acc, &n.first[at + i]);
                    }
                }
            }
            self.pocket = p.pocket;
        }
        if p.v == ThreeCheck && self.checks != p.checks {
            let x = b + king_kinds(p.v) * 768 + 80;
            for side in 0..2 {
                let (old, new) = (self.checks[side].min(2) as usize, p.checks[side].min(2) as usize);
                for i in old..new {
                    plus(&mut self.acc, &n.first[x + (side != c) as usize * 2 + i]);
                }
                for i in new..old {
                    minus(&mut self.acc, &n.first[x + (side != c) as usize * 2 + i]);
                }
            }
            self.checks = p.checks;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sums reached step by step equal the ones worked out from nothing.
    #[test]
    fn small_steps_add_up() {
        for v in VARIANTS {
            let mut r = 88172645463325252u64;
            let mut next = |n: usize| {
                r ^= r << 13;
                r ^= r >> 7;
                r ^= r << 17;
                (r >> 20) as usize % n
            };
            let mut arr = || std::array::from_fn(|_| next(41) as i16 - 20);
            let b = Brain { first: (0..rows(v)).map(|_| arr()).collect(), bias: arr(), out: (0..outputs(v)).map(|_| [arr(), arr()]).collect(), out_bias: vec![7; outputs(v)] };
            let mut mem = Memory::new();
            for _ in 0..12 {
                let mut p = Pos::start(v);
                for _ in 0..120 {
                    let l = p.legal_moves();
                    if l.is_empty() || p.variant_end().is_some() {
                        break;
                    }
                    p = p.make(l[next(l.len())]);
                    let mut x = b.out_bias[output(&p)] * QA;
                    for c in 0..2 {
                        let mut acc = b.bias;
                        active(&p, c, |i| plus(&mut acc, &b.first[i]));
                        x += flow(&acc, &b.out[output(&p)][(c != p.stm) as usize]);
                    }
                    let want = (x as i64 * SCALE as i64 / (QA * QA * QB) as i64) as i32;
                    assert_eq!(mem.eval(&p, &b), want, "{} {}", v.uci(), p.fen());
                }
            }
        }
    }
}
