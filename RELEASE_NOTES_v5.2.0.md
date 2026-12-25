# AggroChess v5.2.0 ⚔️ "The real thing"

5.2 sacrifices for real, solves its puzzles far more reliably, and is stronger than 5.1.

## Real sacrifices

- 5.1 was too easy on itself. It ticked "sacrifice made" for pieces it won straight back and for the second half of a trade. 5.2 only counts material that is given up on purpose and stays given up.
- Once it is clearly winning without one, it now goes through every sacrifice on the board and plays the best one that still wins.
- By that strict count, 219 of its 225 wins against 5.1 had a real sacrifice. 5.1 managed 119 of its 182. Against Stockfish 19 limited to 1400, 1800, 2200 and 2600 it was 118 of 130 wins. Counting lost and drawn games too, it is about four games in five.

## Puzzles

- The test set is 29 positions, each with both colours. At 30 seconds on one thread, over five full rounds, 5.2 solved 288 of 290. Both misses were the Weird Check with the colours swapped.
- The four that 5.1 found only some of the time (Plaskett's puzzle, Salai's 1.f4, the 1.Nc6 study and the Weird Check) used to run out of time: hopeless ideas got as many seconds as good ones. Now a hopeless sacrifice is dropped early, one that works is followed until it does, and time left over goes back to the main search.
- When a sacrifice and a quiet move both win clearly after a long think, it plays the sacrifice.

## A new network

- The main network was trained again on about 63 million positions, all from AggroChess's own games (it was about 2 million before). Endgames with 16 pieces or fewer still use the old one, which knows its studies better.
- It no longer counts its own sacrifice bonus as an advantage. That used to talk it into bad early sacrifices. The score it shows is now what it really thinks of the position.

## Strength

All in very fast games, so slower ones may differ:

| Opponent | 5.1 | 5.2 |
|---|---|---|
| Stockfish 19 at 1400 | 40 wins of 40 | 43 of 44 |
| Stockfish 19 at 1800 | 39 wins, 5 draws, 13 losses | 41 wins, 5 draws, 10 losses |
| Stockfish 19 at 2200 | 30 wins, 3 draws, 26 losses | 32 wins, 8 draws, 19 losses |
| Stockfish 19 at 2600 | 7 wins, 2 draws, 40 losses | 14 wins, 9 draws, 30 losses |

Head to head at 3+0.03, 5.2 beat 5.1 by 225 to 182 with 74 draws (+31 Elo, give or take 27).

These games were played with very little time on one thread. The Android app has been built and its engine tested, but it has not been tried on a real phone.

## Downloads

| File | For |
|---|---|
| `aggro_chess.exe` | AggroChess for Windows |
| `aggro_chess-linux-x86_64` | AggroChess for Linux |
| `aggro_variants.exe` | AggroChess Variants 1.0 for Windows (unchanged) |
| `aggro_variants-linux-x86_64` | AggroChess Variants 1.0 for Linux (unchanged) |
| `AggroChess-5.2.0.apk` | The Android app, with the 5.2 engine |
| `AggroChess-5.2.0-wasm.zip` | WebAssembly build for web projects |

The Linux build of AggroChess needs glibc 2.34 or newer. AggroChess Variants needs a processor from about 2009 or later. SHA-256 checksums are in `SHA256SUMS.txt`.
