# AggroChess v5 Dev 1 ⚔️ (pre-release)

A development build of AggroChess 5: the work so far on the endgame studies, plus a new Android app. It is a pre-release: the stable version is still [v4.7.0](https://github.com/PhelRin/AggroChess/releases/tag/v4.7.0), and [playaggro.netlify.app](https://playaggro.netlify.app) stays on it for now.

## The Android app

The APK is now a real app. Install it and **AggroChess** shows up on your home screen. Open it and you play AggroChess on the same board as playaggro.netlify.app: time controls, a custom start position, game review, puzzles and your saved games. Everything runs on the phone. The app works offline and doesn't ask for internet access.

- **Saving games:** the PGN, picture and clip buttons save to your Downloads folder (Android 10 and newer) or open the share menu (older phones).
- **Still an engine for other apps:** DroidFish and other chess apps that load outside engines still find it, now as "AggroChess 5.0.0-dev.1".
- **It replaces the old app:** it installs as an update over the 4.7.0 "AggroChess Engine" app. The engine's name changed, so DroidFish may ask you to pick it again.

The engine inside the app is the WebAssembly build of 5.0 Dev 1 (one thread). DroidFish and other chess apps get the native build (ARM, or x86-64 on Chromebooks and emulators).

## What changed in the engine

Apart from the book change, these only apply when it has time to think (4 seconds or more for a move), so fast games play as in 4.7.0 once out of the book.

- **Book sacrifices:** when the opening book knows a sacrifice with check (6.Bxf7+! in the Goring Gambit), AggroChess plays it every time instead of by lot.
- **Cut-off searches keep a better move:** if the clock stops a search part-way through and a new move has already beaten the old best one, the new move is played. Salai's 1.f4!! turned up right at the end of the time and used to be lost this way.
- **Tal's look:** the quick scan of quiet moves gets more time, so it reaches the depth it needs more often (Amann's 1.Qd8!).
- **Rescue look:** in a lost endgame it searches up to four moves that give material back, each with its own share of the time. Sacrifices that keep the game going no longer stop it in lost endgames without queens (the Rxh1 study, 1.Rxh1!!).
- **Stalemate fortresses:** a stalemate box still holds when the attacker promotes to a bishop or knight, and a piece locked in such a box no longer counts as a sacrifice.
- **The fifty-move rule:** the evaluation slides towards a draw as the fifty-move count grows, so it stops chasing "winning" positions it cannot actually convert.

`aggro_chess bench` still prints **170599 nodes**, because the search changes don't touch fast searches.

## Test results

**Studies and classics** (`tests/puzzles.epd`, `tests/puzzles_extra.epd`, `tests/famous.epd`), 30 seconds a move, 1 thread: **23 of 24**. The one it misses is Smyslov's study (1.f6!!). Stockfish 16 misses it too at that setting: it needs the move handed to it and about 30 seconds on two cores at depth 54. The win is a bind that lasts twenty moves, and AggroChess finds it once the bind is on the board, but not from the start.

**Strength:** not measured directly against 4.7.0. The two steps were measured separately:

| Match | Games | Result |
|---|---|---|
| The v5 work against 4.7.0, 20+0.2 | 200 | about −14 Elo (95%: −59 to +31) |
| The endgame fixes on top of it, 40+0.4 | 400 | about −17 Elo (95%: −48 to +15) |

Each result is within the noise, but both lean below zero, which is why this is a dev build. It sacrificed in 197 of 200 and 391 of 400 games.

## Downloads

- `aggro_chess.exe`: Windows (64-bit), UCI engine.
- `aggro_chess-linux-x86_64`: Linux (64-bit, glibc 2.34 or newer), UCI engine.
- `AggroChess-5.0.0-dev.1.apk`: Android 7.0 or newer (ARM 64-bit and 32-bit, and x86-64). On the phone, open the file and allow the install when Android asks.
- `AggroChess-5.0.0-dev.1-wasm.zip`: the WebAssembly build with its source, for web projects.

SHA-256 checksums are in `SHA256SUMS.txt`.
