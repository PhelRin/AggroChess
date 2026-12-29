# AggroChess Engine Killer

The strong sister of [AggroChess](../README.md). AggroChess is made to be fun against people; this one is made to beat other engines, and to give up material while it does it. It is an engine of its own: its own search, its own network, its own trainer.

Current version: **1.0.0**. Download `engine_killer.exe` (Windows) or `engine_killer-linux-x86_64` (Linux) from the [latest release](https://github.com/PhelRin/AggroChess/releases/latest).

## How it plays

- **A bigger network.** 768 neurons for each side, with the board mirrored and four sets of weights by where the own king stands. It learned only from AggroChess's and its own games against itself: no other engine's games, scores, networks or code.
- **A second look for a sacrifice.** Until the game has had a real one, every move is searched twice: first for the best move, then only among the moves that give up two points or more right now. The best of those is played when the position stays good enough after it, and when the material really stays gone. It may cost a little in a level game and more in one that is already won.

A real sacrifice here means: the exchange, two pawns, or a piece for a pawn or more, given up by a side that was not behind, still missing three moves later, and meant (the engine still liked its position after the capture). The second half of a trade is none.

## How strong it is

Against [Patricia 5.1](https://github.com/Adam-Kulju/Patricia) at full strength, one of the most aggressive engines there is, at 3 seconds plus 0.03 per move on one thread:

| | Wins | Draws | Losses | Elo | Games with a real sacrifice |
|---|---|---|---|---|---|
| As it comes | 39 | 101 | 74 | about -57 (give or take 35) | 71% |
| Sacrifices switched off, for comparison | 30 | 49 | 36 | about -18 (give or take 50) | 33% |

So it is not quite as strong as Patricia yet, and its sacrifices cost it some points. 35 of its 39 wins had one. Against AggroChess 5.2, with the same number of positions searched for each move, an earlier version won 118 of 120 games.

These were very fast games against our own Linux build of Patricia. Longer games were not tested.

## Using it

It is a UCI engine for normal chess and Chess960: add it to Coliseum or any other chess program. It needs a processor with AVX2 (about 2013 or later).

| Option | Default | |
|---|---|---|
| `Hash` | 16 | Memory for the search, in MB |
| `Threads` | 1 | Processor threads |
| `Move Overhead` | 20 | Milliseconds kept back per move |
| `UCI_Chess960` | false | Chess960 castling |

## Building and training

    cargo build --release

The network is `killer.nnue`. New training games and training:

    engine_killer datagen gen 8 100000000 3000
    cd trainer && cargo build --release
    killer_trainer train ../killer.nnue 16 0.001 0.3 gen_*.bin

`engine_killer spsa tune.txt 8 16000 5000` tunes the numbers of the search by playing itself.

## Licence

GPL-3.0-or-later.
