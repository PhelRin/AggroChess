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
    fn board_fen(&mut self) -> String {
        self.send("d");
        let lines = self.wait_for("stalemate box", Duration::from_secs(5)).expect("d output");
        lines[lines.len() - 2].clone()
    }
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
