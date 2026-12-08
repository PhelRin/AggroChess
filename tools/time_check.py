#!/usr/bin/env python3
"""Measure how long the engine takes per `go` against what it was given.

For `go movetime T` the budget is T. For clock games the engine's own hard limit is
hard = min(4*soft, avail/2) with avail = clock - 50 and soft = min(avail/30 + inc*3/4, avail/4);
the report shows wall time from `go` to `bestmove`, the hard limit and the clock.
usage: tools/time_check.py <engine> [threads]
"""
import subprocess, sys, time, threading, queue

ENGINE = sys.argv[1]
THREADS = sys.argv[2] if len(sys.argv) > 2 else "1"
# --warm: one "go depth 1" first, so one-off start-up costs (hash allocation) are paid before the timed go
WARM = "--warm" in sys.argv

POSITIONS = {
    # quiet middlegame (no Tal candidates)
    "quiet": "r1bq1rk1/pp2bppp/2n1pn2/3p4/2PP4/2N1PN2/PP1B1PPP/R2QKB1R w KQ - 0 8",
    # Greek gift: Tal's look has a candidate
    "greek": "r1bq1rk1/pppn1ppp/4p3/3pP3/1b1P4/2NB1N2/PPP2PPP/R1BQK2R w KQ - 0 8",
    # clearly worse: swindle step + forcing lines
    "worse": "5r1R/ppp2kp1/3p4/4npr1/4P3/2P4Q/PPq3PP/4R1K1 w - - 3 23",
    # forced mate with a sacrificial alternative: "finish beautifully" step
    "mate": "6k1/5ppp/5b2/8/8/3Q4/5PPP/4R1K1 w - - 0 1",
    # lost endgame: rescue look
    "rescue": "8/1k6/4p3/5p1p/1p6/1p4B1/pP6/K6n w - - 0 4",
}

def run(fen, go):
    p = subprocess.Popen([ENGINE], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, bufsize=1)
    q = queue.Queue()
    def rd():
        for l in p.stdout:
            q.put((time.time(), l.strip()))
    threading.Thread(target=rd, daemon=True).start()
    p.stdin.write(f"setoption name Threads value {THREADS}\nposition fen {fen}\n"); p.stdin.flush()
    if WARM:
        p.stdin.write("go movetime 20\n"); p.stdin.flush()  # also loads the opening book
        while not q.get(timeout=30)[1].startswith("bestmove"):
            pass
    p.stdin.write("isready\n"); p.stdin.flush()
    while True:
        _, l = q.get(timeout=30)
        if l == "readyok":
            break
    t0 = time.time()
    p.stdin.write(go + "\n"); p.stdin.flush()
    while True:
        ts, l = q.get(timeout=120)
        if l.startswith("bestmove"):
            dt = (ts - t0) * 1000
            break
    p.stdin.write("quit\n"); p.stdin.flush(); p.wait(10)
    return dt, l

def hard_for(clock, inc=0, mtg=None):
    avail = max(clock - 50, 1)
    m = min(max(mtg or 30, 1), 50)
    soft = min(avail // m + inc * 3 // 4, avail // 4)
    return max(min(soft * 4, avail // 2), soft)

GOS = [
    ("go movetime 1000", 1000, None),
    ("go movetime 3990", 3990, None),
    ("go movetime 4000", 4000, None),
    ("go movetime 6000", 6000, None),
    ("go wtime 30000 btime 30000", hard_for(30000), 30000),
    ("go wtime 31000 btime 31000", hard_for(31000), 31000),
    ("go wtime 400 btime 400", hard_for(400), 400),
    ("go wtime 60 btime 60", hard_for(60), 60),
]

print(f"threads={THREADS} warm={WARM}")
print(f"{'position':8} {'command':32} {'used ms':>8} {'limit ms':>8} {'over':>7}")
for name, fen in POSITIONS.items():
    for go, limit, clock in GOS:
        g = go if name in ("quiet", "worse", "mate", "rescue", "greek") else go
        if " b " in fen.split(" ", 1)[1][:2]:
            pass
        dt, bm = run(fen, go)
        over = dt - limit
        flag = "  <-- over movetime" if clock is None and dt > limit else ("  <-- FLAG LOST" if clock and dt > clock else "")
        print(f"{name:8} {go:32} {dt:8.0f} {limit:8d} {over:+7.0f}{flag}", flush=True)
