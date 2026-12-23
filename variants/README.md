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

Download `aggro_variants.exe` (Windows) or `aggro_variants-linux-x86_64` (Linux) from the [latest release](https://github.com/PhelRin/AggroChess/releases/latest). It is a UCI engine: add it to Coliseum, or any other program that supports these variants, and pick the variant there.

| Option | Default | |
|---|---|---|
| `Hash` | 64 | Memory for the search, in MB |
| `Threads` | 1 | Processor threads |
| `Move Overhead` | 20 | Milliseconds kept back per move |
| `UCI_Variant` | `crazyhouse` | The game to play |

The rules, move formats and start positions are the ones Lichess uses. Castling is understood as `e1g1` and as `e1h1`, drops are written `N@f3`.

## How it plays

- **A taste for sacrifices.** A sacrifice of about two pawns or more, aimed at the enemy king, is worth extra to the engine as long as the line behind it holds up. The appetite grows until it has made its first sacrifice of the game. Antichess is left out (there, giving everything away is the point), and crazyhouse gets a small dose, because almost every game there is a sacrificial attack anyway.
- **Its own evaluation for each variant,** learned only from games the engine played against itself. No other engine's games, scores or code are used.

## Building

In this folder:

    cargo build --release

There are no dependencies. To check the rules against python-chess, run `python3 tools/perft_check.py`; `cargo test --release` drives the finished engine over UCI.

To teach it more:

    aggro_variants datagen atomic 200000 2500 4 games.txt
    aggro_variants tune atomic weights/atomic.bin games.txt

## Licence

GPL-3.0-or-later.
