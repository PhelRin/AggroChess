# AggroChess Variants

The sister engine of [AggroChess](../README.md) for the games that are not quite chess. It attacks, and it gives up material to do it.

| Variant | `UCI_Variant` | How you win |
|---|---|---|
| Crazyhouse | `crazyhouse` | Checkmate, with captured pieces dropped back on the board |
| Atomic | `atomic` | Checkmate, or blow up the king |
| Antichess | `antichess` | Lose all your pieces, or run out of moves |
| Horde | `horde` | White: checkmate. Black: capture all 36 pawns |
| King of the Hill | `kingofthehill` | Checkmate, or walk your king to the centre |
| Three-check | `3check` | Checkmate, or give check three times |
| Racing Kings | `racingkings` | Get your king to the eighth rank first |

For normal chess and Chess960, use AggroChess itself.

## Using it

Download `aggro_variants.exe` (Windows) or `aggro_variants-linux-x86_64` (Linux) from the [AggroChess Variants 1.1 release](https://github.com/PhelRin/AggroChess/releases/tag/variants-v1.1.0). It is a UCI engine: add it to Coliseum, or any other program that supports these variants, and pick the variant there.

| Option | Default | |
|---|---|---|
| `Hash` | 64 | Memory for the search, in MB |
| `Threads` | 1 | Processor threads |
| `Move Overhead` | 20 | Milliseconds kept back per move |
| `UCI_Variant` | `crazyhouse` | The game to play |

The rules, move formats and start positions are the ones Lichess uses. Castling is understood as `e1g1` and as `e1h1`, drops are written `N@f3`.

## How it plays

- **It wants to sacrifice.** Until a game has had a real sacrifice (material given up on purpose, two pawns or more, that stays given up), the engine spends part of its time looking for one. It plays it when it is about as good as the best move, or when the game stays won anyway. After that it simply plays its best moves. Antichess is left out: there, giving everything away is the point.
- **Its own evaluation for each variant:** hand-made features and a small neural network, trained together, only on games the engine played against itself. No other engine's games, scores or code are used.

## Building

In this folder:

    cargo build --release

There are no dependencies. To check the rules against python-chess, run `python3 tools/perft_check.py`; `cargo test --release` drives the finished engine over UCI.

To teach it more:

    aggro_variants datagen atomic 200000 400 4 games.txt
    aggro_variants tune atomic weights/atomic.bin games.txt

The networks here were trained on 3 to 6 million positions per variant. `tools/referee` is a small match program for testing. It plays two UCI engines against each other and counts real sacrifices strictly (the rule is in `scan` in its source).

## Licence

GPL-3.0-or-later.
