# AggroChess v5.0.0 ⚔️ "The rook that never moves again"

AggroChess 5 is out of development. It now solves **all 24** of its test positions, it is stronger in fast games, and fewer games end without a sacrifice. It also comes with the Android app that arrived in 5.0 Dev 1.

## Smyslov's study, and with it 24 of 24

The one position 5.0 Dev 1 missed was Smyslov's study (1.f6!!). White gives a bishop, and twenty moves later Black is still a piece ahead and cannot move: his rook is pinned on the back rank by a rook that a pawn on the seventh guards, his king cannot step aside without dropping it, and his bishop has to watch the queening square. White's king walks in and wins.

AggroChess did not lack depth here, it lacked the idea. Its network scored the bind as three pawns in Black's favour, so every search that reached it took a draw by repetition, or let Black "pass" (the null move) and called the line refuted. 5.0 knows two things about such pins, at a long think (4 seconds or more for a move):

- **A tied pin** (the pinned piece cannot take the pinning one, only its king guards it, and the king cannot step off the line and keep guarding it) is searched with care: the pinned side may not pass, and the quiet moves of the side holding the pin are not pruned or reduced.
- **A bound side** (on top of that, nothing can ever come to help: the king's squares are shut for good, every other piece is tied to the queening square of a pawn on the seventh, and no pawn can break it up) has its pinned piece counted as nothing.

On the test PC it plays 1.f6 after about 10 seconds on one thread, 8 runs out of 8. Stockfish 16, given a minute on one core, played 1.c7 and scored it 0.00.

**Studies and classics** (`tests/puzzles.epd`, `tests/puzzles_extra.epd`, `tests/famous.epd`), 30 seconds a move:

| | 1 thread | 4 threads |
|---|---|---|
| 5.0 Dev 1 | 22 / 24 | 21 / 24 |
| 5.0 | 24 / 24 | 24 / 24 |

(One run each, both engines running at the same time. Dev 1 solves 23 when it has the machine to itself.)

## A sacrifice in more games

In matches at 40+0.4 the versions before this one sacrificed in about 98 games out of 100. The games without one were of two kinds: draws by repetition, and games AggroChess won without ever giving anything. Until it has sacrificed in a game, 5.0 now:

- **Turns draws down.** A draw counts for less, and less again once the position has been on the board before, so it plays on from a slightly worse position instead of repeating. It does not throw a piece to do so.
- **Pays on the way out of a won game.** With a forced mate in hand it looks for a move that gives up two pawns' worth or more and still wins outright. A sacrifice that has to be taken is always played. One that can be declined is offered at most three times a game, and after that it mates.

It also leaves the opening book as soon as a game starts to repeat. Some book lines end in a repetition (the Dragon's 14...Qg3 15.Bf2 Qf4+ 16.Be3 Qg3), and both sides used to follow them move for move into a draw.

400 games against 5.0 Dev 1 at 40+0.4, two threads each:

| | games with a sacrifice |
|---|---|
| 5.0 Dev 1 | 387 / 400 |
| 5.0 | 393 / 400 |

Of the seven games in which 5.0 gave nothing, two were lost on the clock when the test PC stalled, four were draws it could not turn down (two perpetual checks against it, one ending with insufficient material, one fifty-move draw), and one was a king-and-queen mate.

It cannot be every game. Some draws are forced (a perpetual check against it, a rook ending with nothing left to give), and a game it loses in twenty moves is over before it gets the chance.

## Stronger in fast games

- **The history tables are kept** from one move of a game to the next, instead of starting empty every move.
- **A correction history** adjusts the static evaluation by how far off it was in positions with the same pawns. It is used in fast searches only: at a long think three of the studies were lost with it, so there the search is as it was.

| match | games | result | Elo |
|---|---|---|---|
| both changes on, 3+0.03, one thread | 469 | +243 =36 -190 | +39 (9 to 69) |
| 5.0 against the same build without them, 10+0.1, one thread | 600 | +267 =89 -244 | +13 (-12 to 39) |
| 5.0 against 5.0 Dev 1, 40+0.4, two threads | 400 | +175 =62 -163 | +10 (-21 to 42) |

The gain is clear in very fast games and shrinks as the time goes up; at 40+0.4 it is inside the noise. What the matches do show is that nothing was lost for the studies and the sacrifices.

`aggro_chess bench` now prints **149836 nodes** (it was 170599).

## Also since 4.7.0 (from 5.0 Dev 1)

- **The Android app:** the APK is a real app. Install it and play AggroChess offline on the same board as playaggro.netlify.app. Chess apps such as DroidFish still find it as an engine.
- **Book sacrifices:** when the opening book knows a sacrifice with check (6.Bxf7+! in the Goring Gambit), AggroChess plays it every time instead of by lot.
- **Cut-off searches keep a better move**, Tal's look scans quiet moves for longer, the rescue look searches up to four moves that give material back, stalemate boxes hold against underpromotions, and the evaluation slides towards a draw as the fifty-move count grows.
- **`Hash` option, pondering** and a more forgiving UCI layer.

## Downloads

- `aggro_chess.exe`: Windows (64-bit), UCI engine.
- `aggro_chess-linux-x86_64`: Linux (64-bit, glibc 2.34 or newer), UCI engine.
- `AggroChess-5.0.0.apk`: Android 7.0 or newer (ARM 64-bit and 32-bit, and x86-64). On the phone, open the file and allow the install when Android asks.
- `AggroChess-5.0.0-wasm.zip`: the WebAssembly build with its source, for web projects.

SHA-256 checksums are in `SHA256SUMS.txt`.
