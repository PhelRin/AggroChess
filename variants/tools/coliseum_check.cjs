// Plays games with Coliseum's own rules module as the judge: node coliseum_check.cjs <rules.cjs> <engine> <games>
const { Game } = require(require('path').resolve(process.argv[2])); const { spawn } = require('child_process');
const games = +process.argv[4] || 6;
(async () => { let bad = 0;
  for (const v of ['crazyhouse','atomic','antichess','horde','kingofthehill','3check','racingkings']) {
    const p = spawn(process.argv[3]); let buf = '', want = null; const lines = [];
    p.stdout.on('data', (d) => { buf += d; let i; while ((i = buf.indexOf('\n')) >= 0) { const l = buf.slice(0, i); buf = buf.slice(i + 1); if (l.startsWith('info string')) lines.push(l); if (want && l.startsWith(want[0])) { const f = want[1]; want = null; f(l); } } });
    const say = (s) => p.stdin.write(s + '\n'), until = (k) => new Promise((r) => { want = [k, r]; });
    say('uci'); await until('uciok'); say('setoption name UCI_Variant value ' + v); const ends = {};
    for (let g = 0; g < games; g++) { const game = new Game(v); const uci = []; say('ucinewgame');
      while (!game.isGameOver() && uci.length < 400) {
        let m; if (uci.length < 6) { const l = game.moves(); m = l[Math.floor(Math.random() * l.length)].uci; }
        else { say('position startpos moves ' + uci.join(' ')); say('go nodes 1500'); m = (await until('bestmove')).split(' ')[1]; }
        if (!game.move(m)) { bad++; console.log('REFUSED', v, m, game.fen()); break; }
        uci.push(m);
      }
      const r = uci.length >= 400 ? 'long' : (game.result ? game.result() : 'over'); ends[JSON.stringify(r)] = (ends[JSON.stringify(r)] || 0) + 1; }
    console.log(v, JSON.stringify(ends), lines.slice(0, 2)); say('quit'); }
  console.log('refused moves:', bad); })();
