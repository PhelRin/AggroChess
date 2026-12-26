//! referee match <variant> <A> <B> <games> <limit> <openings> <out> [conc] [adj]   spec: name=path[,Opt=val]...[,ENV:K=V]
//! referee open <variant> <engine> <count> <plies> <maxcp> <out> [seed]
//! referee sacs <out files>...
#![allow(dead_code)]
#[path = "../../../src/bb.rs"]
mod bb;
#[path = "../../../src/pos.rs"]
mod pos;
use pos::*;
use std::io::{BufRead, BufReader, Write};
use std::process::*;
use std::sync::{atomic::*, Mutex};
use std::time::Instant;

struct Eng { c: Child, o: BufReader<ChildStdout>, name: String }
impl Eng {
    fn new(spec: &str, v: Variant) -> Eng {
        let (name, rest) = spec.split_once('=').expect("name=path");
        let mut f = rest.split(',');
        let mut cmd = Command::new(f.next().unwrap());
        let mut opts = vec!["Hash=32".to_string(), "Threads=1".into(), format!("UCI_Variant={}", v.uci())];
        for x in f { if let Some(e) = x.strip_prefix("ENV:") { let (k, v) = e.split_once('=').unwrap(); cmd.env(k, v.replace('/', ",").replace('+', "/")); } else { opts.push(x.into()) } }
        let mut c = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().expect("engine");
        let o = BufReader::new(c.stdout.take().unwrap());
        let mut e = Eng { c, o, name: name.into() };
        e.say("uci"); e.until("uciok");
        for x in opts { let (k, v) = x.split_once('=').unwrap(); e.say(&format!("setoption name {k} value {v}")); }
        e.say("isready"); e.until("readyok"); e
    }
    fn say(&mut self, s: &str) { let _ = writeln!(self.c.stdin.as_mut().unwrap(), "{s}"); }
    fn until(&mut self, k: &str) -> (String, i32) {
        let mut sc = 99999; let mut l = String::new();
        loop {
            l.clear();
            if self.o.read_line(&mut l).unwrap_or(0) == 0 { return ("CRASH".into(), sc); }
            if l.starts_with(k) { return (l.trim().into(), sc); }
            if l.starts_with("info") && !l.contains("upperbound") && !l.contains("lowerbound") {
                let t: Vec<&str> = l.split_whitespace().collect();
                if let Some(i) = t.iter().position(|x| *x == "score") { if let Some(n) = t.get(i + 2).and_then(|x| x.parse::<i32>().ok()) {
                    sc = if t[i + 1] == "mate" { if n > 0 { 32000 - n } else { -32000 - n } } else { n.clamp(-20000, 20000) };
                } }
            }
        }
    }
}
impl Drop for Eng { fn drop(&mut self) { self.say("quit"); let t = Instant::now(); while t.elapsed().as_millis() < 300 { if let Ok(Some(_)) = self.c.try_wait() { return; } std::thread::sleep(std::time::Duration::from_millis(5)); } let _ = self.c.kill(); let _ = self.c.wait(); } }

struct Rng(u64);
impl Rng { fn next(&mut self, n: usize) -> usize { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; ((self.0 >> 20) % n as u64) as usize } }

fn open(a: &[String]) {
    let v = Variant::from_name(&a[0]).unwrap(); let n: usize = a[2].parse().unwrap(); let pl: usize = a[3].parse().unwrap(); let mx: i32 = a[4].parse().unwrap();
    let mut r = Rng(a.get(6).map_or(777, |x| x.parse().unwrap()) * 1000003 + 12345 + v as u64); for _ in 0..20 { r.next(2); }
    let mut e = Eng::new(&a[1], v); let mut out = std::fs::File::create(&a[5]).unwrap(); let mut seen = std::collections::HashSet::new(); let mut k = 0;
    while k < n {
        let mut p = Pos::start(v); let mut ms = vec![]; let mut ok = true;
        for _ in 0..pl { let l = p.legal_moves(); if l.is_empty() || p.variant_end().is_some() { ok = false; break; } let m = l[r.next(l.len())]; ms.push(m.to_string()); p = p.make(m); }
        if !ok || p.outcome().is_some() || !seen.insert(p.hash) { continue; }
        let s = ms.join(" "); e.say("ucinewgame"); e.say(&format!("position startpos moves {s}")); e.say("go nodes 30000");
        if e.until("bestmove").1.abs() <= mx { writeln!(out, "{s}").unwrap(); k += 1; }
    }
}

fn play(p0: &Pos, op: &str, e: [&mut Eng; 2], lim: &str, adj: bool) -> (f32, String, Vec<String>, Vec<i32>) {
    let [w, b] = e; let mut e = [w, b];
    let mut p = p0.clone(); let mut ms: Vec<String> = vec![]; let mut hs = vec![]; let mut sc = vec![];
    for m in op.split_whitespace() { let x = p.parse_move(m).expect("opening"); hs.push(p.hash); p = p.make(x); ms.push(m.into()); sc.push(99999); }
    let (mut clock, mut inc) = ([0f64; 2], 0f64);
    if let Some(t) = lim.strip_prefix('t') { let (a, b) = t.split_once('+').unwrap(); clock = [a.parse::<f64>().unwrap() * 1000.0; 2]; inc = b.parse::<f64>().unwrap() * 1000.0; }
    for x in &mut e { x.say("ucinewgame"); x.say("isready"); x.until("readyok"); }
    let mut streak = 0;
    let end = |r: f32, w: &str, ms, sc| (r, w.to_string(), ms, sc);
    loop {
        if let Some(o) = p.outcome() { let r = match o { End::Draw => 0.5, End::Win => 1.0 - p.stm as f32, End::Loss => p.stm as f32 }; return end(r, "rules", ms, sc); }
        if p.half >= 100 { return end(0.5, "fifty", ms, sc); }
        if hs.iter().filter(|h| **h == p.hash).count() >= 2 { return end(0.5, "rep", ms, sc); }
        if ms.len() >= 500 { return end(0.5, "long", ms, sc); }
        let s = p.stm;
        e[s].say(&format!("position startpos moves {}", ms.join(" ")));
        let go = match &lim[..1] { "n" => format!("go nodes {}", &lim[1..]), "m" => format!("go movetime {}", &lim[1..]), _ => format!("go wtime {} btime {} winc {inc} binc {inc}", clock[0] as i64, clock[1] as i64) };
        let t0 = Instant::now();
        e[s].say(&go); let (bm, x) = e[s].until("bestmove"); let dt = t0.elapsed().as_secs_f64() * 1000.0;
        if inc > 0.0 { clock[s] -= dt; if clock[s] < 0.0 { return end(s as f32, "TIME", ms, sc); } clock[s] += inc; }
        let m = bm.split_whitespace().nth(1).unwrap_or("0000").to_string();
        let Some(mv) = p.parse_move(&m) else { eprintln!("ILLEGAL {} {} {}", e[s].name, p.fen(), bm); return end(s as f32, "ILLEGAL", ms, sc); };
        hs.push(p.hash); p = p.make(mv); ms.push(mv.to_string()); sc.push(x);
        if adj { let n = sc.len(); if n > 1 && sc[n - 1] != 99999 && sc[n - 2] != 99999 && sc[n - 1].abs().min(sc[n - 2].abs()) > 1200 && (sc[n - 1] > 0) != (sc[n - 2] > 0) { streak += 1 } else { streak = 0 }
            if streak >= 6 { let wwin = (sc[n - 1] > 0) == (s == 0); return end(wwin as i32 as f32, "adj", ms, sc); } }
    }
}

fn elo(s: f64) -> f64 { let s = s.clamp(0.002, 0.998); -400.0 * (1.0 / s - 1.0).log10() }

fn run(a: &[String]) {
    let v = Variant::from_name(&a[0]).unwrap(); let games: usize = a[3].parse().unwrap(); let lim = a[4].clone();
    let ops: Vec<String> = std::fs::read_to_string(&a[5]).unwrap().lines().map(|x| x.to_string()).collect();
    let conc: usize = a.get(7).map_or(2, |x| x.parse().unwrap()); let adj = a.get(8).is_some_and(|x| x == "adj");
    let off: usize = std::env::var("OFF").ok().map_or(0, |x| x.parse().unwrap());
    let out = Mutex::new(std::fs::File::create(&a[6]).unwrap()); let next = AtomicUsize::new(0); let p0 = Pos::start(v);
    std::thread::scope(|s| { for _ in 0..conc { s.spawn(|| {
        let mut x = Eng::new(&a[1], v); let mut y = Eng::new(&a[2], v);
        loop {
            let g = next.fetch_add(1, Ordering::Relaxed); if g >= games { break; }
            let op = &ops[(g / 2 + off) % ops.len()]; let flip = g % 2 == 1;
            let (r, why, ms, sc) = if flip { play(&p0, op, [&mut y, &mut x], &lim, adj) } else { play(&p0, op, [&mut x, &mut y], &lim, adj) };
            let (w, b) = if flip { (&y.name, &x.name) } else { (&x.name, &y.name) };
            let crash = why == "ILLEGAL" || why == "TIME";
            writeln!(out.lock().unwrap(), "{}|{w}|{b}|{r}|{why}|{}|{}|{}", v.uci(), op.split_whitespace().count(), ms.join(" "), sc.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(" ")).unwrap();
            if crash { x = Eng::new(&a[1], v); y = Eng::new(&a[2], v); }
        }
    }); } });
    sacs(&[a[6].clone()], false);
}

fn vals(v: Variant) -> [f32; 6] { if v == Variant::Crazyhouse { [1.0, 2.2, 2.3, 2.8, 4.8, 0.0] } else { [1.0, 3.0, 3.0, 5.0, 9.0, 0.0] } }
/// Balance for each side; what the other side gained by promoting is left out (nobody gave that up).
fn bal(p: &Pos, promo: [f32; 2]) -> [f32; 2] {
    let w = vals(p.v); let mut m = [0f32; 2];
    for c in 0..2 { for q in 0..5 { m[c] += w[q] * (p.by[c][q].count_ones() as f32 + p.pocket[c][q] as f32); let pr = (p.by[c][q] & p.promoted).count_ones() as f32; if p.v == Variant::Crazyhouse && q > 0 { m[c] -= pr * (w[q] - 1.0); } } }
    [m[0] - m[1] + promo[1], m[1] - m[0] + promo[0]]
}
/// Plies at which side c made a real sacrifice. Its move k counts when
///  - it is two points or more down (P1 N3 B3 R5 Q9; crazyhouse: P1 N2.2 B2.3 R2.8 Q4.8 with hands
///    counted, so that a piece for a pawn is the least that counts) at its next three turns, or
///    until it wins, against the lower balance of before this move and before its previous one
///    (the end of a trade is none);
///  - it was not already behind by half of that (a point; crazyhouse 1.2);
///  - it was meant: its own score did not drop by more than a pawn, or is still two pawns up.
/// The other side's gains from promoting are left out. Antichess has none.
fn scan(v: Variant, start: usize, ms: &[&str], sc: &[i32], c: usize, won: bool) -> Vec<usize> {
    if v == Variant::Antichess { return vec![]; }
    let mut p = Pos::start(v); let mut promo = [0f32; 2]; let mut h = vec![bal(&p, promo)[c]]; let mut t = vec![]; let w = vals(v);
    for m in ms { let x = p.parse_move(m).unwrap(); t.push(p.stm); if let Some(q) = x.promo() { if v != Variant::Crazyhouse && !(v == Variant::Atomic && p.mail[x.to()] != NONE) { promo[p.stm] += w[q] - 1.0; } } p = p.make(x); h.push(bal(&p, promo)[c]); }
    let n = h.len(); let mut out = vec![]; let need = if v == Variant::Crazyhouse { 2.35 } else { 1.99 };
    // scores are as mover saw them; pawns, mates near 90+
    let e = |i: usize| -> Option<f32> { let x = sc[i]; if x == 99999 { None } else if x.abs() > 25000 { Some(90.0 * x.signum() as f32) } else { Some((x as f32 / 100.0).clamp(-90.0, 90.0)) } };
    for k in start.max(2)..n.saturating_sub(2) {
        if t[k] != c { continue; }
        let base = h[k].min(h[k - 2]);
        if base < -need / 2.0 - 0.01 { continue; } // already behind
        if !(k + 7 <= n || won) || !(k + 2..n.min(k + 8)).step_by(2).all(|j| h[j] - base <= -need) { continue; }
        let z = [2usize, 4].iter().filter(|d| k >= **d).find_map(|d| e(k - d));
        if let (Some(a), Some(z)) = (e(k), z) { if a < 2.0 && a < z.min(8.0) - 1.0 { continue; } }
        out.push(k);
    }
    out
}
fn sacs(fs: &[String], show: bool) {
    // name -> [w,d,l, games with, wins with, count, time, illegal]
    let mut keys: Vec<(String, String)> = vec![]; let mut t: std::collections::HashMap<(String, String), [f64; 8]> = Default::default(); let mut pairs: std::collections::HashMap<(String, String), [f64; 2]> = Default::default(); let mut plies = 0; let mut games = 0;
    for f in fs { for l in std::fs::read_to_string(f).unwrap().lines() {
        let x: Vec<&str> = l.split('|').collect(); if x.len() < 8 { continue; }
        let v = Variant::from_name(x[0]).unwrap(); let r: f64 = x[3].parse().unwrap(); let ms: Vec<&str> = x[6].split_whitespace().collect(); let sc: Vec<i32> = x[7].split_whitespace().map(|y| y.parse().unwrap()).collect();
        plies += ms.len(); games += 1;
        for c in 0..2 {
            let s = if c == 0 { r } else { 1.0 - r }; let o = scan(v, x[5].parse().unwrap(), &ms, &sc, c, s == 1.0);
            let k = (x[1 + c].to_string(), format!("{} v {}", v.uci(), x[2 - c])); if !t.contains_key(&k) { keys.push(k.clone()); }
            let e = t.entry(k.clone()).or_default(); e[if s == 1.0 { 0 } else if s == 0.5 { 1 } else { 2 }] += 1.0; e[3] += !o.is_empty() as i32 as f64; e[4] += (!o.is_empty() && s == 1.0) as i32 as f64; e[5] += o.len() as f64;
            if s == 0.0 { e[6] += (x[4] == "TIME") as i32 as f64; e[7] += (x[4] == "ILLEGAL") as i32 as f64; }
            pairs.entry(k).or_default()[0] += s * s;
            if show { println!("{} {} {s} {} sacs {:?}", v.uci(), x[1 + c], x[4], o); }
        }
    } }
    for k in &keys { let e = t[k]; let n = e[0] + e[1] + e[2]; let s = (e[0] + e[1] / 2.0) / n; let se = ((pairs[k][0] / n - s * s).max(1e-9) / n).sqrt();
        println!("{:8} {:28} +{:<3} ={:<3} -{:<3} {:5.1}% Elo {:+4.0} ({:+.0}..{:+.0})  sac {:3.0}% wins {:.0}/{:.0}={:.0}% n/g {:.1}{}{}", k.0, k.1, e[0], e[1], e[2], 100.0 * s, elo(s), elo(s - 1.96 * se), elo(s + 1.96 * se), 100.0 * e[3] / n, e[4], e[0], 100.0 * e[4] / e[0].max(1.0), e[5] / n, if e[6] > 0.0 { format!(" TIMELOSS {}", e[6]) } else { String::new() }, if e[7] > 0.0 { format!(" ILLEGAL {}", e[7]) } else { String::new() }); }
    if fs.len() == 1 { println!("   plies/game {}", plies / games.max(1usize)); }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    match a[1].as_str() { "match" => run(&a[2..]), "open" => open(&a[2..]), "sacs" => sacs(&a[2..], std::env::var("V").is_ok()), _ => panic!() }
}
