# AggroChess Engine Killer

The strong sister of [AggroChess](../README.md). AggroChess is made to be fun against people; this one is made to beat other engines, and to give up material while it does it. It is an engine of its own: its own search, its own network, its own trainer.

**Work in progress.** There is no release yet.

## How it plays

- **A bigger network.** 768 neurons for each side, with the board mirrored and four sets of weights by where the own king stands. It learned only from AggroChess's and its own games against itself: no other engine's games, scores, networks or code.
- **A second look for a sacrifice.** Until the game has had a real one, every move is searched twice: first for the best move, then only among the moves that give up two points or more right now. The best of those is played when the position stays good enough after it, and when the material really stays gone. It may cost a little in a level game and more in one that is already won.

A real sacrifice here means: the exchange, two pawns, or a piece for a pawn or more, given up by a side that was not behind, still missing three moves later, and meant (the engine still liked its position after the capture). The second half of a trade is none.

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
