# AggroChess v5.3.0 (draft)

## Pick its strength

- New: play AggroChess at any rating from 800 to 2400. Switch on `UCI_LimitStrength` and set `UCI_Elo`. They are the standard names, so most chess programs, Coliseum included, show them by themselves.
- It doesn't get dull when it gets weaker. It looks less far, judges less exactly and overlooks moves the way people do (long and backward moves more often, taking back hardly ever), but it wants its sacrifice just as much.
- The ratings were measured in 100-game matches with Stockfish 19 set to the same number:

| Set to | Came out at (give or take 70) |
|---|---|
| 1400 | 1424 |
| 1600 | 1579 |
| 1800 | 1719 (made a little stronger since) |
| 2000 | 2003 |
| 2200 | 2169 |
| 2400 | 2355 |

- Stockfish's own scale starts at 1320, so the numbers below that are estimates. These were fast games against an engine; a rating on a chess site can differ.
- Analysis is never weakened, and at full strength nothing has changed from 5.2.

Suggested by aetheryx on Discord.
