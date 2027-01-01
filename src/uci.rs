use crate::book::Book;
use crate::search::{self, Limits};
use cozy_chess::{Board, Color};
use std::io::{self, BufRead, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

const SEARCH_STACK: usize = 64 * 1024 * 1024;

// ---------------------------------------------------------------------------
// Opt-in debug log: if a file named `aggro_debug.log` exists in the engine's
// working directory, every line received (>>) and sent (<<) is appended to it.
// ---------------------------------------------------------------------------
static LOG: std::sync::Mutex<Option<std::fs::File>> = std::sync::Mutex::new(None);
static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

fn init_log() {
    START.get_or_init(std::time::Instant::now);
    if std::path::Path::new("aggro_debug.log").exists() {
        if let Ok(f) = std::fs::OpenOptions::new().append(true).open("aggro_debug.log") {
            if let Ok(mut l) = LOG.lock() {
                *l = Some(f);
            }
            log_line("==", "engine started");
        }
    }
}

fn log_line(dir: &str, s: &str) {
    if let Ok(mut l) = LOG.lock() {
        if let Some(f) = l.as_mut() {
            let ms = START.get().map(|t| t.elapsed().as_millis()).unwrap_or(0);
            let _ = writeln!(f, "{:>9} {} {}", ms, dir, s);
        }
    }
}

/// Write one line to the GUI (stdout) and to the debug log.
pub fn out(s: &str) {
    let stdout = io::stdout();
    let mut h = stdout.lock();
    let _ = writeln!(h, "{}", s);
    let _ = h.flush();
    drop(h);
    log_line("<<", s);
}

pub fn uci_loop() {
    let mut board = Board::default();
    let mut book_path = String::from("ph-gambitbook.bin");
    let mut book: Option<Book> = None; // loaded lazily so `uci` answers instantly
    let (mut limited, mut elo) = (false, 1500); // UCI_LimitStrength, UCI_Elo
    let own_book = true; // curated gambits always; Polyglot book used if BookPath exists
    let move_overhead: u64 = 50; // ms reserved per move for GUI / network lag
    let mut book_ok = true;
    let mut history_hashes = vec![board.hash()];
    let mut prev_plies: usize = 0;

    let stop_flag = Arc::new(AtomicBool::new(false));
    let mut search_thread: Option<std::thread::JoinHandle<()>> = None;
    // the running search ends only on "stop" ("go infinite", or "go" with no limit)
    let mut search_open_ended = false;
    // "go ponder": the go command to run (without "ponder") on "ponderhit", and the flag that
    // tells the pondering search to end without a bestmove
    let mut ponder: Option<(String, Arc<AtomicBool>)> = None;
    // a command to run before reading the next line (the go that "ponderhit" turns into)
    let mut queued: Option<String> = None;

    init_log();
    let stdin = io::stdin();
    let mut input = stdin.lock();
    let mut raw = Vec::new();
    // Development runs: AGGRO_SET="x_name=value;x_other=value" sets development switches at
    // start-up (with AGGRO_DEV), for match tools that cannot send them.
    let mut preset: Vec<String> = match (std::env::var_os("AGGRO_DEV"), std::env::var("AGGRO_SET")) {
        (Some(_), Ok(v)) => v
            .split(';')
            .filter_map(|kv| kv.split_once('='))
            .map(|(k, v)| format!("setoption name {} value {}", k.trim(), v.trim()))
            .collect(),
        _ => Vec::new(),
    };
    loop {
        let line = match preset.pop().or_else(|| queued.take()) {
            Some(l) => l,
            None => {
                raw.clear();
                match input.read_until(b'\n', &mut raw) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                input_line(&raw)
            }
        };
        log_line(">>", line.trim_end());
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.is_empty() {
            continue;
        }

        match tokens[0] {
            "uci" => {
                out!("id name AggroChess 5.3");
                out!("id author Rinarto Gibson");
                // Only a few knobs are exposed on purpose. Everything else (contempt, time
                // safety margin) is fixed at tuned defaults. Hash keeps its default of 128 MB;
                // it is there for long analysis and many threads, which fill 128 MB in seconds.
                out!(
                    "option name Threads type spin default {} min 1 max 128",
                    search::NUM_THREADS.load(Ordering::Relaxed)
                );
                out!("option name BookPath type string default ph-gambitbook.bin");
                out!("option name Hash type spin default {} min 1 max 65536", search::TT_SIZE_MB.load(Ordering::Relaxed));
                // tells the GUI the engine can think on the opponent's time ("go ponder")
                out!("option name Ponder type check default false");
                out!("option name UCI_Chess960 type check default false");
                // a weaker opponent: the two standard options, so every GUI knows what they mean
                out!("option name UCI_LimitStrength type check default false");
                out!("option name UCI_Elo type spin default {} min {} max {}", elo, search::ELO_MIN, search::ELO_MAX);
                if std::env::var_os("AGGRO_DEV").is_some() {
                    for n in ["x_nodes", "x_noise", "x_blind"] {
                        out!("option name {} type spin default -1 min -1 max 100000000", n);
                    }
                }
                out!("uciok");
            }
            "isready" => {
                // The one-off start-up work is done here, where the GUI waits for it: the hash
                // table (128 MB, ~45 ms) and the opening book (~110 ms) used to be set up by the
                // first "go", on the engine's own clock, so a fresh engine took ~130 ms over a
                // "go movetime 20".
                if own_book && book.is_none() {
                    book = Some(Book::new(&book_path));
                }
                let _ = search::get_global_tt(search::TT_SIZE_MB.load(Ordering::Relaxed));
                out!("readyok");
            }
            "setoption" => {
                // setoption name <name...> value <value...>
                let name_pos = tokens.iter().position(|&t| t == "name");
                let value_pos = tokens.iter().position(|&t| t == "value");
                if let Some(np) = name_pos {
                    let name_end = value_pos.unwrap_or(tokens.len());
                    let name = tokens[np + 1..name_end].join(" ").to_lowercase();
                    let value = value_pos.map(|vp| tokens[vp + 1..].join(" ")).unwrap_or_default();
                    // Threads, Hash, BookPath and UCI_Chess960 are the user settings. Everything else (swindle
                    // mode, the tuning knobs) is fixed; the knobs answer only in a
                    // development run (AGGRO_DEV set), for testing.
                    let dev = std::env::var_os("AGGRO_DEV").is_some();
                    let name = if dev || name == "threads" || name == "bookpath" || name == "hash" || name == "uci_chess960" || name == "uci_limitstrength" || name == "uci_elo" { name } else { String::new() };
                    match name.as_str() {
                        "threads" => {
                            if let Ok(t) = value.parse::<usize>() {
                                search::NUM_THREADS.store(t.clamp(1, 128), Ordering::Relaxed);
                            }
                        }
                        "bookpath" => {
                            book_path = value.clone();
                            book = None;
                        }
                        "uci_chess960" => {
                            crate::notation::CHESS960.store(value.trim().eq_ignore_ascii_case("true"), Ordering::Relaxed);
                        }
                        "uci_limitstrength" => {
                            limited = value.trim().eq_ignore_ascii_case("true");
                            search::LIMIT_ELO.store(if limited { elo } else { 0 }, Ordering::Relaxed);
                        }
                        "uci_elo" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                elo = v.clamp(search::ELO_MIN, search::ELO_MAX);
                                search::LIMIT_ELO.store(if limited { elo } else { 0 }, Ordering::Relaxed);
                            }
                        }
                        "hash" => {
                            // the table is made at the next isready (or search) in the new size
                            if let Ok(mb) = value.trim().parse::<usize>() {
                                search::TT_SIZE_MB.store(mb.clamp(1, 65536), Ordering::Relaxed);
                            }
                        }
                        "x_nodes" | "x_noise" | "x_blind" => {
                            let i = match name.as_str() { "x_nodes" => 0, "x_noise" => 1, _ => 2 };
                            search::WEAK_BY_HAND[i].store(value.trim().parse().unwrap_or(-1), Ordering::Relaxed);
                        }
                        "swindle" => {
                            search::SWINDLE.store(value.trim().eq_ignore_ascii_case("true"), Ordering::Relaxed);
                        }
                        // hidden tuning knobs (not advertised in "uci"; used for testing)
                        "x_nnuescale" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                crate::nnue::OUT_SCALE.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_sacbonus" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::SACRIFICE_BONUS.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_aftersac" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::AFTER_SAC_BONUS.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_deadbishop" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::DEAD_BISHOP.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_quiettries" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::QUIET_TRIES.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_hangsacs" => {
                            search::HANG_SACS.store(value.trim().eq_ignore_ascii_case("true"), Ordering::Relaxed);
                        }
                        "x_rootbelow" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::ROOT_FULL_BELOW.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_rootdraw" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::ROOT_DRAW_ESCAPE.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_stalebox" => {
                            search::STALEMATE_BOX.store(value.trim().eq_ignore_ascii_case("true"), Ordering::Relaxed);
                        }
                        "x_rescue" => {
                            search::RESCUE.store(value.trim().eq_ignore_ascii_case("true"), Ordering::Relaxed);
                        }
                        "x_rescuebelow" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::RESCUE_BELOW.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_rescuepct" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::RESCUE_PCT.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_rescuemax" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::RESCUE_MAX.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_stalescale" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                crate::eval::STALEMATE_BOX_SCALE.store(v.clamp(0, 64), Ordering::Relaxed);
                            }
                        }
                        "x_rescuequick" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::RESCUE_QUICK_PCT.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_rescuedrop" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::RESCUE_DROP.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_resmax" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::ROOT_RESEARCH_MAX.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_winsac" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::WIN_SAC_AT.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_winsacfloor" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::WIN_SAC_FLOOR.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_winsacnow" => {
                            search::WIN_SAC_NOW.store(value.trim() == "true" || value.trim() == "1", Ordering::Relaxed);
                        }
                        "x_nullverify" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::NULL_VERIFY.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_nullvdepth" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::NULL_VERIFY_DEPTH.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_seekfrom" => {
                            if let Ok(v) = value.trim().parse() {
                                search::SEEK_FROM.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_seekwon" => {
                            if let Ok(v) = value.trim().parse() {
                                search::SEEK_WON.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_seekkeep" => {
                            if let Ok(v) = value.trim().parse() {
                                search::SEEK_KEEP.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_seek" => {
                            search::SEEK_SAC.store(value.trim().eq_ignore_ascii_case("true"), Ordering::Relaxed);
                        }
                        "x_sacfloordeep" => {
                            if let Ok(v) = value.trim().parse() {
                                search::SAC_FLOOR_DEEP.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_egpieces" => {
                            if let Ok(v) = value.trim().parse() {
                                crate::nnue::EG_PIECES.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_owedkeep" => {
                            if let Ok(v) = value.trim().parse() {
                                search::OWED_KEEP.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_meant" => {
                            search::MEANT.store(value.trim().eq_ignore_ascii_case("true"), Ordering::Relaxed);
                        }
                        "x_pressby" => {
                            if let Ok(v) = value.trim().parse() {
                                search::PRESS_BY.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_resume" => {
                            search::RESUME_MAIN.store(value.trim().eq_ignore_ascii_case("true"), Ordering::Relaxed);
                        }
                        "x_lineworth" => {
                            search::LINE_WORTH.store(value.trim().eq_ignore_ascii_case("true"), Ordering::Relaxed);
                        }
                        "x_zugz" => {
                            search::ZUGZWANG_GUARD.store(value.trim().eq_ignore_ascii_case("true"), Ordering::Relaxed);
                        }
                        "x_sealed" => {
                            search::SEALED.store(value.trim().eq_ignore_ascii_case("true"), Ordering::Relaxed);
                        }
                        "x_clamp" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                crate::eval::KING_CLAMP.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_chain" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::CHAIN_BONUS.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_chainmin" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::CHAIN_MIN.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_chainmoves" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::CHAIN_MOVES.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_sacfloor" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::SAC_FLOOR.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_aggression" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                crate::eval::AGGRESSION.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_contempt" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::CONTEMPT.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_sacattack" => {
                            search::SAC_NEEDS_ATTACK.store(value.trim().eq_ignore_ascii_case("true"), Ordering::Relaxed);
                        }
                        "x_talsacs" => {
                            search::TAL_SACS.store(value.trim().eq_ignore_ascii_case("true"), Ordering::Relaxed);
                        }
                        "x_fortress" => {
                            search::FORTRESS.store(value.trim().eq_ignore_ascii_case("true"), Ordering::Relaxed);
                        }
                        "x_talbelow" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::TAL_MODE_BELOW.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_egblend" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::EG_BLEND.store(v.clamp(0, 100), Ordering::Relaxed);
                            }
                        }
                        "x_eglmr" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::EG_LMR.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_frozen" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::FROZEN_PIN.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_frozenmode" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::FROZEN_MODE.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_corr" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::CORR_HIST.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_keephist" => {
                            search::KEEP_HISTORY.store(value.trim() == "true", Ordering::Relaxed);
                        }
                        "x_owedsac" => {
                            search::OWED_SAC.store(value.trim() == "true", Ordering::Relaxed);
                        }
                        "x_nosaccontempt" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::NOSAC_CONTEMPT.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_nosacrepeat" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::NOSAC_REPEAT_CONTEMPT.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_corrpieces" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::CORR_PIECES.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_ghi" => {
                            search::GHI.store(value.trim() == "true", Ordering::Relaxed);
                        }
                        "x_drawish" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::DRAWISH.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_drawnpm" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::DRAW_ESC_NPM.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_drawesc" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::DRAW_ESCAPE.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_ocbnet" => {
                            crate::nnue::OCB_NET_ON.store(value.trim().eq_ignore_ascii_case("true"), Ordering::Relaxed);
                        }
                        "x_disagree" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::DISAGREE_MARGIN.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_collapse" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::COLLAPSE_LOOK.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_ocb" => {
                            search::OCB_SCALE.store(value.trim().eq_ignore_ascii_case("true"), Ordering::Relaxed);
                        }
                        "x_eglook" => {
                            search::ENDGAME_LOOK.store(value.trim().eq_ignore_ascii_case("true"), Ordering::Relaxed);
                        }
                        "x_lookquiet" => {
                            search::TAL_LOOK_QUIET.store(value.trim().eq_ignore_ascii_case("true"), Ordering::Relaxed);
                        }
                        "x_lookmin" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::TAL_LOOK_MIN_MS.store(v.max(0), Ordering::Relaxed);
                            }
                        }
                        "x_deepms" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::DEEP_MIN_MS.store(v.max(0), Ordering::Relaxed);
                            }
                        }
                        "x_looktt" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::LOOK_TT_MB.store(v.clamp(1, 1024), Ordering::Relaxed);
                            }
                        }
                        "x_mateprobe" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::MATE_PROBE.store(v.max(0), Ordering::Relaxed);
                            }
                        }
                        "x_mpdepth" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::MATE_PROBE_DEPTH.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_looktal" => {
                            search::LOOK_TAL.store(value.trim().eq_ignore_ascii_case("true"), Ordering::Relaxed);
                        }
                        "x_mpshare" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::MATE_PROBE_SHARE.store(v.max(0), Ordering::Relaxed);
                            }
                        }
                        "x_sacpvply" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::SAC_PV_PLY.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_prime" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::PRIME.store(v > 0, Ordering::Relaxed);
                                search::PRIME_PCT.store(v.max(1), Ordering::Relaxed);
                            }
                        }
                        "x_lookprime" => {
                            search::LOOK_PRIME.store(value.trim().eq_ignore_ascii_case("true"), Ordering::Relaxed);
                        }
                        "x_lookpromising" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::TAL_LOOK_PCT_PROMISING.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_lookprimepct" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::LOOK_PRIME_PCT.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_mpdeficit" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::MATE_PROBE_DEFICIT.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_egwide" => {
                            search::EG_BLEND_WIDE.store(value.trim().eq_ignore_ascii_case("true"), Ordering::Relaxed);
                        }
                        "x_netalways" => {
                            search::NET_ALWAYS.store(value.trim().eq_ignore_ascii_case("true"), Ordering::Relaxed);
                        }
                        "x_zonelmr" => {
                            search::ZONE_SAC_LMR.store(value.trim().eq_ignore_ascii_case("true"), Ordering::Relaxed);
                        }
                        "x_zoneorder" => {
                            search::ZONE_SAC_ORDER.store(value.trim().eq_ignore_ascii_case("true"), Ordering::Relaxed);
                        }
                        "x_tallook" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::TAL_LOOK.store(v > 0, Ordering::Relaxed);
                                search::TAL_LOOK_PCT.store(v.max(1), Ordering::Relaxed);
                            }
                        }
                        "x_sacpv" => {
                            search::SAC_PV.store(value.trim().eq_ignore_ascii_case("true"), Ordering::Relaxed);
                        }
                        "x_matenet" => {
                            search::MATE_NET.store(value.trim().eq_ignore_ascii_case("true"), Ordering::Relaxed);
                        }
                        "x_sacfull" => {
                            search::SAC_FULL_DEPTH.store(value.trim().eq_ignore_ascii_case("true"), Ordering::Relaxed);
                        }
                        "x_sacverify" => {
                            search::SAC_VERIFY.store(value.trim().eq_ignore_ascii_case("true"), Ordering::Relaxed);
                        }
                        "x_sacunits" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::SAC_FULL_UNITS.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_pressure" => {
                            search::SAC_PRESSURE.store(value.trim().eq_ignore_ascii_case("true"), Ordering::Relaxed);
                        }
                        "x_pstart" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::PRESSURE_START.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_pstep" => {
                            if let Ok(v) = value.trim().parse::<i32>() {
                                search::PRESSURE_STEP.store(v, Ordering::Relaxed);
                            }
                        }
                        "x_nnue" => {
                            search::USE_NNUE.store(value.trim().eq_ignore_ascii_case("true"), Ordering::Relaxed);
                        }
                        _ => {} // all other settings are fixed
                    }
                }
            }
            "ucinewgame" => {
                stop_and_join(&stop_flag, &mut search_thread);
                ponder = None;
                search::LAST_SCORE.store(0, Ordering::Relaxed);
                search::LAST_OBJ.store(0, Ordering::Relaxed);
                search::OWED_OFFERS.store(0, Ordering::Relaxed);
                search::WORTH_LOG.lock().unwrap().clear();
                prev_plies = 0;
                board = Board::default();
                history_hashes = vec![board.hash()];
                search::clear_global_tt();
            }
            "position" => {
                stop_and_join(&stop_flag, &mut search_thread);
                ponder = None;
                // A position the engine cannot read is rejected as a whole: the previous
                // position (and its history) stays, and the moves after it are NOT played on
                // that old board (which used to search a position the GUI never asked for).
                let (start_board, moves_index) = match parse_position(&tokens) {
                    Ok(p) => p,
                    Err(e) => {
                        out!("info string Error in position command ({}), position unchanged", e);
                        continue;
                    }
                };
                board = start_board;
                // the opening books know standard chess only
                book_ok = !crate::notation::chess960() || (board == Board::default() || (board.fullmove_number() > 1 && crate::notation::standard_castling(&board)));
                history_hashes.clear();
                history_hashes.push(board.hash());
                // material (White's view) before each move, and who moved, for sacrifice tracking
                let mut mat_hist = vec![sac_material(&board)];
                let mut pts: Vec<i32> = vec![search::points(&board, cozy_chess::Color::White)];
                let mut movers = Vec::new();
                // the square each move captured on (None: not a capture), to tell a trade from a sacrifice
                let mut caps: Vec<Option<cozy_chess::Square>> = Vec::new();
                // material each move gained by promoting (queen: 800)
                let mut promos: Vec<i32> = Vec::new();
                if let Some(start) = moves_index {
                    for &mv_str in &tokens[start.min(tokens.len())..] {
                        match crate::notation::parse(&board, mv_str) {
                            Ok(mv) if board.is_legal(mv) => {
                                movers.push(board.side_to_move());
                                let takes = board.color_on(mv.to) == Some(!board.side_to_move())
                                    || (board.piece_on(mv.from) == Some(cozy_chess::Piece::Pawn) && mv.from.file() != mv.to.file());
                                caps.push(if takes { Some(mv.to) } else { None });
                                promos.push(mv.promotion.map_or(0, |p| SAC_VAL[p as usize] - SAC_VAL[0]));
                                board.play_unchecked(mv);
                                history_hashes.push(board.hash());
                                mat_hist.push(sac_material(&board));
                                pts.push(search::points(&board, cozy_chess::Color::White));
                            }
                            _ => {
                                out!("info string Illegal move in position: {}", mv_str);
                                break;
                            }
                        }
                    }
                }
                let (loose, last_sac) = count_sacrifices_ex(&mat_hist, &movers, &caps, &promos);
                search::GAME_PLY.store(movers.len() as i32, Ordering::Relaxed);
                let sacs = lasting_sacrifices(&pts, &movers, &search::WORTH_LOG.lock().unwrap());
                let before = pts[pts.len().saturating_sub(3)];
                search::SAC_BASE[0].store(before, Ordering::Relaxed);
                search::SAC_BASE[1].store(-before, Ordering::Relaxed);
                for side in 0..2 {
                    search::REAL_SACS[side].store(sacs[side], Ordering::Relaxed);
                    let by = if search::PRESS_BY.load(Ordering::Relaxed) == 0 { loose[side] } else { sacs[side] };
                    search::GAME_SACS[side].store(by, Ordering::Relaxed);
                }
                for side in 0..2 {
                    // own moves since that side's latest sacrifice (1 = its previous move)
                    let ago = if last_sac[side] < 0 { 1000 } else { ((movers.len() as i64 - last_sac[side]) + 1) / 2 };
                    search::LAST_SAC_AGO[side].store(ago as i32, Ordering::Relaxed);
                }
                // a shorter game than last time means a new game: forget the old score
                if movers.len() < prev_plies || movers.len() < 2 {
                    search::LAST_SCORE.store(0, Ordering::Relaxed);
                search::LAST_OBJ.store(0, Ordering::Relaxed);
                    search::OWED_OFFERS.store(0, Ordering::Relaxed);
                    search::WORTH_LOG.lock().unwrap().clear();
                }
                prev_plies = movers.len();
            }
            "go" => {
                stop_and_join(&stop_flag, &mut search_thread);

                let mut limits = Limits::default();
                let mut wtime = None;
                let mut btime = None;
                let mut winc = 0u64;
                let mut binc = 0u64;
                let mut movestogo: Option<u64> = None;
                let mut movetime = None;
                let mut infinite = false;
                let mut pondering = false;
                // a clock or increment was sent: the GUI waits for a move in its own time
                let mut clocked = false;
                let mut searchmoves: Vec<cozy_chess::Move> = Vec::new();
                let mut i = 1;
                while i < tokens.len() {
                    let next = tokens.get(i + 1).copied().unwrap_or("");
                    // A limit whose number cannot be read still limits: a value that is
                    // missing, negative or not a number counts as the smallest one. Ignoring
                    // it (as before) could turn "go depth abc" or "go movetime -1" into an
                    // endless search that never answers.
                    let num = || next.parse::<i64>().map(|v| v.max(0) as u64).unwrap_or(0);
                    match tokens[i] {
                        "infinite" => infinite = true,
                        "ponder" => pondering = true,
                        "depth" => {
                            limits.depth = Some(num().clamp(1, 1000) as i32);
                            i += 1;
                        }
                        "nodes" => {
                            limits.nodes = Some(num().max(1));
                            i += 1;
                        }
                        "mate" => {
                            limits.mate = Some(num().clamp(1, 1000) as i32);
                            i += 1;
                        }
                        "movetime" => {
                            movetime = Some(num());
                            i += 1;
                        }
                        "wtime" => {
                            wtime = Some(num());
                            clocked = true;
                            i += 1;
                        }
                        "btime" => {
                            btime = Some(num());
                            clocked = true;
                            i += 1;
                        }
                        "winc" => {
                            winc = num();
                            clocked = true;
                            i += 1;
                        }
                        "binc" => {
                            binc = num();
                            clocked = true;
                            i += 1;
                        }
                        "movestogo" => {
                            movestogo = Some(num());
                            clocked = true;
                            i += 1;
                        }
                        "searchmoves" => {
                            let mut f = Vec::new();
                            while let Some(t) = tokens.get(i + 1) {
                                match crate::notation::parse(&board, t) {
                                    Ok(mv) if board.is_legal(mv) => {
                                        f.push(mv);
                                        i += 1;
                                    }
                                    _ => break,
                                }
                            }
                            searchmoves = f;
                        }
                        _ => {}
                    }
                    i += 1;
                }
                *search::ROOT_FILTER.lock().unwrap() = searchmoves.clone();

                // Opening book (only for normal timed games / plain "go")
                if own_book && book_ok && !pondering && limits.depth.is_none() && limits.nodes.is_none() && limits.mate.is_none() && !infinite && searchmoves.is_empty() {
                    if book.is_none() {
                        book = Some(Book::new(&book_path));
                    }
                    // The book is left as soon as the game starts to repeat: a book line that
                    // ends in a repetition (the Dragon's 14...Qg3 15.Bf2 Qf4+ 16.Be3 Qg3) was
                    // followed move for move into a draw. From there the search decides.
                    let seen = |h: u64| history_hashes[..history_hashes.len().saturating_sub(1)].contains(&h);
                    let repeating = seen(board.hash());
                    if let Some(bm) = book.as_ref().filter(|_| !repeating).and_then(|b| b.get_move(&board)) {
                        if let Ok(mv) = crate::notation::parse(&board, &bm) {
                            let again = board.is_legal(mv) && {
                                let mut after = board.clone();
                                after.play_unchecked(mv);
                                seen(after.hash())
                            };
                            if board.is_legal(mv) && !again {
                                out!("info string book move");
                                out!("bestmove {}", crate::notation::show(&board, mv));
                                let _ = io::stdout().flush();
                                continue;
                            }
                        }
                    }
                }

                if let Some(mt) = movetime {
                    let t = Duration::from_millis(mt.saturating_sub(move_overhead).max(1));
                    limits.soft = Some(t);
                    limits.hard = Some(t);
                    limits.asked = Some(Duration::from_millis(mt));
                } else if !infinite {
                    let (time, inc) = if board.side_to_move() == Color::White { (wtime, winc) } else { (btime, binc) };
                    // only the other side's clock (or only increments) came: our clock is
                    // unknown, so play fast rather than think without end
                    let time = if clocked { Some(time.unwrap_or(0)) } else { time };
                    if let Some(time) = time {
                        let avail = time.saturating_sub(move_overhead).max(1);
                        let mtg = movestogo.unwrap_or(30).clamp(1, 50);
                        let mut soft = avail / mtg + inc * 3 / 4;
                        soft = soft.min(avail / 4);
                        let hard = (soft * 4).min(avail / 2).max(soft);
                        limits.soft = Some(Duration::from_millis(soft.max(1)));
                        limits.hard = Some(Duration::from_millis(hard.max(1)));
                    }
                }

                // Pondering: think on the opponent's time without a limit. "ponderhit" (the
                // opponent played the expected move) runs this go again without "ponder", as a
                // timed search on the warm hash table and with the clock the GUI now runs;
                // "stop" (another move) answers with the ponder search's move, as UCI asks.
                // It used to ignore "ponder": a timed search printed its bestmove on the
                // opponent's time, and "ponderhit" did nothing.
                let ponder_hit = Arc::new(AtomicBool::new(false));
                let limits = if pondering {
                    let go: Vec<&str> = tokens.iter().copied().filter(|&t| t != "ponder").collect();
                    ponder = Some((go.join(" "), Arc::clone(&ponder_hit)));
                    Limits::default()
                } else {
                    ponder = None;
                    limits
                };
                let wait_for_stop = infinite || pondering;
                search_open_ended = wait_for_stop
                    || (limits.depth.is_none() && limits.nodes.is_none() && limits.mate.is_none() && limits.hard.is_none());
                let search_board = board.clone();
                let stop_clone = Arc::clone(&stop_flag);
                let hist = history_hashes.clone();
                stop_flag.store(false, Ordering::Relaxed);
                let spawned = std::thread::Builder::new()
                        .stack_size(SEARCH_STACK)
                        .spawn(move || {
                            // a ponder search is not a move of this game: what it leaves for the
                            // next search (the last score) is put back when it ends
                            let saved = search::last_state();
                            let (best, _) = search::search_position(&search_board, &hist, limits, Arc::clone(&stop_clone), true);
                            // "go infinite" answers only after "stop", even when the search ends
                            // early (a forced mate): GUIs take an early bestmove as the end of analysis
                            if wait_for_stop {
                                while !stop_clone.load(Ordering::Relaxed) {
                                    std::thread::sleep(Duration::from_millis(5));
                                }
                            }
                            if pondering {
                                search::set_last_state(saved);
                                if ponder_hit.load(Ordering::Relaxed) {
                                    return;
                                }
                            }
                            match best {
                                Some(mv) => match search::ponder_move(&search_board, mv) {
                                    Some(p) => {
                                        let mut after = search_board.clone();
                                        after.play_unchecked(mv);
                                        out!(
                                            "bestmove {} ponder {}",
                                            crate::notation::show(&search_board, mv),
                                            crate::notation::show(&after, p)
                                        )
                                    }
                                    None => out!("bestmove {}", crate::notation::show(&search_board, mv)),
                                },
                                None => out!("bestmove 0000"),
                            }
                            let _ = io::stdout().flush();
                        });
                match spawned {
                    Ok(h) => search_thread = Some(h),
                    Err(e) => {
                        // No thread for the search (memory limit): answer from a depth-1 search
                        // here rather than abort (panic = "abort") and lose on time.
                        out!("info string could not start the search thread ({}), playing a depth-1 move", e);
                        let quick = Limits { depth: Some(1), ..Default::default() };
                        let (best, _) = search::search_position(&board, &history_hashes, quick, Arc::new(AtomicBool::new(false)), false);
                        match best {
                            Some(mv) => out!("bestmove {}", crate::notation::show(&board, mv)),
                            None => out!("bestmove 0000"),
                        }
                        search_open_ended = false;
                    }
                }
            }
            "stop" => {
                stop_and_join(&stop_flag, &mut search_thread);
                ponder = None;
            }
            "ponderhit" => {
                if let Some((go, hit)) = ponder.take() {
                    // the ponder search ends without a bestmove; the timed one takes over
                    hit.store(true, Ordering::Relaxed);
                    stop_and_join(&stop_flag, &mut search_thread);
                    queued = Some(go);
                }
            }
            "quit" => {
                stop_and_join(&stop_flag, &mut search_thread);
                search::flush_eval_dump();
                break;
            }
            "d" => {
                out!("{}", board);
                out!("stalemate box: {:?}", crate::eval::stalemate_box_scale(&board));
                out!("frozen pin: white {:?} black {:?}", crate::eval::frozen_pin(&board, cozy_chess::Color::White), crate::eval::frozen_pin(&board, cozy_chess::Color::Black));
                out!("eval (side to move): {} (nnue {}, personality {}, classical {})", crate::nnue::evaluate_fresh(&board) + crate::eval::personality(&board), crate::nnue::evaluate_fresh(&board), crate::eval::personality(&board), crate::eval::evaluate(&board));
            }
            _ => {}
        }
        let _ = io::stdout().flush();
    }
    // End of input: the GUI closed the pipe, or a script ran out of commands. A search that is
    // still running used to die with the process, so `printf "position ...\ngo depth 10\n" |
    // aggro_chess` printed nothing. A search with a limit now finishes and prints its bestmove;
    // one that would only end on "stop" is stopped, as "quit" would.
    if let Some(h) = search_thread.take() {
        if search_open_ended {
            stop_flag.store(true, Ordering::Relaxed);
        }
        let _ = h.join();
    }
    search::flush_eval_dump();
    let _ = io::stdout().flush();
}

/// One line of GUI input as text. A line that is not UTF-8 is read as Latin-1, as Windows GUIs
/// send it (a book path with "ü" in it); such a line used to end the engine, as if the GUI had
/// closed the pipe.
fn input_line(raw: &[u8]) -> String {
    let raw = raw.strip_suffix(b"\n").unwrap_or(raw);
    let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
    match std::str::from_utf8(raw) {
        Ok(s) => s.to_string(),
        Err(_) => raw.iter().map(|&b| b as char).collect(),
    }
}

/// The start board of a `position` command and the index of its first move token.
pub fn parse_position(tokens: &[&str]) -> Result<(Board, Option<usize>), String> {
    match tokens.get(1).copied() {
        Some("startpos") => {
            let moves = if tokens.get(2) == Some(&"moves") { Some(3) } else { None };
            Ok((Board::default(), moves))
        }
        Some("fen") => {
            let end = tokens.iter().skip(2).position(|&t| t == "moves").map(|i| i + 2).unwrap_or(tokens.len());
            let board = parse_fen(&tokens[2..end])?;
            Ok((board, if end < tokens.len() { Some(end + 1) } else { None }))
        }
        _ => Err("expected startpos or fen".to_string()),
    }
}

/// Reads the FEN fields of a `position fen` command. A strict FEN is taken as it is. What GUIs
/// and tools also send is accepted when it still describes one position: the fields after the
/// board may be missing (an EPD-style FEN without clocks, or without castling and en passant),
/// a fullmove number of 0 or a negative halfmove clock is normalised, extra fields after the
/// sixth are ignored, castling rights whose king or rook is not on its square are dropped, and
/// an en passant square that cannot be is dropped. An impossible board (two kings, pawns on
/// the first rank, the side not to move in check) is still an error.
pub fn parse_fen(fields: &[&str]) -> Result<Board, String> {
    let frc = crate::notation::chess960();
    // Chess960: castling rights by rook file, whichever way the GUI wrote them
    let given: Vec<String> = fields
        .iter()
        .enumerate()
        .map(|(i, f)| if frc && i == 2 { crate::notation::shredder_rights(fields[0], f) } else { f.to_string() })
        .collect();
    let first_err = match Board::from_fen(&given.join(" "), frc) {
        Ok(b) => return Ok(b),
        Err(e) => format!("{:?}", e),
    };
    let fields: Vec<&str> = given.iter().map(|s| s.as_str()).collect();
    if fields.len() < 2 {
        return Err(first_err);
    }
    let get = |i: usize, default: &'static str| fields.get(i).copied().unwrap_or(default);
    let half = get(4, "0").parse::<i64>().map(|v| v.clamp(0, 100)).unwrap_or(0);
    let full = get(5, "1").parse::<i64>().map(|v| v.clamp(1, u16::MAX as i64)).unwrap_or(1);
    let (placement, stm, castling, ep) = (fields[0], fields[1], get(2, "-"), get(3, "-"));
    let try_fen = |castling: &str, ep: &str| Board::from_fen(&format!("{} {} {} {} {} {}", placement, stm, castling, ep, half, full), frc);
    let mut eps = vec![ep];
    if ep != "-" {
        eps.push("-");
    }
    // castling rights: the largest subset of the given ones that is valid
    let rights: Vec<char> = castling.chars().filter(|c| if frc { *c != '-' } else { "KQkq".contains(*c) }).collect();
    let mut subsets: Vec<u32> = (0..(1u32 << rights.len())).collect();
    subsets.sort_by_key(|s| std::cmp::Reverse(s.count_ones()));
    for ep in eps {
        for &keep in &subsets {
            let c: String = rights.iter().enumerate().filter(|(i, _)| keep & (1 << i) != 0).map(|(_, c)| *c).collect();
            let c = if c.is_empty() { "-".to_string() } else { c };
            if let Ok(b) = try_fen(&c, ep) {
                return Ok(b);
            }
        }
    }
    Err(first_err)
}

/// Material from White's point of view (pawn 100, knight 320, bishop 330, rook 500, queen 900).
const SAC_VAL: [i32; 6] = [100, 320, 330, 500, 900, 0];

fn sac_material(board: &Board) -> i32 {
    let mut s = 0;
    for p in cozy_chess::Piece::ALL {
        s += SAC_VAL[p as usize]
            * (board.colored_pieces(cozy_chess::Color::White, p).len() as i32
                - board.colored_pieces(cozy_chess::Color::Black, p).len() as i32);
    }
    s
}

/// Sacrifices made by each colour in a game.
///
/// A move is a sacrifice when, after the opponent's reply, the mover is at least 1.5 pawns
/// down on the material he had before it: a piece, the exchange (a rook for a minor piece),
/// two pawns; not a single pawn. One case is taken out: the reply was a capture and the
/// mover's next move takes back on the same square and is within 1.5 pawns again. That is a
/// trade the opponent started. Material won back any other way (a fork, a discovered attack,
/// a mating net), however soon, leaves it a sacrifice. The opponent's reply promoting a pawn
/// is not material the mover gave: the promotion's gain is left out of that reply.
/// `mat_hist[k]` is the material before move `k`, `movers[k]` who made it, `caps[k]` the
/// square it captured on, `promos[k]` the material it gained by promoting.
pub fn count_sacrifices(mat_hist: &[i32], movers: &[cozy_chess::Color], caps: &[Option<cozy_chess::Square>], promos: &[i32]) -> [i32; 2] {
    count_sacrifices_ex(mat_hist, movers, caps, promos).0
}

/// Is move `k` a sacrifice by `sign`'s side (see `count_sacrifices`)?
fn is_sacrifice(mat_hist: &[i32], caps: &[Option<cozy_chess::Square>], promos: &[i32], k: usize, sign: i32) -> bool {
    if k + 2 >= mat_hist.len() {
        return false;
    }
    let before = mat_hist[k] * sign;
    // a quiet move answered by a promotion used to count as giving the queen away
    let promoted = promos.get(k + 1).copied().unwrap_or(0);
    if mat_hist[k + 2] * sign + promoted > before - 150 {
        return false;
    }
    let traded = k + 3 < mat_hist.len() && caps[k + 1].is_some() && caps[k + 2] == caps[k + 1] && mat_hist[k + 3] * sign > before - 150;
    !traded
}

/// Sacrifices per side, and for each side the ply index of its latest sacrifice (-1: none).
pub fn count_sacrifices_ex(mat_hist: &[i32], movers: &[cozy_chess::Color], caps: &[Option<cozy_chess::Square>], promos: &[i32]) -> ([i32; 2], [i64; 2]) {
    let mut sacs = [0; 2];
    let mut last = [-1i64; 2];
    // each side on its own, so one side's sacrifice never hides the other's
    for side in [cozy_chess::Color::White, cozy_chess::Color::Black] {
        let sign = if side == cozy_chess::Color::White { 1 } else { -1 };
        let mut k = 0;
        while k < movers.len() {
            if movers[k] == side && is_sacrifice(mat_hist, caps, promos, k, sign) {
                sacs[side as usize] += 1;
                last[side as usize] = k as i64;
                // a follow-up sacrifice on the mover's next move is part of the same
                // sequence: it extends the chain (latest sacrifice) without a new count
                if k + 2 < movers.len() && is_sacrifice(mat_hist, caps, promos, k + 2, sign) {
                    last[side as usize] = (k + 2) as i64;
                }
                k += 4;
                continue;
            }
            k += 1;
        }
    }
    (sacs, last)
}

/// Has each side made a real sacrifice? Two points or more given up (the exchange, two pawns,
/// a piece for a pawn) and still missing at the side's next three turns, by a side that was not
/// already behind. The balance is measured from the lower of the last two turns, so the second
/// half of a trade, or a piece grabbed on the way into one, is none. A sacrifice younger than
/// three moves counts for the time being: when the material comes straight back, the game still
/// owes one. `pts[k]` is the balance in points before move `k`.
pub fn lasting_sacrifices(pts: &[i32], movers: &[cozy_chess::Color], worth: &[Option<i32>]) -> [i32; 2] {
    // it was meant: seeing the capture that comes next, the engine still liked its position as
    // well as a move earlier (within a pawn), or was still winning. A piece that is being lost
    // anyway shows as a drop there.
    let meant = |k: usize| !search::MEANT.load(Ordering::Relaxed) || match (worth.get(k).copied().flatten(), k.checked_sub(2).and_then(|j| worth.get(j).copied().flatten())) {
        (Some(now), Some(before)) => now >= 200 || now >= before.min(800) - 100,
        _ => true,
    };
    let mut out = [0; 2];
    for side in [cozy_chess::Color::White, cozy_chess::Color::Black] {
        let sign = if side == cozy_chess::Color::White { 1 } else { -1 };
        let mut k = 0;
        while k + 2 < pts.len() {
            let mut base = pts[k] * sign;
            if k >= 2 {
                base = base.min(pts[k - 2] * sign);
            }
            let lasts = movers[k] == side && base >= -1 && [k + 2, k + 4, k + 6].iter().filter_map(|&j| pts.get(j)).all(|&x| x * sign - base <= -2);
            if lasts && meant(k) {
                out[side as usize] += 1;
                k += 6;
            }
            k += 1;
        }
    }
    out
}

fn stop_and_join(stop: &Arc<AtomicBool>, handle: &mut Option<std::thread::JoinHandle<()>>) {
    if let Some(h) = handle.take() {
        stop.store(true, Ordering::Relaxed);
        let _ = h.join();
    }
    stop.store(false, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fen(s: &str) -> Result<String, String> {
        parse_fen(&s.split_whitespace().collect::<Vec<_>>()).map(|b| b.to_string())
    }

    #[test]
    fn fen_without_clocks_or_with_odd_numbers_is_read() {
        // EPD-style FEN (no clocks): used to be rejected, and the engine kept the old board
        assert_eq!(fen("rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b KQkq -").unwrap(), "rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b KQkq - 0 1");
        assert_eq!(fen("4k3/8/8/8/8/8/8/4K3 w - - 0").unwrap(), "4k3/8/8/8/8/8/8/4K3 w - - 0 1");
        assert_eq!(fen("4k3/8/8/8/8/8/8/4K3 w").unwrap(), "4k3/8/8/8/8/8/8/4K3 w - - 0 1");
        assert_eq!(fen("4k3/8/8/8/8/8/8/4K3 w - - 0 0").unwrap(), "4k3/8/8/8/8/8/8/4K3 w - - 0 1");
        assert_eq!(fen("4k3/8/8/8/8/8/8/4K3 w - - -5 1").unwrap(), "4k3/8/8/8/8/8/8/4K3 w - - 0 1");
        assert_eq!(fen("4k3/8/8/8/8/8/8/4K3 w - - 3 9 extra junk").unwrap(), "4k3/8/8/8/8/8/8/4K3 w - - 3 9");
        // castling rights without their rook: the impossible ones are dropped, the rest kept
        assert_eq!(fen("r3k2r/8/8/8/8/8/8/4K3 b KQkq - 0 1").unwrap(), "r3k2r/8/8/8/8/8/8/4K3 b kq - 0 1");
        assert_eq!(fen("r3k3/8/8/8/8/8/8/R3K2R w KQkq - 0 1").unwrap(), "r3k3/8/8/8/8/8/8/R3K2R w KQq - 0 1");
    }

    #[test]
    fn impossible_positions_are_still_errors() {
        for bad in [
            "this is not a fen",
            "",
            "4k3/8/8/8/8/8/8/4KK2 w - - 0 1",
            "4k3/8/8/8/8/8/8/P3K3 w - - 0 1",
            "4k3/8/8/8/8/8/4q3/4K3 b - - 0 1",
            "8/8/8/8/8/8/8/8 w - - 0 1",
        ] {
            assert!(fen(bad).is_err(), "{}", bad);
        }
    }

    #[test]
    fn input_that_is_not_utf8_is_read_as_latin1() {
        assert_eq!(input_line(b"isready\r\n"), "isready");
        assert_eq!(input_line(b"go depth 3\n"), "go depth 3");
        assert_eq!(input_line("setoption name BookPath value C:\\J\u{fc}rgen\\b.bin\n".as_bytes()), "setoption name BookPath value C:\\J\u{fc}rgen\\b.bin");
        assert_eq!(input_line(b"setoption name BookPath value C:\\J\xfcrgen\\b.bin\n"), "setoption name BookPath value C:\\J\u{fc}rgen\\b.bin");
    }

    #[test]
    fn bad_position_command_is_rejected_whole() {
        let toks = |s: &'static str| s.split_whitespace().collect::<Vec<_>>();
        assert!(parse_position(&toks("position fen this is not a fen moves b8c6")).is_err());
        assert!(parse_position(&toks("position")).is_err());
        assert!(parse_position(&toks("position xyz moves e2e4")).is_err());
        let (b, m) = parse_position(&toks("position fen 4k3/8/8/8/8/8/8/4K3 w - - moves e1e2")).unwrap();
        assert_eq!(b.to_string(), "4k3/8/8/8/8/8/8/4K3 w - - 0 1");
        assert_eq!(m, Some(7));
        let (_, m) = parse_position(&toks("position startpos moves e2e4")).unwrap();
        assert_eq!(m, Some(3));
    }
}
