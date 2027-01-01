# AggroChess ⚔️

**AggroChess** is an aggressive, sacrificial chess engine written in Rust, in the spirit of Mikhail Tal. It is built to be *fun to play against*: it castles into attacks, throws pawns at your king, keeps pieces on the board, avoids draws, and will happily give up material to rip your king open. The goal is not to beat Stockfish. The goal is to play the kind of chess people enjoy losing to (and occasionally beating).

Current version: **5.3.0**. What changed in each version is on the [Releases](https://github.com/PhelRin/AggroChess/releases) page.

* **Play it in your browser:** https://playaggro.netlify.app/ (game review, clocks, premoves, play from any position, share links and highlight clips).
* **Play it on Android:** the APK in the [latest release](https://github.com/PhelRin/AggroChess/releases/latest) is an app: install it and play AggroChess offline. Chess apps such as DroidFish can also use it as their engine.
* **Watch it solve puzzles:** https://playaggro.netlify.app/puzzles.html
* **Use it in a chess GUI:** download `aggro_chess.exe` (Windows) or `aggro_chess-linux-x86_64` (Linux) from the latest release. It is a standard UCI engine, so it works in Coliseum, Arena, Cute Chess, BanksiaGUI, lichess-bot and others. The release also has a WebAssembly build for web projects.
* **Set it on other engines:** `engine_killer.exe` (Windows) and `engine_killer-linux-x86_64` (Linux) in the same release are **AggroChess Engine Killer**, its strong sister engine, made to beat other engines while still giving up material. See [killer/](killer/README.md).
* **Play variants with it:** `aggro_variants.exe` (Windows) and `aggro_variants-linux-x86_64` (Linux) in the same release are **AggroChess Variants**, its sister engine for crazyhouse, atomic, antichess, horde, king of the hill, three-check and racing kings. See [variants/](variants/README.md). Chess960 is played by AggroChess itself.

## What it does

### A real sacrifice in nearly every game it wins

AggroChess keeps track of whether it has sacrificed yet in the current game. Until it has, its appetite for a sacrifice grows from move 20, and faster once the game is decided either way. After that, extra sacrifices have to be close to sound on their own.

A won game should not end without one:

* **It looks for one.** Once it is clearly winning and has not made a real sacrifice yet, it checks every sacrifice on the board one by one. It plays the best one that stays given up and still leaves it clearly winning.
* **A mate can wait.** With a forced mate in hand it looks for a move that gives up two pawns' worth or more and still wins. A sacrifice that has to be taken is always played; one that can be declined is offered at most three times a game, and then it just mates.
* **It turns draws down.** A draw counts for less, and less again when the position has already been on the board once, so it plays on from a slightly worse position instead of repeating moves.

What counts as a real sacrifice: two points or more (the exchange, two pawns, a piece for a pawn) given up on purpose, and still missing three moves later or when the game is won. The second half of a trade does not count, and neither does a piece that was being lost anyway.

It keeps a quarter of its time for this when the program gives it a fixed time per move.

By that strict count, in very fast test games (3+0.03), 219 of its 225 wins against version 5.1 had a real sacrifice (5.1: 119 of its 182 wins). Against Stockfish 19 limited to 1400, 1800, 2200 and 2600 (5+0.05) it was 118 of 130 wins. Counting lost and drawn games too, it is about four games in five.

### It plays the famous sacrifices

Given 30 seconds on one core, it finds all 19 positions of `tests/famous.epd`, among them Morphy's 10.Nxb5 and 13.Rxd7 from the Opera Game, Fischer's 11...Na4 and 17...Be6 against Byrne, the Evergreen Game's 20.Rxe7+, Kasparov's 24.Rxd4 against Topalov, Rubinstein's 22...Rxc3, Edward Lasker's 11.Qxh7+, Botvinnik's 30.Ba3 against Capablanca, Kotov's 30...Qxh3+, Nezhmetdinov's 24...Rxf4 and Wei Yi's 22.Rxf7. It finds them with the colours swapped too, five runs out of five each way (5.2).

### It solves studies that engines get wrong

30 seconds, 1 thread, each position run five times as it is and five times with the colours swapped (5.2):

| Puzzle | As it is | Colours swapped |
|---|---|---|
| Plaskett's Puzzle, 1.Nf6+!! (the one only Tal solved) | 5 / 5 | 5 / 5 |
| Plaskett's Puzzle, the Tal move 3.Bc2+!! | 5 / 5 | 5 / 5 |
| Topalov-Shirov 1998, 47...Bh3!! | 5 / 5 | 5 / 5 |
| Asauskas-Malisauskas 2004, Qf6+!! | 5 / 5 | 5 / 5 |
| Penrose's Puzzle (holds the fortress) | 6 / 6 | not run |
| The Weird Check, 1.Rd6+!! | 5 / 5 | 3 / 5 |
| Friedel's study, 1.Ba4+!! | 5 / 5 | 5 / 5 |
| The Nc6 study, 1.Nc6!! | 5 / 5 | 5 / 5 |
| Amann's study, 1.Qd8!! | 5 / 5 | 5 / 5 |
| The Rxh1 study, 1.Rxh1!! | 5 / 5 | 5 / 5 |
| Salai's study, 1.f4!! | 5 / 5 | 5 / 5 |
| Smyslov's study, 1.f6!! | 5 / 5 | 5 / 5 |

These need the time: on a processor that is busy with other work, the hardest ones are missed more often.

The positions are in `tests/`. For comparison, Stockfish 17.1 was given the first seven at the same setting (30 seconds, one core) when they were added: it missed both Plaskett positions, the Weird Check and Friedel's study, found Qf6+ in one of two runs, and held Penrose's fortress while scoring it as lost. That is one setting; with more threads or more time its results can differ. Stockfish 16, given Smyslov's study for a minute on one core, played 1.c7 and scored it 0.00.

How it finds them, when it has at least 4 seconds for a move:

* **Tal's look:** sacrifices get a search of their own, apart from the main search, and so do quiet moves whose main line goes on with a sacrifice.
* **Rescue look:** in a lost endgame, every move that gives material back gets its own search, so a saving sacrifice or a stalemate is not pruned away.
* **A mate prover** that hunts for a forced mate when it is down material near your king.
* **Fortress knowledge:** locked pawn walls, sealed positions, stalemate boxes, bishops walled in by pawns.
* **Tied pins:** a piece pinned to its king that cannot take the pinning piece, with a king that cannot step aside and still guard it. The pinned side has few useful moves left, so the search does not let it pass (zugzwang decides these positions) and does not prune or reduce the quiet moves of the side holding the pin. When nothing can ever break the pin, the pinned piece counts for nothing. That is Smyslov's 1.f6!!: Black ends up a piece ahead with a rook that can never move again.
* **No time wasted:** a sacrifice that turns the game round is followed until it does, a hopeless one is dropped early, and time left over goes back to the main search.
* **Extra networks** for endings (see below).

Fast games are not affected by any of that.

## How it plays

* **Sacrifices, and plans them:** a sacrifice aimed at your king gets a bonus of about 3 pawns when it brings real attackers, and it may play one when the line looks up to about a pawn worse. At a long think, a move that simply leaves a rook or the queen to be taken gets half of that. The bonus also applies to its next move, so it steers towards positions where a sacrifice will be there. A second sacrifice a move or two after the first (a Tal chain) keeps a real bonus as long as the first one is working.
* **Gives material back:** when you sacrificed first and it is ahead without clearly winning, returning some of it counts as a sacrifice too.
* **Attacks:** a king-danger model that grows quadratically with the attackers, safe checks and holes around your king. Aggression (220%) multiplies the danger it creates against *your* king, not how it judges its own. A pawn on h6 or a6 against your castled king (the king clamp) is valued for the mate threats it brings later.
* **Forcing moves first:** when moves are close, it prefers checks, captures and moves into your king zone.
* **Avoids draws:** contempt 50, so it treats a draw as a small loss and plays on. Until it has sacrificed in the game, a draw costs it more (see above).
* **Finishes beautifully:** with a forced mate, it prefers a mate that starts with a sacrifice (a queen sacrifice above all) if that still mates within two moves of the fastest one. Instead of a plain Re8#, you get Qd8+! Bxd8 Re8#.
* **Swindles when worse:** it looks at its best move plus up to five that are nearly as good, checks every reply you could make to each, and plays the one where most of your natural replies would throw your advantage away.
* **Keeps pieces on:** every trade costs it, queen trades a lot, and more again when it is behind.

### Opening book

About 300 hand-picked lines covering both colours, all built in (no file needed):

* **White:** King's Gambit, Evans Gambit, Danish Gambit, Göring Gambit, Fried Liver, Smith-Morra, Vienna Gambit, Blackmar-Diemer, Milner-Barry (against the French), Alekhine-Chatard, Staunton Gambit (against the Dutch), the Tennison Gambit and the Halloween Gambit, plus sharp English lines after 1.c4.
* **Black:** the three-pawn Scandinavian (1.e4 d5 2.exd5 c6 3.dxc6 Nf6 4.cxb7 Bxb7), Stafford, Traxler, Schliemann, Latvian Gambit, Albin Counter-Gambit (with the Lasker trap), Englund Gambit, Benko, Budapest and From's Gambit, plus answers to 1.c4, 1.Nf3, 1.f4, 1.b3, 1.g3, 1.b4 and other offbeat first moves.

Every line is checked for legality by a test, and every book move was screened with a neutral analysis to remove real blunders. The gambits stay in.

### Strength

AggroChess is deliberately weaker than it could be: its speculative sacrifices cost it games a calmer version of itself would win. It is still far stronger than most human players. The score it reports is what it thinks the position is worth, without the bonus it gives itself for sacrifices.

## Projects using AggroChess

* **[Coliseum](https://github.com/PhelRin/coliseum)**: a chess engine manager for tournaments and SPRT tests. AggroChess comes with it, and you can play against it in two clicks.
* **[playaggro.netlify.app](https://playaggro.netlify.app/)**: AggroChess in the browser, built to WebAssembly.
* **[Chessreps cursed bots](https://www.chessreps.com/cursed-bots)**: Mr. Brilliant and Wrath, two of the Croissant bots, play with AggroChess in the browser. Mr. Brilliant thinks 2.5 seconds a move, Wrath about 0.35.
* **[ChessVision](https://github.com/awne8886/chessvis)** by awne8886: a Firefox add-on that plays chess.com's computer bots, with AggroChess as one of its engines in a multi-threaded browser build. The helper threads in v4.7.0 started there.
* **[A.C.A.S](https://github.com/Psyyke/A.C.A.S)** by Psyyke: a chess assistant that runs outside engines. It changed how it sends search commands so AggroChess's long thinks work, and its tests use AggroChess.
* **[learn-chess](https://github.com/protoEvangelion/learn-chess)** by protoEvangelion: a free 3D chess app with an AI coach. Its game review asks AggroChess for a sacrifice the player could have played, then lets Stockfish judge it.

Two projects have also written about AggroChess:

* **[ARIA](https://github.com/cossonn-coder/aria)** by NicoTagada, a French chess coach, [tested AggroChess 4.5.0](https://github.com/cossonn-coder/aria/blob/main/docs/sprint49/audit_aggrochess.md). That test led to v4.6.0's set of famous sacrifices (`tests/famous.epd`) and its fix for `go movetime 4000`.
* **[Magic Chess](https://github.com/AchillesHubTeam/magic-chess)**, a Tal-inspired engine built on Stockfish 19, quotes AggroChess's release notes in its research notes.

Using AggroChess in a project of your own? Open an issue and it can be added here.

## Under the hood

* **Evaluation (`src/nnue.rs`, `src/eval.rs`):** an NNUE with 768 inputs (piece and square), a 256-neuron hidden layer for each side, SCReLU activation and 8 output buckets by the number of pieces on the board, updated incrementally as the search makes moves. It was trained **only on AggroChess's own self-play games** (about 63 million positions since 5.2): no Stockfish or Leela data, no outside nets. The personality (king danger against *your* king, trade aversion, pieces aimed at the king) is added on top of it. A classical evaluation takes over against a bare king and in pawnless endgames with five pieces or fewer.
* **An endgame network (`aggro-eg.nnue`):** a search that starts with 16 pieces or fewer on the board uses the network of versions 4 and 5 throughout. The new main network is better in the middlegame, the older one is surer of fortresses and queen-against-rook endings.
* **A buried-bishop network (`aggro-ocb.nnue`):** opposite-coloured bishop endings in which one bishop is buried behind its own pawns are judged by a network of their own (the main network trained further). The positions it learned from were labelled by long AggroChess searches, not by game results; `trainer/themes/` has the recipe. 
* **Search (`src/search.rs`):** iterative deepening, aspiration windows, principal variation search, a lock-free shared hash table and Lazy SMP. Null-move pruning, reverse futility pruning, razoring, late move reductions and pruning, singular extensions. The history tables are kept from one move of a game to the next, and in fast searches a correction history adjusts the static evaluation by how far off it was in positions with the same pawns. Static-exchange pruning is lenient for moves into the enemy king zone, so sacrifices are searched deeply enough to be proven. On top of that, at long thinks: Tal's look, the rescue look and the mate prover (`src/matesearch.rs`).
* **Training (`src/datagen.rs`, `trainer/`):** `aggro_chess datagen` plays self-play games with the personality off and writes quiet positions with the search score and the game result; `aggro_chess label` searches chosen positions far deeper and writes them with that score. The trainer is plain Rust with no outside libraries.

## UCI options

Only seven settings are exposed. Everything else is fixed: Aggression 220, Sacrifice Appetite 300 (growing until it has sacrificed, then 60), Contempt 50, swindles on, 50 ms move overhead.

| Option | Default | What it does |
|---|---|---|
| `Threads` | CPU cores (max 8) | How many CPU threads the engine uses. |
| `BookPath` | ph-gambitbook.bin | Optional Polyglot `.bin` opening book, used only after the built-in gambit lines run out. If the file doesn't exist, the engine thinks for itself from there. |
| `Hash` | 128 | Hash table size in MB, made at the next `isready`. With several threads 128 MB fills within seconds, so long analysis gains from more. |
| `UCI_Chess960` | false | Chess960 (Fischer Random). GUIs switch it on by themselves for a Chess960 game. The built-in opening book is only used from the normal starting position. |
| `UCI_LimitStrength` | false | Play at the rating set in `UCI_Elo` instead of full strength. |
| `UCI_Elo` | 1500 | The rating to play at, 800 to 2400. It looks at fewer positions, judges them less exactly and overlooks moves, but keeps its appetite for sacrifices. Measured against Stockfish 19 set to the same rating; below 1320 it is an estimate. Analysis (`go infinite`) is never weakened. |
| `Ponder` | false | Tells the GUI the engine can think on the opponent's time (`go ponder`, `ponderhit`). The engine also names the reply it expects: `bestmove e7d6 ponder c3c4`. |

To change the personality, edit `AGGRESSION` or `KING_CLAMP` in `src/eval.rs`, or `SACRIFICE_BONUS`, `AFTER_SAC_BONUS`, `CHAIN_BONUS` and the sacrifice pressure settings (`PRESSURE_START`, `PRESSURE_STEP`) in `src/search.rs`, and rebuild.

## Building from source

1. Install [Rust](https://www.rust-lang.org/).
2. Clone the repository and build:
   ```bash
   cargo build --release
   ```
3. Find the binary at `target/release/aggro_chess.exe` (Windows) or `target/release/aggro_chess` (Linux/macOS). The opening book and all three networks are built in; `ph-gambitbook.bin` next to it is optional.

`cargo test --release` runs the test suite. `aggro_chess bench` prints a node count that is the same for every correct build of a version (199334 for v5.3.0), and the speed of your machine.

### Retraining the network

1. Generate self-play data (here 2 threads, 1 million positions, 3000 nodes per move):
   ```bash
   aggro_chess datagen data/run1 2 1000000 3000
   ```
2. Train (30 passes over the data, learning rate 0.001, 30% weight on game results):
   ```bash
   cd trainer && cargo build --release
   ./target/release/aggro_trainer train ../aggro.nnue 30 0.001 0.3 ../data/run1_0.bin ../data/run1_1.bin
   ```
   Put an existing `.nnue` file among the inputs to carry on from it instead of starting fresh.
3. Rebuild the engine. If the new network's scores come out on a different scale, adjust `OUT_SCALE` in `src/nnue.rs` (`aggro_chess evalcmp <data file>` prints classical and network evaluations side by side).

---
© 2026 SHIFT · [Play online](https://playaggro.netlify.app/) · [Discord](https://discord.com/invite/uwrQMSsjRM)
