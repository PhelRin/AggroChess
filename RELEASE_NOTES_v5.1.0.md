# AggroChess v5.1.0 ⚔️ "Both sides of the board"

AggroChess 5.1 solves its puzzles with either colour, plays Chess960, and brings a second engine: **AggroChess Variants**.

## AggroChess Variants 1.0

A new engine for the seven Lichess variants: crazyhouse, atomic, antichess, horde, king of the hill, three-check and racing kings. It has its own code and learned each variant only from games against itself. It likes to sacrifice, like its big sister.

It is a UCI engine, so any program that supports these variants can use it (pick the game under `UCI_Variant`). It does not play normal chess. In short, fast test matches against Fairy-Stockfish without its network it was about level in atomic, a little behind in antichess and racing kings, and clearly behind in crazyhouse, horde, king of the hill and three-check.

## 30 positions, both colours

- The test set grew from 24 positions to 30. Two of the old ones turned out to be the same position twice, so it was really 22. The new ones include Rubinstein's 22...Rxc3, Botvinnik's 30.Ba3 against Capablanca, Nezhmetdinov's 24...Rxf4 and Wei Yi's 22.Rxf7.
- Each one is now also tested with the colours swapped. At 30 seconds on one thread 5.1 solved 171 of 174 runs. Plaskett's puzzle was missed once in six runs and the Nc6 study twice in six.
- The reason it used to miss some with one colour: before a long think it takes a quick look to see whether it is in trouble, and only then followed forcing lines to a sacrifice. That quick look was often fooled by a draw that wasn't there. Now it follows those lines in level positions too.
- Quiet moves that prepare a sacrifice get a fairer look, and when a sacrifice and a quiet move come out equal after a long think, it plays the sacrifice.

## Chess960

AggroChess plays Chess960 (Fischer Random). Chess programs switch it on by themselves with `UCI_Chess960`.

## Also

- The search is about 20% faster. Against 5.0 it scored 54% over 200 games at 8+0.08 (+28 Elo, give or take 40), with a sacrifice in every game. Longer time controls were not tested in matches.
- When it plays a trick move in a lost position, it now shows that move's line first, so chess programs no longer warn about it.

## Downloads

| File | For |
|---|---|
| `aggro_chess.exe` | AggroChess for Windows |
| `aggro_chess-linux-x86_64` | AggroChess for Linux |
| `aggro_variants.exe` | AggroChess Variants for Windows |
| `aggro_variants-linux-x86_64` | AggroChess Variants for Linux |
| `AggroChess-5.1.0.apk` | The Android app, with the 5.1 engine |
| `AggroChess-5.1.0-wasm.zip` | WebAssembly build for web projects |

The Linux build of AggroChess needs glibc 2.34 or newer. AggroChess Variants needs a processor from about 2009 or later. SHA-256 checksums are in `SHA256SUMS.txt`.
