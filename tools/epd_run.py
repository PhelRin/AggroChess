#!/usr/bin/env python3
"""Run EPD test positions (tests/*.epd) through a UCI engine and count the solved ones.

A position is solved when the engine's move is one of the `bm` moves (SAN, as in the EPD) or the
UCI move in field c3 (the suites put the solution there too). A position with neither (Penrose's
fortress: its test, in field c2, is that the score is not lost) is shown as "----" with the score
and not counted. Each position gets a fresh
`ucinewgame` (so one position's score does not carry into the next) and `go movetime`.
usage: tools/epd_run.py <engine> <movetime ms> <file.epd>... [--threads N]
"""
import subprocess, sys, re
import chess

args = [a for a in sys.argv[1:]]
threads = "1"
if "--threads" in args:
    i = args.index("--threads"); threads = args[i + 1]; del args[i:i + 2]
engine, movetime, files = args[0], int(args[1]), args[2:]

def fields(line):
    board_part = " ".join(line.split()[:4])
    ops = dict((m.group(1), m.group(2).strip().strip('"')) for m in re.finditer(r'(\w+)\s+([^;]*);', line[len(board_part):]))
    return board_part, ops

p = subprocess.Popen([engine], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, bufsize=1)
def send(s): p.stdin.write(s + "\n"); p.stdin.flush()
send("uci"); send(f"setoption name Threads value {threads}"); send("isready")
while p.stdout.readline().strip() != "readyok": pass
solved = total = 0
for f in files:
    for line in open(f):
        if not line.strip():
            continue
        epd, ops = fields(line)
        fen = ops.get("c4") or epd + " 0 1"
        board = chess.Board(fen)
        good = set()
        for san in ops.get("bm", "").split():
            try:
                good.add(board.parse_san(san).uci())
            except ValueError:
                pass
        if "c3" in ops:
            good.update(ops["c3"].split())
        send("ucinewgame"); send(f"position fen {fen}"); send("isready")
        while p.stdout.readline().strip() != "readyok": pass
        send(f"go movetime {movetime}")
        score = ""
        while True:
            l = p.stdout.readline().strip()
            m = re.search(r" score (cp -?\d+|mate -?\d+)", l)
            if l.startswith("info depth") and m: score = m.group(1)
            if l.startswith("bestmove"): break
        bm = l.split()[1]
        if not good:
            print(f"---- {ops.get('id', '?'):6} {bm:6} {'(' + ops.get('c2', 'no bm') + ')'} {score:10} {ops.get('c0', '')}", flush=True)
            continue
        ok = bm in good
        solved += ok; total += 1
        print(f"{'OK  ' if ok else 'MISS'} {ops.get('id', '?'):6} {bm:6} want {'/'.join(sorted(good)):14} {score:10} {ops.get('c0', '')}", flush=True)
send("quit"); p.wait()
print(f"solved {solved}/{total} at movetime {movetime} ms, Threads {threads}")
