//! Drives the finished program over UCI.
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdout, Command, Stdio};

struct Uci(Child, BufReader<ChildStdout>);
impl Uci {
    fn new(variant: &str) -> Uci {
        let mut c = Command::new(env!("CARGO_BIN_EXE_aggro_variants")).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let o = BufReader::new(c.stdout.take().unwrap());
        let mut u = Uci(c, o);
        u.say("uci");
        u.until("uciok");
        u.say(&format!("setoption name UCI_Variant value {variant}"));
        u.say("isready");
        u.until("readyok");
        u
    }
    fn say(&mut self, s: &str) {
        writeln!(self.0.stdin.as_mut().unwrap(), "{s}").unwrap();
    }
    fn until(&mut self, k: &str) -> Vec<String> {
        let mut all = vec![];
        loop {
            let mut l = String::new();
            assert!(self.1.read_line(&mut l).unwrap() > 0, "engine closed; last lines {all:?}");
            all.push(l.trim().to_string());
            if l.starts_with(k) {
                return all;
            }
        }
    }
    fn best(&mut self, pos: &str, go: &str) -> (String, String) {
        self.say(&format!("position {pos}"));
        self.say(&format!("go {go}"));
        let l = self.until("bestmove");
        let info = l.iter().rev().find(|x| x.contains(" score ")).cloned().unwrap_or_default();
        (l.last().unwrap().split_whitespace().nth(1).unwrap().to_string(), info)
    }
}
impl Drop for Uci {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

const ALL: [&str; 7] = ["crazyhouse", "atomic", "antichess", "horde", "kingofthehill", "3check", "racingkings"];

/// Every variant's own way of winning, in one move.
#[test]
fn wins_in_one() {
    for (v, fen, want) in [
        ("atomic", "rnbqkbnr/pppp1ppp/8/4p2Q/4P3/8/PPPP1PPP/RNB1KBNR w KQkq - 0 3", vec!["h5f7"]),
        ("kingofthehill", "r1bqk2r/pppp1ppp/8/8/8/4K3/PPP2PPP/RNBQ1BNR w kq - 0 9", vec!["e3d4", "e3e4"]),
        ("3check", "4k3/8/8/8/8/8/4P3/R3K3 w - - 1+3 0 1", vec!["a1a8"]),
        ("racingkings", "8/4K3/8/8/k7/8/8/8 w - - 0 1", vec!["e7d8", "e7e8", "e7f8"]),
        ("crazyhouse", "6k1/5ppp/8/8/8/8/8/6K1[R] w - - 0 1", vec!["R@a8", "R@b8", "R@c8", "R@d8", "R@e8"]),
        ("antichess", "8/8/8/8/8/2p5/1P6/8 w - - 0 1", vec!["b2c3"]),
    ] {
        let mut u = Uci::new(v);
        let (m, info) = u.best(&format!("fen {fen}"), "depth 6");
        if v == "antichess" {
            assert_eq!(m, want[0], "{v}: the capture is compulsory");
            continue;
        }
        assert!(want.contains(&m.as_str()), "{v}: {m} ({info})");
        assert!(info.contains("score mate 1"), "{v}: {info}");
    }
}

#[test]
fn plays_every_variant_from_the_start() {
    for v in ALL {
        let mut u = Uci::new(v);
        let (m, _) = u.best("startpos", "movetime 100");
        assert_ne!(m, "0000", "{v}");
        let (r, _) = u.best(&format!("startpos moves {m}"), "wtime 1000 btime 1000 winc 10 binc 10");
        assert_ne!(r, "0000", "{v}");
    }
}

#[test]
fn takes_what_a_gui_throws_at_it() {
    let mut u = Uci::new("crazyhouse");
    for bad in ["position fen", "position fen x y z", "position startpos moves e2e5", "go depth", "setoption", "setoption name Hash value x", "setoption name UCI_Variant value chess", "nonsense", ""] {
        u.say(bad);
    }
    u.until("bestmove"); // "go depth" with no number searches on until the next command
    u.say("isready");
    u.until("readyok");
    u.say("position startpos");
    u.say("go infinite");
    u.say("isready");
    u.until("readyok");
    std::thread::sleep(std::time::Duration::from_millis(150));
    u.say("stop");
    u.until("bestmove");
    for t in ["movetime 1", "wtime 1 btime 1", "wtime -50 btime -50", "nodes 1", "depth 1"] {
        assert_ne!(u.best("startpos", t).0, "0000", "{t}");
    }
    u.say("setoption name Threads value 4");
    u.say("setoption name Hash value 16");
    assert_ne!(u.best("startpos", "movetime 200").0, "0000");
    // a finished game: no move, no crash
    u.say("setoption name UCI_Variant value atomic");
    assert_eq!(u.best("fen rnbq1bnr/pppp1ppp/8/4p3/8/8/PPPPPPPP/RNBQKBNR b KQ - 0 3", "depth 3").0, "0000");
    // castling comes in both spellings
    u.say("setoption name UCI_Variant value 3check");
    u.say("position fen r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 3+3 0 1 moves e1h1 e8c8");
    u.say("d");
    let l = u.until("3check ");
    assert!(l.last().unwrap().contains("2kr3r/8/8/8/8/8/8/R4RK1 w"), "{l:?}");
}

/// The same search gives the same answer.
#[test]
fn one_thread_is_repeatable() {
    for v in ALL {
        let go = || Uci::new(v).best("startpos", "nodes 60000");
        let strip = |x: (String, String)| (x.0, x.1.split(" nps ").next().unwrap().to_string());
        assert_eq!(strip(go()), strip(go()), "{v}");
    }
}
