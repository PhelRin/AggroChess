The whole AggroChess family in one release: **Engine Killer 1.0**, which is new, together with **AggroChess 5.2** and **AggroChess Variants 1.1**.

## Which one do I want?

| Engine | Made for |
|---|---|
| AggroChess 5.2 | Playing against people: aggressive, fun, and it can be beaten |
| Engine Killer 1.0 | Taking on other engines: much stronger, and it still sacrifices |
| Variants 1.1 | Crazyhouse, atomic, antichess, horde, king of the hill, three-check and racing kings |

## New: Engine Killer 1.0

- An engine of its own, with its own search and a bigger neural network. It learned from about 179 million positions, all from its own and AggroChess's games against themselves.
- Until a game has had a real sacrifice, it takes a second look at every move for one: two points or more, given up on purpose, that stay given up. The longer the game goes on without one, the more it wants it.
- It plays normal chess and Chess960.

How strong is it? I measured it against Patricia 5.1 at full strength, in very fast games (3 seconds plus 0.03 per move, one thread): 39 wins, 101 draws and 74 losses, about 57 Elo behind (give or take 35). It made a real sacrifice in 71% of those games and in 35 of its 39 wins. So it does not beat Patricia yet. That is the next goal.

## Good to know

- Engine Killer needs a processor with AVX2 (about 2013 or later).
- AggroChess 5.2 and Variants 1.1 are the same files as in their own releases. What changed in them is in the notes of [5.2.0](https://github.com/PhelRin/AggroChess/releases/tag/v5.2.0) and [Variants 1.1.0](https://github.com/PhelRin/AggroChess/releases/tag/variants-v1.1.0).
- The Android app is now 5.2.1. It has the same 5.2 engine; only the support link changed, and it now goes to PayPal.
- Longer games were not tested.

## Downloads

| File | For |
|---|---|
| `aggro_chess.exe` | AggroChess 5.2 for Windows |
| `aggro_chess-linux-x86_64` | AggroChess 5.2 for Linux (glibc 2.34 or newer) |
| `engine_killer.exe` | Engine Killer 1.0 for Windows |
| `engine_killer-linux-x86_64` | Engine Killer 1.0 for Linux |
| `aggro_variants.exe` | AggroChess Variants 1.1 for Windows |
| `aggro_variants-linux-x86_64` | AggroChess Variants 1.1 for Linux |
| `AggroChess-5.2.1.apk` | The Android app |
| `AggroChess-5.2.0-wasm.zip` | WebAssembly build of AggroChess 5.2 for web projects |

The Windows and Linux files are standard UCI engines: add them to Coliseum or any other chess program. SHA-256 checksums are in `SHA256SUMS.txt`.
