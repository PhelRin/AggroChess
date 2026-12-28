//! AggroChess Engine Killer: UCI front end.

mod nnue;
mod rules;
mod search;
mod selfplay;
mod tt;
#[cfg(test)]
mod tests;

use cozy_chess::*;
use search::*;
use std::io::BufRead;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;
use std::time::{Duration, Instant};

const NAME: &str = concat!("AggroChess Engine Killer ", env!("CARGO_PKG_VERSION"));

struct Engine {
    sh: Arc<Shared>,
    pool: Vec<Searcher>,
    board: Board,
    game: Vec<u64>,
    /// White's lead in points before every move of the game, and now
    pts: Vec<i32>,
    /// what this engine thought of the position when it made its move, by ply
    said: Vec<Option<i32>>,
    k: [i32; KN],
    overhead: u64,
    chess960: bool,
}

impl Engine {
    fn new() -> Engine {
        let mut e = Engine { sh: Arc::new(shared(16)), pool: Vec::new(), board: Board::default(), game: Vec::new(), pts: vec![0], said: Vec::new(), k: DEFAULTS, overhead: 20, chess960: false };
        e.threads(1);
        e
    }

    fn threads(&mut self, n: usize) {
        self.pool = (0..n).map(|i| Searcher::new(self.sh.clone(), i == 0)).collect();
        self.pool.iter_mut().for_each(|p| p.k = self.k);
    }

    fn position(&mut self, w: &[&str]) {
        let at = w.iter().position(|x| *x == "moves").unwrap_or(w.len());
        let b = if w.first() == Some(&"fen") {
            let f = w[1..at].join(" ");
            Board::from_fen(&f, false).or_else(|_| Board::from_fen(&f, true)).unwrap_or_default()
        } else {
            Board::default()
        };
        self.board = b;
        self.game.clear();
        self.pts = vec![points(&self.board)];
        for m in w.iter().skip(at + 1) {
            let Some(m) = read(&self.board, m) else { break };
            self.game.push(self.board.hash());
            self.board.play_unchecked(m);
            self.pts.push(points(&self.board));
            if self.board.halfmove_clock() == 0 {
                self.game.clear();
            }
        }
    }

    /// Does this move's search want a sacrifice? Until the game has had a real one.
    fn taste(&self) -> Taste {
        let black = self.board.side_to_move() == Color::Black;
        let own: Vec<i32> = self.pts.iter().map(|p| if black { -p } else { *p }).collect();
        let now = own.len() - 1;
        let base = |k: usize| if k >= 2 { own[k].min(own[k - 2]) } else { own[k] };
        let (hungry, at) = match sacrifice(&own, &self.said) {
            None => (base(now) >= -1, now),
            Some((k, false)) => (false, k), // made, not yet proven: keep liking it
            Some((_, true)) => return Taste::default(),
        };
        // a little in a level game, more the better things stand
        let last = self.said.iter().rev().take(3).find_map(|x| *x).unwrap_or(0).clamp(0, 600);
        // early sacrifices turned out to be dear, late ones nearly free: the appetite comes with
        // the moves
        let late = (self.board.fullmove_number() as i32 - 12).clamp(0, 20);
        let share = self.k[54] + (self.k[55] - self.k[54]) * late / 20;
        let price = self.k[56] + (100 - self.k[56]) * late / 20;
        let bonus = if base(at) >= -1 { self.k[52] * share / 100 + self.k[49] * last / 600 } else { 0 };
        Taste { hungry: hungry && self.k[47] > 0, black, base: base(at), bonus, price }
    }

    fn limits(&self, w: &[&str]) -> Limits {
        let get = |k: &str| w.iter().position(|x| *x == k).and_then(|i| w.get(i + 1)).and_then(|x| x.parse::<i64>().ok());
        let mut l = Limits { start: Some(Instant::now()), ..Default::default() };
        l.depth = get("depth").map(|x| x as i32);
        l.nodes = get("nodes").map(|x| x as u64);
        let ms = |x: f64| Duration::from_micros((x.max(1.0) * 1000.0) as u64);
        let (t, i) = if self.board.side_to_move() == Color::White { ("wtime", "winc") } else { ("btime", "binc") };
        if let Some(t) = get("movetime") {
            let x = ms((t - self.overhead as i64) as f64);
            l.time = Some((x * 100, x));
        } else if let Some(t) = get(t) {
            let inc = get(i).unwrap_or(0) as f64;
            let t = (t as f64 - self.overhead as f64).max(1.0);
            let left = get("movestogo").map_or(24.0, |m| (m as f64 + 2.0).min(24.0));
            let aim = ((t / left + inc * 0.75) * self.k[53] as f64 / 100.0).min(t * 0.7);
            l.time = Some((ms(aim), ms((aim * 4.0).min(t * 0.55).max(aim.min(t * 0.8)))));
        }
        l
    }

    fn go(&mut self, l: Limits, say: bool) -> Found {
        let taste = self.taste();
        self.sh.nodes.store(0, Relaxed);
        self.sh.tt.next_search();
        let (b, g) = (&self.board, &self.game);
        let c960 = self.chess960;
        let sh = &self.sh;
        std::thread::scope(|s| {
            let (first, rest) = self.pool.split_first_mut().unwrap();
            for h in rest {
                let l = Limits { depth: l.depth, ..Default::default() };
                h.chess960 = c960;
                std::thread::Builder::new().stack_size(64 << 20).spawn_scoped(s, move || h.go(b, g, l, Taste::default(), false)).unwrap();
            }
            first.chess960 = c960;
            let f = std::thread::Builder::new().stack_size(64 << 20).spawn_scoped(s, move || {
                let f = first.think(b, g, l, taste, say);
                sh.stop.store(true, Relaxed);
                f
            }).unwrap();
            f.join().unwrap()
        })
    }
}

/// The first real sacrifice of the side to move: two points or more given up (the exchange, two
/// pawns, a piece for a pawn) and still missing at its next three turns, by a side that was not
/// behind and that still liked its position after the capture. `own` is its lead in points before
/// every move of the game, now included. Returns the ply and whether the three turns have passed.
fn sacrifice(own: &[i32], said: &[Option<i32>]) -> Option<(usize, bool)> {
    let now = own.len() - 1;
    let mut k = now % 2;
    while k + 2 <= now {
        let base = if k >= 2 { own[k].min(own[k - 2]) } else { own[k] };
        let lasts = base >= -1 && [k + 2, k + 4, k + 6].iter().filter_map(|&j| own.get(j)).all(|x| x - base <= -2);
        let at = |j: usize| said.get(j).copied().flatten();
        let meant = match (at(k), if k >= 2 { at(k - 2) } else { None }) {
            (Some(a), Some(z)) => a >= 200 || a >= z.min(800) - 100,
            _ => true,
        };
        if lasts && meant {
            return Some((k, k + 6 <= now));
        }
        k += 2;
    }
    None
}

fn shared(mb: usize) -> Shared {
    Shared { tt: tt::Table::new(mb), stop: Default::default(), nodes: 0.into() }
}

fn read(b: &Board, s: &str) -> Option<Move> {
    let mut m: Move = s.parse().ok()?;
    if b.is_legal(m) && !(b.piece_on(m.from) == Some(Piece::King) && (m.from.file() as i32 - m.to.file() as i32).abs() == 2) {
        return Some(m);
    }
    // e1g1 for castling
    if b.piece_on(m.from) == Some(Piece::King) {
        let r = b.castle_rights(b.side_to_move());
        let f = if m.to.file() > m.from.file() { r.short } else { r.long }?;
        m.to = Square::new(f, m.from.rank());
    }
    b.is_legal(m).then_some(m)
}

const BENCH: [&str; 12] = [
    "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1",
    "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 10",
    "8/2p5/3p4/KP5r/1R3p1k/8/4P1P1/8 w - - 0 11",
    "4rrk1/pp1n3p/3q2pQ/2p1pb2/2PP4/2P3N1/P2B2PP/4RRK1 b - - 7 19",
    "r3r1k1/2p2ppp/p1p1bn2/8/1q2P3/2NPQN2/PPP3PP/R4RK1 b - - 2 15",
    "r1bbk1nr/pp3p1p/2n5/1N4p1/2Np1B2/8/PPP2PPP/2KR1B1R w kq - 0 13",
    "4r1k1/r1q2ppp/ppp2n2/4P3/5Rb1/1N1BQ3/PPP3PP/R5K1 w - - 1 17",
    "3r1rk1/p5pp/bpp1pp2/8/q1PP1P2/b3P3/P2NQRPP/1R2B1K1 b - - 6 22",
    "6k1/6p1/6Pp/ppp5/3pn2P/1P3K2/1PP2P2/3N4 b - - 0 1",
    "3b4/5kp1/1p1p1p1p/pP1PpP1P/P1P1P3/3KN3/8/8 w - - 0 1",
    "8/8/8/8/5kp1/P7/8/1K1N4 w - - 0 1",
    "2r2rk1/1bpR1p2/1pq1pQp1/p3P2p/P1PR3P/5N2/2P2PPK/8 w - - 0 31",
];

fn bench(e: &mut Engine, depth: i32) {
    let t = Instant::now();
    let mut n = 0;
    for f in BENCH {
        e.sh.tt.clear();
        e.pool[0].new_game();
        e.board = Board::from_fen(f, false).unwrap();
        e.game.clear();
        e.sh.stop.store(false, Relaxed);
        e.go(Limits { depth: Some(depth), ..Default::default() }, false);
        n += e.sh.nodes.load(Relaxed);
    }
    println!("{n} nodes {} nps", (n as f64 / t.elapsed().as_secs_f64()) as u64);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut e = Engine::new();
    if args.get(1).is_some_and(|a| a == "bench") {
        return bench(&mut e, args.get(2).and_then(|d| d.parse().ok()).unwrap_or(13));
    }
    if args.get(1).is_some_and(|a| a == "datagen") {
        return selfplay::datagen(&args[2..]);
    }
    if args.get(1).is_some_and(|a| a == "spsa") {
        return selfplay::spsa(&args[2..]);
    }
    // reading goes on while a search runs, so "stop" gets through
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    let stop = e.sh.stop.clone();
    std::thread::spawn(move || {
        for l in std::io::stdin().lock().lines() {
            let Ok(l) = l else { break };
            let c = l.trim();
            // set here, in the order they were sent: a stop right behind its go must not get lost
            if c == "stop" || c == "quit" {
                stop.store(true, Relaxed);
            } else if c.starts_with("go") {
                stop.store(false, Relaxed);
            }
            let quit = c == "quit";
            if tx.send(l).is_err() || quit {
                break;
            }
        }
    });
    let dev = std::env::var("KILLER_DEV").is_ok();
    while let Ok(l) = rx.recv() {
        let w: Vec<&str> = l.split_whitespace().collect();
        match w.first().copied() {
            Some("uci") => {
                println!("id name {NAME}\nid author PhelRin");
                println!("option name Hash type spin default 16 min 1 max 65536");
                println!("option name Threads type spin default 1 min 1 max 256");
                println!("option name Move Overhead type spin default 20 min 0 max 5000");
                println!("option name UCI_Chess960 type check default false");
                if dev {
                    for (i, x) in e.pool[0].k.iter().enumerate() {
                        println!("option name x{i} type spin default {} min -100000 max 100000", x);
                    }
                }
                println!("uciok");
            }
            Some("isready") => println!("readyok"),
            Some("setoption") => {
                let v = w.iter().position(|x| *x == "value").unwrap_or(w.len());
                let name = w[2.min(v)..v].join(" ").to_lowercase();
                let val = w.get(v + 1).copied().unwrap_or("");
                match name.as_str() {
                    "hash" => {
                        if let Ok(mb) = val.parse() {
                            let n = e.pool.len();
                            e.pool.clear();
                            e.sh = Arc::new(Shared { stop: e.sh.stop.clone(), ..shared(mb) });
                            e.threads(n);
                        }
                    }
                    "threads" => {
                        if let Ok(n) = val.parse::<usize>() {
                            e.threads(n.clamp(1, 256));
                        }
                    }
                    "move overhead" => e.overhead = val.parse().unwrap_or(20),
                    "uci_chess960" => e.chess960 = val == "true",
                    _ => {
                        if let Some(i) = name.strip_prefix('x').and_then(|x| x.parse::<usize>().ok()).filter(|i| *i < KN) {
                            e.k[i] = val.parse().unwrap_or(0);
                            let k = e.k;
                            e.pool.iter_mut().for_each(|p| p.k = k);
                        }
                    }
                }
            }
            Some("ucinewgame") => {
                e.sh.tt.clear();
                e.pool.iter_mut().for_each(|p| p.new_game());
                e.said.clear();
            }
            Some("position") => e.position(&w[1..]),
            Some("go") => {
                let l = e.limits(&w);
                let f = e.go(l, true);
                let at = e.pts.len() - 1;
                e.said.truncate(at);
                e.said.resize(at, None);
                e.said.push(Some(f.score));
                let m = if f.mv == 0 { "0000".into() } else { show(&e.board, rules::unpack(f.mv), e.chess960) };
                println!("bestmove {m}");
            }
            Some("quit") => break,
            _ => {}
        }
    }
}
