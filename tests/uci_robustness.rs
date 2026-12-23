//! UCI-level regression tests: they drive the real engine binary over stdin/stdout.
//! Point AGGRO_TEST_ENGINE at another binary to run them against an older build.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn engine_path() -> String {
    std::env::var("AGGRO_TEST_ENGINE").unwrap_or_else(|_| env!("CARGO_BIN_EXE_aggro_chess").to_string())
}

/// A running engine. Output lines arrive on a channel (with their arrival time).
struct Engine {
    child: std::process::Child,
    rx: mpsc::Receiver<(Instant, String)>,
}

impl Engine {
    fn start() -> Engine {
        Self::start_with(|c| c)
    }
    fn start_with(f: impl FnOnce(&mut Command) -> &mut Command) -> Engine {
        let mut cmd = Command::new(engine_path());
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        f(&mut cmd);
        let mut child = cmd.spawn().expect("engine binary");
        let out = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines() {
                match line {
                    Ok(l) => {
                        if tx.send((Instant::now(), l)).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });
        Engine { child, rx }
    }
    fn send(&mut self, s: &str) {
        let stdin = self.child.stdin.as_mut().unwrap();
        let _ = writeln!(stdin, "{}", s);
        let _ = stdin.flush();
    }
    /// Lines up to and including the first one starting with `prefix` (None on timeout).
    fn wait_for(&mut self, prefix: &str, timeout: Duration) -> Option<Vec<String>> {
        let end = Instant::now() + timeout;
        let mut lines = Vec::new();
        loop {
            let left = end.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(left) {
                Ok((_, l)) => {
                    let done = l.starts_with(prefix);
                    lines.push(l);
                    if done {
                        return Some(lines);
                    }
                }
                Err(_) => return None,
            }
        }
    }
    /// Closes the engine's stdin, as a GUI that exits or a script that ends does.
    fn close_input(&mut self) {
        drop(self.child.stdin.take());
    }
    fn board_fen(&mut self) -> String {
        self.send("d");
        let lines = self.wait_for("stalemate box", Duration::from_secs(5)).expect("d output");
        lines[lines.len() - 2].clone()
    }
}

/// The move of the last "bestmove" line (without its ponder move).
fn bestmove(lines: &[String]) -> String {
    lines.last().unwrap().split_whitespace().nth(1).unwrap_or("").to_string()
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn unreadable_fen_does_not_play_its_moves_on_the_old_board() {
    let mut e = Engine::start();
    e.send("position startpos moves e2e4 e7e5 g1f3");
    e.send("position fen this is not a fen moves b8c6");
    // the old position, untouched (it used to become the old board plus ...Nc6)
    assert_eq!(e.board_fen(), "rnbqkbnr/pppp1ppp/8/4p3/4P3/5N2/PPPP1PPP/RNBQKB1R b KQkq - 1 2");
}

#[test]
fn fen_without_clocks_is_accepted() {
    let mut e = Engine::start();
    e.send("position fen 4k3/8/8/8/8/8/8/R3K3 w Q -");
    assert_eq!(e.board_fen(), "4k3/8/8/8/8/8/8/R3K3 w Q - 0 1");
}

/// A quiet middlegame no opening book knows, so `go` really searches.
const MIDDLEGAME: &str = "r2q1rk1/pp1bbppp/2n1pn2/3p4/3P4/2PBPN2/PP1N1PPP/R2QK2R w KQ - 4 10";

#[test]
fn go_with_unreadable_or_partial_limits_still_answers() {
    // each of these used to start a search without any limit: no bestmove until "stop"
    for go in [
        "go depth abc",
        "go depth -3",
        "go movetime -1",
        "go movetime x",
        "go nodes x",
        "go btime 1000 binc 10",
        "go wtime abc winc 100",
        "go winc 100 binc 100",
    ] {
        let mut e = Engine::start();
        e.send(&format!("position fen {}", MIDDLEGAME));
        e.send(go);
        let lines = e.wait_for("bestmove", Duration::from_secs(10));
        assert!(lines.is_some(), "no bestmove within 10 s after `{}`", go);
    }
}

#[test]
fn go_mate_stops_at_the_mate_and_keeps_to_its_length() {
    // Re8# mates at once; Qd8+ Bxd8 Re8# is the sacrificial mate in two
    let fen = "6k1/5ppp/5b2/8/8/3Q4/5PPP/4R1K1 w - - 0 1";
    let mut e = Engine::start();
    e.send(&format!("position fen {}", fen));
    e.send("go mate 1");
    let lines = e.wait_for("bestmove", Duration::from_secs(10)).expect("no bestmove after go mate 1");
    // the prettier mate is a move longer than the mate in one that was asked for
    assert_eq!(bestmove(&lines), "e1e8");
    assert!(lines.iter().any(|l| l.contains("score mate 1 ")), "{:?}", lines);
    e.send("go mate 2");
    let lines = e.wait_for("bestmove", Duration::from_secs(10)).expect("no bestmove after go mate 2");
    let bm = bestmove(&lines);
    assert!(bm == "e1e8" || bm == "d3d8", "{}", bm);
}

#[test]
fn end_of_input_lets_a_limited_search_answer() {
    let mut e = Engine::start();
    e.send(&format!("position fen {}", MIDDLEGAME));
    e.send("go depth 9");
    e.close_input();
    let lines = e.wait_for("bestmove", Duration::from_secs(20)).expect("no bestmove after end of input");
    // the search ran to the depth it was asked for
    assert!(lines.iter().any(|l| l.starts_with("info depth 9 ")), "{:?}", lines);
}

#[test]
fn end_of_input_stops_an_infinite_search_with_a_bestmove() {
    let mut e = Engine::start();
    e.send(&format!("position fen {}", MIDDLEGAME));
    e.send("go infinite");
    std::thread::sleep(Duration::from_millis(300));
    e.close_input();
    assert!(e.wait_for("bestmove", Duration::from_secs(5)).is_some(), "no bestmove after end of input");
}

#[test]
fn a_line_that_is_not_utf8_does_not_end_the_engine() {
    let mut e = Engine::start();
    // a book path in a Windows code page: "J\xfcrgen" is "Jürgen" in Latin-1
    let stdin = e.child.stdin.as_mut().unwrap();
    stdin.write_all(b"setoption name BookPath value C:\\J\xfcrgen\\book.bin\n").unwrap();
    stdin.flush().unwrap();
    e.send("isready");
    assert!(e.wait_for("readyok", Duration::from_secs(5)).is_some(), "the engine stopped reading after the line");
}

#[test]
fn a_book_path_that_is_a_directory_does_not_abort() {
    let mut e = Engine::start();
    e.send(&format!("setoption name BookPath value {}", env!("CARGO_MANIFEST_DIR")));
    e.send("position startpos");
    // the first timed "go" loads the book
    e.send("go wtime 2000 btime 2000");
    assert!(e.wait_for("bestmove", Duration::from_secs(10)).is_some(), "the engine died loading the book");
    e.send("isready");
    assert!(e.wait_for("readyok", Duration::from_secs(5)).is_some());
}

#[test]
fn isready_does_the_start_up_work_before_the_clock_runs() {
    // the opening book (and the hash table) are set up before readyok, not in the first "go"
    let mut e = Engine::start();
    e.send("uci");
    e.wait_for("uciok", Duration::from_secs(5)).unwrap();
    e.send("isready");
    let lines = e.wait_for("readyok", Duration::from_secs(10)).unwrap();
    assert!(lines.iter().any(|l| l.contains("Loaded opening book")), "{:?}", lines);
    e.send("position startpos");
    e.send("go wtime 10000 btime 10000");
    let lines = e.wait_for("bestmove", Duration::from_secs(10)).unwrap();
    assert!(!lines.iter().any(|l| l.contains("Loaded opening book")), "{:?}", lines);
}

/// A thread the system refuses (a memory limit, a 32-bit address space: each search thread
/// reserves a 64 MB stack) used to abort the engine. `ulimit -v 3000000` with Threads 64 shows
/// it on v4.7.0, but under such a limit the heap of the threads that did start also runs out at
/// random, so the test refuses threads through the engine's test hook instead.
#[test]
fn threads_the_system_refuses_do_not_abort_the_engine() {
    let mut e = Engine::start_with(|c| c.env("AGGRO_TEST_SPAWN_LIMIT", "2"));
    e.send("setoption name Threads value 8");
    e.send("isready");
    e.wait_for("readyok", Duration::from_secs(10)).expect("engine did not start");
    // a long think in a lost position also runs the rescue look, which starts threads of its own
    let mut all = Vec::new();
    for (fen, go) in [(MIDDLEGAME, "go movetime 500"), ("8/1k6/4p3/5p1p/1p6/1p4B1/pP6/K6n w - - 0 4", "go movetime 4500")] {
        e.send(&format!("position fen {}", fen));
        e.send(go);
        all.extend(e.wait_for("bestmove", Duration::from_secs(15)).expect("no bestmove: the engine died"));
    }
    assert!(all.iter().any(|l| l.contains("could not start another search thread")));
    e.send("isready");
    assert!(e.wait_for("readyok", Duration::from_secs(5)).is_some());
}

#[test]
fn go_ponder_waits_for_ponderhit_or_stop() {
    let mut e = Engine::start();
    e.send("uci");
    let lines = e.wait_for("uciok", Duration::from_secs(5)).unwrap();
    assert!(lines.iter().any(|l| l.starts_with("option name Ponder type check")), "{:?}", lines);
    e.send("isready");
    e.wait_for("readyok", Duration::from_secs(10)).unwrap();
    // the ponder search must not answer on the opponent's time (it used to after ~0.2 s)
    e.send(&format!("position fen {} moves a2a3", MIDDLEGAME));
    e.send("go ponder wtime 3000 btime 3000");
    assert!(e.wait_for("bestmove", Duration::from_millis(1500)).is_none(), "bestmove while pondering");
    // ponderhit: now it is a timed search on our clock
    e.send("ponderhit");
    let lines = e.wait_for("bestmove", Duration::from_secs(5)).expect("no bestmove after ponderhit");
    assert!(lines.last().unwrap().contains(" ponder "), "{:?}", lines.last());
    // ponder miss: "stop" answers at once (the GUI ignores that move)
    e.send(&format!("position fen {} moves a2a3", MIDDLEGAME));
    e.send("go ponder wtime 3000 btime 3000");
    assert!(e.wait_for("bestmove", Duration::from_millis(500)).is_none(), "bestmove while pondering");
    e.send("stop");
    assert!(e.wait_for("bestmove", Duration::from_secs(2)).is_some(), "no bestmove after stop");
    // ...and a later ponderhit with no ponder search running does nothing
    e.send("ponderhit");
    e.send("isready");
    let lines = e.wait_for("readyok", Duration::from_secs(5)).unwrap();
    assert!(!lines.iter().any(|l| l.starts_with("bestmove")), "{:?}", lines);
}

/// The last hashfull a search reported.
fn hashfull(lines: &[String]) -> u32 {
    lines
        .iter()
        .filter_map(|l| {
            let t: Vec<&str> = l.split_whitespace().collect();
            t.iter().position(|&w| w == "hashfull").and_then(|i| t.get(i + 1)).and_then(|v| v.parse().ok())
        })
        .last()
        .unwrap()
}

#[test]
fn hash_option_sets_the_table_size() {
    let mut e = Engine::start();
    e.send("uci");
    let lines = e.wait_for("uciok", Duration::from_secs(5)).unwrap();
    assert!(lines.iter().any(|l| l == "option name Hash type spin default 128 min 1 max 65536"), "{:?}", lines);
    e.send("setoption name Threads value 1");
    let search = |e: &mut Engine| {
        e.send("isready");
        e.wait_for("readyok", Duration::from_secs(10)).unwrap();
        e.send("ucinewgame");
        e.send(&format!("position fen {}", MIDDLEGAME));
        e.send("go depth 12");
        hashfull(&e.wait_for("bestmove", Duration::from_secs(30)).unwrap())
    };
    // 128 MB hardly fills in a depth-12 search; 1 MB is full
    let default = search(&mut e);
    e.send("setoption name Hash value 1");
    let small = search(&mut e);
    assert!(default < 200 && small > 800, "hashfull with 128 MB {}, with 1 MB {}", default, small);
}

/// Chess960: castling is read and written king-takes-rook once `UCI_Chess960` is on, the rights
/// may be written `KQkq` or by rook file, and standard chess keeps `e1g1`.
#[test]
fn chess960_castling() {
    for (option, fen, castle) in [
        ("false", "4k3/8/8/8/8/8/8/R3K2R w KQ - 0 1", "e1g1"),
        ("true", "4k3/8/8/8/8/8/8/R3K2R w KQ - 0 1", "e1h1"),
        ("true", "4k3/8/8/8/8/8/8/1R3KR1 w KQ - 0 1", "f1g1"),
        ("true", "4k3/8/8/8/8/8/8/1R3KR1 w GB - 0 1", "f1b1"),
    ] {
        let mut e = Engine::start();
        e.send(&format!("setoption name UCI_Chess960 value {}", option));
        e.send(&format!("position fen {}", fen));
        e.send(&format!("go depth 2 searchmoves {}", castle));
        let lines = e.wait_for("bestmove", Duration::from_secs(20)).expect("a move");
        assert_eq!(bestmove(&lines), castle, "{} {}", option, fen);
        e.send("quit");
    }
}
