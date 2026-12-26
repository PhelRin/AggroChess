//! Learning the evaluation from the engine's own games.
//!   aggro_variants datagen <variant> <positions> <nodes> <threads> <out>
//!   aggro_variants tune <variant> <out.bin> <data>...

use crate::eval::{self, Sink, SET};
use crate::net::{self, H};
use crate::pos::{Variant::*, *};
use crate::search::*;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

struct Rng(u64);
impl Rng {
    fn next(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 20) % n as u64) as usize
    }
}

pub fn datagen(a: &[String]) {
    let v = Variant::from_name(&a[0]).expect("variant");
    let want: u64 = a[1].parse().unwrap();
    let nodes: u64 = a[2].parse().unwrap();
    let threads: usize = a[3].parse().unwrap();
    let out = Mutex::new(std::io::BufWriter::new(std::fs::File::create(&a[4]).unwrap()));
    let made = AtomicU64::new(0);
    let tally = [AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)];
    let t0 = std::time::Instant::now();
    let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() as u64;
    std::thread::scope(|s| {
        for id in 0..threads {
            let (out, made, tally) = (&out, &made, &tally);
            std::thread::Builder::new()
                .stack_size(64 << 20)
                .spawn_scoped(s, move || {
                    let mut rng = Rng(seed ^ (id as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
                    let mut e = Searcher::new(Arc::new(Table::new(1)), Arc::new(AtomicBool::new(false)), true);
                    while made.load(Relaxed) < want {
                        let mut p = Pos::start(v);
                        let mut hashes = vec![];
                        for _ in 0..3 + rng.next(8) {
                            let l = p.legal_moves();
                            if p.variant_end().is_some() || l.is_empty() {
                                break;
                            }
                            hashes.push(p.hash);
                            p = p.make(l[rng.next(l.len())]);
                        }
                        e.tt.clear();
                        e.clear();
                        let mut rec: Vec<(String, i32)> = vec![];
                        let mut streak = 0;
                        // white's result: 0, 1 (draw), 2
                        let res = loop {
                            if let Some(o) = p.outcome() {
                                let w = p.stm == 0;
                                break match o { End::Draw => 1, End::Win => if w { 2 } else { 0 }, End::Loss => if w { 0 } else { 2 } };
                            }
                            if p.half >= 100 || hashes.len() > 400 || hashes.iter().filter(|&&h| h == p.hash).count() >= 2 {
                                break 1;
                            }
                            let f = e.go(&p, &hashes, Limits { nodes, ..Limits::default() }, Taste { bonus: 0, floor: 0 }, false);
                            if rec.is_empty() && f.score.abs() > 700 {
                                break 9; // the random opening decided it
                            }
                            let white = if p.stm == 0 { f.score } else { -f.score };
                            let noisy = p.mail[f.best.to()] != NONE && f.best.drop().is_none() || f.best.promo().is_some();
                            if !p.check && !noisy && f.score.abs() < 3000 {
                                rec.push((p.fen(), white));
                            } else if rec.is_empty() {
                                rec.push((String::new(), 0));
                            }
                            streak = if f.score.abs() > 1500 { streak + 1 } else { 0 };
                            if streak >= 5 {
                                break if white > 0 { 2 } else { 0 };
                            }
                            // now and then a slip, for variety
                            let l = p.legal_moves();
                            let m = if hashes.len() < 40 && rng.next(25) == 0 { l[rng.next(l.len())] } else { f.best };
                            hashes.push(p.hash);
                            p = p.make(m);
                        };
                        if res == 9 {
                            continue;
                        }
                        tally[res].fetch_add(1, Relaxed);
                        rec.retain(|r| !r.0.is_empty());
                        let n = made.fetch_add(rec.len() as u64, Relaxed);
                        let mut o = out.lock().unwrap();
                        for (fen, sc) in &rec {
                            writeln!(o, "{fen}|{sc}|{res}").unwrap();
                        }
                        if n / 50_000 != (n + rec.len() as u64) / 50_000 {
                            eprintln!("{} {} positions, {:.0}/s", v.uci(), n + rec.len() as u64, n as f64 / t0.elapsed().as_secs_f64());
                        }
                    }
                })
                .unwrap();
        }
    });
    println!("{}: {} positions in {:.0} s; white won {}, drew {}, lost {}", v.uci(), made.load(Relaxed), t0.elapsed().as_secs_f64(), tally[2].load(Relaxed), tally[1].load(Relaxed), tally[0].load(Relaxed));
}

struct Collect {
    split: bool,
    f: Vec<(u16, i8)>,
}
impl Sink for Collect {
    const APART: bool = true;
    fn add(&mut self, c: usize, i: usize, n: i32) {
        let i = if self.split && c == 1 { i + SET } else { i };
        let n = if c == 0 { n } else { -n } as i8;
        match self.f.iter_mut().find(|x| x.0 as usize == i) {
            Some(x) => x.1 += n,
            None => self.f.push((i as u16, n)),
        }
    }
}

const K: f32 = 200.0;
fn sig(x: f32) -> f32 {
    1.0 / (1.0 + (-x / K).exp())
}

/// One training position: its hand-made features, both views' network rows, and the target.
struct Row {
    feats: (u32, u32),
    rows: [(u32, u32); 2],
    out: u8,
    phase: f32,
    white: bool,
    target: f32,
    /// the two halves of the target: the game's result, the search's score
    parts: [f32; 2],
}

struct Set {
    feats: Vec<(u16, i8)>,
    rows: Vec<u16>,
    all: Vec<Row>,
}

/// Training copy of the network; `first` has a shared part at the end that every kind of king
/// position gets on top of its own (folded in when saved).
#[derive(Clone)]
struct Model {
    feats: Vec<[f32; 2]>,
    first: Vec<[f32; H]>,
    bias: [f32; H],
    out: Vec<[[f32; H]; 2]>,
    out_bias: Vec<f32>,
}
impl Model {
    fn zero(v: Variant) -> Model {
        Model { feats: vec![[0.0; 2]; eval::NW], first: vec![[0.0; H]; net::rows(v) + shared(v)], bias: [0.0; H], out: vec![[[0.0; H]; 2]; net::outputs(v)], out_bias: vec![0.0; net::outputs(v)] }
    }
    fn flat(&mut self) -> [&mut [f32]; 5] {
        [self.feats.as_flattened_mut(), self.first.as_flattened_mut(), &mut self.bias, self.out.as_flattened_mut().as_flattened_mut(), &mut self.out_bias]
    }
    fn bytes(&self, v: Variant) -> Vec<u8> {
        let mut b = eval::to_bytes(&self.feats);
        let mut put = |x: f32, scale: f32| b.extend(((x * scale).round().clamp(-32000.0, 32000.0) as i16).to_le_bytes());
        let kinds = net::king_kinds(v);
        for i in 0..net::rows(v) {
            for h in 0..H {
                let s = if kinds > 1 && i < kinds * 768 { self.first[net::rows(v) + i % 768][h] } else { 0.0 };
                put(self.first[i][h] + s, net::QA as f32);
            }
        }
        self.bias.iter().for_each(|&x| put(x, net::QA as f32));
        self.out.as_flattened().as_flattened().iter().for_each(|&x| put(x.clamp(-1.98, 1.98), net::QB as f32));
        self.out_bias.iter().for_each(|&x| put(x.clamp(-1.9, 1.9), (net::QA * net::QB) as f32));
        b
    }
}
fn shared(v: Variant) -> usize {
    if net::king_kinds(v) > 1 { 768 } else { 0 }
}

impl Set {
    /// What the model says (as a chance to win for the side to move); with `g`, adds the
    /// gradient and returns the squared error.
    fn step(&self, v: Variant, m: &Model, r: &Row, g: Option<&mut Model>) -> f32 {
        let kinds = net::king_kinds(v);
        let extra = net::rows(v);
        let sign = if r.white { 1.0 } else { -1.0 };
        let mut hand = 0.0;
        for &(i, n) in &self.feats[r.feats.0 as usize..r.feats.1 as usize] {
            let x = m.feats[i as usize];
            hand += (x[0] * r.phase + x[1] * (1.0 - r.phase)) * n as f32;
        }
        let mut acc = [m.bias; 2];
        for c in 0..2 {
            for &i in &self.rows[r.rows[c].0 as usize..r.rows[c].1 as usize] {
                let a = &mut acc[c];
                let w = &m.first[i as usize];
                for h in 0..H {
                    a[h] += w[h];
                }
                if kinds > 1 && (i as usize) < kinds * 768 {
                    let w = &m.first[extra + i as usize % 768];
                    for h in 0..H {
                        a[h] += w[h];
                    }
                }
            }
        }
        let o = r.out as usize;
        let mut x = m.out_bias[o];
        let mut act = [[0f32; H]; 2];
        for c in 0..2 {
            for h in 0..H {
                act[c][h] = acc[c][h].clamp(0.0, 1.0);
            }
            let w = &m.out[o][c];
            let mut s = [0f32; 8];
            for h in 0..H {
                s[h & 7] += act[c][h] * act[c][h] * w[h];
            }
            x += s.iter().sum::<f32>();
        }
        let y = sig(hand * sign + x * net::SCALE);
        let e = y - r.target;
        if let Some(g) = g {
            let d = 2.0 * e * y * (1.0 - y);
            for &(i, n) in &self.feats[r.feats.0 as usize..r.feats.1 as usize] {
                g.feats[i as usize][0] += d * sign * n as f32 * r.phase;
                g.feats[i as usize][1] += d * sign * n as f32 * (1.0 - r.phase);
            }
            let d = d * net::SCALE / K; // the network learns in its own units
            g.out_bias[o] += d;
            for c in 0..2 {
                let mut back = [0f32; H];
                for h in 0..H {
                    g.out[o][c][h] += d * act[c][h] * act[c][h];
                    back[h] = if acc[c][h] > 0.0 && acc[c][h] < 1.0 { d * 2.0 * act[c][h] * m.out[o][c][h] } else { 0.0 };
                    g.bias[h] += back[h];
                }
                for &i in &self.rows[r.rows[c].0 as usize..r.rows[c].1 as usize] {
                    let w = &mut g.first[i as usize];
                    for h in 0..H {
                        w[h] += back[h];
                    }
                    if kinds > 1 && (i as usize) < kinds * 768 {
                        let w = &mut g.first[extra + i as usize % 768];
                        for h in 0..H {
                            w[h] += back[h];
                        }
                    }
                }
            }
        }
        e * e
    }
}

/// Trains features and network together. Settings: LAM (weight of the game result in the target),
/// EPOCHS, TRAIN_THREADS.
pub fn tune(a: &[String]) {
    let v = Variant::from_name(&a[0]).expect("variant");
    let env = |k: &str, d: f32| std::env::var(k).ok().and_then(|x| x.parse().ok()).unwrap_or(d);
    let (lam, epochs, threads) = (env("LAM", 0.5), env("EPOCHS", 16.0) as usize, env("TRAIN_THREADS", 2.0) as usize);
    let (wd, rate) = (env("WD", 0.1), env("LR", 0.002));
    let td = env("TD", 0.0);
    let mut set = Set { feats: vec![], rows: vec![], all: vec![] };
    let mut test: Vec<Row> = vec![];
    for file in &a[2..] {
        let text = std::fs::read_to_string(file).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        // what the search said a little later in the same game knows more than what it says now:
        // each score is blended with the ones that follow, down to the result
        let ply = |fen: &str| { let f: Vec<&str> = fen.split(' ').collect(); f.last().and_then(|x| x.parse::<i32>().ok()).unwrap_or(0) * 2 + (f.get(1) == Some(&"b")) as i32 };
        let mut later: Vec<f32> = vec![0.0; lines.len()];
        let mut next: Option<(i32, f32)> = None;
        for (at, l) in lines.iter().enumerate().rev() {
            let x: Vec<&str> = l.split('|').collect();
            if x.len() != 3 || x[2].is_empty() {
                continue;
            }
            let (n, now, res) = (ply(x[0]), sig(x[1].parse::<f32>().unwrap()), x[2].parse::<f32>().unwrap() / 2.0);
            later[at] = match next {
                Some((m, v)) if m > n => { let g = td.powi((m - n).min(20)); (1.0 - g) * now + g * v }
                _ => (1.0 - td) * now + td * res, // the last one of its game
            };
            next = Some((n, later[at]));
        }
        for (at, l) in lines.iter().enumerate() {
            let x: Vec<&str> = l.split('|').collect();
            if x.len() != 3 || x[2].is_empty() {
                continue; // cut off mid-line
            }
            let Ok(p) = Pos::from_fen(v, x[0]) else { continue };
            let mut c = Collect { split: v == Horde, f: Vec::with_capacity(80) };
            eval::features(&p, &mut c);
            let s = set.feats.len() as u32;
            set.feats.extend(c.f.iter().filter(|f| f.1 != 0));
            let mut rows = [(0, 0); 2];
            for (i, side) in [p.stm, p.stm ^ 1].into_iter().enumerate() {
                let s = set.rows.len() as u32;
                net::active(&p, side, |r| set.rows.push(r as u16));
                rows[i] = (s, set.rows.len() as u32);
            }
            let t = lam * x[2].parse::<f32>().unwrap() / 2.0 + (1.0 - lam) * later[at];
            let r = Row { feats: (s, set.feats.len() as u32), rows, out: net::output(&p) as u8, phase: eval::phase(&p) as f32 / 24.0, white: p.stm == 0, target: if p.stm == 0 { t } else { 1.0 - t }, parts: [x[2].parse::<f32>().unwrap() / 2.0, sig(x[1].parse::<f32>().unwrap())].map(|t| if p.stm == 0 { t } else { 1.0 - t }) };
            // whole games at the end of each file are kept aside for the test
            if at > lines.len() * 24 / 25 { test.push(r) } else { set.all.push(r) }
        }
    }
    let mut rng = Rng(12345);
    let mut m = Model::zero(v);
    m.feats = eval::load(v).0;
    let start = m.feats.clone();
    let mut small = |s: f32| (rng.next(20001) as f32 / 10000.0 - 1.0) * s;
    m.first.as_flattened_mut().iter_mut().for_each(|x| *x = small(0.08));
    m.bias.iter_mut().for_each(|x| *x = 0.2 + small(0.2));
    m.out.as_flattened_mut().as_flattened_mut().iter_mut().for_each(|x| *x = small(0.02));
    let loss = |m: &Model| test.iter().map(|r| set.step(v, m, r, None) as f64).sum::<f64>() / test.len() as f64;
    let halves = |m: &Model| {
        let mut e = [0f64; 2];
        for r in &test {
            for i in 0..2 {
                e[i] += set.step(v, m, &Row { target: r.parts[i], feats: r.feats, rows: r.rows, out: r.out, phase: r.phase, white: r.white, parts: r.parts }, None) as f64;
            }
        }
        format!("(against results {:.5}, scores {:.5})", e[0] / test.len() as f64, e[1] / test.len() as f64)
    };
    let plain = { let mut z = m.clone(); z.out.as_flattened_mut().as_flattened_mut().fill(0.0); loss(&z) };
    println!("{}: {} positions, features alone {:.5} {}", v.uci(), set.all.len(), plain, { let mut z = m.clone(); z.out.as_flattened_mut().as_flattened_mut().fill(0.0); halves(&z) });
    let mut order: Vec<u32> = (0..set.all.len() as u32).collect();
    let (mut m1, mut m2) = (Model::zero(v), Model::zero(v));
    let mut grads: Vec<Model> = (0..threads).map(|_| Model::zero(v)).collect();
    let mut best = (f64::MAX, m.clone());
    let batch = 8192;
    let steps = (order.len() / batch).max(1) * epochs;
    let mut t = 0usize;
    let t0 = std::time::Instant::now();
    for ep in 0..epochs {
        for i in (1..order.len()).rev() {
            order.swap(i, rng.next(i + 1));
        }
        for b in order.chunks(batch).filter(|b| b.len() == batch || steps <= epochs) {
            std::thread::scope(|s| {
                for (g, part) in grads.iter_mut().zip(b.chunks(b.len().div_ceil(threads))) {
                    let (set, m) = (&set, &m);
                    s.spawn(move || {
                        g.flat().into_iter().for_each(|x| x.fill(0.0));
                        for &i in part {
                            set.step(v, m, &set.all[i as usize], Some(g));
                        }
                    });
                }
            });
            let (g, rest) = grads.split_first_mut().unwrap();
            for r in rest {
                for (x, y) in g.flat().into_iter().zip(r.flat()) {
                    x.iter_mut().zip(y.iter()).for_each(|(x, y)| *x += y);
                }
            }
            t += 1;
            // up quickly, then down along a cosine
            let part = t as f32 / steps as f32;
            let pace = (t as f32 / 200.0).min(1.0) * (0.02 + 0.98 * 0.5 * (1.0 + (part.min(1.0) * std::f32::consts::PI).cos()));
            let (c1, c2) = (1.0 - 0.9f32.powi(t as i32), 1.0 - 0.999f32.powi(t as i32));
            let k = 1.0 / b.len() as f32;
            let mut base = start.iter().flatten();
            for (part, (((w, g), m1), m2)) in m.flat().into_iter().zip(g.flat()).zip(m1.flat()).zip(m2.flat()).enumerate() {
                let (lr, decay) = [(1.0, 0.0), (rate, wd), (rate, 0.0), (rate, wd), (rate, 0.0)][part];
                let lr = lr * pace;
                for i in 0..w.len() {
                    // features keep a light pull towards where they started
                    let gr = g[i] * k + if part == 0 { (w[i] - base.next().unwrap()) * 2e-8 } else { 0.0 };
                    m1[i] = 0.9 * m1[i] + 0.1 * gr;
                    m2[i] = 0.999 * m2[i] + 0.001 * gr * gr;
                    w[i] -= lr * ((m1[i] / c1) / ((m2[i] / c2).sqrt() + if part == 0 { 1e-7 } else { 1e-8 }) + decay * w[i]);
                    if part == 1 || part == 3 {
                        w[i] = w[i].clamp(-1.98, 1.98);
                    }
                }
            }
        }
        let l = loss(&m);
        if l < best.0 {
            best = (l, m.clone());
        }
        println!("  epoch {} test error {:.5}  {:.0} s", ep + 1, l, t0.elapsed().as_secs_f32());
    }
    println!("  kept {:.5} {} (features alone {plain:.5}); piece values {:?}", best.0, halves(&best.1), best.1.feats[..6].iter().map(|x| [x[0] as i32, x[1] as i32]).collect::<Vec<_>>());
    std::fs::write(&a[1], best.1.bytes(v)).unwrap();
}
