//! Alpha-beta search.

use crate::nnue::{net, Changes, Stack};
use crate::rules::*;
use crate::tt::*;
use cozy_chess::*;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const MATE: i32 = 32000;
pub const INF: i32 = 32001;
const NOEVAL: i32 = 32002;
pub const MAXPLY: usize = 246;

/// Numbers under development, settable as UCI options x0, x1, ... when KILLER_DEV is set.
pub const KN: usize = 62;
#[rustfmt::skip]
pub const DEFAULTS: [i32; KN] = [
    // 0 reverse futility: per depth, off when improving, max depth
    82, 50, 9,
    // 3 razoring: base, per depth
    192, 282,
    // 5 null move: static margin, per depth, base reduction, depth divisor, eval divisor
    174, 15, 4, 3, 200,
    // 10 probcut: margin, off when improving
    203, 62,
    // 12 futility: base, per depth, max depth
    70, 85, 9,
    // 15 history pruning: per depth
    4196,
    // 16 exchanges: quiet per depth^2, captures per depth
    23, 80,
    // 18 singular: margin/16 per depth, double, triple
    21, 15, 99,
    // 21 lmr quiet base, divisor (hundredths), noisy base, divisor
    96, 216, 22, 312,
    // 25 lmr terms in 1/1024 plies: cut node, no tt move, pv, improving, tt noisy, check, history divisor
    1327, 643, 885, 670, 1035, 812, 7498,
    // 32 history bonus: per depth, off, max
    207, 67, 1799,
    // 35 history malus: per depth, off, max
    298, 80, 1338,
    // 38 correction weights: pawn, minor, sides, continuation
    68, 46, 73, 58,
    // 42 quiescence margin
    124,
    // 43 aspiration start
    12,
    // 44 evaluation scale in percent, 45 history in futility
    100, 397,
    // sacrifices: 46 what one may cost (expected score, in 1/1000), 47 share of the time to look
    // for one (percent), 48 not when worse than this, 50 depth it may be short of,
    // 51 share of the time kept back for it,
    // 52 bonus in the evaluation while one is wanted, 49 more of it when well ahead,
    // 53 time per move in percent
    80, 30, 40, 150, 2, 8, 110, 100,
    // 54 how much of the liking there is early on and 55 how much from move 32 (percent),
    // 56 the same for the price early on
    30, 200, 50,
    // 57.. ideas under test
    0, 0, 0, 0, 40,
];
pub struct Shared {
    pub tt: Table,
    pub stop: Arc<AtomicBool>,
    pub nodes: AtomicU64,
}

#[derive(Clone, Default)]
pub struct Limits {
    pub depth: Option<i32>,
    pub nodes: Option<u64>,
    pub soft_nodes: Option<u64>,
    pub time: Option<(Duration, Duration)>, // aim, never more than
    pub start: Option<Instant>,
}

#[derive(Clone, Copy)]
struct Ply {
    eval: i32,
    raw: i32,
    mv: u16,
    /// index into the continuation tables of the move played here
    cont: usize,
    noisy: bool,
    skip: u16,
    cutoffs: i32,
    ext: i32,
    /// what the other side attacked when the move was made
    thr: BitBoard,
}

const EMPTY: Ply = Ply { eval: NOEVAL, raw: 0, mv: 0, cont: 0, noisy: false, skip: 0, cutoffs: 0, ext: 0, thr: BitBoard::EMPTY };
const PT: usize = 12 * 64;
const CORR: usize = 16384;
const PHIST: usize = 1024;

struct Hist {
    quiet: Vec<[[i16; 4]; 4096]>,  // side, move, from/to attacked
    noisy: Vec<[[i16; 7]; 64]>,    // piece, to, victim
    cont: Vec<[i16; PT]>,          // earlier piece-to, piece-to
    pawn: Vec<[i16; PT]>,          // pawn structure, piece-to
    c_pawn: Vec<[i16; 2]>,
    c_minor: Vec<[i16; 2]>,
    c_side: [Vec<[i16; 2]>; 2],
    c_cont: Vec<[i16; PT]>,
}

impl Hist {
    fn new() -> Hist {
        Hist {
            quiet: vec![[[0; 4]; 4096]; 2],
            noisy: vec![[[0; 7]; 64]; 12],
            cont: vec![[0; PT]; PT + 1],
            pawn: vec![[0; PT]; PHIST],
            c_pawn: vec![[0; 2]; CORR],
            c_minor: vec![[0; 2]; CORR],
            c_side: [vec![[0; 2]; CORR], vec![[0; 2]; CORR]],
            c_cont: vec![[0; PT]; PT + 1],
        }
    }

    #[inline]
    fn prefetch(&self, k: &Keys, stm: Color) {
        let s = stm as usize;
        let ix = |x: u64| x as usize & (CORR - 1);
        fetch(&self.c_pawn[ix(k.pawn)][s]);
        fetch(&self.c_minor[ix(k.minor)][s]);
        fetch(&self.c_side[0][ix(k.side[0])][s]);
        fetch(&self.c_side[1][ix(k.side[1])][s]);
    }
}

#[inline]
fn bump(h: &mut i16, by: i32) {
    let by = by.clamp(-16384, 16384);
    *h += (by - *h as i32 * by.abs() / 16384) as i16;
}

/// What is still wrong after the correction is added on, the more the closer to zero it stands.
#[inline]
fn learn(h: &mut i16, by: i32) {
    *h += (by - *h as i32 * by.abs() / 1024) as i16;
}

pub struct Searcher {
    pub sh: Arc<Shared>,
    pub main: bool,
    pub nodes: u64,
    flushed: u64,
    acc: Stack,
    keys: Vec<Keys>,
    hashes: Vec<u64>, // game and search path
    ss: Vec<Ply>,
    h: Box<Hist>,
    pv: Vec<Vec<u16>>,
    lim: Limits,
    start: Instant,
    seldepth: usize,
    root_nodes: Vec<(u16, u64)>,
    root_only: Vec<u16>,
    /// during the look for a sacrifice the move statistics are read but not written: what refutes
    /// a pointless sacrifice says nothing about normal play
    frozen: bool,
    nmp_until: usize,
    lmr: Vec<[[i32; 64]; 2]>,
    lmr_key: [i32; 4],
    done: i32,
    pub chess960: bool,
    pub k: [i32; KN],
    taste: Taste,
}

/// The liking for sacrifices: is one wanted now, and what `side to move` may be left with.
#[derive(Clone, Copy, Default)]
pub struct Taste {
    pub hungry: bool,
    /// a small sacrifice bonus in the evaluation, for positions where Black
    /// (`black`) or White is two points or more below `base`
    pub black: bool,
    pub base: i32,
    pub bonus: i32,
    /// how much of the full price a sacrifice may cost now, in percent
    pub price: i32,
}

pub struct Found {
    pub mv: u16,
    pub ponder: u16,
    pub score: i32,
    pub depth: i32,
}

#[derive(Clone, Copy)]
struct Cand {
    mv: Move,
    hist: i32,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    All,
    Noisy,
    Quiet,
}

struct Lists {
    n: usize,
    m: [std::mem::MaybeUninit<Cand>; 256],
    s: [std::mem::MaybeUninit<i32>; 256], // what each is worth trying
}

const O: usize = 4; // stack frames before the root

impl Searcher {
    pub fn new(sh: Arc<Shared>, main: bool) -> Searcher {
        net();
        Searcher {
            sh,
            main,
            nodes: 0,
            flushed: 0,
            acc: Stack::new(),
            keys: vec![Keys::default(); MAXPLY + 10],
            hashes: Vec::with_capacity(1024),
            ss: vec![EMPTY; MAXPLY + 16],
            h: Box::new(Hist::new()),
            pv: vec![Vec::with_capacity(MAXPLY); MAXPLY + 2],
            lim: Limits::default(),
            start: Instant::now(),
            seldepth: 0,
            root_nodes: Vec::new(),
            root_only: Vec::new(),
            frozen: false,
            nmp_until: 0,
            lmr: vec![[[0; 64]; 2]; 64],
            lmr_key: [0; 4],
            done: 0,
            chess960: false,
            k: DEFAULTS,
            taste: Taste::default(),
        }
    }

    pub fn new_game(&mut self) {
        *self.h = Hist::new();
    }

    fn table(&mut self) {
        let key = [self.k[21], self.k[22], self.k[23], self.k[24]];
        if self.lmr_key != key {
            self.lmr_key = key;
            for d in 1..64 {
                for m in 1..64 {
                    let x = (d as f64).ln() * (m as f64).ln() * 100.0 * 1024.0;
                    self.lmr[d][0][m] = (key[0] as f64 * 10.24 + x / key[1] as f64) as i32;
                    self.lmr[d][1][m] = (key[2] as f64 * 10.24 + x / key[3] as f64) as i32;
                }
            }
        }
    }

    /// A search, and when a sacrifice is wanted a second one of the moves that give up material
    /// now: the best of them is played if it leaves the position good enough.
    pub fn think(&mut self, b: &Board, game: &[u64], lim: Limits, taste: Taste, say: bool) -> Found {
        if !taste.hungry || !self.main {
            return self.go(b, game, lim, taste, say);
        }
        let part = |d: Duration, p: i32| d * p.max(1) as u32 / 100;
        let first = 100 - self.k[51];
        let mut l = lim.clone();
        l.time = lim.time.map(|(aim, max)| (part(aim, first), if aim > max { part(max, first) } else { max }));
        l.nodes = lim.nodes.map(|n| n * first as u64 / 100);
        let f = self.go(b, game, l, taste, say);
        let s = f.score;
        if s < -self.k[48] || s.abs() > WON || self.stopped() && lim.time.is_none() && lim.nodes.is_none() {
            return f;
        }
        // the price is counted in expected score: little in a close game, a lot in a won one
        let hope = 1.0 / (1.0 + (-s as f64 / 400.0).exp()) - self.k[46] as f64 * taste.price as f64 / 100_000.0;
        let floor = if hope > 0.001 { (400.0 * (hope / (1.0 - hope)).ln()) as i32 } else { return f };
        let offers = offers(b);
        if offers.is_empty() || offers.contains(&f.mv) {
            return f;
        }
        // time for the second look: as much as was kept back, and no more than is left
        let used = self.start.elapsed();
        let end = lim.time.map(|(aim, max)| if aim > max { max } else { (used + part(aim, self.k[47])).min(max) });
        if end.is_some_and(|e| e <= used) {
            return f;
        }
        self.sh.stop.store(false, Relaxed);
        self.lim = Limits { time: end.map(|e| (e, e)), nodes: lim.nodes.map(|n| self.nodes + n * self.k[47] as u64 / 100), ..Default::default() };
        let all = offers.len();
        self.root_only = offers;
        self.frozen = true;
        let mut found = None;
        let mut d = (f.depth - 6).max(1);
        while !self.root_only.is_empty() {
            self.ss.fill(EMPTY);
            self.ss.iter_mut().for_each(|s| s.cont = PT);
            let s = self.search::<true>(b, d, floor - 1, INF, 0, false);
            if self.stopped() {
                break;
            }
            if s < floor || self.pv[0].is_empty() {
                // nothing now; a deeper look may see why one works, unless it is far off
                if d + 1 >= f.depth || found.is_some() || s + 30 + 20 * (f.depth - d) < floor {
                    found = None;
                    break;
                }
                d += 1;
                continue;
            }
            let mv = self.pv[0][0];
            if d + 3 >= f.depth && !self.lasts(b) {
                // declined, or it all comes back: try the others
                self.root_only.retain(|m| *m != mv);
                found = None;
                continue;
            }
            found = Some(Found { mv, ponder: self.pv[0].get(1).copied().unwrap_or(0), score: s, depth: d });
            if say {
                self.info(b, d, s);
            }
            if d >= f.depth {
                break;
            }
            d += 1;
        }
        let (left, cut) = (self.root_only.len(), self.stopped());
        self.root_only.clear();
        self.frozen = false;
        self.flush();
        if say && std::env::var("KILLER_DEV").is_ok() {
            println!("info string look {s} floor {floor} main {} at {d} of {} offers {all} left {left} cut {cut} {}", show(b, unpack(f.mv), false), f.depth, match &found {
                Some(x) => format!("{} {}", show(b, unpack(x.mv), false), x.score),
                None => "none".into(),
            });
        }
        match found {
            Some(x) if x.depth + self.k[50] >= f.depth => x,
            _ => f,
        }
    }

    /// Does the expected line leave this side two points down at its next three turns?
    fn lasts(&self, b: &Board) -> bool {
        let sign = if b.side_to_move() == Color::White { 1 } else { -1 };
        let base = points(b) * sign;
        let mut c = b.clone();
        let mut seen = 0;
        for (i, m) in self.pv[0].iter().take(6).enumerate() {
            c.play_unchecked(unpack(*m));
            if i % 2 == 1 {
                if points(&c) * sign > base - 2 {
                    return false;
                }
                seen += 1;
            }
        }
        seen > 0 || c.status() == GameStatus::Won
    }

    /// `game`: hashes of the positions before `b`, since the last capture or pawn move.
    pub fn go(&mut self, b: &Board, game: &[u64], lim: Limits, taste: Taste, say: bool) -> Found {
        self.table();
        self.taste = taste;
        self.start = lim.start.unwrap_or_else(Instant::now);
        self.lim = lim;
        self.nodes = 0;
        self.flushed = 0;
        self.done = 0;
        self.nmp_until = 0;
        self.root_only.clear();
        self.hashes.clear();
        self.hashes.extend_from_slice(game);
        self.hashes.push(b.hash());
        self.acc.reset(b);
        self.keys[0] = Keys::of(b);
        self.ss.fill(EMPTY);
        for s in self.ss.iter_mut() {
            s.cont = PT;
        }
        self.root_nodes.clear();
        b.generate_moves(|ms| {
            self.root_nodes.extend(ms.into_iter().map(|m| (pack(m), 0)));
            false
        });
        let mut best = Found { mv: self.root_nodes.first().map_or(0, |x| x.0), ponder: 0, score: 0, depth: 0 };
        if self.root_nodes.is_empty() {
            return best;
        }
        let (mut prev, mut stable, mut settled) = (0, 0, 0);
        for depth in 1..=self.lim.depth.unwrap_or(240).min(240) {
            self.seldepth = 0;
            let mut d = depth;
            let mut win = self.k[43] + (prev as i64 * prev as i64 / 16000) as i32;
            let (mut lo, mut hi) = if depth < 5 { (-INF, INF) } else { ((prev - win).max(-INF), (prev + win).min(INF)) };
            let mut score;
            loop {
                score = self.search::<true>(b, d, lo, hi, 0, false);
                if self.stopped() {
                    break;
                }
                if score <= lo {
                    hi = (lo + hi) / 2;
                    lo = (score - win).max(-INF);
                    d = depth;
                } else if score >= hi {
                    hi = (score + win).min(INF);
                    d = (d - 1).max(depth - 3).max(1);
                    if !self.pv[0].is_empty() {
                        best.mv = self.pv[0][0];
                    }
                } else {
                    break;
                }
                win += win / 2;
                if win > 1200 {
                    (lo, hi) = (-INF, INF);
                }
            }
            if self.stopped() && depth > 1 {
                // a move that beat the last iteration's best before time ran out is kept
                if score > lo && !self.pv[0].is_empty() && score < hi && score != 0 && self.pv[0][0] != 0 {
                    best.mv = self.pv[0][0];
                }
                break;
            }
            let mv = self.pv[0].first().copied().unwrap_or(best.mv);
            stable = if mv == best.mv { stable + 1 } else { 0 };
            settled = if (score - best.score).abs() < 12 { settled + 1 } else { 0 };
            let drop = best.score - score;
            best = Found { mv, ponder: self.pv[0].get(1).copied().unwrap_or(0), score, depth };
            prev = score;
            self.done = depth;
            if say {
                self.info(b, depth, score);
            }
            if !self.main {
                continue;
            }
            if self.lim.soft_nodes.is_some_and(|n| self.nodes >= n) {
                break;
            }
            if let Some((aim, _)) = self.lim.time {
                let share = self.root_nodes.iter().find(|x| x.0 == mv).map_or(0, |x| x.1) as f64 / self.nodes.max(1) as f64;
                let f = (2.1 - 1.55 * share).max(0.5) * [1.6, 1.25, 1.08, 0.96, 0.88][stable.min(4)] * (1.0 + drop.clamp(-15, 60) as f64 * 0.012) * if settled > 3 { 0.92 } else { 1.04 };
                let f = if self.root_nodes.len() == 1 { 0.05 } else if depth < 7 { f.max(1.0) } else { f };
                if self.start.elapsed().as_secs_f64() > aim.as_secs_f64() * f {
                    break;
                }
            }
            if score.abs() > MATE - 60 && depth > 2 * (MATE - score.abs()) + 8 && self.lim.time.is_some() {
                break;
            }
        }
        self.flush();
        best
    }

    fn info(&self, b: &Board, depth: i32, score: i32) {
        let t = self.start.elapsed().as_millis().max(1) as u64;
        let nodes = self.sh.nodes.load(Relaxed) + self.nodes - self.flushed;
        let s = if score.abs() > MATE - 500 {
            let m = (MATE - score.abs() + 1) / 2;
            format!("mate {}", if score > 0 { m } else { -m })
        } else {
            format!("cp {}", score)
        };
        let mut pv = String::new();
        let mut c = b.clone();
        for &m in &self.pv[0] {
            let m = unpack(m);
            pv += &format!(" {}", show(&c, m, self.chess960));
            if c.try_play(m).is_err() {
                break;
            }
        }
        println!("info depth {depth} seldepth {} score {s} nodes {nodes} nps {} hashfull {} time {t} pv{pv}", self.seldepth, nodes * 1000 / t, self.sh.tt.full());
    }

    fn flush(&mut self) {
        self.sh.nodes.fetch_add(self.nodes - self.flushed, Relaxed);
        self.flushed = self.nodes;
    }

    #[inline]
    fn stopped(&self) -> bool {
        self.sh.stop.load(Relaxed)
    }

    fn tick(&mut self) {
        if self.nodes & 1023 != 0 && self.lim.nodes.is_none() {
            return;
        }
        if self.nodes & 1023 == 0 {
            self.flush();
        }
        if self.main && self.done > 0 {
            let over = self.lim.time.is_some_and(|(_, max)| self.nodes & 1023 == 0 && self.start.elapsed() >= max) || self.lim.nodes.is_some_and(|n| self.nodes >= n);
            if over {
                self.sh.stop.store(true, Relaxed);
            }
        }
    }

    fn drawn(&self, b: &Board, ply: usize) -> bool {
        let h50 = b.halfmove_clock() as usize;
        if h50 >= 100 {
            return b.checkers().is_empty() || {
                let mut any = false;
                b.generate_moves(|_| {
                    any = true;
                    true
                });
                any
            };
        }
        let n = self.hashes.len();
        let (me, mut seen) = (self.hashes[n - 1], 0);
        let mut i = 4;
        while i <= h50 && i < n {
            if self.hashes[n - 1 - i] == me {
                if i < ply {
                    return true;
                }
                seen += 1;
                if seen == 2 {
                    return true;
                }
            }
            i += 2;
        }
        bare(b)
    }

    fn corrected(&self, b: &Board, raw: i32, ply: usize) -> i32 {
        let key = &self.keys[ply];
        let s = b.side_to_move() as usize;
        let ix = |x: u64| x as usize & (CORR - 1);
        let mut c = self.h.c_pawn[ix(key.pawn)][s] as i32 * self.k[38]
            + self.h.c_minor[ix(key.minor)][s] as i32 * self.k[39]
            + (self.h.c_side[0][ix(key.side[0])][s] as i32 + self.h.c_side[1][ix(key.side[1])][s] as i32) * self.k[40];
        let (a, z) = (self.ss[ply + O - 1].cont, self.ss[ply + O - 2].cont);
        if a < PT {
            c += self.h.c_cont[z][a] as i32 * self.k[41];
        }
        let mat = (700 + phase(b) * 12) * self.k[44] / 100;
        let e = raw as i64 * mat as i64 / 1000;
        let e = e * (220 - b.halfmove_clock() as i64) / 220;
        let mut e = e as i32 + c / 832;
        if self.taste.bonus != 0 {
            let own = if self.taste.black { -points(b) } else { points(b) };
            if own <= self.taste.base - 2 {
                e += if (b.side_to_move() == Color::Black) == self.taste.black { self.taste.bonus } else { -self.taste.bonus };
            }
        }
        e.clamp(-WON + 500, WON - 500)
    }

    fn correct(&mut self, b: &Board, ply: usize, err: i32, depth: i32) {
        if self.frozen {
            return;
        }
        let key = self.keys[ply];
        let s = b.side_to_move() as usize;
        let ix = |x: u64| x as usize & (CORR - 1);
        let w = (err * depth / 8).clamp(-256, 256);
        learn(&mut self.h.c_pawn[ix(key.pawn)][s], w);
        learn(&mut self.h.c_minor[ix(key.minor)][s], w);
        learn(&mut self.h.c_side[0][ix(key.side[0])][s], w);
        learn(&mut self.h.c_side[1][ix(key.side[1])][s], w);
        let (a, z) = (self.ss[ply + O - 1].cont, self.ss[ply + O - 2].cont);
        if a < PT {
            learn(&mut self.h.c_cont[z][a], w);
        }
    }

    #[inline]
    fn cont_score(&self, ply: usize, pt: usize) -> i32 {
        let c = |back: usize| self.h.cont[self.ss[ply + O - back].cont][pt] as i32;
        c(1) + c(2) + c(4) / 2
    }

    fn quiet_score(&self, b: &Board, ply: usize, m: Move, pt: usize, thr: BitBoard) -> i32 {
        let at = (thr.has(m.from) as usize) * 2 + thr.has(m.to) as usize;
        self.h.quiet[b.side_to_move() as usize][m.from as usize * 64 + m.to as usize][at] as i32
            + self.h.pawn[self.keys[ply].pawn as usize & (PHIST - 1)][pt] as i32
            + self.cont_score(ply, pt)
    }

    fn play(&mut self, b: &Board, m: Move, ply: usize, pt: usize, noisy: bool) -> Board {
        let ch = changes(b, m);
        // memory is slow: ask for what the next node reads before doing anything else
        let key = self.keys[ply].after(&ch);
        self.sh.tt.prefetch(key.place(!b.side_to_move()));
        self.h.prefetch(&key, !b.side_to_move());
        self.keys[ply + 1] = key;
        let mut c = b.clone();
        c.play_unchecked(m);
        self.acc.push(&c, ch);
        self.hashes.push(c.hash());
        let s = &mut self.ss[ply + O];
        s.mv = pack(m);
        s.cont = pt;
        s.noisy = noisy;
        self.nodes += 1;
        c
    }

    fn unplay(&mut self) {
        self.acc.pop();
        self.hashes.pop();
    }

    fn search<const PV: bool>(&mut self, b: &Board, mut depth: i32, mut alpha: i32, mut beta: i32, ply: usize, cut: bool) -> i32 {
        if PV {
            self.pv[ply].clear();
        }
        let checked = !b.checkers().is_empty();
        if depth <= 0 {
            return self.qsearch::<PV>(b, alpha, beta, ply);
        }
        self.tick();
        if self.stopped() {
            return 0;
        }
        let root = ply == 0;
        self.seldepth = self.seldepth.max(ply);
        if !root {
            if self.drawn(b, ply) {
                return self.draw();
            }
            if ply >= MAXPLY {
                return if checked { 0 } else { let r = self.acc.evaluate(b); self.corrected(b, r, ply) };
            }
            alpha = alpha.max(-MATE + ply as i32);
            beta = beta.min(MATE - ply as i32 - 1);
            if alpha >= beta {
                return alpha;
            }
        }
        let skip = self.ss[ply + O].skip;
        let (place, hash) = (self.keys[ply].place(b.side_to_move()), b.hash());
        let hit = if skip == 0 { self.sh.tt.get(place, hash, ply as i32) } else { None };
        let ttmv = hit.map_or(0, |h| h.mv);
        let ttpv = PV || hit.is_some_and(|h| h.pv);
        if let Some(h) = hit {
            if !PV && h.depth >= depth && b.halfmove_clock() < 90 && (h.bound == EXACT || h.bound == LOWER && h.score >= beta || h.bound == UPPER && h.score <= alpha) {
                if h.score >= beta && ttmv != 0 {
                    let m = unpack(ttmv);
                    if on(b, m.from).is_some_and(|_| b.colors(b.side_to_move()).has(m.from)) && !is_noisy(b, m) {
                        let pt = self.pt(b, m);
                        let bonus = (self.k[32] * depth - self.k[33]).min(self.k[34]) / 2;
                        let thr = attacks(b, !b.side_to_move())[3];
                        self.reward_quiet(b, ply, m, pt, thr, bonus, false);
                    }
                }
                return h.score;
            }
        }

        // ---- what the position looks like ----
        let us = b.side_to_move();
        let (raw, mut eval);
        if checked {
            raw = NOEVAL;
            eval = NOEVAL;
        } else if skip != 0 {
            raw = self.ss[ply + O].raw;
            eval = self.ss[ply + O].eval;
        } else {
            raw = match hit {
                Some(h) if h.eval != NOEVAL.min(32767) && h.eval.abs() < WON => h.eval,
                _ => {
                    let e = self.acc.evaluate(b).clamp(-WON + 500, WON - 500);
                    if hit.is_none() {
                        self.sh.tt.put(place, hash, ply as i32, 0, 0, e, 0, NONE, ttpv);
                    }
                    e
                }
            };
            eval = self.corrected(b, raw, ply);
        }
        let stat = eval;
        self.ss[ply + O].eval = stat;
        self.ss[ply + O].raw = raw;
        self.ss[ply + O + 1].skip = 0;
        self.ss[ply + O + 2].cutoffs = 0;
        self.ss[ply + O].ext = if root { 0 } else { self.ss[ply + O - 1].ext };
        let back = |s: &Self, n: usize| s.ss[ply + O - n].eval;
        let improving = !checked && match (back(self, 2), back(self, 4)) {
            (NOEVAL, NOEVAL) => true,
            (NOEVAL, e) | (e, _) => stat > e,
        };
        // the last quiet move turned out better or worse than the table thought: say so
        if !checked && !root && skip == 0 {
            let p = self.ss[ply + O - 1];
            if p.mv != 0 && !p.noisy && p.eval != NOEVAL && !self.frozen {
                let by = (-(p.eval + stat) * 6).clamp(-900, 700);
                let m = unpack(p.mv);
                let at = p.thr.has(m.from) as usize * 2 + p.thr.has(m.to) as usize;
                bump(&mut self.h.quiet[!us as usize][m.from as usize * 64 + m.to as usize][at], by);
            }
        }
        if let Some(h) = hit {
            if !checked && (h.bound == EXACT || h.bound == LOWER && h.score > eval || h.bound == UPPER && h.score < eval) && h.bound != NONE && h.score.abs() < WON {
                eval = h.score;
            }
        }

        if !PV && !checked && skip == 0 {
            // ---- far enough above: done ----
            if depth <= self.k[2] && eval - (self.k[0] * depth - self.k[1] * improving as i32 - self.k[57] * (self.ss[ply + O - 1].eval != NOEVAL && stat + self.ss[ply + O - 1].eval > 2) as i32).max(10) >= beta && eval < WON && beta > -WON && (ttmv == 0 || is_noisy_u(b, ttmv)) {
                return (eval + 2 * beta) / 3;
            }
            // ---- hopelessly below: only captures could help ----
            if depth <= 3 && alpha < WON && eval + self.k[3] + self.k[4] * depth * depth.min(2) < alpha {
                let s = self.qsearch::<false>(b, alpha, alpha + 1, ply);
                if s <= alpha {
                    return s;
                }
            }
            // ---- so good that even passing holds ----
            if cut && eval >= beta && stat >= beta - self.k[6] * depth + self.k[5] && self.ss[ply + O - 1].mv != 0 && ply >= self.nmp_until && beta > -WON && pieces(b, us) {
                if let Some(c) = b.null_move() {
                    let r = self.k[7] + depth / self.k[8] + ((eval - beta) / self.k[9]).min(3);
                    self.sh.tt.prefetch(self.keys[ply].place(!us));
                    self.acc.push(&c, Changes::default());
                    self.keys[ply + 1] = self.keys[ply];
                    self.hashes.push(c.hash());
                    let s = &mut self.ss[ply + O];
                    s.mv = 0;
                    s.cont = PT;
                    s.noisy = false;
                    self.nodes += 1;
                    let s = -self.search::<false>(&c, depth - r, -beta, -beta + 1, ply + 1, false);
                    self.unplay();
                    if self.stopped() {
                        return 0;
                    }
                    if s >= beta {
                        let s = if s > WON { beta } else { s };
                        if depth < 14 || self.nmp_until > 0 {
                            return s;
                        }
                        self.nmp_until = ply + ((depth - r) * 3 / 4).max(1) as usize;
                        let v = self.search::<false>(b, depth - r, beta - 1, beta, ply, false);
                        self.nmp_until = 0;
                        if v >= beta {
                            return s;
                        }
                    }
                }
            }
        }
        // nothing known about an important position: look less deep now, it will be back
        if (PV || cut) && depth >= 4 && ttmv == 0 && skip == 0 {
            depth -= 1;
        }

        // ---- a capture that beats beta by a margin in a shallow search ----
        let pb = beta + self.k[10] - self.k[11] * improving as i32;
        if !PV && !checked && skip == 0 && depth >= 5 && beta.abs() < WON && !hit.is_some_and(|h| h.depth >= depth - 3 && h.score < pb && h.bound != NONE) {
            let mut l = Lists::new();
            self.gen(b, ply, &[BitBoard::EMPTY; 4], Kind::Noisy, &mut l);
            let mut i = 0;
            while let Some(Cand { mv: m, .. }) = l.pick(&mut i) {
                if !see(b, m, pb - stat) {
                    continue;
                }
                let pt = self.pt(b, m);
                let c = self.play(b, m, ply, pt, true);
                let mut s = -self.qsearch::<false>(&c, -pb, -pb + 1, ply + 1);
                if s >= pb && depth > 5 {
                    s = -self.search::<false>(&c, depth - 4, -pb, -pb + 1, ply + 1, !cut);
                }
                self.unplay();
                if self.stopped() {
                    return 0;
                }
                if s >= pb {
                    self.sh.tt.put(place, hash, ply as i32, pack(m), s, raw, depth - 3, LOWER, ttpv);
                    return if s.abs() < WON { s - (pb - beta) } else { s };
                }
            }
        }

        // ---- the moves ----
        let lesser = attacks(b, !us);
        let thr = lesser[3];
        self.ss[ply + O].thr = thr;
        let tt = legal(b, ttmv);
        let tt_noisy = tt.is_some_and(|m| is_noisy(b, m));
        let (mut best, mut bmv) = (-INF, 0u16);
        let alpha0 = alpha;
        let mut count = 0;
        let mut quiets = [const { std::mem::MaybeUninit::<(Move, u16)>::uninit() }; 64];
        let mut nq = 0;
        let mut noisies: [Move; 32] = [NOMOVE; 32];
        let mut nn = 0;
        // the table's move, captures that do not lose material, quiet moves, the other captures;
        // each group is only made when it is reached
        let mut l = Lists::new();
        let mut bad: [Move; 32] = [NOMOVE; 32];
        let (mut nb, mut stage, mut i) = (0, 0, 0);
        let mut no_quiets = false;
        loop {
            let (m, mut hist) = match stage {
                0 => {
                    stage = 1;
                    match tt {
                        Some(m) => (m, i32::MIN),
                        None => continue,
                    }
                }
                1 => {
                    self.gen(b, ply, &lesser, Kind::Noisy, &mut l);
                    stage = 2;
                    continue;
                }
                2 => match l.pick(&mut i) {
                    None => {
                        stage = 3;
                        continue;
                    }
                    Some(c) if pack(c.mv) == ttmv => continue,
                    Some(c) => {
                        if nb < 32 && !see(b, c.mv, -self.noisy_hist(b, c.mv, self.pt(b, c.mv)) / 60 - 20) {
                            bad[nb] = c.mv;
                            nb += 1;
                            continue;
                        }
                        (c.mv, i32::MIN)
                    }
                },
                3 => {
                    if no_quiets {
                        l.n = 0;
                    } else {
                        self.gen(b, ply, &lesser, Kind::Quiet, &mut l);
                    }
                    i = 0;
                    stage = 4;
                    continue;
                }
                4 => match if no_quiets { None } else { l.pick(&mut i) } {
                    None => {
                        i = 0;
                        stage = 5;
                        continue;
                    }
                    Some(c) if pack(c.mv) == ttmv => continue,
                    Some(c) => (c.mv, c.hist),
                },
                _ => {
                    if i >= nb {
                        break;
                    }
                    i += 1;
                    (bad[i - 1], i32::MIN)
                }
            };
            let pm = pack(m);
            if pm == skip || root && !self.root_only.is_empty() && !self.root_only.contains(&pm) {
                continue;
            }
            let noisy = is_noisy(b, m);
            count += 1;
            let pt = self.pt(b, m);
            if hist == i32::MIN {
                hist = if noisy { self.noisy_hist(b, m, pt) } else { self.quiet_score(b, ply, m, pt, thr) };
            }
            let mut r = self.lmr[depth.min(63) as usize][noisy as usize][count.min(63) as usize];

            // ---- moves not worth a look ----
            if !root && best > -WON && pieces(b, us) {
                let ld = (depth * 1024 - r + hist / 16).max(0) / 1024;
                if !noisy {
                    if count >= (4 + depth * depth) / (2 - improving as i32) {
                        no_quiets = true;
                    }
                    if ld <= self.k[14] && !checked && stat + self.k[12] + self.k[13] * ld + hist / self.k[45] <= alpha {
                        no_quiets = true;
                        best = best.max((stat + self.k[12] + self.k[13] * ld).min(alpha));
                        continue;
                    }
                    if ld <= 5 && hist < -self.k[15] * depth {
                        continue;
                    }
                    if !see(b, m, -self.k[16] * ld * ld) {
                        continue;
                    }
                } else if depth <= 9 && !see(b, m, -self.k[17] * depth - hist / 40) {
                    continue;
                }
            }

            // ---- is the table's move the only good one? ----
            let mut ext = 0;
            if !root && Some(m) == tt && skip == 0 && depth >= 7 && self.ss[ply + O].ext < 2 * self.done.max(8) {
                let h = hit.unwrap();
                if h.depth >= depth - 3 && h.bound & LOWER != 0 && h.score.abs() < WON {
                    let sb = h.score - depth * (self.k[18] + 12 * (ttpv && !PV) as i32) / 16;
                    self.ss[ply + O].skip = pm;
                    let s = self.search::<false>(b, (depth - 1) / 2, sb - 1, sb, ply, cut);
                    self.ss[ply + O].skip = 0;
                    if self.stopped() {
                        return 0;
                    }
                    if s < sb {
                        ext = 1;
                        if !PV && s < sb - self.k[19] {
                            ext = 2 + (!noisy && s < sb - self.k[20]) as i32;
                        }
                    } else if s >= beta && s.abs() < WON {
                        return s; // several moves are this good
                    } else if h.score >= beta {
                        ext = -2 - (!PV) as i32;
                    } else if cut {
                        ext = -2;
                    }
                }
            }
            if noisy {
                if nn < 32 {
                    noisies[nn] = m;
                    nn += 1;
                }
            } else if nq < 64 {
                quiets[nq].write((m, pt as u16));
                nq += 1;
            }
            let before = self.nodes;
            let c = self.play(b, m, ply, pt, noisy);
            self.ss[ply + O].ext += ext.max(0);
            let check = !c.checkers().is_empty();
            let nd = depth - 1 + ext;
            let mut s;
            if depth >= 2 && count > 1 + root as i32 {
                r += self.k[25] * cut as i32 + self.k[26] * (ttmv == 0 && cut) as i32 - self.k[27] * ttpv as i32 - self.k[28] * (improving && !checked) as i32 + self.k[29] * (tt_noisy && !noisy) as i32
                    - self.k[30] * check as i32
                    - (hist + self.k[60]) * 1024 / self.k[31]
                    - if checked { 0 } else { (stat - raw).abs().min(200) * self.k[58] }
                    + 900 * (self.ss[ply + O + 1].cutoffs > 3) as i32
                    - 1024 * (PV) as i32;
                if noisy {
                    r -= 300;
                }
                let rd = (nd - r / 1024).clamp(1, nd.max(1) + PV as i32);
                s = -self.search::<false>(&c, rd, -alpha - 1, -alpha, ply + 1, true);
                if s > alpha && rd < nd {
                    let nd = nd + (s > best + 40 + 2 * nd) as i32 - (s < best + nd) as i32;
                    if rd < nd {
                        s = -self.search::<false>(&c, nd, -alpha - 1, -alpha, ply + 1, !cut);
                    }
                    if !noisy {
                        let by = if s <= alpha { -self.bonus(35, nd) } else if s >= beta { self.bonus(32, nd) } else { 0 };
                        self.reward_cont(ply, pt, by);
                    }
                }
            } else if !PV || count > 1 {
                s = -self.search::<false>(&c, nd, -alpha - 1, -alpha, ply + 1, !cut);
            } else {
                s = -INF;
            }
            if PV && (count == 1 || s > alpha) {
                s = -self.search::<true>(&c, nd, -beta, -alpha, ply + 1, false);
            }
            self.unplay();
            self.ss[ply + O].ext -= ext.max(0);
            if self.stopped() {
                return if root { best } else { 0 };
            }
            if root {
                let spent = self.nodes - before;
                if let Some(x) = self.root_nodes.iter_mut().find(|x| x.0 == pm) {
                    x.1 += spent;
                }
            }
            if s > best {
                best = s;
                if s > alpha {
                    bmv = pm;
                    if PV {
                        let (a, z) = self.pv.split_at_mut(ply + 1);
                        a[ply].clear();
                        a[ply].push(pm);
                        a[ply].extend_from_slice(&z[0]);
                    }
                    if s >= beta {
                        self.ss[ply + O].cutoffs += 1;
                        break;
                    }
                    alpha = s;
                    if depth > 3 && depth < 14 && s.abs() < WON {
                        depth -= 1; // the rest only has to be refuted
                    }
                }
            }
        }
        if count == 0 {
            return if skip != 0 { alpha } else if checked { -MATE + ply as i32 } else { 0 };
        }
        if best >= beta && best.abs() < WON && beta.abs() < WON {
            best = (best * depth + beta) / (depth + 1);
        }

        // ---- learn from it ----
        if best >= beta && bmv != 0 {
            let m = unpack(bmv);
            let deep = depth + (stat <= alpha0 && !checked) as i32 * self.k[59];
            let (up, down) = (self.bonus(32, deep), self.bonus(35, deep));
            if !is_noisy(b, m) {
                let pt = self.pt(b, m);
                if depth > 2 || nq > 1 {
                    self.reward_quiet(b, ply, m, pt, thr, up, true);
                }
                for x in &quiets[..nq] {
                    let (q, pt) = unsafe { x.assume_init() }; // the first nq were written above
                    if q != m {
                        self.reward_quiet(b, ply, q, pt as usize, thr, -down, true);
                    }
                }
            } else {
                self.reward_noisy(b, m, up);
            }
            for &q in &noisies[..nn] {
                if q != m {
                    self.reward_noisy(b, q, -down);
                }
            }
        } else if best <= alpha0 && !root {
            // everything failed: the move that led here deserves the credit
            let p = self.ss[ply + O - 1];
            if p.mv != 0 && !p.noisy && !self.frozen {
                let c = self.ss[ply + O - 2].cont;
                let by = self.bonus(32, depth);
                bump(&mut self.h.cont[c][p.cont], by);
            }
        }
        if skip == 0 && !(root && !self.root_only.is_empty()) {
            let bound = if best >= beta { LOWER } else if PV && best > alpha0 { EXACT } else { UPPER };
            if !checked && (bmv == 0 || !is_noisy_u(b, bmv)) && best.abs() < WON && !(bound == LOWER && best <= stat) && !(bound == UPPER && best >= stat) {
                self.correct(b, ply, best - stat, depth);
            }
            self.sh.tt.put(place, hash, ply as i32, bmv, best, raw.min(32767), depth, bound, ttpv);
        }
        best
    }

    fn qsearch<const PV: bool>(&mut self, b: &Board, mut alpha: i32, beta: i32, ply: usize) -> i32 {
        self.tick();
        if self.stopped() {
            return 0;
        }
        if PV {
            self.pv[ply].clear();
        }
        self.seldepth = self.seldepth.max(ply);
        if self.drawn(b, ply) {
            return self.draw();
        }
        let checked = !b.checkers().is_empty();
        if ply >= MAXPLY {
            return if checked { 0 } else { let r = self.acc.evaluate(b); self.corrected(b, r, ply) };
        }
        let (place, hash) = (self.keys[ply].place(b.side_to_move()), b.hash());
        let hit = self.sh.tt.get(place, hash, ply as i32);
        if let Some(h) = hit {
            if !PV && (h.bound == EXACT || h.bound == LOWER && h.score >= beta || h.bound == UPPER && h.score <= alpha) && h.bound != NONE {
                return h.score;
            }
        }
        let ttpv = PV || hit.is_some_and(|h| h.pv);
        let (mut best, mut raw, mut fut) = (-MATE + ply as i32, NOEVAL, -INF);
        if !checked {
            raw = match hit {
                Some(h) if h.eval.abs() < WON => h.eval,
                _ => self.acc.evaluate(b).clamp(-WON + 500, WON - 500),
            };
            best = self.corrected(b, raw, ply);
            self.ss[ply + O].eval = best;
            if let Some(h) = hit {
                if h.score.abs() < WON && (h.bound == EXACT || h.bound == LOWER && h.score > best || h.bound == UPPER && h.score < best) && h.bound != NONE {
                    best = h.score;
                }
            }
            if best >= beta {
                if best.abs() < WON {
                    best = (best + beta) / 2;
                }
                if hit.is_none() {
                    self.sh.tt.put(place, hash, ply as i32, 0, best, raw, 0, LOWER, false);
                }
                return best;
            }
            alpha = alpha.max(best);
            fut = best + self.k[42];
        } else {
            self.ss[ply + O].eval = NOEVAL;
        }
        let ttmv = hit.map_or(0, |h| h.mv);
        let mut l = Lists::new();
        self.gen(b, ply, &[BitBoard::EMPTY; 4], if checked { Kind::All } else { Kind::Noisy }, &mut l);
        if ttmv != 0 {
            if let Some(at) = l.all().iter().position(|c| pack(c.mv) == ttmv) {
                l.s[at].write(i32::MAX);
            }
        }
        if checked && l.n == 0 {
            return best;
        }
        let (mut i, mut count, mut bmv) = (0, 0, 0);
        let last = self.ss[ply + O - 1].mv;
        while let Some(Cand { mv: m, .. }) = l.pick(&mut i) {
            count += 1;
            let noisy = is_noisy(b, m);
            if best > -WON {
                if checked && !noisy && count > 1 {
                    break;
                }
                if !checked {
                    let recapture = last != 0 && m.to as u16 == last >> 6 & 63;
                    if count > 3 && !recapture && m.promotion.is_none() {
                        continue;
                    }
                    if !recapture && m.promotion.is_none() {
                        let gain = fut + victim(b, m).map_or(0, |v| VAL[v as usize]);
                        if gain <= alpha {
                            best = best.max(gain);
                            continue;
                        }
                        if fut <= alpha && !see(b, m, 1) {
                            best = best.max(fut);
                            continue;
                        }
                    }
                    if !see(b, m, -self.k[61]) {
                        continue;
                    }
                }
            }
            let pt = self.pt(b, m);
            let c = self.play(b, m, ply, pt, noisy);
            let s = -self.qsearch::<PV>(&c, -beta, -alpha, ply + 1);
            self.unplay();
            if self.stopped() {
                return 0;
            }
            if s > best {
                best = s;
                if s > alpha {
                    bmv = pack(m);
                    if PV {
                        let (a, z) = self.pv.split_at_mut(ply + 1);
                        a[ply].clear();
                        a[ply].push(bmv);
                        a[ply].extend_from_slice(&z[0]);
                    }
                    if s >= beta {
                        break;
                    }
                    alpha = s;
                }
            }
        }
        if best >= beta && best.abs() < WON {
            best = (best + beta) / 2;
        }
        self.sh.tt.put(place, hash, ply as i32, bmv, best, raw.min(32767), 0, if best >= beta { LOWER } else { UPPER }, ttpv);
        best
    }

    #[inline]
    fn bonus(&self, at: usize, d: i32) -> i32 {
        (self.k[at] * d - self.k[at + 1]).clamp(0, self.k[at + 2])
    }

    #[inline]
    fn draw(&self) -> i32 {
        1 - (self.nodes & 2) as i32
    }

    #[inline]
    fn pt(&self, b: &Board, m: Move) -> usize {
        (b.side_to_move() as usize * 6 + on(b, m.from).unwrap() as usize) * 64 + m.to as usize
    }

    #[inline]
    fn noisy_hist(&self, b: &Board, m: Move, pt: usize) -> i32 {
        self.h.noisy[pt >> 6][pt & 63][victim(b, m).map_or(6, |v| v as usize)] as i32
    }

    fn reward_noisy(&mut self, b: &Board, m: Move, by: i32) {
        if self.frozen {
            return;
        }
        let pt = self.pt(b, m);
        bump(&mut self.h.noisy[pt >> 6][pt & 63][victim(b, m).map_or(6, |v| v as usize)], by);
    }

    fn reward_cont(&mut self, ply: usize, pt: usize, by: i32) {
        if self.frozen {
            return;
        }
        for (back, part) in [(1, 1), (2, 1), (4, 2), (6, 2)] {
            if ply + O >= back {
                let c = self.ss[ply + O - back].cont;
                if c < PT {
                    bump(&mut self.h.cont[c][pt], by / part);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn reward_quiet(&mut self, b: &Board, ply: usize, m: Move, pt: usize, thr: BitBoard, by: i32, all: bool) {
        if self.frozen {
            return;
        }
        let at = (thr.has(m.from) as usize) * 2 + thr.has(m.to) as usize;
        bump(&mut self.h.quiet[b.side_to_move() as usize][m.from as usize * 64 + m.to as usize][at], by);
        self.reward_cont(ply, pt, by);
        if all {
            let p = self.keys[ply].pawn as usize & (PHIST - 1);
            bump(&mut self.h.pawn[p][pt], by);
        }
    }

    fn gen(&self, b: &Board, ply: usize, lesser: &[BitBoard; 4], kind: Kind, l: &mut Lists) {
        l.n = 0;
        let us = b.side_to_move();
        let them = b.colors(!us);
        let last = Rank::Eighth.relative_to(us).bitboard();
        // where a move is a capture (or a pawn reaches the last rank)
        let ep = b.en_passant().map_or(BitBoard::EMPTY, |f| Square::new(f, Rank::Sixth.relative_to(us)).bitboard());
        let loud = [them | last | ep, them];
        let thr = lesser[3];
        // squares where the queen, rook or a minor piece gives check
        let ek = b.king(!us);
        let occ = b.occupied();
        let (bc, rc, nc) = if kind != Kind::Quiet { Default::default() } else { (get_bishop_moves(ek, occ), get_rook_moves(ek, occ), get_knight_moves(ek)) };
        // the statistics' rows for this position
        let hq = &self.h.quiet[us as usize];
        let hp = &self.h.pawn[self.keys[ply].pawn as usize & (PHIST - 1)];
        let hc = |back: usize| &self.h.cont[self.ss[ply + O - back].cont];
        let (h1, h2, h4) = (hc(1), hc(2), hc(4));
        b.generate_moves(|mut ms| {
            let loud = loud[(ms.piece != Piece::Pawn) as usize];
            match kind {
                Kind::All => {}
                Kind::Noisy => ms.to &= loud,
                // (a king "taking" its own rook is castling; last-rank pawn moves bring underpromotions)
                Kind::Quiet => ms.to &= if ms.piece == Piece::Pawn { !(loud & !last) } else { !loud },
            }
            let from = ms.from;
            let row = (us as usize * 6 + ms.piece as usize) * 64;
            let (danger, chk) = match ms.piece {
                Piece::Queen => (lesser[2], bc | rc),
                Piece::Rook => (lesser[1], rc),
                Piece::Bishop => (lesser[0], bc),
                Piece::Knight => (lesser[0], nc),
                _ => (BitBoard::EMPTY, BitBoard::EMPTY),
            };
            let v = VAL[ms.piece as usize] * 20;
            let left = v * danger.has(from) as i32;
            let at = thr.has(from) as usize * 2;
            for m in ms {
                let pt = row + m.to as usize;
                let minor = m.promotion.is_some_and(|p| p != Piece::Queen);
                let (mut score, mut hist) = (0, 0);
                if m.promotion.is_some() || loud.has(m.to) {
                    if minor {
                        if kind == Kind::Noisy {
                            continue;
                        }
                        score = -(1 << 25);
                    } else {
                        if kind == Kind::Quiet {
                            continue;
                        }
                        let v = victim(b, m).map_or(0, |v| VAL[v as usize]) + if m.promotion.is_some() { 800 } else { 0 };
                        score = v * 16 + self.noisy_hist(b, m, pt) / 2 + (1 << 24);
                    }
                } else {
                    hist = hq[from as usize * 64 + m.to as usize][at + thr.has(m.to) as usize] as i32 + hp[pt] as i32 + h1[pt] as i32 + h2[pt] as i32 + h4[pt] as i32 / 2;
                    score += hist + left - v * danger.has(m.to) as i32;
                    if chk.has(m.to) && see(b, m, -60) {
                        score += 12000;
                    }
                }
                l.m[l.n].write(Cand { mv: m, hist });
                l.s[l.n].write(score);
                l.n += 1;
            }
            false
        });
    }
}

impl Lists {
    #[inline(always)]
    fn new() -> Lists {
        Lists { n: 0, m: [const { std::mem::MaybeUninit::uninit() }; 256], s: [const { std::mem::MaybeUninit::uninit() }; 256] }
    }

    #[inline]
    fn all(&self) -> &[Cand] {
        // the first n were written by `gen`
        unsafe { std::slice::from_raw_parts(self.m.as_ptr().cast(), self.n) }
    }

    /// The best of those left, each once.
    #[inline]
    fn pick(&mut self, i: &mut usize) -> Option<Cand> {
        let at = *i;
        if at >= self.n {
            return None;
        }
        // the first n scores were written by `gen`
        let s = unsafe { std::slice::from_raw_parts(self.s.as_ptr().cast::<i32>(), self.n) };
        // score and place in one number, so that the search for the largest has no branches
        let mut top = i64::MIN;
        for (j, &x) in s[at..].iter().enumerate() {
            top = top.max((x as i64) << 8 | (255 - j as i64));
        }
        let b = at + 255 - (top & 255) as usize;
        self.m.swap(at, b);
        self.s.swap(at, b);
        *i += 1;
        Some(self.all()[at])
    }
}

const NOMOVE: Move = Move { from: Square::A1, to: Square::A1, promotion: None };

fn is_noisy_u(b: &Board, m: u16) -> bool {
    let m = unpack(m);
    on(b, m.from).is_some() && is_noisy(b, m)
}

/// The moves after which the other side can win two points or more.
fn offers(b: &Board) -> Vec<u16> {
    let mut l = Vec::new();
    b.generate_moves(|ms| {
        for m in ms {
            if m.promotion.is_some_and(|p| p != Piece::Queen) {
                continue;
            }
            let gain = victim(b, m).map_or(0, |v| VAL[v as usize]) + m.promotion.map_or(0, |_| 850);
            let mut c = b.clone();
            c.play_unchecked(m);
            let theirs = c.colors(b.side_to_move());
            let mut hit = false;
            c.generate_moves(|mut r| {
                r.to &= theirs;
                hit = r.into_iter().any(|x| see(&c, x, gain + 165));
                hit
            });
            if hit {
                l.push(pack(m));
            }
        }
        false
    });
    l
}

fn legal(b: &Board, m: u16) -> Option<Move> {
    if m == 0 {
        return None;
    }
    let m = unpack(m);
    (b.colors(b.side_to_move()).has(m.from) && b.is_legal(m)).then_some(m)
}

#[inline]
fn pieces(b: &Board, c: Color) -> bool {
    !(b.colors(c) & !(b.pieces(Piece::Pawn) | b.pieces(Piece::King))).is_empty()
}

/// White's material minus Black's, in points.
pub fn points(b: &Board) -> i32 {
    let (w, z) = (b.colors(Color::White), b.colors(Color::Black));
    [(Piece::Pawn, 1), (Piece::Knight, 3), (Piece::Bishop, 3), (Piece::Rook, 5), (Piece::Queen, 9)].iter().map(|&(p, v)| ((b.pieces(p) & w).len() as i32 - (b.pieces(p) & z).len() as i32) * v).sum()
}

fn phase(b: &Board) -> i32 {
    let n = |p| b.pieces(p).len() as i32;
    (n(Piece::Knight) + n(Piece::Bishop)) + 2 * n(Piece::Rook) + 4 * n(Piece::Queen)
}

/// Not enough left to give mate.
fn bare(b: &Board) -> bool {
    (b.pieces(Piece::Pawn) | b.pieces(Piece::Rook) | b.pieces(Piece::Queen)).is_empty() && b.occupied().len() <= 3
}

pub fn show(b: &Board, m: Move, chess960: bool) -> String {
    if !chess960 && on(b, m.from) == Some(Piece::King) && is_castle(b, m) {
        let f = if m.to.file() > m.from.file() { File::G } else { File::C };
        return format!("{}{}", m.from, Square::new(f, m.from.rank()));
    }
    m.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_move_is_made_once() {
        let mut e = Box::new(Searcher::new(Arc::new(crate::shared(1)), true));
        let mut x = 0x2545F4914F6CDD1Du64;
        for g in 0..400 {
            let mut b = if g % 2 == 0 { Board::default() } else { Board::from_fen("n1n5/PPPk4/8/8/8/8/4Kppp/5N1N b - - 0 1", false).unwrap() };
            for _ in 0..80 {
                let mut want = vec![];
                b.generate_moves(|m| {
                    want.extend(m.into_iter().map(pack));
                    false
                });
                if want.is_empty() {
                    break;
                }
                let mut l = Lists::new();
                let mut got = vec![];
                for k in [Kind::Noisy, Kind::Quiet] {
                    e.gen(&b, 0, &attacks(&b, !b.side_to_move()), k, &mut l);
                    for c in l.all().iter() {
                        assert!(is_noisy(&b, c.mv) == (k == Kind::Noisy) || c.mv.promotion.is_some(), "{b} {}", c.mv);
                        got.push(pack(c.mv));
                    }
                }
                e.gen(&b, 0, &[BitBoard::EMPTY; 4], Kind::All, &mut l);
                assert_eq!(l.n, want.len());
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                let m = unpack(want[x as usize % want.len()]);
                want.sort();
                got.sort();
                assert_eq!(got, want, "{b}");
                b.play_unchecked(m);
            }
        }
    }
}
