#!/usr/bin/env python3
"""UCI fuzzer for AggroChess (or any UCI engine).

Sends random and malformed UCI traffic and checks, after every `go`, that:
  * the engine is still alive (no panic / abort),
  * it answers `bestmove` within a deadline (searches are short or stopped),
  * the move is legal in the position the engine was given (or 0000 only when no move exists),
  * there is exactly one `bestmove` per `go`.

usage: tools/uci_fuzz.py <engine> [iterations] [seed]
Needs python-chess (pip install chess).
"""
import random, subprocess, sys, threading, queue, time
import chess

ENGINE = sys.argv[1]
ITERS = int(sys.argv[2]) if len(sys.argv) > 2 else 300
SEED = int(sys.argv[3]) if len(sys.argv) > 3 else 1
rng = random.Random(SEED)
MISC = []

JUNK_FENS = [
    "this is not a fen", "8/8/8/8/8/8/8/8 w - - 0 1", "kkkkkkkk/8/8/8/8/8/8/KKKKKKKK w - - 0 1",
    "4k3/8/8/8/8/8/8/4KK2 w - - 0 1", "4k3/8/8/8/8/8/8/P3K3 w - - 0 1", "4k3/8/8/8/8/8/4q3/4K3 b - - 0 1",
    "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq", "rnbqkbnr/pppppppp/8/8", "",
    "4k3/8/8/8/8/8/8/4K3 w - - -5 1", "r3k2r/8/8/8/8/8/8/4K3 b KQkq - 0 1",
]

def random_position():
    b = chess.Board()
    for _ in range(rng.randrange(0, 80)):
        moves = list(b.legal_moves)
        if not moves:
            break
        b.push(rng.choice(moves))
    return b

class Engine:
    def __init__(self):
        self.p = subprocess.Popen([ENGINE], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.STDOUT, text=True, bufsize=1)
        self.q = queue.Queue()
        threading.Thread(target=self._rd, daemon=True).start()
    def _rd(self):
        for line in self.p.stdout:
            self.q.put(line.rstrip("\r\n"))
        self.q.put(None)
    def send(self, s, eol="\n"):
        self.p.stdin.write(s + eol)
        self.p.stdin.flush()
    def drain(self, until=None, timeout=0.0):
        out = []
        end = time.time() + timeout
        while True:
            try:
                line = self.q.get(timeout=max(0.0, end - time.time()))
            except queue.Empty:
                return out, False
            if line is None:
                raise RuntimeError("engine died: " + "\n".join(out[-5:]))
            out.append(line)
            if until and line.startswith(until):
                return out, True

def main():
    e = Engine()
    e.send("uci"); e.drain("uciok", 5)
    board = chess.Board()          # what we told the engine (None = unknown/invalid)
    findings = 0
    for it in range(ITERS):
        r = rng.random()
        eol = rng.choice(["\n", "\r\n", "\t\n", " \n"])
        if r < 0.25:
            b = random_position()
            if rng.random() < 0.5:
                e.send("position fen " + b.fen(), eol); board = b
            else:
                ms = " ".join(m.uci() for m in b.move_stack)
                e.send("position startpos" + (" moves " + ms if ms else ""), eol)
                board = b
        elif r < 0.33:
            e.send("position fen " + rng.choice(JUNK_FENS), eol); board = None
        elif r < 0.38:
            b = random_position()
            ms = [m.uci() for m in b.move_stack] + [rng.choice(["e2e5", "a1a1", "zzzz", "e7e8q", "0000"])]
            e.send("position startpos moves " + " ".join(ms), eol)
            board = b  # engine stops at the illegal move
        elif r < 0.48:
            MISC.append(rng.choice(["isready", "ucinewgame", "stop", "foo bar", "setoption name Threads value 0",
                               "setoption name Threads value -3", "setoption name Threads value 999",
                               "setoption name BookPath value", "setoption", "setoption name", "debug on",
                               "register later", "ponderhit", "d"]))
            e.send(MISC[-1], eol)
            if MISC[-1] == "ucinewgame":
                board = chess.Board()  # ucinewgame resets the engine's position
            cmd = MISC[-1]
            e.drain(None, 0.05)
        else:
            goes = ["go depth 1", "go depth 3", "go nodes 2000", "go movetime 30", "go movetime 0",
                    "go wtime 100 btime 100", "go wtime 0 btime 0", "go wtime -50 btime -50",
                    "go wtime 300 btime 300 winc 18446744073709551615 binc 18446744073709551615",
                    "go movestogo 1 wtime 200 btime 200", "go depth 0", "go nodes 1", "go depth abc",
                    "go infinite", "go wtime 500 btime 500 searchmoves a2a3 h2h4 e2e4",
                    "go movetime -1", "go movetime x", "go depth -3", "go nodes x", "go mate 2", "go mate 0",
                    "go btime 300 binc 10", "go wtime abc winc 50", "go winc 20 binc 20",
                    "go ponder wtime 300 btime 300", "go ponder movetime 50"]
            g = rng.choice(goes)
            e.send(g, eol)
            if g == "go infinite" or g.startswith("go mate"):
                # like "go infinite", "go mate N" runs until it finds the mate (as Stockfish does)
                time.sleep(rng.choice([0.001, 0.05, 0.2]))
                e.send("stop")
            if " ponder" in g:
                # nothing may answer while pondering; then ponderhit (a timed search) or stop
                early, got = e.drain("bestmove", rng.choice([0.001, 0.1, 0.3]))
                if got:
                    print(f"[{it}] BESTMOVE WHILE PONDERING after '{g}'"); findings += 1
                    continue
                e.send(rng.choice(["ponderhit", "stop"]))
            out, ok = e.drain("bestmove", 10)
            if not ok:
                print(f"[{it}] NO BESTMOVE within 10s after '{g}' (board {board.fen() if board else '?'})")
                findings += 1
                e.send("stop"); e.drain("bestmove", 5)
                continue
            extra, _ = e.drain("bestmove", 0.05)
            if any(l.startswith("bestmove") for l in extra):
                print(f"[{it}] TWO BESTMOVES after '{g}'"); findings += 1
            parts = out[-1].split()
            bm = parts[1] if len(parts) > 1 else ""
            if board is not None:
                legal = {m.uci() for m in board.legal_moves}
                if bm == "0000":
                    if legal:
                        print(f"[{it}] bestmove 0000 with legal moves in {board.fen()}"); findings += 1
                elif bm not in legal:
                    print(f"[{it}] ILLEGAL bestmove {bm} in {board.fen()} after '{g}'"); findings += 1
                elif len(parts) >= 4 and parts[2] == "ponder":
                    after = board.copy(); after.push_uci(bm)
                    if parts[3] not in {m.uci() for m in after.legal_moves}:
                        print(f"[{it}] ILLEGAL ponder move {parts[3]} after {bm} in {board.fen()}"); findings += 1
    e.send("quit")
    try:
        e.p.wait(5)
    except subprocess.TimeoutExpired:
        print("engine did not quit"); findings += 1
    print(f"done: {ITERS} iterations, {findings} findings")
    return findings

if __name__ == "__main__":
    sys.exit(1 if main() else 0)
