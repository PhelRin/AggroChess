//! The UCI side: reads commands, keeps the game, runs searches on their own thread.

use crate::eval::see;
use crate::pos::{Variant::*, *};
use crate::search::*;
use std::io::BufRead;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const NAME: &str = concat!("AggroChess Variants ", env!("CARGO_PKG_VERSION"));

/// Appetite for the next sacrifice: grows until the first one of the game has been played, then
/// a further one has to be nearly sound by itself.
pub fn appetite(p: &Pos, moves: &[(Pos, Move)]) -> Taste {
    if p.v == Antichess || knob(15) != 0 {
        return Taste { bonus: 0, floor: 0 };
    }
    if p.v == Crazyhouse {
        // nearly every crazyhouse game is a sacrificial attack already: a light touch is enough
        return Taste { bonus: 30, floor: -100 };
    }
    let us = p.stm;
    let given = moves.iter().filter(|(q, m)| q.stm == us && see(q, *m) <= -180).count();
    if given > 0 {
        return Taste { bonus: 50, floor: -100 };
    }
    let n = moves.len() as i32 / 2;
    Taste { bonus: (90 + n * 6).min(240), floor: -180 }
}

struct Game {
    v: Variant,
    pos: Pos,
    hashes: Vec<u64>,
    moves: Vec<(Pos, Move)>,
}

pub fn run() {
    let stop = Arc::new(AtomicBool::new(false));
    let halt = Arc::new(AtomicBool::new(false)); // the GUI said stop
    let (mut mb, mut threads, mut overhead) = (64usize, 1usize, 20u64);
    let mut tt = Arc::new(Table::new(mb));
    let build = |tt: &Arc<Table>, n: usize| (0..n).map(|i| Searcher::new(tt.clone(), stop.clone(), i == 0)).collect::<Vec<_>>();
    let pool = Arc::new(Mutex::new(build(&tt, 1)));
    let mut g = Game { v: Crazyhouse, pos: Pos::start(Crazyhouse), hashes: vec![], moves: vec![] };
    let mut job: Option<std::thread::JoinHandle<()>> = None;
    let names: Vec<&str> = VARIANTS.iter().map(|v| v.uci()).collect();
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        let t: Vec<&str> = line.split_whitespace().collect();
        let Some(&cmd) = t.first() else { continue };
        // everything but these waits for (and ends) a running search
        if !matches!(cmd, "isready" | "uci") {
            if let Some(j) = job.take() {
                halt.store(true, Relaxed);
                stop.store(true, Relaxed);
                let _ = j.join();
            }
        }
        match cmd {
            "uci" => {
                println!("id name {NAME}\nid author PhelRin");
                println!("option name Hash type spin default 64 min 1 max 65536");
                println!("option name Threads type spin default 1 min 1 max 256");
                println!("option name Move Overhead type spin default 20 min 0 max 5000");
                println!("option name UCI_Variant type combo default crazyhouse var {}", names.join(" var "));
                println!("uciok");
            }
            "isready" => println!("readyok"),
            "ucinewgame" => {
                tt.clear();
                pool.lock().unwrap().iter_mut().for_each(|s| s.clear());
            }
            "setoption" => {
                let at = t.iter().position(|&x| x == "value").unwrap_or(t.len());
                let name = t[t.len().min(2)..at].join(" ").to_lowercase();
                let val = t.get(at + 1..).map(|x| x.join(" ")).unwrap_or_default();
                match name.as_str() {
                    "hash" | "threads" => {
                        if let Ok(n) = val.parse::<usize>() {
                            if name == "hash" {
                                mb = n.clamp(1, 65536);
                                pool.lock().unwrap().clear();
                                drop(std::mem::replace(&mut tt, Arc::new(Table::new(1)))); // the old one goes first
                                tt = Arc::new(Table::new(mb));
                            } else {
                                threads = n.clamp(1, 256);
                            }
                            *pool.lock().unwrap() = build(&tt, threads);
                        }
                    }
                    "move overhead" => overhead = val.parse().unwrap_or(overhead),
                    "uci_variant" => match Variant::from_name(&val) {
                        Some(v) => {
                            if v != g.v {
                                tt.clear();
                                pool.lock().unwrap().iter_mut().for_each(|s| s.clear());
                            }
                            g = Game { v, pos: Pos::start(v), hashes: vec![], moves: vec![] };
                        }
                        None => println!("info string {val} is not one of: {} (for normal chess and Chess960 use AggroChess)", names.join(" ")),
                    },
                    _ => {}
                }
            }
            "position" => {
                let at = t.iter().position(|&x| x == "moves").unwrap_or(t.len());
                let start = if t.get(1) == Some(&"fen") { Pos::from_fen(g.v, &t[2.min(at)..at].join(" ")) } else { Ok(Pos::start(g.v)) };
                match start {
                    Ok(p) => {
                        g.pos = p;
                        g.hashes.clear();
                        g.moves.clear();
                        for s in t.iter().skip(at + 1) {
                            let Some(m) = g.pos.parse_move(s) else {
                                println!("info string illegal move {s}");
                                break;
                            };
                            g.hashes.push(g.pos.hash);
                            let next = g.pos.make(m);
                            g.moves.push((std::mem::replace(&mut g.pos, next), m));
                        }
                    }
                    Err(e) => println!("info string bad position: {e}"),
                }
            }
            "go" => {
                let num = |k: &str| t.iter().position(|&x| x == k).and_then(|i| t.get(i + 1)).and_then(|x| x.parse::<i64>().ok());
                let mut lim = Limits::default();
                let (time, inc) = if g.pos.stm == 0 { (num("wtime"), num("winc")) } else { (num("btime"), num("binc")) };
                if let Some(d) = num("depth") {
                    lim.depth = d.clamp(1, 100) as i32;
                }
                if let Some(n) = num("nodes") {
                    lim.nodes = n.max(1) as u64;
                }
                let infinite = t.contains(&"infinite");
                if let Some(ms) = num("movetime") {
                    lim.hard = Some(Duration::from_millis((ms.max(1) as u64).saturating_sub(overhead.min(ms.max(1) as u64 / 5)).max(1)));
                } else if let (Some(left), false) = (time, infinite) {
                    let left = (left.max(1) as u64).saturating_sub(overhead).max(1);
                    let inc = inc.unwrap_or(0).max(0) as u64;
                    let n = num("movestogo").map_or(28, |x| x.clamp(1, 28) as u64 + 1);
                    let soft = (left / n + inc * 3 / 4).min(left * 7 / 10).max(1);
                    lim.soft = Some(Duration::from_millis(soft));
                    lim.hard = Some(Duration::from_millis((soft * 3).min(left * 6 / 10).max(1)));
                }
                if let Some(i) = t.iter().position(|&x| x == "searchmoves") {
                    lim.only = t[i + 1..].iter().map_while(|s| g.pos.parse_move(s)).collect();
                }
                let taste = appetite(&g.pos, &g.moves);
                let (p, h, pool, stop2) = (g.pos.clone(), g.hashes.clone(), pool.clone(), halt.clone());
                halt.store(false, Relaxed);
                stop.store(false, Relaxed);
                job = Some(
                    std::thread::Builder::new()
                        .stack_size(64 << 20)
                        .spawn(move || {
                            if p.outcome().is_some() {
                                println!("info string the game is over\nbestmove 0000");
                                return;
                            }
                            let f = go_threads(&mut pool.lock().unwrap(), &p, &h, lim, taste, true);
                            while infinite && !stop2.load(Relaxed) {
                                std::thread::sleep(Duration::from_millis(2));
                            }
                            match f.pv.get(1).filter(|_| f.pv.first() == Some(&f.best)) {
                                Some(r) => println!("bestmove {} ponder {r}", f.best),
                                None => println!("bestmove {}", f.best),
                            }
                        })
                        .unwrap(),
                );
            }
            "stop" => {}
            "d" => println!("{} {}", g.v.uci(), g.pos.fen()),
            "eval" => println!("{} cp for the side to move", crate::eval::evaluate(&g.pos)),
            "quit" => return,
            _ => {}
        }
    }
    // input closed: let a running search finish
    if let Some(j) = job {
        let _ = j.join();
    }
}
