//! Evaluation: a sum of features, each worth a middlegame and an endgame amount. The amounts are
//! learned per variant from AggroChess Variants' own games (see tune.rs); nothing is copied from
//! another engine. A `Sink` receives the features, so the tuner sees exactly what the engine sees.

use crate::bb::{self, Bits};
use crate::net::{Brain, Memory};
use crate::pos::{Variant::*, *};
use std::sync::OnceLock;

pub const MAT: usize = 0; // 6
pub const PST: usize = 6; // 6 * 64
pub const POCKET: usize = PST + 384; // 5 * 6
pub const MOB: usize = POCKET + 30; // 4 * 28
pub const DANGER: usize = MOB + 112; // 32
pub const WEAK: usize = DANGER + 32; // 9
pub const CHECKSQ: usize = WEAK + 9; // 4 * 2
pub const DROPCHECK: usize = CHECKSQ + 8; // 5 * 2
pub const HANG: usize = DROPCHECK + 10; // 6
pub const PAWNHIT: usize = HANG + 6; // 6
pub const PASSED: usize = PAWNHIT + 6; // 8
pub const PSTRUCT: usize = PASSED + 8; // 2
pub const CHECKS: usize = PSTRUCT + 2; // 3 * 8
pub const HILL: usize = CHECKS + 24; // 4 * 5
pub const RACE: usize = HILL + 20; // 8 * 4
pub const BOOM: usize = RACE + 32; // 4 + 9 + 1
pub const ANTI: usize = BOOM + 14; // 16 + 8 + 17
pub const TEMPO: usize = ANTI + 41; // 1
pub const SET: usize = TEMPO + 1;
/// Horde's two sides are different armies, so they get a set of weights each.
pub const NW: usize = SET * 2;

pub type Weights = Vec<[f32; 2]>;

/// The engine's copy: rounded to whole centipawn fractions (1/16).
pub struct Net {
    pub feats: Box<[[i32; 2]]>,
    pub brain: Option<Brain>,
}

static NETS: [OnceLock<Net>; 7] = [const { OnceLock::new() }; 7];

pub fn net(v: Variant) -> &'static Net {
    NETS[v as usize].get_or_init(|| {
        let (w, brain) = load(v);
        let mut feats: Box<[[i32; 2]]> = w.iter().map(|x| [(x[0] * 16.0).round() as i32, (x[1] * 16.0).round() as i32]).collect();
        // a piece's value is added to its squares here, once and for all
        for i in 0..2 * 384 {
            let (set, i) = (i / 384 * SET, i % 384);
            for h in 0..2 {
                feats[set + PST + i][h] += feats[set + MAT + i / 64][h];
            }
        }
        Net { feats, brain }
    })
}

/// Learned weights, two little-endian i16 (1/16 centipawn... stored as 1/4) per feature.
static LEARNED: [&[u8]; 7] = [
    include_bytes!("../weights/crazyhouse.bin"),
    include_bytes!("../weights/atomic.bin"),
    include_bytes!("../weights/antichess.bin"),
    include_bytes!("../weights/horde.bin"),
    include_bytes!("../weights/kingofthehill.bin"),
    include_bytes!("../weights/3check.bin"),
    include_bytes!("../weights/racingkings.bin"),
];

pub fn to_bytes(w: &Weights) -> Vec<u8> {
    let q = |x: f32| ((x * 4.0).round().clamp(-32000.0, 32000.0) as i16).to_le_bytes();
    w.iter().flat_map(|x| [q(x[0]), q(x[1])].concat()).collect()
}

/// The features' amounts, then (if there is one) the network.
fn from_bytes(v: Variant, b: &[u8]) -> Option<(Weights, Option<Brain>)> {
    (b.len() >= NW * 4).then(|| {
        let g = |c: &[u8]| i16::from_le_bytes([c[0], c[1]]) as f32 / 4.0;
        (b[..NW * 4].chunks(4).map(|c| [g(c), g(&c[2..])]).collect(), Brain::from_bytes(v, &b[NW * 4..]))
    })
}

pub fn load(v: Variant) -> (Weights, Option<Brain>) {
    // a weights folder can be given for experiments
    if let Ok(dir) = std::env::var("AGGRO_WEIGHTS") {
        if let Some(w) = std::fs::read(format!("{dir}/{}.bin", v.uci())).ok().and_then(|b| from_bytes(v, &b)) {
            return w;
        }
    }
    from_bytes(v, LEARNED[v as usize]).unwrap_or_else(|| (first_guess(v), None))
}

/// Hand-written starting values, used only to play the very first training games.
pub fn first_guess(v: Variant) -> Weights {
    let mut w = vec![[0f32; 2]; NW];
    let mat: [f32; 6] = match v {
        Crazyhouse => [100.0, 220.0, 220.0, 280.0, 450.0, 0.0],
        Atomic => [100.0, 220.0, 230.0, 400.0, 800.0, 0.0],
        Antichess => [-50.0, -60.0, -50.0, -80.0, -80.0, -70.0],
        _ => [100.0, 310.0, 330.0, 500.0, 950.0, 0.0],
    };
    for set in 0..2 {
        let o = set * SET;
        for p in 0..6 {
            w[o + MAT + p] = [mat[p]; 2];
            for s in 0..64 {
                let (f, r) = ((s & 7) as f32, (s >> 3) as f32);
                let centre = 3.5 - (f - 3.5).abs().max((r - 3.5).abs());
                let x = match p {
                    P => [centre * 4.0 + (r - 1.0) * 3.0, (r - 1.0) * 10.0],
                    N | B => [centre * 8.0, centre * 6.0],
                    K if v != Antichess => [-centre * 15.0, centre * 8.0],
                    _ => [centre * 2.0; 2],
                };
                w[o + PST + p * 64 + s] = if v == Antichess { [0.0; 2] } else { x };
            }
        }
        for p in 0..5 {
            for n in 0..6 {
                w[o + POCKET + p * 6 + n] = [mat[p] * 1.1 * (n + 1) as f32; 2];
            }
        }
        if v != Antichess {
            for n in 0..28 {
                for p in 0..4 {
                    w[o + MOB + p * 28 + n] = [n as f32 * 4.0 - 16.0; 2];
                }
            }
            for n in 0..32 {
                w[o + DANGER + n] = [(n * n) as f32 * 0.7, n as f32 * 3.0];
            }
            for n in 0..9 {
                w[o + WEAK + n] = [n as f32 * 12.0, n as f32 * 4.0];
            }
            for n in 0..8 {
                w[o + CHECKSQ + n] = [20.0, 10.0];
            }
            for n in 0..10 {
                w[o + DROPCHECK + n] = [30.0; 2];
            }
            for n in 0..6 {
                w[o + HANG + n] = [25.0; 2];
                w[o + PAWNHIT + n] = [30.0; 2];
            }
            for n in 0..8 {
                w[o + PASSED + n] = [(n * n) as f32, (n * n * 3) as f32];
            }
        } else {
            for n in 0..16 {
                w[o + ANTI + n] = [n as f32 * 6.0; 2];
            }
        }
        w[o + PSTRUCT] = [-10.0; 2];
        w[o + PSTRUCT + 1] = [-10.0; 2];
        if v == ThreeCheck {
            for c in 0..3 {
                for n in 0..8 {
                    w[o + CHECKS + c * 8 + n] = [[0.0, 150.0, 450.0][c] + (n * (c + 1)) as f32 * 15.0; 2];
                }
            }
        }
        if v == KingOfTheHill {
            for d in 0..4 {
                for n in 0..5 {
                    w[o + HILL + d * 5 + n] = [[600.0, 150.0, 40.0, 0.0][d] + n as f32 * 12.0; 2];
                }
            }
        }
        if v == RacingKings {
            for r in 0..8 {
                for n in 0..4 {
                    w[o + RACE + r * 4 + n] = [r as f32 * 70.0 + n as f32 * 20.0; 2];
                }
            }
        }
        if v == Atomic {
            for n in 0..4 {
                w[o + BOOM + n] = [[0.0, 120.0, 200.0, 250.0][n]; 2];
            }
        }
        w[o + TEMPO] = [15.0; 2];
    }
    w
}

pub trait Sink {
    /// Wants piece values apart from the squares (the engine has them added up).
    const APART: bool;
    /// Feature `i` counts `n` times for colour `c`.
    fn add(&mut self, c: usize, i: usize, n: i32);
}

struct Sum<'a> {
    w: &'a [[i32; 2]],
    split: bool,
    mg: i32,
    eg: i32,
}
impl Sink for Sum<'_> {
    const APART: bool = false;
    #[inline(always)]
    fn add(&mut self, c: usize, i: usize, n: i32) {
        let i = if self.split && c == 1 { i + SET } else { i };
        let w = self.w[i];
        let n = if c == 0 { n } else { -n };
        self.mg += w[0] * n;
        self.eg += w[1] * n;
    }
}

/// 24 with all pieces on, 0 with only pawns and kings.
#[inline(always)]
pub fn phase(p: &Pos) -> i32 {
    let mut x = 0;
    for c in 0..2 {
        for (q, w) in [(N, 1), (B, 1), (R, 2), (Q, 4)] {
            x += (p.by[c][q].count_ones() as i32 + p.pocket[c][q] as i32) * w;
        }
    }
    // Horde: White has only pawns, so Black's army alone sets the pace
    if p.v == Horde { (x * 2).min(24) } else { x.min(24) }
}

/// From the side to move's view, in centipawns.
pub fn evaluate(p: &Pos, mem: &mut Memory) -> i32 {
    let n = net(p.v);
    let mut s = Sum { w: &n.feats, split: p.v == Horde, mg: 0, eg: 0 };
    features(p, &mut s);
    let ph = phase(p);
    let v = (s.mg * ph + s.eg * (24 - ph)) / (24 * 16);
    let v = if p.stm == 0 { v } else { -v };
    let v = v + n.brain.as_ref().map_or(0, |b| mem.eval(p, b));
    // the fifty-move rule creeps up
    let v = if p.half > 20 { v * (120 - p.half as i32).max(10) / 100 } else { v };
    v.clamp(-9000, 9000)
}

#[inline(always)]
fn rel(v: Variant, c: usize, s: usize) -> usize {
    if c == 0 {
        s
    } else if v == RacingKings {
        s ^ 7 // both armies run the same way, from opposite sides
    } else {
        s ^ 56
    }
}

pub fn features<S: Sink>(p: &Pos, out: &mut S) {
    let v = p.v;
    let occ = p.occ();
    let royal = v != Antichess;
    let mut all = [0u64; 2]; // squares attacked by any piece
    let mut not_king = [0u64; 2]; // ... by any piece but the king
    let mut pawn_att = [0u64; 2];
    let mut by_type = [[0u64; 6]; 2];
    for c in 0..2 {
        let b = p.by[c][P];
        pawn_att[c] = if c == 0 { (b & !bb::FILE_A) << 7 | (b & !bb::FILE_H) << 9 } else { (b & !bb::FILE_A) >> 9 | (b & !bb::FILE_H) >> 7 };
        by_type[c][P] = pawn_att[c];
    }
    let kings = [p.king(0), p.king(1)];
    let ring = |c: usize| match kings[c] {
        Some(k) if royal => bb::KING[k],
        _ => 0,
    };
    let rings = [ring(0), ring(1)];
    let mut danger = [0usize; 2];
    for c in 0..2 {
        let e = c ^ 1;
        for q in 0..6 {
            for s in Bits(p.by[c][q]) {
                if S::APART {
                    out.add(c, MAT + q, 1);
                }
                out.add(c, PST + q * 64 + rel(v, c, s), 1);
                if q == P {
                    continue;
                }
                let a = piece_attacks(q, c, s, occ);
                by_type[c][q] |= a;
                if q != K {
                    let safe = if royal { a & !p.col[c] & !pawn_att[e] } else { a & !p.col[c] };
                    out.add(c, MOB + (q - 1) * 28 + (safe.count_ones() as usize).min(27), 1);
                    let hits = a & rings[e];
                    if hits != 0 {
                        danger[c] += [0, 3, 2, 3, 5][q] + hits.count_ones() as usize;
                    }
                }
            }
        }
        not_king[c] = by_type[c][P] | by_type[c][N] | by_type[c][B] | by_type[c][R] | by_type[c][Q];
        all[c] = not_king[c] | by_type[c][K];
        danger[c] += 2 * (pawn_att[c] & rings[e]).count_ones() as usize;
        if v == Crazyhouse {
            for q in 0..5 {
                let n = p.pocket[c][q] as usize;
                if n > 0 {
                    out.add(c, POCKET + q * 6 + n.min(6) - 1, 1);
                    danger[c] += n.min(3);
                }
            }
        }
    }
    for c in 0..2 {
        let e = c ^ 1;
        if royal {
            if let Some(k) = kings[e] {
                out.add(c, DANGER + danger[c].min(31), 1);
                let weak = rings[e] & all[c] & !not_king[e];
                out.add(c, WEAK + weak.count_ones() as usize, 1);
                let safe = !p.col[c] & (!all[e] | (not_king[c] & !not_king[e]));
                let (dr, db) = (bb::rook(k, occ), bb::bishop(k, occ));
                let from = [bb::PAWN[e][k], bb::KNIGHT[k], db, dr, dr | db];
                for q in 1..5 {
                    let n = (from[q] & by_type[c][q] & safe).count_ones() as usize;
                    if n > 0 {
                        out.add(c, CHECKSQ + (q - 1) * 2 + n.min(2) - 1, 1);
                    }
                }
                if v == Crazyhouse {
                    for q in 0..5 {
                        if p.pocket[c][q] > 0 {
                            let n = (from[q] & !occ & safe).count_ones() as usize;
                            if n > 0 {
                                out.add(c, DROPCHECK + q * 2 + n.min(2) - 1, 1);
                            }
                        }
                    }
                }
            }
            for q in 0..6 {
                let hang = (p.by[e][q] & all[c] & !all[e]).count_ones() as i32;
                if hang > 0 {
                    out.add(c, HANG + q, hang);
                }
                let hit = (p.by[e][q] & pawn_att[c]).count_ones() as i32;
                if hit > 0 {
                    out.add(c, PAWNHIT + q, hit);
                }
            }
        }
        // pawns
        let (mine, theirs) = (p.by[c][P], p.by[e][P]);
        let beside = |x: u64| (x & !bb::FILE_A) >> 1 | (x & !bb::FILE_H) << 1;
        // all squares behind a set, seen from side c
        let behind = |x: u64| {
            if c == 0 {
                let x = x >> 8;
                let x = x | x >> 8;
                let x = x | x >> 16;
                x | x >> 32
            } else {
                let x = x << 8;
                let x = x | x << 8;
                let x = x | x << 16;
                x | x << 32
            }
        };
        for s in Bits(mine & !behind(theirs | beside(theirs))) {
            out.add(c, PASSED + (rel(v, c, s) >> 3), 1);
        }
        let whole = (0..8).fold(0u64, |a, f| if mine & bb::FILE_A << f != 0 { a | bb::FILE_A << f } else { a });
        let alone = (mine & !beside(whole)).count_ones() as i32;
        if alone > 0 {
            out.add(c, PSTRUCT, alone);
        }
        let double = (mine & behind(mine)).count_ones() as i32;
        if double > 0 {
            out.add(c, PSTRUCT + 1, double);
        }
        match v {
            ThreeCheck => out.add(c, CHECKS + (p.checks[c].min(2) as usize) * 8 + (danger[c] / 4).min(7), 1),
            KingOfTheHill => {
                let k = kings[c].unwrap_or(0);
                let (f, r) = ((k & 7) as i32, (k >> 3) as i32);
                let d = (3 - f).max(f - 4).max(0).max((3 - r).max(r - 4)) as usize;
                let open = (bb::HILL & !all[e] & !p.col[c]).count_ones() as usize;
                out.add(c, HILL + d.min(3) * 5 + open, 1);
            }
            RacingKings => {
                let k = kings[c].unwrap_or(0);
                let next = bb::KING[k] & (0xFFu64.checked_shl((k as u32 & 56) + 8).unwrap_or(0));
                let open = (next & !all[e] & !p.col[c]).count_ones() as usize;
                out.add(c, RACE + (k >> 3) * 4 + open, 1);
            }
            Atomic => {
                if let (Some(k), Some(o)) = (kings[e], kings[c]) {
                    let stuck = bb::KING[k] & p.col[e] & !bb::KING[o];
                    out.add(c, BOOM + ((stuck & not_king[c]).count_ones() as usize).min(3), 1);
                    out.add(c, BOOM + 4 + stuck.count_ones() as usize, 1);
                    if bb::KING[k] >> o & 1 != 0 && p.stm == c {
                        out.add(c, BOOM + 13, 1);
                    }
                }
            }
            Antichess => {
                let mut mob = 0;
                for q in 0..6 {
                    mob += (by_type[c][q] & !occ).count_ones() as usize;
                }
                out.add(c, ANTI + (mob / 4).min(15), 1);
                out.add(c, ANTI + 16 + (all[c] & p.col[e]).count_ones().min(7) as usize, 1);
                out.add(c, ANTI + 24 + p.col[c].count_ones().min(16) as usize, 1);
            }
            _ => {}
        }
    }
    out.add(p.stm, TEMPO, 1);
}

/// Rough exchange values for move ordering, pruning and spotting sacrifices.
pub fn value(v: Variant, p: usize) -> i32 {
    match v {
        Crazyhouse => [100, 220, 230, 280, 480, 10000][p],
        Atomic => [100, 220, 230, 400, 800, 10000][p],
        Antichess => 100,
        _ => [100, 310, 330, 500, 950, 10000][p],
    }
}

/// What the move wins (or gives up, when negative) once the captures on its square are played out.
/// Atomic: once the best explosion in reply has been counted.
pub fn see(p: &Pos, m: Move) -> i32 {
    let v = p.v;
    if v == Antichess {
        return 0;
    }
    let (us, to) = (p.stm, m.to());
    if v == Atomic {
        let bal = |q: &Pos| -> i32 { (0..5).map(|t| (q.by[us][t].count_ones() as i32 - q.by[us ^ 1][t].count_ones() as i32) * value(v, t)).sum() };
        let c = p.make(m);
        if c.by[us ^ 1][K] == 0 {
            return 10000;
        }
        let (b0, b1) = (bal(p), bal(&c));
        let mut worst = b1;
        let mut l = List::new();
        c.moves(&mut l, true);
        for &r in l.as_slice() {
            let d = c.make(r);
            if c.ok_after(&d) {
                worst = worst.min(if d.by[us][K] == 0 { -10000 } else { bal(&d) });
            }
        }
        return worst - b0;
    }
    if m.kind() == 1 {
        return 0;
    }
    let hand = |x: i32| if v == Crazyhouse { x * 2 } else { x }; // a piece taken also joins the taker's side
    let mut occ = p.occ();
    let (mut piece, mut gain0) = match m.drop() {
        Some(q) => (q, 0),
        None => {
            occ &= !(1 << m.from());
            let mut g = if p.mail[to] != NONE { hand(value(v, p.mail[to] as usize)) } else { 0 };
            let q = p.mail[m.from()] as usize;
            if q == P && to as u8 == p.ep {
                occ &= !(1u64 << if us == 0 { to - 8 } else { to + 8 });
                g = hand(100);
            }
            (q, g)
        }
    };
    if let Some(q) = m.promo() {
        gain0 += value(v, q) - 100;
        piece = q;
    }
    occ |= 1 << to;
    let mut gain = [0i32; 40];
    gain[0] = gain0;
    let mut d = 0;
    let mut side = us ^ 1;
    let diag = p.by[0][B] | p.by[1][B] | p.by[0][Q] | p.by[1][Q];
    let orth = p.by[0][R] | p.by[1][R] | p.by[0][Q] | p.by[1][Q];
    let mut att = p.attackers(to, 0, occ) | p.attackers(to, 1, occ);
    loop {
        att &= occ;
        let mine = att & p.col[side];
        let Some(q) = (0..6).find(|&q| mine & p.by[side][q] != 0) else { break };
        if q == K && att & p.col[side ^ 1] != 0 {
            break;
        }
        d += 1;
        if d >= 39 {
            break;
        }
        gain[d] = hand(value(v, piece)) - gain[d - 1];
        piece = q;
        let s = (mine & p.by[side][q]).trailing_zeros() as usize;
        occ &= !(1u64 << s);
        att |= bb::bishop(to, occ) & diag | bb::rook(to, occ) & orth;
        side ^= 1;
    }
    while d > 0 {
        gain[d - 1] = -(-gain[d - 1]).max(gain[d]);
        d -= 1;
    }
    gain[0]
}
