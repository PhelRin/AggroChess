//! Learning the evaluation from the engine's own games.
//!   aggro_variants datagen <variant> <positions> <nodes> <threads> <out>
//!   aggro_variants tune <variant> <out.bin> <data>...

use crate::eval::{self, Sink, Weights, SET};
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
                    let mut e = Searcher::new(Arc::new(Table::new(8)), Arc::new(AtomicBool::new(false)), true);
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
                            streak = if f.score.abs() > 2500 { streak + 1 } else { 0 };
                            if streak >= 4 {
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

pub fn tune(a: &[String]) {
    let v = Variant::from_name(&a[0]).expect("variant");
    let mut feats: Vec<(u16, i8)> = vec![];
    let mut rows: Vec<(u32, u32, f32, f32)> = vec![]; // start, end, phase, target
    for file in &a[2..] {
        for l in std::fs::read_to_string(file).unwrap().lines() {
            let x: Vec<&str> = l.split('|').collect();
            if x.len() != 3 || x[2].is_empty() {
                continue; // cut off mid-line
            }
            let Ok(p) = Pos::from_fen(v, x[0]) else { continue };
            let mut c = Collect { split: v == Horde, f: Vec::with_capacity(80) };
            eval::features(&p, &mut c);
            let s = feats.len() as u32;
            feats.extend(c.f.iter().filter(|f| f.1 != 0));
            let res = x[2].parse::<f32>().unwrap() / 2.0;
            let t = 0.7 * res + 0.3 * sig(x[1].parse::<f32>().unwrap());
            rows.push((s, feats.len() as u32, eval::phase(&p) as f32 / 24.0, t));
        }
    }
    let mut rng = Rng(12345);
    for i in (1..rows.len()).rev() {
        rows.swap(i, rng.next(i + 1));
    }
    let split = rows.len() * 19 / 20;
    let (train, test) = rows.split_at(split);
    let mut w: Weights = eval::load(v);
    let base = w.clone();
    let score = |w: &Weights, r: &(u32, u32, f32, f32)| -> f32 { feats[r.0 as usize..r.1 as usize].iter().map(|&(i, n)| { let x = w[i as usize]; (x[0] * r.2 + x[1] * (1.0 - r.2)) * n as f32 }).sum() };
    let loss = |w: &Weights| test.iter().map(|r| (sig(score(w, r)) - r.3).powi(2)).sum::<f32>() / test.len() as f32;
    println!("{}: {} positions, starting error {:.5}", v.uci(), rows.len(), loss(&w));
    let (mut m1, mut m2) = (vec![[0f32; 2]; w.len()], vec![[0f32; 2]; w.len()]);
    let mut g = vec![[0f32; 2]; w.len()];
    let mut best = (loss(&w), w.clone());
    let mut t = 0i32;
    let epochs = 40;
    for ep in 0..epochs {
        let lr = 2.0 * 0.5f32.powf(ep as f32 / 8.0);
        for batch in train.chunks(4096) {
            for x in g.iter_mut() {
                *x = [0.0; 2];
            }
            for r in batch {
                let y = sig(score(&w, r));
                let d = (y - r.3) * y * (1.0 - y);
                for &(i, n) in &feats[r.0 as usize..r.1 as usize] {
                    g[i as usize][0] += d * n as f32 * r.2;
                    g[i as usize][1] += d * n as f32 * (1.0 - r.2);
                }
            }
            t += 1;
            let (c1, c2) = (1.0 - 0.9f32.powi(t), 1.0 - 0.999f32.powi(t));
            for i in 0..w.len() {
                for h in 0..2 {
                    // a light pull towards the starting value keeps rare features sane
                    let gr = g[i][h] / batch.len() as f32 + (w[i][h] - base[i][h]) * 2e-8;
                    m1[i][h] = 0.9 * m1[i][h] + 0.1 * gr;
                    m2[i][h] = 0.999 * m2[i][h] + 0.001 * gr * gr;
                    w[i][h] -= lr * (m1[i][h] / c1) / ((m2[i][h] / c2).sqrt() + 1e-7);
                }
            }
        }
        let l = loss(&w);
        if l < best.0 {
            best = (l, w.clone());
        }
        if ep % 8 == 7 {
            println!("  epoch {} error {:.5}", ep + 1, l);
        }
    }
    println!("  kept {:.5}; piece values {:?}", best.0, best.1[..6].iter().map(|x| [x[0] as i32, x[1] as i32]).collect::<Vec<_>>());
    std::fs::write(&a[1], eval::to_bytes(&best.1)).unwrap();
}
