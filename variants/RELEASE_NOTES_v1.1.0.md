# AggroChess Variants v1.1.0 ⚔️ "Seven ways to attack"

A much stronger AggroChess Variants for crazyhouse, atomic, antichess, horde, king of the hill, three-check and racing kings. It also sacrifices more.

## Stronger in every variant

- Each variant now has a small neural network of its own, trained only on this engine's games against itself.
- The search is faster and sees more, for example a third check that wins on the spot.

1.1 against 1.0, 120 games per variant:

| Variant | Wins | Draws | Losses |
|---|---|---|---|
| Horde | 117 | 0 | 3 |
| Three-check | 102 | 1 | 17 |
| Crazyhouse | 97 | 1 | 22 |
| Atomic | 95 | 14 | 11 |
| King of the Hill | 95 | 5 | 20 |
| Racing Kings | 86 | 20 | 14 |
| Antichess | 66 | 20 | 34 |

Against Fairy-Stockfish limited to 2600 (without its network, 40 games per variant) it scored 87%. 1.0 scored 66%.

## Real sacrifices

- Until a game has had a real sacrifice, it spends part of its time looking for one: two pawns or more, given up on purpose, that stay given up. It plays it when it is about as good as the best move, or when the game stays won anyway.
- In the games above it had one in 78% of its games, 1.0 in 66%. Horde is the lowest at 66%, and quick wins are often over before a sacrifice comes up. Antichess is not counted, because giving everything away is the point there.

## Good to know

- All test games were very fast ones (one second a side plus a hundredth per move). Longer games were not tested.
- The tests ran on Linux. The Windows file is built from the same source but has not been run yet, so please open an issue if something is wrong with it.
- The options are the same as in 1.0, so you can swap the file for the new one. It does not play normal chess; AggroChess itself does.

## Downloads

| File | For |
|---|---|
| `aggro_variants.exe` | Windows |
| `aggro_variants-linux-x86_64` | Linux |

It needs a processor from about 2009 or later. SHA-256 checksums are in `SHA256SUMS.txt`.
