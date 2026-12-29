#!/usr/bin/env python3
"""match.py <variant> <A> <B> <games> <ms|nNODES> : paired random openings; A/B = path[,weights dir][,k=v;k=v]
Its sacrifice count is a rough one that also counts the ends of trades: tools/referee has the strict count."""
import sys,random,subprocess,threading,queue,os,chess,chess.variant as cv,math
B={'crazyhouse':cv.CrazyhouseBoard,'atomic':cv.AtomicBoard,'antichess':cv.AntichessBoard,'horde':cv.HordeBoard,'kingofthehill':cv.KingOfTheHillBoard,'3check':cv.ThreeCheckBoard,'racingkings':cv.RacingKingsBoard}
v,a,b,games,lim=sys.argv[1:6]; games=int(games); limit='nodes '+lim[1:] if lim[0]=='n' else 'movetime '+lim
VAL={1:1,2:2.2,3:2.3,4:2.8,5:4.8,6:0} if v=='crazyhouse' else {1:1,2:3,3:3,4:5,5:9,6:0}
class Eng:
    def __init__(s,spec):
        f=spec.split(','); env=dict(os.environ); opts=[]
        for x in f[1:]:
            if x.startswith('X:'): env['AGGRO_X']=x[2:].replace('/',',')
            elif '=' in x: opts+=x.split(';')
            elif x: env['AGGRO_WEIGHTS']=x
        s.p=subprocess.Popen([f[0]],stdin=-1,stdout=-1,stderr=subprocess.DEVNULL,text=True,bufsize=1,env=env)
        s.w('uci'); s.r('uciok')
        for o in ['Hash=32','Threads=1','UCI_Variant='+v]+opts: k,x=o.split('=',1); s.w(f'setoption name {k} value {x}')
        s.w('isready'); s.r('readyok')
    def w(s,x): s.p.stdin.write(x+'\n'); s.p.stdin.flush()
    def r(s,k):
        while 1:
            l=s.p.stdout.readline()
            if not l: raise EOFError(k)
            if l.startswith(k): return l
def mat(bd,c):
    m=sum(VAL[p.piece_type]*(1 if p.color==c else -1) for p in bd.piece_map().values())
    if v=='crazyhouse': m+=sum(VAL[t]*(bd.pockets[c].count(t)-bd.pockets[not c].count(t)) for t in range(1,6))
    return m
Q=queue.Queue(); rng=random.Random(int(os.environ.get('SEED','7')))
for i in range(games//2):
    while 1:
        bd=B[v]()
        for _ in range(6 if v!='racingkings' else 4):
            if bd.is_game_over(): break
            bd.push(rng.choice(list(bd.legal_moves)))
        if not bd.is_game_over(): break
    ms=[m.uci() for m in bd.move_stack]; Q.put((i,ms,0)); Q.put((i,ms,1))
R=[0,0,0]; S=[0,0]; N=[0]; bad=[]; L=threading.Lock(); G=[]
def work():
    E=[Eng(a),Eng(b)]
    while 1:
        try: i,op,flip=Q.get_nowait()
        except queue.Empty: break
        bd=B[v](); [bd.push_uci(m) for m in op]
        for e in E: e.w('ucinewgame')
        sac=[0,0]; hist=[mat(bd,True)]; res=None
        while 1:
            if bd.is_variant_end() or not any(bd.legal_moves) : res=bd.result(); break
            if bd.halfmove_clock>=100 or bd.is_repetition(3) or bd.ply()>400: res='1/2-1/2'; break
            who=(0 if bd.turn else 1)^flip
            e=E[who]; e.w('position startpos moves '+' '.join(m.uci() for m in bd.move_stack)); e.w('go '+limit)
            m=e.r('bestmove').split()[1]
            try: bd.push_uci(m if '@' not in m else m[0].upper()+m[1:])
            except Exception as x:
                with L: bad.append((bd.fen(),m,who)); 
                res='0-1' if bd.turn else '1-0'; break
            hist.append(mat(bd,True))
        # a sacrifice: two or more points down against the count before one's own move, still so 3 plies later
        for k in range(len(hist)-4):
            turn=chess.WHITE if (k+len(op))%2==0 else chess.BLACK; sg=1 if turn else -1
            if all(sg*(hist[k+j]-hist[k])<=-1.9 for j in (2,3,4)): sac[(0 if turn else 1)^flip]=1
        s={'1-0':1,'0-1':0}.get(res,.5); s=s if not flip else 1-s
        with L: R[int((1-s)*2)]+=1; S[0]+=sac[0]; S[1]+=sac[1]; N[0]+=len(hist); G.append((op,[m.uci() for m in bd.move_stack],flip,res))
    for e in E: e.w('quit')
T=[threading.Thread(target=work) for _ in range(int(os.environ.get('JOBS','2')))]; [t.start() for t in T]; [t.join() for t in T]
n=sum(R); s=(R[0]+R[1]/2)/n; elo=lambda x: -400*math.log10(1/min(max(x,.002),.998)-1); se=math.sqrt(max(1e-9,(R[0]*(1-s)**2+R[1]*(.5-s)**2+R[2]*s**2)/n/n))
print(f'{v}: +{R[0]} ={R[1]} -{R[2]}  {100*s:.1f}%  Elo {elo(s):+.0f} ({elo(s-1.96*se):+.0f}..{elo(s+1.96*se):+.0f})  sacs A {S[0]}/{n} B {S[1]}/{n}  plies/game {N[0]/n:.0f}  illegal {len(bad)} {bad[:2]}')
