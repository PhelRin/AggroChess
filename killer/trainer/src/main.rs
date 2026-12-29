//! Trainer for the AggroChess Engine Killer network. It learns only from AggroChess's own
//! self-play games (records of `src/datagen.rs` in the main engine).
//!
//! Network: (768 x 4 king buckets, mirrored so the own king stands on files a-d -> H) x 2 -> SCReLU
//! -> 1 with 8 output buckets by piece count. While training, every king bucket is the sum of a
//! part all buckets share and a part of its own, so rare king positions learn from common ones.
//!
//! train <out.nnue> <epochs> <lr> <wdl> <file>...
//! STATE=<file> SECS=<n>: stop after n seconds and carry on from there next time. THREADS=<n>.
//! INIT=<state file>: a new run that starts from the weights of an earlier one.

use std::io::{Read, Write};
use std::time::Instant;

const F: usize = 768;
const KB: usize = 4;
const H: usize = match option_env!("NET_H") {
    Some(v) => {
        let b = v.as_bytes();
        let (mut i, mut n) = (0, 0);
        while i < b.len() {
            n = n * 10 + (b[i] - b'0') as usize;
            i += 1;
        }
        n
    }
    None => 768,
};
const OB: usize = 8;
const SCALE: f32 = 400.0;
const QA: f32 = 255.0;
const QB: f32 = 64.0;
const CLIP: f32 = 1.98;
const REC: usize = 32;
/// Neurons are worked on in stripes of W, over a whole part of a batch at a time: one stripe of
/// the input weights fits the processor's second-level cache, all of them together do not.
const W: usize = 32;
const S: usize = H / W;
// layout of the weights the forward pass uses: king-bucketed inputs [stripe][input][W], input
// bias, output, bias
const FT: usize = KB * F * H;
const FB: usize = FT;
const OW: usize = FB + H;
const OO: usize = OW + OB * 2 * H;
const EFF: usize = OO + OB;
// what is learned: the same, plus the shared part of the inputs at the end
const ALL: usize = EFF + F * H;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }
    fn gauss(&mut self) -> f32 {
        let u = self.unit().max(1e-7);
        (-2.0 * u.ln()).sqrt() * (std::f32::consts::TAU * self.unit()).cos()
    }
}

/// King bucket for a king on `k`, seen from its own side and already on files a-d.
fn king_bucket(k: usize) -> usize {
    match (k >> 3, k & 7) {
        (0, 0..=1) => 0,
        (0, _) => 1,
        (1, _) => 2,
        _ => 3,
    }
}

struct Sample {
    f: [[u16; 32]; 2], // side to move, other side
    n: usize,
    bucket: usize,
    score: f32,
    wdl: f32,
}

fn decode(r: &[u8]) -> Sample {
    let occ = u64::from_le_bytes(r[0..8].try_into().unwrap());
    let stm = r[27] as usize;
    let mut pc = [(0u8, 0u8, 0u8); 32];
    let mut king = [0usize; 2];
    let (mut it, mut n) = (occ, 0);
    while it != 0 && n < 32 {
        let s = it.trailing_zeros() as u8;
        it &= it - 1;
        let nib = (r[8 + n / 2] >> (4 * (n % 2))) & 15;
        pc[n] = (nib >> 3, nib & 7, s);
        if nib & 7 == 5 {
            king[(nib >> 3) as usize] = s as usize;
        }
        n += 1;
    }
    let mut f = [[0u16; 32]; 2];
    for (side, out) in f.iter_mut().enumerate() {
        let p = if side == 0 { stm } else { 1 - stm };
        let mut x = if p == 0 { 0 } else { 56 };
        if (king[p] & 7) > 3 {
            x ^= 7;
        }
        let kb = king_bucket(king[p] ^ x);
        for i in 0..n {
            let (c, t, s) = pc[i];
            out[i] = (kb * F + if c as usize == p { 0 } else { 384 } + t as usize * 64 + (s as usize ^ x)) as u16;
        }
    }
    let (score, wdl) = (i16::from_le_bytes([r[24], r[25]]) as f32, r[26] as f32 / 2.0);
    let bucket = ((n.max(2) - 2) / 4).min(OB - 1);
    if stm == 0 {
        Sample { f, n, bucket, score, wdl }
    } else {
        Sample { f, n, bucket, score: -score, wdl: 1.0 - wdl }
    }
}

fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

#[inline]
fn add(a: &mut [f32], b: &[f32]) {
    for (x, y) in a.iter_mut().zip(b) {
        *x += *y;
    }
}

#[inline]
fn sums(w: &[f32], fs: &[u16], stripe: usize, out: &mut [f32; W]) {
    out.copy_from_slice(&w[FB + stripe * W..][..W]);
    let ft = &w[stripe * KB * F * W..][..KB * F * W];
    for &i in fs {
        let r: &[f32; W] = ft[i as usize * W..][..W].try_into().unwrap();
        for k in 0..W {
            out[k] += r[k];
        }
    }
}

/// The net's outputs for `ss`; `acc` gets the sums, [stripe][sample][side][W].
fn forward(w: &[f32], ss: &[Sample], acc: &mut Vec<[f32; W]>, y: &mut Vec<f32>) {
    acc.resize(S * ss.len() * 2, [0.0; W]);
    y.clear();
    y.extend(ss.iter().map(|s| w[OO + s.bucket]));
    for t in 0..S {
        for (n, s) in ss.iter().enumerate() {
            for side in 0..2 {
                let a = &mut acc[(t * ss.len() + n) * 2 + side];
                sums(w, &s.f[side][..s.n], t, a);
                let o: &[f32; W] = w[OW + (s.bucket * 2 + side) * H + t * W..][..W].try_into().unwrap();
                let mut sum = [0f32; 8];
                for k in 0..W {
                    let v = a[k].clamp(0.0, 1.0);
                    sum[k % 8] += v * v * o[k];
                }
                y[n] += sum.iter().sum::<f32>();
            }
        }
    }
}

fn learn(w: &[f32], g: &mut [f32], ss: &[Sample], target: &(impl Fn(&Sample) -> f32), acc: &mut Vec<[f32; W]>, y: &mut Vec<f32>) -> f64 {
    forward(w, ss, acc, y);
    let mut loss = 0f64;
    for (y, s) in y.iter_mut().zip(ss) {
        let (p, t) = (sigmoid(*y), target(s));
        loss += ((p - t) * (p - t)) as f64;
        *y = 2.0 * (p - t) * p * (1.0 - p);
        g[OO + s.bucket] += *y;
    }
    for t in 0..S {
        for (n, s) in ss.iter().enumerate() {
            let d = y[n];
            for side in 0..2 {
                let a = &acc[(t * ss.len() + n) * 2 + side];
                let at = OW + (s.bucket * 2 + side) * H + t * W;
                let o: &[f32; W] = w[at..][..W].try_into().unwrap();
                let go: &mut [f32; W] = (&mut g[at..][..W]).try_into().unwrap();
                let mut back = [0f32; W];
                for k in 0..W {
                    let v = a[k].clamp(0.0, 1.0);
                    go[k] += d * v * v;
                    back[k] = if a[k] > 0.0 && a[k] < 1.0 { d * o[k] * 2.0 * a[k] } else { 0.0 };
                }
                add(&mut g[FB + t * W..][..W], &back);
                let ft = &mut g[t * KB * F * W..][..KB * F * W];
                for &i in &s.f[side][..s.n] {
                    let r: &mut [f32; W] = (&mut ft[i as usize * W..][..W]).try_into().unwrap();
                    for k in 0..W {
                        r[k] += back[k];
                    }
                }
            }
        }
    }
    loss
}

fn merge(all: &[f32], w: &mut [f32]) {
    w.copy_from_slice(&all[..EFF]);
    for t in 0..S {
        for b in 0..KB {
            add(&mut w[(t * KB + b) * F * W..][..F * W], &all[EFF + t * F * W..][..F * W]);
        }
    }
}

fn write_net(w: &[f32], path: &str) {
    let q = |x: f32, s: f32| ((x * s).round().clamp(-32767.0, 32767.0) as i16).to_le_bytes();
    let mut o = b"EKN1".to_vec();
    o.extend((H as u32).to_le_bytes());
    for i in 0..KB * F {
        for t in 0..S {
            w[(t * KB * F + i) * W..][..W].iter().for_each(|&x| o.extend(q(x, QA)));
        }
    }
    w[FB..OW].iter().for_each(|&x| o.extend(q(x, QA)));
    w[OW..OO].iter().for_each(|&x| o.extend(q(x, QB)));
    w[OO..EFF].iter().for_each(|&x| o.extend(((x * QA * QB).round() as i32).to_le_bytes()));
    std::fs::write(path, o).unwrap();
}

fn floats(v: &[f32]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(v.as_ptr() as *const u8, v.len() * 4) }
}
fn floats_mut(v: &mut [f32]) -> &mut [u8] {
    unsafe { std::slice::from_raw_parts_mut(v.as_mut_ptr() as *mut u8, v.len() * 4) }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 7 || a[1] != "train" {
        eprintln!("usage: train <out.nnue> <epochs> <lr> <wdl> <file>...");
        return;
    }
    let env = |k: &str, d: usize| std::env::var(k).ok().and_then(|v| v.trim().parse().ok()).unwrap_or(d);
    let (out, epochs, lr0, lam) = (&a[2], a[3].parse::<usize>().unwrap(), a[4].parse::<f32>().unwrap(), a[5].parse::<f32>().unwrap());
    let (threads, secs, batch) = (env("THREADS", 4), env("SECS", usize::MAX) as u64, env("BATCH", 16384));
    let mut data = Vec::new();
    let sizes: u64 = a[6..].iter().map(|f| std::fs::metadata(f).unwrap().len()).sum();
    data.reserve_exact(sizes as usize + 64);
    for f in &a[6..] {
        let n0 = data.len();
        std::fs::File::open(f).unwrap().read_to_end(&mut data).unwrap();
        data.truncate(n0 + (data.len() - n0) / REC * REC);
    }
    let n = data.len() / REC;
    eprintln!("{n} positions, {H} neurons, {threads} threads");
    let mut order: Vec<u32> = (0..n as u32).collect();
    let mut r = Rng(0x1234_5678_9abc_def1);
    for i in (1..n).rev() {
        order.swap(i, (r.next() % (i as u64 + 1)) as usize);
    }
    let val = order.split_off(n - (n / 100).min(100_000));
    let steps = order.len() / batch;
    let total = steps * epochs;
    let mut p = vec![0f32; ALL];
    for x in &mut p[EFF..] {
        *x = r.gauss() * 0.15;
    }
    for x in &mut p[OW..OO] {
        *x = r.gauss() * (0.5 / H as f32).sqrt();
    }
    let (mut m, mut v) = (vec![0f32; ALL], vec![0f32; ALL]);
    let mut step = 0usize;
    let mut loss = 0f64;
    let state = std::env::var("STATE").unwrap_or_else(|_| format!("{out}.state"));
    if let Ok(mut f) = std::fs::File::open(&state) {
        let mut h = [0u8; 16];
        f.read_exact(&mut h).unwrap();
        step = u64::from_le_bytes(h[..8].try_into().unwrap()) as usize;
        loss = f64::from_le_bytes(h[8..].try_into().unwrap());
        for x in [&mut p, &mut m, &mut v] {
            f.read_exact(floats_mut(x)).unwrap();
        }
        eprintln!("carrying on at step {step} of {total}");
        if step >= total {
            return;
        }
    } else if let Ok(f) = std::env::var("INIT") {
        let mut f = std::fs::File::open(f).unwrap();
        f.read_exact(&mut [0u8; 16]).unwrap();
        f.read_exact(floats_mut(&mut p)).unwrap();
        eprintln!("starting from an earlier network");
    }
    let save = |p: &[f32], m: &[f32], v: &[f32], step: usize, loss: f64| {
        let tmp = format!("{state}.tmp");
        let mut f = std::io::BufWriter::new(std::fs::File::create(&tmp).unwrap());
        f.write_all(&(step as u64).to_le_bytes()).unwrap();
        f.write_all(&loss.to_le_bytes()).unwrap();
        for x in [p, m, v] {
            f.write_all(floats(x)).unwrap();
        }
        f.flush().unwrap();
        drop(f);
        std::fs::rename(&tmp, &state).unwrap();
    };
    let target = |s: &Sample| (1.0 - lam) * sigmoid(s.score / SCALE) + lam * s.wdl;
    let mut w = vec![0f32; EFF];
    merge(&p, &mut w);
    let mut gs: Vec<Vec<f32>> = (0..threads).map(|_| vec![0f32; EFF]).collect();
    let mut sum = vec![0f32; ALL];
    let start = Instant::now();
    let mut said = Instant::now();
    let mut saved = Instant::now();
    for epoch in step / steps..epochs {
        // the order of an epoch depends on its number alone, so a run can stop and carry on
        let mut r = Rng(0x9E37_79B9_7F4A_7C15u64.wrapping_mul(epoch as u64 + 1) | 1);
        order.sort_unstable();
        for i in (1..order.len()).rev() {
            order.swap(i, (r.next() % (i as u64 + 1)) as usize);
        }
        for b in step % steps..steps {
            if start.elapsed().as_secs() >= secs {
                save(&p, &m, &v, step, loss);
                eprintln!("stopped at step {step} of {total}");
                return;
            }
            if saved.elapsed().as_secs() > 300 {
                save(&p, &m, &v, step, loss);
                saved = Instant::now();
            }
            if said.elapsed().as_secs() > 60 {
                eprintln!("step {step} of {total}, {:.0}s", start.elapsed().as_secs_f32());
                said = Instant::now();
            }
            let idx = &order[b * batch..(b + 1) * batch];
            let part = batch.div_ceil(threads);
            loss += std::thread::scope(|sc| {
                let hs: Vec<_> = gs.iter_mut().zip(idx.chunks(part)).map(|(g, idx)| {
                    let (w, data, target) = (&w, &data, &target);
                    sc.spawn(move || {
                        g.fill(0.0);
                        let (mut acc, mut y) = (Vec::new(), Vec::new());
                        idx.chunks(1024).map(|c| {
                            let ss: Vec<Sample> = c.iter().map(|&k| decode(&data[k as usize * REC..][..REC])).collect();
                            learn(w, g, &ss, target, &mut acc, &mut y)
                        }).sum::<f64>()
                    })
                }).collect();
                hs.into_iter().map(|h| h.join().unwrap()).sum::<f64>()
            });
            step += 1;
            // Adam, each thread a slice of the weights; the shared part of the inputs gets the
            // sum of the king buckets' gradients
            let lr = lr0 * (0.005 + 0.995 * 0.5 * (1.0 + (std::f32::consts::PI * step as f32 / total as f32).cos())) * (step as f32 / 500.0).min(1.0);
            let (b1, b2) = (0.9f32, 0.999f32);
            let (c1, c2) = (1.0 - b1.powi(step as i32), 1.0 - b2.powi(step as i32));
            // sum the threads' gradients into the first, then into `sum`
            let sl = EFF.div_ceil(threads);
            std::thread::scope(|sc| {
                let gs = &gs;
                for (t, out) in sum[..EFF].chunks_mut(sl).enumerate() {
                    sc.spawn(move || {
                        for (c, out) in out.chunks_mut(2048).enumerate() {
                            let at = t * sl + c * 2048;
                            out.fill(0.0);
                            gs.iter().for_each(|g| add(out, &g[at..at + out.len()]));
                        }
                    });
                }
            });
            let (own, shared) = sum.split_at_mut(EFF);
            shared.fill(0.0);
            for t in 0..S {
                for b in 0..KB {
                    add(&mut shared[t * F * W..][..F * W], &own[(t * KB + b) * F * W..][..F * W]);
                }
            }
            let sl = ALL.div_ceil(threads);
            std::thread::scope(|sc| {
                for (((p, m), v), g) in p.chunks_mut(sl).zip(m.chunks_mut(sl)).zip(v.chunks_mut(sl)).zip(sum.chunks(sl)) {
                    sc.spawn(move || {
                        let sc = 1.0 / batch as f32;
                        for (((p, m), v), g) in p.iter_mut().zip(m).zip(v).zip(g) {
                            let x = *g * sc;
                            *m = b1 * *m + (1.0 - b1) * x;
                            *v = b2 * *v + (1.0 - b2) * x * x;
                            *p = (*p - lr * (*m / c1) / ((*v / c2).sqrt() + 1e-8)).clamp(-CLIP, CLIP);
                        }
                    });
                }
            });
            merge(&p, &mut w);
        }
        let vl = std::thread::scope(|sc| {
            let hs: Vec<_> = val.chunks(val.len().div_ceil(threads)).map(|idx| {
                let (w, data, target) = (&w, &data, &target);
                sc.spawn(move || {
                    let (mut acc, mut y) = (Vec::new(), Vec::new());
                    idx.chunks(1024).map(|c| {
                        let ss: Vec<Sample> = c.iter().map(|&k| decode(&data[k as usize * REC..][..REC])).collect();
                        forward(w, &ss, &mut acc, &mut y);
                        ss.iter().zip(&y).map(|(s, y)| ((sigmoid(*y) - target(s)) as f64).powi(2)).sum::<f64>()
                    }).sum::<f64>()
                })
            }).collect();
            hs.into_iter().map(|h| h.join().unwrap()).sum::<f64>()
        });
        eprintln!("epoch {:>3}  train {:.6}  val {:.6}  {:.0}s", epoch + 1, loss / (steps * batch) as f64, vl / val.len() as f64, start.elapsed().as_secs_f64());
        loss = 0.0;
        write_net(&w, out);
        save(&p, &m, &v, step, 0.0);
    }
    eprintln!("training finished");
}
