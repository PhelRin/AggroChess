// The AggroChess Android app's own interface: screens, tab bar, game bar and menus.
// It is loaded after the site's scripts and moves the site's game elements (board, setup,
// review, history) into app screens, so the game logic stays the same code as the website.
// build.sh adds the hooks used here (window.AggroGame, onTab, onRender).
(function () {
    'use strict';
    const G = window.AggroGame;
    const S = G.state;
    const app = window.AggroApp || {};
    const $ = (id) => document.getElementById(id);
    const LIVE_KEY = 'aggrochess.live.v1';
    const SET_KEY = 'aggrochess.app.v1';
    const DISCORD = 'https://discord.com/invite/uwrQMSsjRM';
    const SUPPORT = 'https://www.paypal.com/ncp/payment/LR84DGFV9S8N6';
    const REPO = 'https://github.com/PhelRin/AggroChess';

    // ---- small helpers ----
    const line = (d, extra) =>
        `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" ${extra || ''}>${d}</svg>`;
    const ICON = {
        play: line('<path d="M8 20h8"/><path d="M12 4a3 3 0 0 0-1.6 5.5c-.3 2.6-1 4.600-2.900 6.500h9c-1.900-1.900-2.600-3.900-2.900-6.500A3 3 0 0 0 12 4z"/>'),
        puzzles: line('<path d="M19.400 13.500c-.300-.300-.400-.700-.400-1.100V9a1 1 0 0 0-1-1h-3.300c-.400 0-.800-.200-1-.500a2.200 2.200 0 1 0-3.400 0c-.300.300-.700.500-1.100.500H6a1 1 0 0 0-1 1v3.200c0 .400.200.700.500 1a2.200 2.200 0 1 1 0 3.300c-.300.300-.500.700-.500 1V20a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-2.300c0-.400.100-.800.400-1.100a2.200 2.200 0 0 0 0-3.100z"/>'),
        games: line('<path d="M12 7v5l3 2"/><path d="M3.500 9A9 9 0 1 1 3 12.500"/><path d="M3 4v5h5"/>'),
        more: line('<path d="M4 7h16"/><path d="M4 12h16"/><path d="M4 17h16"/>'),
        back: line('<path d="M15 18l-6-6 6-6"/>'),
        next: line('<path d="M9 18l6-6-6-6"/>'),
        menu: line('<circle cx="12" cy="5" r="1"/><circle cx="12" cy="12" r="1"/><circle cx="12" cy="19" r="1"/>'),
        undo: line('<path d="M9 14L4 9l5-5"/><path d="M4 9h10a6 6 0 0 1 0 12h-3"/>'),
        flip: line('<path d="M7 4v16"/><path d="M3 8l4-4 4 4"/><path d="M17 20V4"/><path d="M21 16l-4 4-4-4"/>'),
        review: line('<path d="M4 20V10"/><path d="M10 20V4"/><path d="M16 20v-7"/><path d="M21 20H3"/>'),
        share: line('<circle cx="18" cy="5" r="3"/><circle cx="6" cy="12" r="3"/><circle cx="18" cy="19" r="3"/><path d="M8.600 13.500l6.800 4"/><path d="M15.400 6.500l-6.800 4"/>'),
        file: line('<path d="M12 4v11"/><path d="M7 11l5 5 5-5"/><path d="M5 20h14"/>'),
        flag: line('<path d="M5 21V4"/><path d="M5 4h12l-2.500 4L17 12H5"/>'),
        from: line('<path d="M6 4l14 8-14 8z"/>'),
        plus: line('<path d="M12 5v14"/><path d="M5 12h14"/>'),
        sound: line('<path d="M11 5L6 9H2v6h4l5 4z"/><path d="M15.500 8.500a5 5 0 0 1 0 7"/><path d="M19 5a10 10 0 0 1 0 14"/>'),
        muted: line('<path d="M11 5L6 9H2v6h4l5 4z"/><path d="M22 9l-6 6"/><path d="M16 9l6 6"/>'),
        buzz: line('<rect x="8" y="4" width="8" height="16" rx="2"/><path d="M4 9v6"/><path d="M20 9v6"/>'),
        board: line('<rect x="4" y="4" width="16" height="16" rx="2"/><path d="M12 4v16"/><path d="M4 12h16"/>'),
        heart: line('<path d="M20.800 4.600a5.500 5.500 0 0 0-7.800 0L12 5.700l-1-1.100a5.500 5.500 0 0 0-7.800 7.800l1 1.100L12 21.200l7.800-7.700 1-1.100a5.500 5.500 0 0 0 0-7.800z"/>'),
        bug: line('<rect x="2" y="4" width="20" height="16" rx="2"/><path d="M22 6l-10 7L2 6"/>'),
        code: line('<path d="M8 7l-5 5 5 5"/><path d="M16 7l5 5-5 5"/>'),
        plug: line('<path d="M9 3v5"/><path d="M15 3v5"/><path d="M6 8h12v3a6 6 0 0 1-12 0z"/><path d="M12 17v4"/>'),
        star: line('<path d="M12 3l2.700 5.700 6.300.800-4.600 4.300 1.200 6.200L12 17l-5.600 3 1.200-6.200L3 9.500l6.300-.800z"/>'),
        discord: '',
    };
    // the site already carries the Discord mark: reuse it
    const mark = document.querySelector('.nav-discord svg');
    ICON.discord = mark ? mark.outerHTML.replace(/ (width|height)="[^"]*"/g, '') : ICON.more;

    function el(html) {
        const t = document.createElement('template');
        t.innerHTML = html.trim();
        return t.content.firstElementChild;
    }

    function load(key, def) {
        try {
            return Object.assign(def, JSON.parse(localStorage.getItem(key) || '{}'));
        } catch (e) {
            return def;
        }
    }
    function save(key, v) {
        try {
            if (v === null) localStorage.removeItem(key);
            else localStorage.setItem(key, JSON.stringify(v));
        } catch (e) { /* storage full */ }
    }

    // ---- app settings ----
    const BOARDS = {
        slate: ['Slate', '#d8dde7', '#5f6e8b'],
        wood: ['Wood', '#ecd9b9', '#ae8160'],
        green: ['Green', '#ebecd0', '#739552'],
        ocean: ['Ocean', '#dbe6ee', '#4b7c9c'],
        ash: ['Ash', '#cfcfcf', '#757575'],
    };
    const settings = load(SET_KEY, { buzz: true, board: 'slate' });
    function applyBoard() {
        const b = BOARDS[settings.board] || BOARDS.slate;
        document.documentElement.style.setProperty('--sq-light', b[1]);
        document.documentElement.style.setProperty('--sq-dark', b[2]);
    }
    applyBoard();
    function buzz(kind) {
        if (settings.buzz && app.haptic) app.haptic(kind || 'tick');
    }

    // ------------------------------------------------------------------
    // Screens
    // ------------------------------------------------------------------
    const root = el(`
        <div class="app" id="app">
            <section class="screen" id="scr-home" aria-label="Play">
                <header class="bar">
                    <h1 class="wordmark">AggroChess</h1>
                    <a class="pill pill-discord" href="${DISCORD}" target="_blank" rel="noopener">${ICON.discord}<span>Discord</span></a>
                    <a class="pill pill-support" href="${SUPPORT}" target="_blank" rel="noopener">${ICON.heart}<span>Support</span></a>
                </header>
                <div class="scroll" id="home-scroll">
                    <div class="score" id="score"></div>
                    <button class="resume hidden" id="resume" type="button"></button>
                    <div id="home-setup"></div>
                </div>
            </section>

            <section class="screen" id="scr-game" aria-label="Game">
                <header class="bar">
                    <button class="round" id="g-back" aria-label="Back">${ICON.back}</button>
                    <h2 class="bar-title" id="g-title"></h2>
                    <button class="round" id="g-menu" aria-label="Game menu">${ICON.menu}</button>
                </header>
                <div class="g-body">
                    <div class="g-board" id="g-board"></div>
                    <div class="g-info scroll" id="g-info"></div>
                </div>
                <nav class="gbar" aria-label="Game controls">
                    <button id="g-flip">${ICON.flip}<span>Flip</span></button>
                    <button id="g-undo">${ICON.undo}<span>Undo</span></button>
                    <button id="g-review" class="hidden">${ICON.review}<span>Review</span></button>
                    <button id="g-prev">${ICON.back}<span>Previous</span></button>
                    <button id="g-next">${ICON.next}<span>Next</span></button>
                </nav>
            </section>

            <section class="screen" id="scr-puzzles" aria-label="Puzzles">
                <header class="bar"><h2 class="bar-title big">Impossible puzzles</h2></header>
                <div class="scroll" id="pz-scroll"><p class="pz-wait">Setting up the board…</p></div>
            </section>

            <section class="screen" id="scr-games" aria-label="Your games">
                <header class="bar"><h2 class="bar-title big">Your games</h2></header>
                <div class="scroll" id="games-scroll">
                    <div class="empty hidden" id="games-empty">
                        <p>Games you finish are kept here, with your stats and reviews.</p>
                        <button class="btn" id="empty-play">Play a game</button>
                    </div>
                </div>
            </section>

            <section class="screen" id="scr-more" aria-label="More">
                <header class="bar"><h2 class="bar-title big">More</h2></header>
                <div class="scroll" id="more-scroll"></div>
            </section>

            <nav class="tabbar" id="tabbar" aria-label="Sections">
                <button data-go="home">${ICON.play}<span>Play</span></button>
                <button data-go="puzzles">${ICON.puzzles}<span>Puzzles</span></button>
                <button data-go="games">${ICON.games}<span>Games</span></button>
                <button data-go="more">${ICON.more}<span>More</span></button>
            </nav>

            <div class="sheet hidden" id="sheet" role="dialog" aria-modal="true"><div class="sheet-card" id="sheet-card"></div></div>
        </div>`);

    // the site's own elements that the app doesn't show stay in the page, out of sight, because
    // the game code still writes to them
    const store = el('<div class="store" hidden></div>');
    [document.querySelector('.navbar'), document.querySelector('main.play'), document.querySelector('.site-footer')].forEach((n) => n && store.appendChild(n));
    const footerSocials = store.querySelector('.footer-socials');
    document.body.classList.add('in-app');
    document.body.prepend(root, store);

    $('home-setup').appendChild($('setup-card'));
    $('g-board').append($('tag-top'), $('board-wrap'), $('tag-bottom'));
    $('g-info').append($('tab-play'), $('tab-review'));
    $('games-scroll').appendChild($('tab-history'));
    store.append(document.querySelector('#tab-play .actions'), ...document.querySelectorAll('#tab-play .community-card'));

    // colour choice: show the king you will play
    const kings = { w: ['wK'], random: ['wK', 'bK'], b: ['bK'] };
    document.querySelectorAll('.seg').forEach((b) => {
        const pics = kings[b.dataset.side].map((k) => `<img src="assets/pieces/${k}.svg" alt="">`).join('');
        b.innerHTML = `<span class="seg-kings ${b.dataset.side}">${pics}</span><span>${b.textContent}</span>`;
    });

    // the rating slider opens below the choice: bring it clear of the Play button
    document.querySelector('.seg-elo[data-elo="pick"]').addEventListener('click', () =>
        requestAnimationFrame(() => $('elo-box').scrollIntoView({ behavior: 'smooth', block: 'nearest' })));

    let screen = 'home';
    let gameFrom = 'home'; // where the back arrow in a game leads
    let puzzlesLoaded = false;

    function show(name) {
        if (name === screen && root.dataset.screen) return;
        if (screen === 'puzzles' && name !== 'puzzles') stopPuzzle();
        if (name === 'game') gameFrom = screen === 'games' ? 'games' : 'home';
        screen = name;
        root.dataset.screen = name;
        root.querySelectorAll('.screen').forEach((s) => s.classList.toggle('on', s.id === 'scr-' + name));
        root.querySelectorAll('#tabbar button').forEach((b) => {
            const on = b.dataset.go === name;
            b.classList.toggle('on', on);
            if (on) b.setAttribute('aria-current', 'page');
            else b.removeAttribute('aria-current');
        });
        if (name === 'games') G.setTab('history');
        else if (S.tab === 'history') G.setTab('play');
        if (name === 'home') renderHome();
        if (name === 'puzzles') openPuzzles();
        if (name === 'game') layout();
        awake();
    }

    root.querySelectorAll('#tabbar button').forEach((b) =>
        b.addEventListener('click', () => {
            buzz();
            if (b.dataset.go === screen) root.querySelector('.screen.on .scroll').scrollTo({ top: 0, behavior: 'smooth' });
            else show(b.dataset.go);
        })
    );
    $('empty-play').addEventListener('click', () => show('home'));

    // the screen stays on during a game, a review and a puzzle, like in any chess app
    function awake() {
        if (!app.keepAwake) return;
        app.keepAwake((screen === 'game' && (G.isLiveGame() || S.reviewing)) || screen === 'puzzles');
    }

    // ------------------------------------------------------------------
    // Play (home)
    // ------------------------------------------------------------------
    function renderHome() {
        const games = G.loadHistory();
        const n = { win: 0, loss: 0, draw: 0 };
        let sacs = 0;
        for (const x of games) {
            n[G.outcomeFor(x)]++;
            sacs += (x.sacs || []).filter(Boolean).length;
        }
        const facts = [
            n.draw && `${n.draw} draw${n.draw === 1 ? '' : 's'}`,
            sacs && `${sacs} sacrifice${sacs === 1 ? '' : 's'} thrown at you`,
        ].filter(Boolean);
        const note = facts.join(' · ') || 'It gives up pieces to get at your king.';
        $('score').innerHTML = `
            <div class="score-side"><span class="score-n">${n.win}</span><span class="score-who">You</span></div>
            <span class="score-dash" aria-hidden="true"></span>
            <div class="score-side it"><span class="score-n">${n.loss}</span><span class="score-who">AggroChess</span></div>
            <p class="score-note">${note}</p>`;

        const live = G.isLiveGame();
        const r = $('resume');
        r.classList.toggle('hidden', !live && !root.classList.contains('restoring'));
        if (!live && root.classList.contains('restoring')) r.innerHTML = '<span class="resume-title">Opening your game…</span>';
        if (live) {
            const game = G.g();
            const mine = S.stm === game.player;
            const move = G.moveNo(game.moves.length).num;
            r.innerHTML = `
                ${miniBoard(S.fens[S.fens.length - 1], game.player === 'b')}
                <span class="resume-text">
                    <span class="resume-title">Game in progress</span>
                    <span class="resume-sub">You are ${game.player === 'w' ? 'White' : 'Black'} · move ${move}<br>${gameName(game)}</span>
                    <span class="resume-turn">${mine ? 'Your move' : "AggroChess's move"}</span>
                    <span class="btn">Continue</span>
                </span>`;
        }
    }

    const gameName = (game) => (game.tc && game.tc !== 'none' ? G.tcLabel(game.tc) : 'Casual game') + (game.elo ? ` · vs ${game.elo}` : '');

    function miniBoard(fen, flip) {
        const cells = [];
        for (const ch of String(fen || '').split(' ')[0]) {
            if (ch === '/') continue;
            if (ch >= '1' && ch <= '8') for (let i = 0; i < Number(ch); i++) cells.push('');
            else cells.push(ch);
        }
        while (cells.length < 64) cells.push('');
        const out = cells.map((p, i) => {
            const dark = ((i >> 3) + (i & 7)) % 2 === 1;
            const img = p ? `<img src="assets/pieces/${p === p.toUpperCase() ? 'w' : 'b'}${p.toUpperCase()}.svg" alt="">` : '';
            return `<i class="${dark ? 'd' : 'l'}">${img}</i>`;
        });
        if (flip) out.reverse();
        return `<span class="mini" aria-hidden="true">${out.join('')}</span>`;
    }

    $('resume').addEventListener('click', () => {
        if (!G.isLiveGame()) return;
        buzz();
        show('game');
        wake();
    });

    // ------------------------------------------------------------------
    // Game
    // ------------------------------------------------------------------
    $('g-back').addEventListener('click', () => show(gameFrom));
    $('g-menu').addEventListener('click', gameMenu);
    const press = (id, target) => $(id).addEventListener('click', () => { buzz(); $(target).click(); });
    press('g-flip', 'btn-flip');
    press('g-undo', 'btn-undo');
    press('g-prev', 'nav-prev');
    press('g-next', 'nav-next');
    $('g-review').addEventListener('click', () => {
        buzz();
        if (S.tab === 'review' && !S.reviewing) G.setTab('play');
        else G.startReview();
    });
    // holding the arrows jumps to the start or the end
    [['g-prev', 'nav-first'], ['g-next', 'nav-last']].forEach(([id, target]) =>
        $(id).addEventListener('contextmenu', (e) => {
            e.preventDefault();
            buzz();
            $(target).click();
        })
    );

    function gameMenu() {
        const game = G.g();
        const live = G.isLiveGame();
        const has = game && game.moves.length > 0;
        const abort = $('btn-resign').textContent === 'Abort';
        openSheet([
            !live && { icon: 'plus', text: 'New game', run: () => show('home') },
            has && { icon: 'share', text: 'Share game', run: () => G.openShare(game) },
            has && { icon: 'file', text: 'Save as PGN', run: () => G.downloadPgn(game) },
            !$('from-here-row').classList.contains('hidden') && { icon: 'from', text: 'Play from this position', run: () => $('btn-from-here').click() },
            { icon: Sound.enabled ? 'muted' : 'sound', text: Sound.enabled ? 'Turn sounds off' : 'Turn sounds on', run: () => { $('btn-sound').click(); renderMore(); } },
            live && {
                icon: 'flag', danger: true, text: abort ? 'Abort game' : 'Resign',
                run: () => abort
                    ? ($('btn-resign').click(), show('home'))
                    : openSheet([{ icon: 'flag', danger: true, text: 'Resign', run: () => $('btn-resign').click() }], 'Resign this game?'),
            },
        ], null);
    }

    // The board takes the full width; on short or wide screens it shrinks so the clocks, the
    // status and the controls stay visible.
    function layout() {
        const body = root.querySelector('.g-body');
        const w = body.clientWidth;
        const h = body.clientHeight;
        if (!w || !h) return;
        const wide = w > h;
        root.classList.toggle('wide', wide);
        const tags = 88;
        const size = wide ? Math.min(h - tags, w * 0.6) : Math.min(w, h - tags - 116, 720);
        $('g-board').style.setProperty('--bs', Math.max(200, Math.floor(size / 8) * 8) + 'px');
    }
    window.addEventListener('resize', layout);

    // ---- keep the running game, so it survives Android closing the app ----
    let lastId = null;
    let lastMoves = -1;
    let restored = false;
    let paused = false; // a restored game waits for "Continue"

    function saveLive() {
        if (!restored) return;
        if (!G.isLiveGame()) return save(LIVE_KEY, null);
        const c = S.clock && { w: G.clockLeft('w'), b: G.clockLeft('b'), inc: S.clock.inc };
        save(LIVE_KEY, { game: G.g(), clock: c || null });
    }

    async function restoreLive() {
        const v = load(LIVE_KEY, {});
        restored = true;
        root.classList.remove('restoring');
        if (!v.game || !Array.isArray(v.game.moves) || v.game.result) return;
        S.game = v.game;
        S.mode = 'play';
        S.clock = v.clock ? { w: v.clock.w, b: v.clock.b, inc: v.clock.inc, running: null, since: 0 } : null;
        S.flipped = v.game.player === 'b';
        S.fens = [G.startFenOf(v.game)];
        S.view = null;
        S.engineInfo = 'Picked up where you left off.';
        lastId = v.game.id;
        paused = true;
        G.buildBoard();
        await G.syncPosition();
        await G.ensureAllFens();
        G.updatePlayerSacs(false);
        lastMoves = v.game.moves.length;
        G.render();
        renderHome();
    }

    function wake() {
        if (!paused) return;
        paused = false;
        const game = G.g();
        if (S.clock && game.moves.length >= 2) G.startClock(S.stm);
        if (S.stm !== game.player) G.maybeEngineMove();
        G.render();
    }

    document.addEventListener('visibilitychange', () => document.hidden && saveLive());

    // ---- called by the game code after every change ----
    function onRender() {
        const game = G.g();
        const live = G.isLiveGame();
        if (S.ready && !restored) {
            restoreLive().catch((e) => { console.error(e); save(LIVE_KEY, null); });
            return;
        }
        if (game && game.id !== lastId) {
            lastId = game.id;
            lastMoves = 0;
            paused = false;
            show('game');
        }
        const n = game ? game.moves.length : 0;
        if (n > lastMoves && lastMoves >= 0 && live) {
            const engineSac = game.sacs[n - 1];
            buzz(engineSac ? 'heavy' : 'move');
        }
        if (n !== lastMoves || !live) saveLive();
        lastMoves = n;

        $('g-title').textContent = !game ? 'New game' : live ? gameName(game) : S.tab === 'review' ? 'Game review' : 'Finished game';
        $('g-undo').classList.toggle('hidden', !live);
        $('g-review').classList.toggle('hidden', live);
        $('g-undo').disabled = $('btn-undo').disabled;
        $('g-review').disabled = !game || n < 2 || S.reviewing;
        $('g-review').classList.toggle('on', S.tab === 'review');
        $('g-prev').disabled = $('nav-prev').disabled;
        $('g-next').disabled = $('nav-next').disabled;
        root.classList.toggle('live', live);
        root.classList.toggle('reviewing', S.tab === 'review');
        // the move list is one line in the app: keep the current move in sight
        const strip = $('moves');
        const cur = strip.querySelector('.current');
        if (cur) strip.scrollLeft = cur.offsetLeft - strip.offsetLeft - strip.clientWidth / 2;
        if (screen === 'home') renderHome();
        $('games-empty').classList.toggle('hidden', G.loadHistory().length > 0);
        $('tab-history').classList.toggle('none', G.loadHistory().length === 0);
        awake();
    }

    function onTab(tab) {
        if (tab !== 'history' && screen === 'games' && root.dataset.screen === 'games') show('game');
        $('g-info').scrollTop = 0;
    }

    // ------------------------------------------------------------------
    // Your games: the whole row opens the game
    // ------------------------------------------------------------------
    $('history').addEventListener('click', (e) => {
        const row = e.target.closest('.history-item');
        if (row && !e.target.closest('button')) row.querySelector('[data-act="open"]').click();
    });
    $('history').addEventListener('click', (e) => {
        if (!e.target.closest('[data-act="del"]')) return;
        if (!confirm('Delete this game?')) {
            e.stopPropagation();
            e.preventDefault();
        } else setTimeout(onRender, 0);
    }, true);
    $('btn-clear-history').addEventListener('click', () => setTimeout(onRender, 0));

    // ------------------------------------------------------------------
    // Puzzles: the site's puzzle page, started when it is first opened
    // ------------------------------------------------------------------
    async function openPuzzles() {
        if (puzzlesLoaded) return;
        puzzlesLoaded = true;
        const html = await (await fetch('puzzles.part.html')).text();
        $('pz-scroll').innerHTML = html;
        for (const src of ['js/puzzles-data.js', 'js/puzzles.js']) {
            await new Promise((ok, bad) => {
                const s = document.createElement('script');
                s.src = src;
                s.onload = ok;
                s.onerror = bad;
                document.body.appendChild(s);
            });
        }
        $('pz-list').addEventListener('click', (e) => {
            if (!e.target.closest('button')) return;
            buzz();
            $('pz-scroll').scrollTo({ top: 0, behavior: 'smooth' });
        });
    }
    // the engine thinks for up to a couple of minutes on a puzzle: not while you are elsewhere
    function stopPuzzle() {
        const go = $('pz-go');
        if (go && go.textContent === 'Stop') go.click();
    }

    // ------------------------------------------------------------------
    // More
    // ------------------------------------------------------------------
    function row(o) {
        const tail = 'on' in o ? `<span class="switch ${o.on ? 'on' : ''}" aria-hidden="true"></span>` : `<span class="row-go">${ICON.next}</span>`;
        const inner = `<span class="row-ico">${ICON[o.icon]}</span><span class="row-text"><b>${o.text}</b>${o.sub ? `<small>${o.sub}</small>` : ''}</span>${tail}`;
        return o.href
            ? `<a class="row" href="${o.href}" target="_blank" rel="noopener">${inner}</a>`
            : `<button class="row" type="button" data-set="${o.set}" ${'on' in o ? `role="switch" aria-checked="${o.on}"` : ''}>${inner}</button>`;
    }

    function renderMore() {
        const v = app.version ? app.version() : '';
        $('more-scroll').innerHTML = `
            <a class="promo-link to-discord" href="${DISCORD}" target="_blank" rel="noopener">
                <span class="promo-ico">${ICON.discord}</span>
                <span class="row-text"><b>Join the Discord</b><small>Updates, bug reports and people to show your games to</small></span>
            </a>
            <a class="promo-link to-support" href="${SUPPORT}" target="_blank" rel="noopener">
                <span class="promo-ico">${ICON.heart}</span>
                <span class="row-text"><b>Support AggroChess</b><small>It's free with no ads. A tip pays for the next version</small></span>
            </a>
            <h3 class="group">Settings</h3>
            <div class="rows">
                ${row({ icon: 'sound', text: 'Sounds', set: 'sound', on: Sound.enabled })}
                ${row({ icon: 'buzz', text: 'Vibration', sub: 'A light tap on every move, a stronger one on a sacrifice', set: 'buzz', on: settings.buzz })}
                <div class="row row-boards">
                    <span class="row-ico">${ICON.board}</span>
                    <span class="row-text"><b>Board</b></span>
                    <span class="swatches" role="radiogroup" aria-label="Board colours">${Object.entries(BOARDS).map(([k, b]) =>
                        `<button type="button" role="radio" data-board="${k}" aria-label="${b[0]}" aria-checked="${k === settings.board}" style="background:conic-gradient(${b[2]} 25%,${b[1]} 0 50%,${b[2]} 0 75%,${b[1]} 0)"></button>`).join('')}</span>
                </div>
            </div>
            <h3 class="group">AggroChess</h3>
            <div class="rows">
                ${row({ icon: 'plug', text: 'Use it in other chess apps', sub: 'DroidFish and similar apps find AggroChess on their own', set: 'oex' })}
                ${row({ icon: 'star', text: 'Mr. Brilliant and Wrath on Chessreps', sub: 'Two bots that play with this engine', href: 'https://www.chessreps.com/cursed-bots' })}
                ${row({ icon: 'code', text: 'Source code', sub: 'Free and open source on GitHub', href: REPO })}
                ${row({ icon: 'bug', text: 'Report a bug', sub: 'shifthqsupport@proton.me', href: 'mailto:shifthqsupport@proton.me?subject=AggroChess%20app%20' + encodeURIComponent(v) })}
            </div>
            <div class="socials" id="socials"></div>
            <p class="about">AggroChess ${v} by SHIFT. Everything runs on your phone: no account, no ads, no internet needed.</p>
            <p class="about">Pieces by Colin M.L. Burnett (CC BY-SA 3.0). Game start and end sounds by Enigmahack, from Lichess (AGPL-3.0). Fonts: Inter and Space Grotesk (OFL).</p>`;
        if (footerSocials) $('socials').innerHTML = footerSocials.innerHTML;
    }

    $('more-scroll').addEventListener('click', (e) => {
        const sw = e.target.closest('[data-board]');
        if (sw) {
            settings.board = sw.dataset.board;
            applyBoard();
        } else {
            const b = e.target.closest('[data-set]');
            if (!b) return;
            if (b.dataset.set === 'sound') $('btn-sound').click();
            else if (b.dataset.set === 'buzz') settings.buzz = !settings.buzz;
            else if (b.dataset.set === 'oex') {
                openSheet([{ icon: 'plug', text: 'Got it', run() {} }], 'AggroChess as an engine',
                    'In DroidFish: open the menu, choose Manage chess engines, then Select chess engine, and pick AggroChess. Other apps that support Open Exchange (OEX) engines list it the same way.');
                return;
            }
        }
        save(SET_KEY, settings);
        buzz();
        renderMore();
    });

    // ------------------------------------------------------------------
    // Bottom sheet
    // ------------------------------------------------------------------
    function openSheet(items, title, text) {
        const card = $('sheet-card');
        card.innerHTML = `${title ? `<h3>${title}</h3>` : ''}${text ? `<p>${text}</p>` : ''}`;
        items.filter(Boolean).forEach((it) => {
            const b = el(`<button type="button" class="${it.danger ? 'danger' : ''}">${ICON[it.icon]}<span>${it.text}</span></button>`);
            b.addEventListener('click', () => {
                buzz();
                closeSheet();
                it.run();
            });
            card.appendChild(b);
        });
        if (!text) {
            const c = el('<button type="button" class="cancel">Cancel</button>');
            c.addEventListener('click', closeSheet);
            card.appendChild(c);
        }
        $('sheet').classList.remove('hidden');
    }
    function closeSheet() {
        $('sheet').classList.add('hidden');
    }
    $('sheet').addEventListener('click', (e) => e.target === $('sheet') && closeSheet());

    // ---- the phone's back button: true when the app handled it ----
    function back() {
        if (!$('sheet').classList.contains('hidden')) closeSheet();
        else if (!$('share-modal').classList.contains('hidden')) $('share-close').click();
        else if (screen === 'game') show(gameFrom);
        else if (screen !== 'home') show('home');
        else return false;
        return true;
    }

    window.AggroShell = { onRender, onTab, back, show };
    // a saved game shows up once the engine is loaded: don't offer a new one before that
    root.classList.toggle('restoring', !!load(LIVE_KEY, {}).game);
    renderMore();
    show('home');
    onRender();
})();
