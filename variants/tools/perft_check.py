#!/usr/bin/env python3
"""Compares move counts with python-chess: random games in every variant, perft 2 at many positions."""
import sys, random, subprocess, chess, chess.variant as cv
B={'crazyhouse':cv.CrazyhouseBoard,'atomic':cv.AtomicBoard,'antichess':cv.AntichessBoard,'horde':cv.HordeBoard,
   'kingofthehill':cv.KingOfTheHillBoard,'3check':cv.ThreeCheckBoard,'racingkings':cv.RacingKingsBoard}
def perft(b,d):
    if d==0: return 1
    if b.is_variant_end(): return 0
    n=0
    for m in b.legal_moves:
        if d==1: n+=1
        else: b.push(m); n+=perft(b,d-1); b.pop()
    return n
random.seed(int(sys.argv[2]) if len(sys.argv)>2 else 1); games=int(sys.argv[1]) if len(sys.argv)>1 else 20
J=[]
for v,C in B.items():
    J.append((v,C().fen(),3,perft(C(),3)))
    for g in range(games):
        b=C()
        while not b.is_game_over() and b.ply()<160:
            ms=list(b.legal_moves); caps=[m for m in ms if b.is_capture(m) or m.promotion or m.drop]
            b.push(random.choice(caps if caps and random.random()<.3 else ms))
            if random.random()<.12: J.append((v,b.fen(),2,perft(b,2)))
        J.append((v,b.fen(),1,perft(b,1)))
out=subprocess.run(['target/release/aggro_variants','perftd'],input='\n'.join(f'{v};{f};{d}' for v,f,d,_ in J)+'\n',capture_output=True,text=True).stdout.splitlines()
bad={}; tot={}
for (v,f,d,n),o in zip(J,out):
    tot[v]=tot.get(v,0)+1
    if int(o.split()[0])!=n:
        bad.setdefault(v,[]).append((f,d,n,o))
print(len(J),len(out)); 
for v in B: print(v,tot[v],'wrong',len(bad.get(v,[])),*bad.get(v,[])[:3],sep='\n   ' if v in bad else ' ')
