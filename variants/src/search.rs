//! Alpha-beta search shared by all seven variants, with a taste for sacrifices.

use crate::bb;
use crate::eval::{evaluate, see, value};
use crate::pos::{Variant::*, *};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const MATE: i32 = 32000;
pub const WON: i32 = 31000; // anything above is a forced win
const INF: i32 = 32500;
pub const MAX_PLY: usize = 128;

// ---- transposition table ----
pub struct Table {
    slots: Vec<[AtomicU64; 2]>,
    age: AtomicU64,
}
#[derive(Clone, Copy)]
struct Hit {
    m: Move,
    score: i32,
    eval: i32,
    depth: i32,
    bound: u8, // 1 lower, 2 upper, 3 exact
}
impl Table {
    pub fn new(mb: usize) -> Table {
        let n = (mb.max(1) << 20) / 16;
        Table { slots: (0..n).map(|_| [AtomicU64::new(0), AtomicU64::new(0)]).collect(), age: AtomicU64::new(0) }
    }
    pub fn clear(&self) {
        for s in &self.slots {
            s[0].store(0, Relaxed);
            s[1].store(0, Relaxed);
        }
    }
    #[inline(always)]
    fn at(&self, h: u64) -> &[AtomicU64; 2] {
        &self.slots[((h as u128 * self.slots.len() as u128) >> 64) as usize]
    }
    fn get(&self, h: u64, ply: usize) -> Option<Hit> {
        let s = self.at(h);
        let d = s[1].load(Relaxed);
        if d == 0 || s[0].load(Relaxed) ^ d != h {
            return None;
        }
        let mut score = (d >> 16) as u16 as i16 as i32;
        if score > WON {
            score -= ply as i32;
        } else if score < -WON {
            score += ply as i32;
        }
        Some(Hit { m: Move(d as u16), score, eval: (d >> 32) as u16 as i16 as i32, depth: (d >> 48) as u8 as i32, bound: (d >> 56) as u8 & 3 })
    }
    fn put(&self, h: u64, ply: usize, m: Move, score: i32, eval: i32, depth: i32, bound: u8) {
        let s = self.at(h);
        let old = s[1].load(Relaxed);
        let same = s[0].load(Relaxed) ^ old == h;
        let age = self.age.load(Relaxed) & 63;
        if same && bound != 3 && old >> 58 == age && (old >> 48) as u8 as i32 > depth + 3 {
            return;
        }
        let m = if m.is_null() && same { Move(old as u16) } else { m };
        let score = if score > WON { score + ply as i32 } else if score < -WON { score - ply as i32 } else { score };
        let d = m.0 as u64
            | (score as i16 as u16 as u64) << 16
            | (eval as i16 as u16 as u64) << 32
            | (depth.clamp(0, 255) as u64) << 48
            | (bound as u64 | age << 2) << 56;
        s[0].store(h ^ d, Relaxed);
        s[1].store(d, Relaxed);
    }
    fn full(&self) -> usize {
        let age = self.age.load(Relaxed) & 63;
        self.slots.iter().take(1000).filter(|s| s[1].load(Relaxed) != 0 && s[1].load(Relaxed) >> 58 == age).count()
    }
}

/// Experiments: AGGRO_X="name=value,..." (0 when not given).
pub fn knob(i: usize) -> i32 {
    static K: std::sync::OnceLock<Vec<i32>> = std::sync::OnceLock::new();
    K.get_or_init(|| {
        let mut v = vec![0; 16];
        for (i, x) in std::env::var("AGGRO_X").unwrap_or_default().split(',').enumerate().take(16) {
            v[i] = x.parse().unwrap_or(0);
        }
        v
    })[i]
}

// ---- limits and settings ----
#[derive(Clone)]
pub struct Limits {
    pub depth: i32,
    pub nodes: u64,
    pub soft: Option<Duration>,
    pub hard: Option<Duration>,
    /// root moves to choose from (all when empty)
    pub only: Vec<Move>,
}
impl Default for Limits {
    fn default() -> Limits {
        Limits { depth: 100, nodes: u64::MAX, soft: None, hard: None, only: Vec::new() }
    }
}

/// How keen the engine is on sacrifices.
#[derive(Clone, Copy, Debug)]
pub struct Taste {
    /// centipawns a sound-looking sacrifice is worth on top of its score
    pub bonus: i32,
    /// ...as long as its line scores at least this
    pub floor: i32,
}

fn lmr(d: i32, n: usize) -> i32 {
    static T: std::sync::OnceLock<Vec<i32>> = std::sync::OnceLock::new();
    let t = T.get_or_init(|| (0..64 * 64).map(|i| { let (d, n) = ((i / 64) as f64, (i % 64) as f64); if d < 1.0 || n < 1.0 { 0 } else { (0.6 + d.ln() * n.ln() / 2.2) as i32 } }).collect());
    t[(d.clamp(0, 63) as usize) * 64 + n.min(63)]
}

#[derive(Clone, Copy)]
struct Frame {
    killers: [Move; 2],
    eval: i32,
    /// history slot of the move played here
    slot: usize,
    /// a pass was played here
    null: bool,
}

type Hist = Vec<i16>;
const SLOTS: usize = 6 * 64;

pub struct Searcher {
    pub tt: Arc<Table>,
    pub stop: Arc<AtomicBool>,
    pub total: Arc<AtomicU64>,
    pub nodes: u64,
    start: Instant,
    lim: Limits,
    main: bool,
    quiet: Hist, // [colour][from or 64+piece][to]
    cont: Hist,  // [previous slot][slot]
    capt: Hist,  // [piece][to][victim]
    frames: Vec<Frame>,
    path: Vec<u64>,
    root_ply: usize,
    pv: Vec<Vec<Move>>,
    taste: Taste,
    root: usize,
    done: bool,
    sel: usize,
    out: bool,
}

#[derive(Clone, Default, Debug)]
pub struct Found {
    pub best: Move,
    pub score: i32,
    pub depth: i32,
    pub pv: Vec<Move>,
}

fn bump(h: &mut i16, by: i32) {
    let by = by.clamp(-1600, 1600);
    *h += (by - *h as i32 * by.abs() / 16384) as i16;
}

impl Searcher {
    pub fn new(tt: Arc<Table>, stop: Arc<AtomicBool>, main: bool) -> Searcher {
        Searcher {
            tt,
            stop,
            total: Arc::new(AtomicU64::new(0)),
            nodes: 0,
            start: Instant::now(),
            lim: Limits::default(),
            main,
            quiet: vec![0; 2 * 72 * 64],
            cont: vec![0; SLOTS * SLOTS],
            capt: vec![0; 6 * 64 * 8],
            frames: vec![Frame { killers: [Move::NULL; 2], eval: 0, slot: 0, null: false }; MAX_PLY + 8],
            path: Vec::new(),
            root_ply: 0,
            pv: vec![Vec::new(); MAX_PLY + 8],
            taste: Taste { bonus: 0, floor: -300 },
            root: 0,
            done: false,
            sel: 0,
            out: false,
        }
    }

    pub fn clear(&mut self) {
        self.quiet.fill(0);
        self.cont.fill(0);
        self.capt.fill(0);
    }

    /// Searches `p`; `before` holds the hashes of the game's earlier positions.
    pub fn go(&mut self, p: &Pos, before: &[u64], lim: Limits, taste: Taste, out: bool) -> Found {
        self.start = Instant::now();
        self.lim = lim;
        self.taste = taste;
        self.root = p.stm;
        self.nodes = 0;
        self.done = false;
        self.out = out;
        self.path = before.to_vec();
        self.root_ply = self.path.len();
        for f in &mut self.frames {
            f.killers = [Move::NULL; 2];
        }
        let legal: Vec<Move> = p.legal_moves().into_iter().filter(|m| self.lim.only.is_empty() || self.lim.only.contains(m)).collect();
        let mut found = Found { best: legal.first().copied().unwrap_or(Move::NULL), ..Found::default() };
        if legal.is_empty() {
            return found;
        }
        let mut steady = 0;
        for d in 1..=self.lim.depth.min(MAX_PLY as i32 - 8) {
            self.sel = 0;
            let mut delta = 25;
            let (mut a, mut b) = if d >= 5 && found.score.abs() < WON { (found.score - delta, found.score + delta) } else { (-INF, INF) };
            let score = loop {
                let s = self.search(p, d, a.max(-INF), b.min(INF), 0, false, Move::NULL);
                if self.done {
                    break s;
                }
                if s <= a && a > -INF {
                    b = (a + b) / 2;
                    a = s - delta;
                } else if s >= b && b < INF {
                    b = s + delta;
                } else {
                    break s;
                }
                delta *= 3;
                if delta > 600 {
                    (a, b) = (-INF, INF);
                }
            };
            if self.done {
                // a finished first move of the new depth is still the better guess
                if let (Some(&m), true) = (self.pv[0].first(), score > -INF) {
                    if d > 1 && legal.contains(&m) && score.abs() < INF {
                        found.best = m;
                    }
                }
                break;
            }
            let pv = self.pv[0].clone();
            if let Some(&m) = pv.first() {
                steady = if m == found.best { steady + 1 } else { 0 };
                let fell = d > 5 && score < found.score - 40;
                found = Found { best: m, score, depth: d, pv };
                if self.main {
                    self.info(&found);
                    if let Some(soft) = self.lim.soft {
                        let k = [1.5, 1.2, 1.0, 0.85, 0.75, 0.65][steady.min(5)] * if fell { 1.5 } else { 1.0 };
                        let easy = legal.len() == 1 && d >= 6;
                        if easy || self.start.elapsed() >= soft.mul_f64(k * 0.6) {
                            break;
                        }
                    }
                }
            }
            if score.abs() > WON && d > 2 * (MATE - score.abs()) + 4 && self.main && (self.lim.soft.is_some() || self.lim.nodes != u64::MAX) {
                break;
            }
        }
        found
    }

    fn info(&self, f: &Found) {
        if !self.out {
            return;
        }
        let ms = self.start.elapsed().as_millis().max(1) as u64;
        let n = self.total.load(Relaxed) + (self.nodes & 1023);
        let score = if f.score.abs() > WON {
            let plies = MATE - f.score.abs();
            format!("mate {}", if f.score > 0 { (plies + 1) / 2 } else { -(plies / 2) })
        } else {
            format!("cp {}", f.score)
        };
        let pv: Vec<String> = f.pv.iter().map(|m| m.to_string()).collect();
        println!("info depth {} seldepth {} score {} nodes {} nps {} hashfull {} time {} pv {}", f.depth, self.sel.max(f.depth as usize), score, n, n * 1000 / ms, self.tt.full(), ms, pv.join(" "));
    }

    #[inline(always)]
    fn tick(&mut self) {
        self.nodes += 1;
        if self.nodes & 1023 == 0 {
            let all = self.total.fetch_add(1024, Relaxed) + 1024;
            if self.stop.load(Relaxed) || (self.main && (self.lim.hard.is_some_and(|h| self.start.elapsed() >= h) || all >= self.lim.nodes)) {
                self.done = true;
            }
        } else if self.nodes >= self.lim.nodes {
            self.done = true;
        }
    }

    fn drawn(&self, p: &Pos, ply: usize) -> bool {
        if p.half >= 100 {
            return true;
        }
        // seen before: once inside the search is enough, twice in the game itself
        let n = self.path.len();
        let mut seen = 0;
        let mut i = 4;
        while i <= p.half as usize && i <= n {
            if self.path[n - i] == p.hash {
                seen += 1;
                if n - i >= self.root_ply || seen >= 2 || ply > 0 {
                    return true;
                }
            }
            i += 2;
        }
        bare(p)
    }

    fn draw_score(&self, p: &Pos) -> i32 {
        // a draw is a small failure for the side the engine plays
        let c = if self.taste.bonus > 0 { 20 } else { 0 };
        (if p.stm == self.root { -c } else { c }) + (self.nodes & 3) as i32 - 1
    }

    fn slot(p: &Pos, m: Move) -> usize {
        let q = m.drop().unwrap_or(p.mail[m.from()] as usize);
        q * 64 + m.to()
    }
    fn from_slot(m: Move) -> usize {
        m.drop().map_or(m.from(), |q| 64 + q)
    }

    fn quiet_score(&self, p: &Pos, m: Move, ply: usize) -> i32 {
        let s = Self::slot(p, m);
        let mut x = self.quiet[(p.stm * 72 + Self::from_slot(m)) * 64 + m.to()] as i32;
        if ply > 0 {
            x += self.cont[self.frames[ply - 1].slot * SLOTS + s] as i32;
        }
        if ply > 1 {
            x += self.cont[self.frames[ply - 2].slot * SLOTS + s] as i32;
        }
        x
    }

    fn is_capture(p: &Pos, m: Move) -> bool {
        m.kind() < 8 && m.kind() != 1 && (p.mail[m.to()] != NONE || (m.to() as u8 == p.ep && p.mail[m.from()] as usize == P))
    }

    fn capture_score(&self, p: &Pos, m: Move) -> i32 {
        let victim = p.mail[m.to()] as usize;
        let q = p.mail[m.from()] as usize;
        let gain = if victim < 6 { value(p.v, victim) } else { 100 } + m.promo().map_or(0, |x| value(p.v, x) / 2);
        let h = self.capt[(q * 64 + m.to()) * 8 + victim] as i32 / 16;
        if p.v == Atomic {
            // everything around goes up with it
            let them = p.stm ^ 1;
            let zone = bb::KING[m.to()];
            if zone & p.by[them][K] != 0 {
                return 1_000_000;
            }
            let mut g = gain - value(p.v, q);
            for t in 1..5 {
                g += value(p.v, t) * ((zone & p.by[them][t]).count_ones() as i32 - (zone & p.by[p.stm][t]).count_ones() as i32);
            }
            return g + h;
        }
        if p.v == Antichess {
            return h;
        }
        gain * 8 - value(p.v, q).min(1000) + h
    }

    fn search(&mut self, p: &Pos, mut depth: i32, mut alpha: i32, mut beta: i32, ply: usize, cut: bool, skip: Move) -> i32 {
        self.pv[ply].clear();
        let root = ply == 0;
        let v = p.v;
        if !root {
            match p.variant_end() {
                Some(End::Loss) => return -MATE + ply as i32,
                Some(End::Win) => return MATE - ply as i32,
                Some(End::Draw) => return self.draw_score(p),
                None => {}
            }
            if self.drawn(p, ply) {
                return self.draw_score(p);
            }
            alpha = alpha.max(-MATE + ply as i32);
            beta = beta.min(MATE - ply as i32 - 1);
            if alpha >= beta {
                return alpha;
            }
        }
        if depth <= 0 {
            return self.qsearch(p, alpha, beta, ply, 0);
        }
        self.tick();
        if self.done {
            return 0;
        }
        self.sel = self.sel.max(ply);
        if ply >= MAX_PLY - 4 {
            return evaluate(p);
        }
        let pv_node = beta - alpha > 1;
        let us = p.stm;
        let hit = if skip.is_null() { self.tt.get(p.hash, ply) } else { None };
        if let Some(h) = hit {
            if !pv_node && h.depth >= depth && p.half < 90 && (h.bound == 3 || (h.bound == 1 && h.score >= beta) || (h.bound == 2 && h.score <= alpha)) {
                return h.score;
            }
        }
        let tt_move = hit.map_or(Move::NULL, |h| h.m);
        let raw = if p.check { -INF } else { hit.filter(|h| h.eval > -INF).map_or_else(|| evaluate(p), |h| h.eval) };
        let mut eval = raw;
        if let Some(h) = hit {
            if !p.check && h.score.abs() < WON && (h.bound == 3 || (h.bound == 1 && h.score > eval) || (h.bound == 2 && h.score < eval)) {
                eval = h.score;
            }
        }
        self.frames[ply].eval = raw;
        let improving = !p.check && ply >= 2 && raw > self.frames[ply - 2].eval;
        if skip.is_null() && !root {
            self.frames[ply + 1].killers = [Move::NULL; 2];
        }
        // Forced captures (antichess) make the static score of a position mean little.
        let calm = !p.check && v != Antichess;
        // variants where one move can end the game need wider margins
        let sharp = matches!(v, Atomic | Crazyhouse | ThreeCheck | KingOfTheHill | RacingKings) as i32;

        if !pv_node && calm && skip.is_null() && beta.abs() < WON {
            if depth <= 6 && eval - (90 + 40 * sharp) * (depth - improving as i32).max(0) >= beta && eval < WON {
                return eval;
            }
            if depth <= 3 && eval + 250 + (200 + 100 * sharp) * depth <= alpha {
                let s = self.qsearch(p, alpha, alpha + 1, ply, 0);
                if s <= alpha {
                    return s;
                }
            }
            let has_piece = p.by[us][N] | p.by[us][B] | p.by[us][R] | p.by[us][Q] != 0 || p.pocket[us] != [0; 5] || (v == Horde && us == 0 && p.col[0].count_ones() > 8);
            if depth >= 3 && eval >= beta && has_piece && ply > 0 && !self.frames[ply - 1].null {
                let n = p.pass();
                let r = 3 + depth / 4 + ((eval - beta) / 200).min(3);
                let keep = self.frames[ply].slot;
                self.frames[ply].slot = 0;
                self.frames[ply].null = true;
                self.path.push(p.hash);
                let s = if n.check { -INF } else { -self.search(&n, depth - r, -beta, -beta + 1, ply + 1, !cut, Move::NULL) };
                self.path.pop();
                self.frames[ply].slot = keep;
                self.frames[ply].null = false;
                if self.done {
                    return 0;
                }
                if s >= beta {
                    return if s > WON { beta } else { s };
                }
            }
        }
        if tt_move.is_null() && depth >= 5 && (pv_node || cut) {
            depth -= 1;
        }

        let mut l = List::new();
        p.moves(&mut l, false);
        let kill = self.frames[ply].killers;
        let mut sc = [0i32; 512];
        for i in 0..l.n {
            let m = l.m[i];
            sc[i] = if m == tt_move {
                i32::MAX
            } else if Self::is_capture(p, m) || m.promo().is_some() {
                let c = self.capture_score(p, m);
                let good = match v {
                    Antichess => true,
                    Atomic => c >= 0,
                    _ => see(p, m) >= 0,
                };
                if good { 10_000_000 + c } else { -10_000_000 + c }
            } else if m == kill[0] {
                9_000_000
            } else if m == kill[1] {
                8_999_999
            } else {
                self.quiet_score(p, m, ply)
            };
        }

        // what a sacrifice is worth here: the engine's own moves at the root and just after it
        let love = if us != self.root || self.taste.bonus == 0 || !skip.is_null() || v == Antichess {
            0
        } else if ply == 0 || ply == 2 {
            self.taste.bonus
        } else if ply == 4 {
            self.taste.bonus / 2
        } else {
            0
        };
        let zone = p.king(us ^ 1).map_or(0, |k| bb::KING[k] | 1 << k);
        let orig = alpha;
        let mut best = -INF;
        let mut best_m = Move::NULL;
        let mut count = 0usize;
        let mut tried_q: Vec<Move> = Vec::new();
        let mut tried_c: Vec<Move> = Vec::new();
        for i in 0..l.n {
            let mut b = i;
            for j in i + 1..l.n {
                if sc[j] > sc[b] {
                    b = j;
                }
            }
            l.m.swap(i, b);
            sc.swap(i, b);
            let (m, ord) = (l.m[i], sc[i]);
            if m == skip || (root && !self.lim.only.is_empty() && !self.lim.only.contains(&m)) {
                continue;
            }
            let noisy = Self::is_capture(p, m) || m.promo().is_some();
            // late quiet moves are skipped before the board is even set up
            if !root && !noisy && depth <= 5 && best > -WON && !p.check && v != Antichess && ord < 8_000_000 && !maybe_check(p, m) {
                let lim = (4 + depth * depth) as usize * (1 + (v == Crazyhouse) as usize) / if improving { 1 } else { 2 };
                if count >= lim.max(4) || raw + 120 + 60 * sharp + (110 + 40 * sharp + 60 * (v == Crazyhouse) as i32) * depth <= alpha {
                    continue;
                }
            }
            let c = p.make(m);
            if !p.ok_after(&c) {
                continue;
            }
            count += 1;
            let gives = c.check;
            let safe_to_prune = !root && best > -WON && !gives && !p.check && v != Antichess;
            if safe_to_prune && !noisy {
                let lim = (4 + depth * depth) as usize * (1 + (v == Crazyhouse) as usize) / if improving { 1 } else { 2 };
                if depth <= 5 && count > lim.max(4) {
                    continue;
                }
                if depth <= 5 && raw + 120 + 60 * sharp + (110 + 40 * sharp + 60 * (v == Crazyhouse) as i32) * depth <= alpha && ord < 8_000_000 {
                    continue;
                }
                if depth <= 5 && v != Atomic && love == 0 && see(p, m) < -60 * depth {
                    continue;
                }
            } else if safe_to_prune && ord < -5_000_000 && depth <= 4 && v != Atomic && love == 0 && see(p, m) < -130 * depth {
                continue;
            }

            // a sacrifice: gives up two pawns or more, aimed at the enemy king (or, in the
            // king races, at time); half the appetite when it is aimed elsewhere
            let sb = if love > 0 && see(p, m) <= -180 {
                let q = m.promo().or(m.drop()).unwrap_or(p.mail[m.from()] as usize);
                let aimed = gives || zone >> m.to() & 1 != 0 || piece_attacks(q, us, m.to(), c.occ()) & zone != 0 || matches!(v, RacingKings | Horde);
                if aimed { love } else { love / 3 }
            } else {
                0
            };

            let mut ext = 0;
            if gives && ply < 2 * self.lim.depth.min(30) as usize && (depth <= 4 || see(p, m) >= 0) {
                ext = 1;
            } else if l.n == 1 {
                ext = 1;
            }
            if !root && m == tt_move && depth >= 7 && skip.is_null() {
                if let Some(h) = hit {
                    if h.bound & 1 != 0 && h.depth >= depth - 3 && h.score.abs() < WON {
                        let sbeta = h.score - 2 * depth;
                        let s = self.search(p, (depth - 1) / 2, sbeta - 1, sbeta, ply, cut, m);
                        self.pv[ply].clear();
                        if self.done {
                            return 0;
                        }
                        if s < sbeta {
                            ext = 1;
                        } else if s >= beta && s.abs() < WON {
                            return s;
                        }
                    }
                }
            }
            if ply as i32 > 2 * self.lim.depth.min(60) {
                ext = 0;
            }

            self.frames[ply].slot = Self::slot(p, m);
            self.path.push(p.hash);
            let nd = depth - 1 + ext;
            let (wa, wb) = (alpha - sb, beta - sb);
            let mut s;
            if count == 1 {
                s = -self.search(&c, nd, -wb, -wa, ply + 1, false, Move::NULL);
            } else {
                let mut r = 0;
                if depth >= 3 && count > 2 + root as usize && (!noisy || ord < 0) && !(root && sb > 0) {
                    r = lmr(depth, count);
                    r += (!improving) as i32 + cut as i32 - pv_node as i32 - gives as i32 - (ord >= 8_000_000) as i32;
                    if !noisy {
                        r -= (ord.clamp(-20000, 20000)) / 9000;
                    }
                    r += (m.drop().is_some() && !gives && zone >> m.to() & 1 == 0) as i32;
                    if v == Antichess || p.check {
                        r -= 1;
                    }
                    r = r.clamp(0, nd - 1);
                }
                s = -self.search(&c, nd - r, -wa - 1, -wa, ply + 1, true, Move::NULL);
                if s > wa && r > 0 {
                    s = -self.search(&c, nd, -wa - 1, -wa, ply + 1, !cut, Move::NULL);
                }
                if s > wa && (s < wb || root) && pv_node {
                    s = -self.search(&c, nd, -wb, -wa, ply + 1, false, Move::NULL);
                }
            }
            self.path.pop();
            if self.done {
                // keep what the root already knows
                return if root && best > -INF { best } else { 0 };
            }
            if sb > 0 && s >= self.taste.floor && s < WON {
                s = (s + sb).min(WON - 1);
            }
            if s > best {
                best = s;
                best_m = m;
                if s > alpha {
                    if pv_node {
                        let (a, b) = self.pv.split_at_mut(ply + 1);
                        a[ply].clear();
                        a[ply].push(m);
                        a[ply].extend_from_slice(&b[0]);
                    }
                    alpha = s;
                    if s >= beta {
                        break;
                    }
                }
            }
            if noisy {
                tried_c.push(m);
            } else {
                tried_q.push(m);
            }
        }
        if count == 0 {
            if !skip.is_null() {
                return alpha;
            }
            return match p.no_moves() {
                End::Win => MATE - ply as i32,
                End::Loss => -MATE + ply as i32,
                End::Draw => self.draw_score(p),
            };
        }
        if best >= beta {
            let by = (depth * depth * 8 + 40 * depth).min(1500);
            let noisy = Self::is_capture(p, best_m) || best_m.promo().is_some();
            if !noisy {
                let k = &mut self.frames[ply].killers;
                if k[0] != best_m {
                    k[1] = k[0];
                    k[0] = best_m;
                }
                self.reward_quiet(p, best_m, ply, by);
                for &m in &tried_q {
                    self.reward_quiet(p, m, ply, -by);
                }
            } else {
                self.reward_capture(p, best_m, by);
            }
            for &m in &tried_c {
                self.reward_capture(p, m, -by);
            }
        }
        if skip.is_null() && !(root && !self.lim.only.is_empty()) {
            let bound = if best >= beta { 1 } else if best > orig { 3 } else { 2 };
            self.tt.put(p.hash, ply, if best > orig { best_m } else { Move::NULL }, best, raw, depth, bound);
        }
        best
    }

    fn reward_quiet(&mut self, p: &Pos, m: Move, ply: usize, by: i32) {
        let s = Self::slot(p, m);
        bump(&mut self.quiet[(p.stm * 72 + Self::from_slot(m)) * 64 + m.to()], by);
        for back in 1..=2 {
            if ply >= back {
                let i = self.frames[ply - back].slot * SLOTS + s;
                bump(&mut self.cont[i], by);
            }
        }
    }
    fn reward_capture(&mut self, p: &Pos, m: Move, by: i32) {
        let i = (p.mail[m.from()] as usize * 64 + m.to()) * 8 + p.mail[m.to()] as usize;
        bump(&mut self.capt[i], by);
    }

    /// Captures until things calm down; all evasions when in check, all forced captures in
    /// antichess, checks on the first ply where checks decide games.
    fn qsearch(&mut self, p: &Pos, mut alpha: i32, beta: i32, ply: usize, q: usize) -> i32 {
        self.pv[ply].clear();
        let v = p.v;
        match p.variant_end() {
            Some(End::Loss) => return -MATE + ply as i32,
            Some(End::Win) => return MATE - ply as i32,
            Some(End::Draw) => return self.draw_score(p),
            None => {}
        }
        self.tick();
        if self.done {
            return 0;
        }
        self.sel = self.sel.max(ply);
        if ply >= MAX_PLY - 4 {
            return evaluate(p);
        }
        if p.half >= 100 || bare(p) {
            return self.draw_score(p);
        }
        let us = p.stm;
        // a king one step from winning
        if let Some(k) = p.king(us) {
            let goal = match v {
                KingOfTheHill => bb::HILL,
                RacingKings => bb::RANK_8,
                _ => 0,
            };
            for to in bb::Bits(bb::KING[k] & goal & !p.col[us]) {
                let m = Move::new(k, to, 0);
                if p.legal(m) && (v != RacingKings || p.make(m).variant_end() == Some(End::Loss)) {
                    return MATE - ply as i32 - 1;
                }
            }
        }
        let hit = self.tt.get(p.hash, ply);
        if let Some(h) = hit {
            if beta - alpha == 1 && (h.bound == 3 || (h.bound == 1 && h.score >= beta) || (h.bound == 2 && h.score <= alpha)) {
                return h.score;
            }
        }
        let mut l = List::new();
        let mut raw = -INF;
        let mut best = -INF;
        let mut all = p.check;
        if p.check {
            p.moves(&mut l, false);
        } else if v == Antichess {
            p.moves(&mut l, false);
            let forced = l.as_slice().iter().any(|&m| Self::is_capture(p, m));
            if l.n == 0 {
                return MATE - ply as i32;
            }
            all = forced && q < 4;
            if !all {
                l.n = 0;
                raw = hit.map_or_else(|| evaluate(p), |h| h.eval);
                best = raw;
            }
        } else {
            raw = hit.filter(|h| h.eval > -INF).map_or_else(|| evaluate(p), |h| h.eval);
            best = raw;
            if best >= beta {
                return best;
            }
            alpha = alpha.max(best);
            let checks = q == 0 && v == ThreeCheck;
            p.moves(&mut l, !checks);
        }
        if best >= beta {
            return best;
        }
        alpha = alpha.max(best);
        let tt_move = hit.map_or(Move::NULL, |h| h.m);
        let mut sc = [0i32; 512];
        for i in 0..l.n {
            let m = l.m[i];
            sc[i] = if m == tt_move { i32::MAX } else if Self::is_capture(p, m) || m.promo().is_some() { 1_000_000 + self.capture_score(p, m) } else { self.quiet_score(p, m, ply) };
        }
        let mut count = 0;
        let mut best_m = Move::NULL;
        let orig = alpha;
        for i in 0..l.n {
            let mut b = i;
            for j in i + 1..l.n {
                if sc[j] > sc[b] {
                    b = j;
                }
            }
            l.m.swap(i, b);
            sc.swap(i, b);
            let m = l.m[i];
            let noisy = Self::is_capture(p, m) || m.promo().is_some();
            if !all && best > -WON {
                if noisy {
                    if v == Atomic {
                        if sc[i] < 1_000_000 && m != tt_move {
                            continue;
                        }
                    } else if v != Antichess {
                        let g = see(p, m);
                        if g < 0 || raw + g + 250 <= alpha && p.checks[us] < 2 && p.promoted == 0 && v != Crazyhouse {
                            continue;
                        }
                    }
                }
            }
            if p.check && count >= 1 && !noisy && best > -WON && q > 2 {
                continue; // deep in a check sequence one quiet way out is enough
            }
            let c = p.make(m);
            if !noisy && !all && !c.check {
                continue; // only the checks were wanted
            }
            if !p.ok_after(&c) {
                continue;
            }
            count += 1;
            self.frames[ply].slot = Self::slot(p, m);
            let s = -self.qsearch(&c, -beta, -alpha, ply + 1, q + 1);
            if self.done {
                return 0;
            }
            if s > best {
                best = s;
                best_m = m;
                if s > alpha {
                    alpha = s;
                    if s >= beta {
                        break;
                    }
                }
            }
        }
        if p.check && count == 0 {
            return -MATE + ply as i32;
        }
        self.tt.put(p.hash, ply, best_m, best, raw, 0, if best >= beta { 1 } else if best > orig && beta - orig > 1 { 3 } else { 2 });
        best
    }
}

/// Could this quiet move give check? (Never says no wrongly.)
fn maybe_check(p: &Pos, m: Move) -> bool {
    let Some(k) = p.king(p.stm ^ 1) else { return false };
    if m.kind() == 1 {
        return true;
    }
    let q = m.drop().unwrap_or(p.mail[m.from()] as usize);
    let occ = p.occ();
    let direct = q != K && piece_attacks(q, p.stm, m.to(), if m.drop().is_some() { occ } else { occ & !(1 << m.from()) }) >> k & 1 != 0;
    direct || (m.drop().is_none() && (bb::rook(k, occ) | bb::bishop(k, occ)) >> m.from() & 1 != 0)
}

/// Bare kings (or a lone minor piece) with nothing left to play for.
fn bare(p: &Pos) -> bool {
    match p.v {
        Crazyhouse | Antichess | Horde | KingOfTheHill | RacingKings => false,
        ThreeCheck => p.occ().count_ones() == 2,
        Atomic => p.occ().count_ones() == 2,
    }
}

/// A search with helpers: `threads` searchers share the table, the first one decides.
pub fn go_threads(pool: &mut [Searcher], p: &Pos, before: &[u64], lim: Limits, taste: Taste, out: bool) -> Found {
    let tt = pool[0].tt.clone();
    tt.age.fetch_add(1, Relaxed);
    pool[0].total.store(0, Relaxed);
    let total = pool[0].total.clone();
    let stop = pool[0].stop.clone();
    let (first, rest) = pool.split_first_mut().unwrap();
    std::thread::scope(|s| {
        for h in rest.iter_mut() {
            h.total = total.clone();
            let lim = Limits { depth: lim.depth, only: lim.only.clone(), ..Limits::default() };
            std::thread::Builder::new().stack_size(64 << 20).spawn_scoped(s, move || h.go(p, before, lim, taste, false)).unwrap();
        }
        let f = first.go(p, before, lim, taste, out);
        stop.store(true, Relaxed);
        f
    })
}
