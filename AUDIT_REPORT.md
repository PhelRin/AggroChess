# AggroChess 4.7.0: adversarial audit

Branch `audit-fixes`, on top of the v4.7.0 sources (commit `d73d541`). Every fix is its
own commit with a test that fails on v4.7.0 and passes after the fix. File:line references are to
**v4.7.0** unless a commit is named.

Baseline and invariants, checked after every commit:

* `cargo test --release`: all tests pass (v4.7.0: 34 unit tests; now 42 unit tests and 12 UCI tests).
* `aggro_chess bench`: **170599 nodes before and after every commit**.
* Threads 1 search: identical to v4.7.0 (depth, nodes, score and move) on 8 fixed-depth and
  fixed-node searches (4 positions × `go depth 13` / `go nodes 200000`). The only change in
  ordinary output is the new `ponder` move after `bestmove`.
* Sacrifice rate and studies: no commit changes the search or the evaluation in an ordinary
  game, except where noted (B9, B10 and B11, all narrow). The EPD suites are in section 4.

## 1. Summary

1. **Crash:** a search thread the OS refuses aborts the whole engine (`expect` + `panic = "abort"`),
   for example Threads 64 under a 3 GB address-space limit, or a 32-bit system. Fixed for the
   spawn itself; under such a limit a later heap allocation can still abort (see B1).
2. **Time loss:** `go` with an unreadable or partial limit (`go depth abc`, `go movetime -1`,
   `go btime 1000` with White to move, `go winc 100 binc 100`, `go mate 1`) searched with no limit
   and never answered. `go ponder` answered on the opponent's time, and `ponderhit` was ignored.
   Fixed, and pondering now works.
3. **Wrong position:** a FEN the engine could not read left the old board in place and then
   played the move list on it, so the next `go` searched a position the GUI never sent. EPD-style
   FENs without clock fields were rejected too. Fixed.
4. **Wrong result:** a checkmate on the 100th half-move, or with bishop against knight (the
   engine's "insufficient material"), was scored as a draw: `7k/8/6K1/8/8/8/8/R7 w - - 99 80`
   played Ra7 instead of Ra8#. Fixed.
5. **Wrong score, fed back into play (not changed):** the reported score includes the sacrifice
   bonus. The same quiet position reports +36 at move 10 and **+447 at move 40** (+23 with the
   bonus off). That inflated score becomes `LAST_SCORE`, which decides the next move's
   "winning without a sacrifice" settings (`WIN_SAC_AT` = 400). Left as is, because it is part of
   the sacrifice pressure. Details in B12.

## 2. Bugs, by severity

Severity order: crash / illegal move / time loss, then wrong result, then wrong score, then
cosmetic. "Repro" lines are UCI input; the outputs quoted are what I saw.

### Crash / time loss

**B1. A search thread the system refuses aborts the engine.** Commit `fe68c50` (test made
deterministic in `f9be9ba`).
* Where: `search.rs:2457`, `2861`, `3340` (`.expect("failed to spawn ...")`), `uci.rs:626`;
  `Cargo.toml:14` sets `panic = "abort"`.
* Mechanism: every search thread reserves a 64 MB stack. When `spawn` fails (address-space
  limit, thread limit), `expect` panics, and with `panic = "abort"` the process dies mid-search
  with no bestmove.
* Repro: `(ulimit -v 3000000; aggro_chess)`, then `setoption name Threads value 64`, `isready`,
  `position fen r2q1rk1/pp1bbppp/2n1pn2/3p4/3P4/2PBPN2/PP1N1PPP/R2QK2R w KQ - 4 10`,
  `go movetime 1000`. v4.7.0 prints `failed to spawn helper thread: Os { code: 11, kind: WouldBlock }`
  and exits with status 134.
* Fix: `spawn_search_thread()` returns `None` and prints one info string. Helpers, look workers
  and look helpers continue with the threads they got. If the top-level search thread cannot
  start, the UCI layer answers from a depth-1 search.
* Test: `threads_the_system_refuses_do_not_abort_the_engine` uses a test hook,
  `AGGRO_TEST_SPAWN_LIMIT=2`, with Threads 8. Putting the old `panic` back makes it fail.
* **Not fully fixed:** under `ulimit -v` the threads that do start can still exhaust the address
  space (64 MB stacks, glibc's 64 MB per-thread malloc arenas, Rust's signal stacks), and a later
  heap allocation anywhere aborts. With Threads 64 at 3 GB, 3 of 12 five-second searches still
  aborted. A 16 MB helper stack and a fallible mate-prover table did not make this reliable, so
  neither was committed (measured: the search uses about 4–7 KB of stack per ply, under 200 KB at
  seldepth 49). Also, commit `fe68c50`'s message says the README mentions 32-bit ARM. It does not;
  the 32-bit point (a 4 GB address space fills at about 40 threads of 64 MB) is my inference.

**B2. `go` limits that cannot be read, or are partial, mean no limit at all.** Commit `eebc74d`.
* Where: `uci.rs:519` (`limits.depth = next.parse().ok()`), `527`
  (`movetime = next.parse::<u64>().ok()`), the `wtime`/`btime`/`nodes` parsing next to them, and
  the time branch, which sets no limit when the side to move's clock is missing. `"mate"` falls
  into `_ => {}`.
* Repro: after `position fen r2q1rk1/pp1bbppp/2n1pn2/3p4/3P4/2PBPN2/PP1N1PPP/R2QK2R w KQ - 4 10`,
  each of `go depth abc`, `go depth -3`, `go movetime -1`, `go movetime x`, `go nodes x`,
  `go btime 1000 binc 10`, `go wtime abc winc 100` and `go winc 100 binc 100` gave no bestmove
  within 10 s. `go mate 1` on `6k1/5ppp/5b2/8/8/3Q4/5PPP/4R1K1 w - - 0 1` never answered either.
* Fix: a value that is missing, negative or not a number counts as the smallest value of its
  limit. If the GUI sent clock fields but none for the side to move, the engine plays as on an
  empty clock. `go mate N` is a new `Limits.mate`: the search stops once it finds a mate in N or
  fewer moves (as in Stockfish, it runs until `stop` if there is none). The "finish beautifully"
  step may still choose a sacrificial mate, but never a longer one than asked for: `go mate 1`
  plays Re8#, `go mate 2` plays Qd8+.
* Tests: `go_with_unreadable_or_partial_limits_still_answers` and
  `go_mate_stops_at_the_mate_and_keeps_to_its_length`.

**B3. `go ponder` answered on the opponent's time; `ponderhit` did nothing.** Commit `739745c`.
* Where: the `uci.rs` go parser has no `"ponder"` arm, and there is no `"ponderhit"` command.
* Repro: `position fen <middlegame> moves a2a3`, then `go ponder wtime 3000 btime 3000`. v4.7.0
  prints `bestmove e7d6` after 0.2 s, while UCI requires silence until `ponderhit` or `stop`.
* Fix: real pondering (see I1).
* Test: `go_ponder_waits_for_ponderhit_or_stop`.

**B4. `BookPath` pointing at a directory aborts the engine on its first timed move.** Commit `b8c67e1`.
* Where: `book.rs:488` checks only `Path::exists()`. polyglot-book-rs then reserves file_size/16
  entries, and a directory "seeks" to an end near 2^63.
* Repro: `setoption name BookPath value /tmp`, `position startpos`,
  `go wtime 10000 btime 10000` gives `memory allocation of 9223372036854775792 bytes failed` and
  SIGABRT.
* Fix: load only a regular file of at most 1 GiB, and say why otherwise.
* Test: `a_book_path_that_is_a_directory_does_not_abort`.

**B5. One line of input that is not UTF-8 ends the engine.** Commit `135ab78`.
* Where: `uci.rs:63-66`: `stdin.lock().lines()` with `Err(_) => break`.
* Repro: `printf 'uci\n\xfc\nisready\n' | aggro_chess` prints `uciok` and then nothing. A
  realistic trigger is a Windows GUI sending `setoption name BookPath value C:\J\xfcrgen\book.bin`
  in its code page.
* Fix: read bytes; decode a non-UTF-8 line as Latin-1 (which gives the path its real name).
* Tests: `uci::tests::input_that_is_not_utf8_is_read_as_latin1` and
  `a_line_that_is_not_utf8_does_not_end_the_engine`.

**B6. End of input while searching: no bestmove.** Commit `56b4e67`.
* Where: `uci_loop` returns at end of input (`uci.rs:63`), and the search thread dies with the
  process.
* Repro: `printf 'position fen ...\ngo depth 8\n' | aggro_chess` prints nothing.
* Fix: a search with a limit finishes and answers; an open-ended one (`go infinite`, `go ponder`,
  or a plain `go`) is stopped and answers.
* Tests: `end_of_input_lets_a_limited_search_answer` and
  `end_of_input_stops_an_infinite_search_with_a_bestmove`.

**B7. The first `go` pays the start-up costs on the engine's clock.** Commit `100e46c`.
* Where: the 128 MB hash table is allocated entry by entry inside the first search
  (`search.rs:2689`, loop at `111`, about 45 ms), and the book is read by the first timed go
  (`uci.rs:572`, about 110 ms).
* Measured (fresh engine, after `readyok`, median of 8): first `go movetime 20` takes 145 ms; the
  second takes 2 ms. With a 150 ms clock on move one, that alone can lose on time.
* Fix: `isready` loads the book and allocates the table, as UCI intends. The first `go movetime 20`
  now takes 8 ms (and `go movetime 100`: 148 ms before, 57 ms now).
* Test: `isready_does_the_start_up_work_before_the_clock_runs`.

### Wrong result

**B8. An unreadable FEN keeps the old board and plays the move list on it.** Commit `cb05b2e`.
* Where: `uci.rs:455` (prints the error, then continues with the move list).
* Repro: `position startpos moves e2e4 e7e5 g1f3`, then
  `position fen this is not a fen moves b8c6`, then `d`. On v4.7.0 the board is then
  `r1bqkbnr/pppp1ppp/2n5/4p3/4P3/5N2/PPPP1PPP/RNBQKB1R w KQkq - 2 3`. A FEN without clock fields
  (`4k3/8/8/8/8/8/8/R3K3 w Q -`) was rejected the same way.
* Fix: `parse_position`/`parse_fen` accept missing or odd clock fields and drop impossible
  castling or en passant rights; boards that cannot exist are still errors, and an error leaves
  the position (and its history) untouched.
* Tests: `uci::tests::*` and `unreadable_fen_does_not_play_its_moves_on_the_old_board` /
  `fen_without_clocks_is_accepted`.

**B9. A checkmate that reaches the 50-move limit, or with minor against minor, is scored as a
draw.** Commit `c0762dc`.
* Where: `search.rs:1505` and `2172` return the draw score before the search sees that the side to
  move is mated. The engine's `is_insufficient_material` (at most one minor piece each) includes
  bishop against knight, where a mate exists when a piece boxes in its own king.
* Repro: `position fen 7k/8/6K1/8/8/8/8/R7 w - - 99 80` with `go depth 6`: v4.7.0 gives
  `score cp -38, bestmove a1a7`, missing Ra8#. On `knB5/8/1K6/8/8/8/8/8 w - - 0 1` it gives
  `score cp -38`; it plays Bb7# only because every move scores the same and Bb7 is ordered first.
* Fix: `draw_or_mated()` checks for mate when such a draw position is in check.
* Tests: `mate_on_the_hundredth_half_move_is_a_mate` and `mate_with_a_minor_against_a_minor_is_a_mate`.

### Wrong score / wrong sacrifice settings

**B10. The previous search's score is read with the wrong sign when the side to move changes.**
Commit `76c40d3`.
* Where: stored at `search.rs:3483-3484` from the point of view of the side that was to move;
  read at `701-771` (`sac_params_for`) as the current side's own score.
* Mechanism: this happens in analysis that steps through a game, or when one process searches
  for both sides; the UCI layer resets the score only when the game gets shorter. After White's
  search of `6k1/5ppp/8/8/8/8/5PPP/3Q2K1 w - - 0 30` (a queen up; it scores `mate 1`, Qd8#),
  Black, a queen down, got `win = true`, a floor of +300 and the "decided game" pressure. (The
  commit message says "+900"; the score is in fact a mate in one. Any score of 400 or more does
  the same.)
* Fix: also store the side (`LAST_SIDE`); `last_scores(stm)` negates both scores when the side
  differs. A game played from one side is unchanged.
* Test: `the_other_sides_last_score_is_not_taken_as_ours`.

**B11. The opponent promoting a pawn counted as our sacrifice.** Commit `bca270a`.
* Where: `uci.rs:680` (`is_sacrifice`).
* Repro: `position fen 8/8/8/8/8/k7/p7/7K w - - 0 1 moves h1g2 a2a1q`. v4.7.0's
  `count_sacrifices` gives `[1, 0]`: White "sacrificed a queen". That switches White to the
  after-sacrifice appetite and the chain logic for the rest of the game.
* Fix: the reply's promotion gain is left out of the loss. A piece lost to a pawn that captures
  and promotes still counts.
* Test: `the_opponent_promoting_is_not_our_sacrifice`.
* Play changes only in games where the opponent promoted after a move of ours that was not
  itself a sacrifice. Sacrifice-rate effect: not measured (rare).

**B12. Reported scores include the sacrifice bonus, and the inflated score decides the next
move's sacrifice settings. NOT FIXED (personality).**
* Where: `search.rs:3483` stores `best_score` (bonus included) as `LAST_SCORE`; `728`, `738`,
  `747` and `759` compare it with `WIN_SAC_AT` (400), 300 and 600. `LAST_OBJ` (`3484`, score
  minus the root's sacrifice bonus) exists, but only the chain rule and the `WIN_SAC_NOW` margin
  use it.
* Measured (Threads 1, `go depth 14`, `AGGRO_DEV=1`; the same quiet middlegame with only the
  move number changed):

  | position | default | sacrifice bonus off | neutral (bonus off, aggression 100, clamp 0) |
  |---|---|---|---|
  | quiet middlegame, move 10 | cp 36, c4d5 | cp 23, e2d3 | cp 15, c4d5 |
  | same position, move 40 | **cp 447**, c3d5 | cp 23, e2d3 | cp 15, c4d5 |
  | Greek gift 8.Bxh7+ | cp 1065, d3h7 | cp 778, f3g5 | cp 487, e1g1 |

  At move 40 the engine reports +4.47 in a level position. The next move then reads `LAST_SCORE`
  ≥ 400 as "winning without a sacrifice yet": `p.win`, floor 300, and maximum pressure. The GUI
  also shows +4.47, and so would any adjudication or resign logic that uses it.
* Why it is not changed: basing those decisions on `LAST_OBJ` would cut sacrifice pressure
  exactly where the design raises it. That trade needs a match with a sacrifice-rate metric (see
  I4), which I did not run.

### Cosmetic

* **The "finish beautifully" step reports the old mate.** On `6k1/5ppp/5b2/8/8/3Q4/5PPP/4R1K1 w - - 0 1`
  with `go movetime 1000`, the last info line is `score mate 1 ... pv e1e8`, followed by
  `info string sacrificial mate d3d8 instead of e1e8` and `bestmove d3d8` (a mate in 2).
  `search.rs:3394-3449`. Not fixed: the substitute's null-window search proves only a bound, not
  its exact mate distance.
* **Tests shared engine globals in parallel.** Commit `25e10f3`. `lean_personality_matches_full`
  (`eval.rs:1004`), `aggression_raises_attack_value` and `king_clamp_rewards_h6_and_a6` failed at
  random: 9 of 30 runs of that group. `main.rs:473` also left `KING_CLAMP` at 0 for every later
  test, instead of its default of 45. Now 0 of 30: every test holds `eval::test_lock()`.

## 3. Checked, nothing found

* **Time management in steady state** (`tools/time_check.py --warm`, 5 position types × 8 go
  forms, v4.7.0 and this branch): every search ended within its own hard limit. Examples on this
  branch: `go movetime 6000` used 5950–5955 ms. `go wtime 400` used 14–25 ms against a 44 ms hard
  limit. `go wtime 30000` used 0.7–1.5 s against a 4 s hard limit. `go wtime 60` used 1–2 ms (the
  script's formula gives a 0 ms limit there, so it prints "+1"; the clock was 60 ms).
* **go/stop races** (`tools/stop_stress.py`, 200 cycles, 4 threads): one legal bestmove per go;
  stop-to-bestmove latency median 6 ms, p99 71 ms, max 96 ms.
* **UCI fuzzing** (`tools/uci_fuzz.py`): 0 findings in 400 iterations on this branch; v4.7.0 had
  15 findings in 120 iterations with the same generator and seed.
* **Determinism with Threads 1:** identical to v4.6.1 (checked at the start of the audit) and to
  v4.7.0 (8 searches, above). By default it is not deterministic: Threads defaults to
  min(cores, 8) (`main.rs:15-19`), and the book picks among its moves with a seed taken from the
  clock (`book.rs:479`).
* **Corrupt or truncated book files:** no crash, apart from the directory case (B4).
* **`ucinewgame` keeping `GAME_SACS`/`LAST_SAC_AGO`:** not a bug; every `position` command
  recounts both from its move list.
* **Eval colour symmetry:** `eval_is_color_symmetric` passes, and `lean_personality_matches_full`
  passes now that tests are serialized.
* **Lazy SMP works** (6 positions, `go movetime 3000`): Threads 4 searches 3.6× the nodes of
  Threads 1 (median 9.5 M against 2.6 M) and reaches a median depth of 20.5 against 19.

## 4. Improvements, by expected value

**I1. Pondering (implemented, `739745c`).** `go ponder` searches without a limit; `ponderhit` runs
the same go command without "ponder" as a timed search on the warm hash table; `stop` answers with
the ponder result. The ponder search restores `LAST_SCORE`/`LAST_OBJ`/`LAST_SIDE` afterwards, so
sacrifice decisions are the same as without pondering. `bestmove X ponder Y` and
`option name Ponder` are new.
Measured: 6 middlegames × 2 runs, 10 s clock. Pondering 2 s, then `ponderhit`, reaches a median
depth of **18 against 16** for a plain `go` on the same clock, with about the same median time to
bestmove (351 against 356 ms). Elo: not measured.
Simplification: on `ponderhit` the search restarts rather than continuing; the hash table keeps
the work, but the ID loop repeats the shallow iterations.

**I2. `Hash` option (implemented, `c53993a`; default still 128 MB).** With 4 threads the 128 MB
table is full within seconds: hashfull 501–670 after 3 s in five middlegames (135 in a pawn
ending), and 972 after 8.9 s and 1000 after 18.6 s in two 20-second searches.
`setoption name Hash value N` re-makes the table at the next `isready` (1024 MB takes 414 ms, all
before readyok). Elo of a larger table: not measured. Default play and bench are
unchanged.

**I3. Start-up work at `isready` (implemented, B7).** The first move is 137 ms faster.

**I4. Measure, and then decide, the score that drives sacrifice pressure (B12). Not done.** The
experiment: (a) report `LAST_OBJ`-style objective scores in `info score`, and (b) base the
`WIN_SAC_AT`, `decided` and floor rules on the objective score. It needs a match runner that
records sacrifices per game (the `count_sacrifices` rule), a few thousand games at short time
control, and Elo with error bars. 40 games would be noise.

**I5. Lazy SMP: use the helpers' work at the root. Not done, not measured.** Helper results are
discarded, and a stopped main iteration falls back to the last completed one (the ID loop: "keep
the move from the last completed one"). Often a helper has completed a deeper iteration; picking
the deepest completed (depth, score), or a vote, is what most Lazy SMP engines do.

**I6. Keep history between moves. Not done, not measured.** `Searcher::new` runs for every search,
so the history, continuation history (1.1 MB), capture history, counter moves and killers start
empty on every move. Keeping them (aged, for example halved) between moves of a game is common
practice and cheap.

**I7. Reproducible book (small).** A `setoption`/environment seed for `SimplePrng` would make
`tests/famous.epd` F2 and similar book positions deterministic in tests.

**EPD suites** (`tools/epd_run.py`, 30 s per position, Threads 1, `ucinewgame` before each; one
run per binary, both binaries at the same time on a 4-core machine). The run was cut by a container
restart after 16 positions; the last 8 were run again the same way.

| suite | this branch | v4.7.0 | differences |
|---|---|---|---|
| `famous.epd` (12) | 12/12 | 11/12 | F2 (6.Bxf7+): a book move chosen at random by both versions (`book.rs:479`); v4.7.0 drew 6.Nxc3 this time |
| `puzzles.epd` (6 with a best move) | 5/6 | 5/6 | none: both miss P2 (Topalov–Shirov 47...Bh3, played a4a3) |
| `puzzles.epd` P5, Penrose (no best move) | cp 0 | cp 0 | none: both hold the fortress score |
| `puzzles_extra.epd` (5) | 3/5 | 3/5 | none: both miss X1 (Amann, Qd8) and X4 (Smyslov, f6) |

Apart from the book's random choice, every move matched. A few scores differ (F6 220 vs 226,
P1 477 vs 473, P1b 461 vs 404) because a timed search stops at a different node on each run. One
run each: this shows no regression, not an improvement.

## 5. Infrastructure

* **`tests/uci_robustness.rs`:** 12 tests that drive the release binary over stdin/stdout
  (protocol, robustness, pondering, the Hash option). Run them with `cargo test --release`. Run
  them against another binary with
  `AGGRO_TEST_ENGINE=/path/to/aggro_chess cargo test --release --test uci_robustness`; that is how
  each test was shown to fail on v4.7.0.
* **`eval::test_lock()`:** every unit test that evaluates or searches holds it, so tests that set
  global knobs no longer race.
* **`AGGRO_TEST_SPAWN_LIMIT=n`:** test hook that refuses every search thread after the first n.
* **`tools/uci_fuzz.py <engine> [iterations] [seed]`:** random positions, junk FENs, illegal move
  lists, odd options, malformed and partial `go` limits, `go mate`, `go infinite`, `go ponder` with
  `ponderhit` or `stop`. Checks: the engine stays alive, exactly one bestmove per go within 10 s,
  no bestmove while pondering, and legal bestmove and ponder moves.
* **`tools/stop_stress.py <engine> [iterations] [threads]`:** go/stop races and stop latency.
* **`tools/time_check.py <engine> [threads] [--warm]`:** wall time per go against the budget, on
  quiet, Tal's look, swindle, mate and rescue positions.
* **`tools/epd_run.py <engine> <movetime> <file.epd>... [--threads N]`:** solved count for
  `tests/*.epd`.
* The Python tools need `pip install chess`.

## 6. Not checked, and why

* **Elo, and sacrifice rate in self-play:** no match runner and not enough time for the thousands
  of games needed. No change here claims Elo. The changes that can affect play in a game are
  B9 (only mate-on-move-100 and minor-against-minor positions), B10 (only when consecutive
  searches are for different sides), B11 (only after an opponent's promotion) and pondering (only
  when the GUI ponders).
* **Platforms:** only `x86_64-unknown-linux-gnu` is installed here. I did not build or run
  Windows, ARM, 32-bit or WASM. The 32-bit argument in B1 is reasoning, not a run.
* **Address-space exhaustion under `ulimit -v`** after threads start (B1): not fixed. A real fix
  needs fallible allocation on the search's lazy paths and fewer malloc arenas
  (`M_ARENA_MAX`), or a thread cap derived from the limit.
* **NNUE arithmetic:** early in the audit I checked that the shipped nets' weights cannot overflow
  the i16 SCReLU product, but I did not keep the numbers; treat it as not re-verified.
* **Training pipeline** (`trainer/`, `src/datagen.rs`): read datagen's knobs and environment
  variables only, not audited.
* **Anti-AggroChess play** (baiting the sacrifice bonus, horizon tricks, fortress traps),
  **self-play forensics** and **differential testing against another engine**: these need game
  runs and an opponent engine; not done.
* **Deep-mode features** (Tal's look, rescue look, mate prover) at long thinks: only smoke-tested
  for time use and crashes, not for the quality of their moves.
* **Environment variables:** listed (`AGGRO_DEV`, `AGGRO_DBG`, `AGGRO_LOOKDBG`, `AGGRO_DBGWIN`,
  `AGGRO_NOPRUNE`, `AGGRO_EVALDUMP*`, `AGGRO_NET`, `AGGRO_OCBNET`, `AGGRO_HCE`, `AGGRO_SACS`,
  `AGGRO_EG`, `AGGRO_SEED*`, `PNS*`, `TD`). They are developer knobs, off by default. `AGGRO_DBG`
  is read with `std::env::var` once per root move (`search.rs:2102`, `2110`): harmless, not
  measured.
