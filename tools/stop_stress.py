#!/usr/bin/env python3
"""go/stop stress test: thousands of short searches with random stop timing on many threads.
Checks one bestmove per go, a legal move, and how long `stop` takes to be answered.
usage: tools/stop_stress.py <engine> [iterations] [threads]"""
import random, subprocess, sys, time, threading, queue
import chess
E = sys.argv[1]; N = int(sys.argv[2]) if len(sys.argv) > 2 else 1000; T = sys.argv[3] if len(sys.argv) > 3 else "8"
rng = random.Random(7)
p = subprocess.Popen([E], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, bufsize=1)
q = queue.Queue()
threading.Thread(target=lambda: [q.put(l.strip()) for l in p.stdout] and q.put(None), daemon=True).start()
def send(s): p.stdin.write(s + "\n"); p.stdin.flush()
send(f"setoption name Threads value {T}"); send("isready")
while q.get() != "readyok": pass
worst = 0.0; bad = 0; lat = []
for i in range(N):
    b = chess.Board()
    for _ in range(rng.randrange(0, 60)):
        ms = list(b.legal_moves)
        if not ms: break
        b.push(rng.choice(ms))
    if b.is_game_over(): continue
    send("position startpos moves " + " ".join(m.uci() for m in b.move_stack) if b.move_stack else "position startpos")
    kind = rng.random()
    if kind < 0.5:
        send("go infinite")
    else:
        send(f"go wtime {rng.randrange(50, 3000)} btime {rng.randrange(50, 3000)}")
    time.sleep(rng.choice([0, 0.001, 0.005, 0.02, 0.1]))
    t = time.time(); send("stop")
    bms = []
    while True:
        try:
            l = q.get(timeout=5)
        except queue.Empty:
            print(f"[{i}] no bestmove 5 s after stop"); bad += 1; break
        if l is None:
            print(f"[{i}] engine died"); sys.exit(1)
        if l.startswith("bestmove"):
            bms.append(l); lat.append(time.time() - t)
            break
    send("isready")
    while True:
        l = q.get(timeout=5)
        if l.startswith("bestmove"):
            bms.append(l)
        if l == "readyok": break
    if len(bms) != 1:
        print(f"[{i}] {len(bms)} bestmoves: {bms}"); bad += 1
    elif bms[0].split()[1] not in {m.uci() for m in b.legal_moves}:
        print(f"[{i}] illegal {bms[0]} in {b.fen()}"); bad += 1
send("quit")
lat.sort()
print(f"{N} go/stop cycles, threads {T}: {bad} problems; stop->bestmove latency median {1000*lat[len(lat)//2]:.1f} ms, p99 {1000*lat[int(len(lat)*0.99)]:.1f} ms, max {1000*lat[-1]:.1f} ms")
