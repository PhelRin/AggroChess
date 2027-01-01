# AggroChess v5.3.0 ⚔️ "Pick your fight"

You can now choose how strong AggroChess plays, from 800 to 2400. It still wants its sacrifice at every level.

## Pick its strength

- **In the Android app:** under Strength, choose "Pick a rating" and move the slider. The game, your history, share links and PGN files say which rating you played.
- **In a chess program:** switch on `UCI_LimitStrength` and set `UCI_Elo`. They are the standard names, so most programs, Coliseum included, show them in the engine's options.
- It doesn't get dull when it gets weaker. It looks less far, judges less exactly and overlooks moves the way people do: long and backward moves more often, taking back hardly ever. In 600 test games below full strength, 49% had a sacrifice that left it behind in material (28% for Stockfish at the same ratings).
- Analysis and game reviews always use full strength, and at full strength it plays exactly like 5.2.

## Are the ratings right?

Each was measured in 100 very fast games against Stockfish 19 set to the same rating, so give or take about 70:

| Set to | Came out at |
|---|---|
| 1400 | 1424 |
| 1600 | 1579 |
| 1800 | 1719 (made a little stronger since, not measured again) |
| 2000 | 2003 |
| 2200 | 2169 |
| 2400 | 2355 |

Stockfish's scale starts at 1320, so the ratings below that are estimates. A rating on a chess site can differ, too.

## Good to know

- Suggested by aetheryx on Discord. Thank you!
- The Windows file no longer needs the Visual C++ runtime.
- The app's screens were tested at phone size, but 5.3.0 has not been tried on a real phone.
- The website still has 5.2. It gets the strength picker later.
- Variants 1.1 and Engine Killer 1.0 are unchanged, the same files as before.

## Downloads

| File | For |
|---|---|
| `aggro_chess.exe` | AggroChess 5.3 for Windows |
| `aggro_chess-linux-x86_64` | AggroChess 5.3 for Linux (glibc 2.34 or newer) |
| `AggroChess-5.3.0.apk` | The Android app, with the 5.3 engine |
| `engine_killer.exe` | Engine Killer 1.0 for Windows (needs AVX2, about 2013 or later) |
| `engine_killer-linux-x86_64` | Engine Killer 1.0 for Linux (needs AVX2) |
| `aggro_variants.exe` | AggroChess Variants 1.1 for Windows |
| `aggro_variants-linux-x86_64` | AggroChess Variants 1.1 for Linux |
| `AggroChess-5.3.0-wasm.zip` | WebAssembly build of AggroChess 5.3 for web projects |

The Windows and Linux files are standard UCI engines: add them to Coliseum or any other chess program. SHA-256 checksums are in `SHA256SUMS.txt`.
