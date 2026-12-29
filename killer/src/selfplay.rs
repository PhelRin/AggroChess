//! Games of the engine against itself: training positions for the network, and tuning of the
//! search's numbers.

use crate::rules::*;
use crate::search::*;
use crate::{sacrifice, shared};
use cozy_chess::*;
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64)
}

fn moves(b: &Board) -> Vec<Move> {
    let mut l = Vec::new();
    b.generate_moves(|m| {
        l.extend(m);
        false
    });
    l
}

fn opening(r: &mut Rng) -> Option<(Board, Vec<u64>)> {
    let mut b = Board::default();
    let mut h = Vec::new();
    for _ in 0..8 + r.below(2) {
        let l = moves(&b);
        if l.is_empty() {
            return None;
        }
        h.push(b.hash());
        b.play_unchecked(l[r.below(l.len())]);
    }
    (b.status() == GameStatus::Ongoing).then_some((b, h))
}

/// 32 bytes: occupied squares u64, pieces 4 bits each (colour << 3 | piece), White's score i16,
/// result u8 (0 Black won, 1 draw, 2 White won), side to move u8, 4 unused.
fn record(b: &Board, score: i32) -> [u8; 32] {
    let mut o = [0u8; 32];
    o[..8].copy_from_slice(&b.occupied().0.to_le_bytes());
    for (i, s) in b.occupied().into_iter().enumerate() {
        let n = (b.color_on(s).unwrap() as u8) << 3 | b.piece_on(s).unwrap() as u8;
        o[8 + i / 2] |= n << (4 * (i % 2));
    }
    o[24..26].copy_from_slice(&(score as i16).to_le_bytes());
    o[27] = b.side_to_move() as u8;
    o
}

fn over(b: &Board, h: &[u64]) -> bool {
    let n = b.halfmove_clock() as usize;
    n >= 100 || h.iter().rev().take(n).filter(|x| **x == b.hash()).count() >= 2 || b.occupied().len() <= 3 && (b.pieces(Piece::Pawn) | b.pieces(Piece::Rook) | b.pieces(Piece::Queen)).is_empty()
}

/// datagen <out-prefix> <threads> <positions> [soft nodes] : adds to <prefix>_<n>.bin.
/// In four games of ten the side to move now and then plays the move of a search that likes
/// sacrifices, so the network sees plenty of them; what is written down is always the sober
/// search's score and how the game went on to end.
pub fn datagen(a: &[String]) {
    let (pre, threads, goal) = (&a[0], a[1].parse::<usize>().unwrap(), a[2].parse::<u64>().unwrap());
    let soft: u64 = a.get(3).and_then(|x| x.parse().ok()).unwrap_or(6000);
    let (done, games) = (AtomicU64::new(0), AtomicU64::new(0));
    let t0 = std::time::Instant::now();
    std::thread::scope(|sc| {
        for t in 0..threads {
            let (done, games) = (&done, &games);
            std::thread::Builder::new().stack_size(64 << 20).spawn_scoped(sc, move || {
                let path = format!("{pre}_{t}.bin");
                // a run that was cut off may have left half a record
                if let Ok(m) = std::fs::metadata(&path) {
                    if let Ok(f) = std::fs::OpenOptions::new().write(true).open(&path) {
                        let _ = f.set_len(m.len() / 32 * 32);
                    }
                }
                let mut f = std::io::BufWriter::with_capacity(1 << 16, std::fs::OpenOptions::new().create(true).append(true).open(&path).unwrap());
                let mut r = Rng(now() ^ (t as u64 + 1).wrapping_mul(0x9E3779B97F4A7C15) | 1);
                let sh = Arc::new(shared(16));
                let mut e = Searcher::new(sh.clone(), true);
                let lim = Limits { nodes: Some(soft * 8), soft_nodes: Some(soft), ..Default::default() };
                while done.load(Relaxed) < goal {
                    let Some((mut b, mut h)) = opening(&mut r) else { continue };
                    sh.tt.clear();
                    e.new_game();
                    let run = |e: &mut Searcher, b: &Board, h: &[u64], t: Taste| {
                        sh.stop.store(false, Relaxed);
                        sh.tt.next_search();
                        let n = b.halfmove_clock() as usize;
                        e.go(b, &h[h.len() - n.min(h.len())..], lim.clone(), t, false)
                    };
                    if run(&mut e, &b, &h, Taste::default()).score.abs() > 350 {
                        continue;
                    }
                    let brave = r.below(10) < 4;
                    let mut out: Vec<[u8; 32]> = Vec::new();
                    let mut pts = vec![points(&b)];
                    let (mut res, mut won, mut flat) = (1u8, 0i32, 0);
                    for ply in 0.. {
                        let l = moves(&b);
                        if l.is_empty() {
                            res = if b.checkers().is_empty() { 1 } else if b.side_to_move() == Color::White { 0 } else { 2 };
                            break;
                        }
                        if ply > 0 && over(&b, &h) || ply > 400 {
                            break;
                        }
                        let f = run(&mut e, &b, &h, Taste::default());
                        let black = b.side_to_move() == Color::Black;
                        let white = if black { -f.score } else { f.score };
                        let mut m = unpack(f.mv);
                        if b.checkers().is_empty() && !is_noisy(&b, m) && m.promotion.is_none() && f.score.abs() < crate::tt::WON {
                            out.push(record(&b, white));
                        }
                        if white.abs() > 2000 {
                            won += white.signum();
                            if won.abs() >= 6 {
                                res = if won > 0 { 2 } else { 0 };
                                break;
                            }
                        } else {
                            won = 0;
                        }
                        flat = if ply > 80 && white.abs() < 8 { flat + 1 } else { 0 };
                        if flat >= 12 {
                            break;
                        }
                        if brave && f.score.abs() < 500 && r.below(3) == 0 {
                            let own: Vec<i32> = pts.iter().map(|p| if black { -p } else { *p }).collect();
                            if sacrifice(&own, &[]).is_none() && own[own.len() - 1] >= -1 {
                                let t = Taste { hungry: false, black, base: own[own.len() - 1], bonus: 40 + r.below(100) as i32, price: 0 };
                                m = unpack(run(&mut e, &b, &h, t).mv);
                            }
                        }
                        h.push(b.hash());
                        b.play_unchecked(m);
                        pts.push(points(&b));
                    }
                    for x in &mut out {
                        x[26] = res;
                        f.write_all(x).unwrap();
                    }
                    f.flush().unwrap();
                    let n = done.fetch_add(out.len() as u64, Relaxed) + out.len() as u64;
                    let g = games.fetch_add(1, Relaxed) + 1;
                    if g % 100 == 0 {
                        eprintln!("{n} positions, {g} games, {:.0} pos/s", n as f64 / t0.elapsed().as_secs_f64());
                    }
                }
            }).unwrap();
        }
    });
}

/// spsa <state file> <threads> <pairs> [soft nodes] : tunes the numbers of DEFAULTS by playing
/// pairs of games between two nearby settings. Stops and carries on through the state file.
pub fn spsa(a: &[String]) {
    let (path, threads, goal) = (a[0].clone(), a[1].parse::<usize>().unwrap(), a[2].parse::<f64>().unwrap());
    let soft: u64 = a.get(3).and_then(|x| x.parse().ok()).unwrap_or(8000);
    const FIXED: [usize; 20] = [2, 14, 43, 44, 46, 47, 48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 8, 9];
    let tuned: Vec<usize> = (0..KN).filter(|i| !FIXED.contains(i)).collect();
    let mut th: Vec<f64> = DEFAULTS.iter().map(|x| *x as f64).collect();
    let mut n0 = 0u64;
    if let Ok(t) = std::fs::read_to_string(&path) {
        let v: Vec<f64> = t.split_whitespace().filter_map(|x| x.parse().ok()).collect();
        if v.len() == KN + 1 {
            n0 = v[0] as u64;
            th = v[1..].to_vec();
        }
    }
    let st = Mutex::new((n0, th, [0u64; 3]));
    let t0 = std::time::Instant::now();
    std::thread::scope(|sc| {
        for t in 0..threads {
            let (st, tuned, path) = (&st, &tuned, &path);
            std::thread::Builder::new().stack_size(64 << 20).spawn_scoped(sc, move || {
                let mut r = Rng(now() ^ (t as u64 + 1).wrapping_mul(0x9E3779B97F4A7C15) | 1);
                let sh = [Arc::new(shared(8)), Arc::new(shared(8))];
                let mut e = [Searcher::new(sh[0].clone(), true), Searcher::new(sh[1].clone(), true)];
                let lim = Limits { nodes: Some(soft * 6), soft_nodes: Some(soft), ..Default::default() };
                loop {
                    let (n, th) = {
                        let s = st.lock().unwrap();
                        (s.0 as f64, s.1.clone())
                    };
                    if n >= goal {
                        break;
                    }
                    let Some((b0, h0)) = opening(&mut r) else { continue };
                    e[0].k = DEFAULTS;
                    let c = |i: usize| (DEFAULTS[i].abs() as f64 * 0.12).max(1.5) * ((goal * 0.1 + goal) / (goal * 0.1 + n)).powf(0.101) / 1.27;
                    let mut d = [0f64; KN];
                    for &i in tuned {
                        d[i] = if r.next() & 64 == 0 { 1.0 } else { -1.0 };
                        for (e, sg) in e.iter_mut().zip([1.0, -1.0]) {
                            let x = th[i] + sg * d[i] * c(i);
                            // rounded at random, so small steps count too
                            e.k[i] = (x + (r.below(1000) as f64) / 1000.0).floor() as i32;
                        }
                    }
                    let mut sum = 0.0;
                    let mut skip = false;
                    for g in 0..2 {
                        let (mut b, mut h) = (b0.clone(), h0.clone());
                        for i in 0..2 {
                            sh[i].tt.clear();
                            e[i].new_game();
                        }
                        let (mut won, mut flat) = (0i32, 0);
                        let mut res = 0.0; // White's
                        for ply in 0.. {
                            let l = moves(&b);
                            if l.is_empty() {
                                res = if b.checkers().is_empty() { 0.0 } else if b.side_to_move() == Color::White { -1.0 } else { 1.0 };
                                break;
                            }
                            if ply > 0 && over(&b, &h) || ply > 300 {
                                break;
                            }
                            let black = b.side_to_move() == Color::Black;
                            let who = black as usize ^ g;
                            sh[who].stop.store(false, Relaxed);
                            sh[who].tt.next_search();
                            let n = b.halfmove_clock() as usize;
                            let f = e[who].go(&b, &h[h.len() - n.min(h.len())..], lim.clone(), Taste::default(), false);
                            let white = if black { -f.score } else { f.score };
                            if ply == 0 && white.abs() > 250 {
                                skip = true;
                                break;
                            }
                            won = if white.abs() > 700 { won + white.signum() } else { 0 };
                            if won.abs() >= 5 {
                                res = won.signum() as f64;
                                break;
                            }
                            flat = if ply > 60 && white.abs() < 12 { flat + 1 } else { 0 };
                            if flat >= 10 {
                                break;
                            }
                            h.push(b.hash());
                            b.play_unchecked(unpack(f.mv));
                        }
                        if skip {
                            break;
                        }
                        sum += if g == 0 { res } else { -res };
                    }
                    if skip {
                        continue;
                    }
                    let mut s = st.lock().unwrap();
                    s.0 += 1;
                    s.2[(sum.signum() as i32 * (sum != 0.0) as i32 + 1) as usize] += 1;
                    // the step shrinks as the run goes on
                    let a = 0.015 * ((goal * 0.1 + goal) / (goal * 0.1 + s.0 as f64)).powf(0.602) / 4.4;
                    for &i in tuned {
                        s.1[i] += a * c(i) * sum * d[i];
                    }
                    if s.0 % 64 == 0 {
                        let v: Vec<String> = s.1.iter().map(|x| format!("{x:.2}")).collect();
                        let _ = std::fs::write(path, format!("{}\n{}\n", s.0, v.join(" ")));
                    }
                    if s.0 % 256 == 0 {
                        let v: Vec<String> = s.1.iter().map(|x| format!("{x:.0}")).collect();
                        eprintln!("{} pairs {:.0}s {:?}: {}", s.0, t0.elapsed().as_secs_f64(), s.2, v.join(","));
                    }
                }
            }).unwrap();
        }
    });
}
