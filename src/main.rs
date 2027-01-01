/// Print a UCI line (and copy it to the debug log, if enabled).
macro_rules! out {
    ($($arg:tt)*) => { $crate::uci::out(&format!($($arg)*)) };
}

pub mod book;
pub mod datagen;
pub mod eval;
pub mod matesearch;
pub mod nnue;
pub mod notation;
pub mod search;
pub mod uci;

fn perft(b: &cozy_chess::Board, d: u32) -> u64 {
    if d == 0 {
        return 1;
    }
    let mut n = 0;
    b.generate_moves(|ms| {
        for m in ms {
            let mut c = b.clone();
            c.play_unchecked(m);
            n += perft(&c, d - 1);
        }
        false
    });
    n
}

fn main() {
    let default_threads = std::thread::available_parallelism()
        .map(|p| p.get())
        .unwrap_or(1)
        .min(8);
    search::NUM_THREADS.store(default_threads, std::sync::atomic::Ordering::Relaxed);

    // Optional: `aggro_chess bench` prints a fixed-depth node count / speed figure.
    search::init_eval_dump();
    if std::env::var("AGGRO_DBGROOT").is_ok() {
        search::DBG_ROOT.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    let args: Vec<String> = std::env::args().collect();
    if args.len() > 1 && args[1] == "datagen" {
        datagen::run(&args[2..]);
        return;
    }
    if args.len() > 1 && args[1] == "packfens" {
        datagen::packfens(&args[2..]);
        return;
    }
    if args.len() > 1 && args[1] == "label" {
        datagen::label(&args[2..]);
        return;
    }
    if args.len() > 1 && args[1] == "evalcmp" {
        // print "classical nnue" (neutral, side to move's view) for every k-th record of a data file
        let data = std::fs::read(&args[2]).unwrap();
        let step: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(100);
        eval::set_engine_color(None);
        for rec in data.chunks_exact(datagen::RECORD).step_by(step) {
            if let Some(b) = datagen::unpack(rec) {
                println!("{} {}", eval::evaluate(&b), nnue::evaluate_fresh(&b));
            }
        }
        return;
    }
    if args.len() > 1 && args[1] == "fens" {
        // print the FEN of every k-th record of a data file
        let data = std::fs::read(&args[2]).unwrap();
        let step: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(1);
        for rec in data.chunks_exact(datagen::RECORD).step_by(step) {
            if let Some(b) = datagen::unpack(rec) {
                println!("{}", b);
            }
        }
        return;
    }
    if args.len() > 1 && args[1] == "matefind" {
        // matefind "<fen>" "<moves>" <max moves> <seconds>
        let mut b: cozy_chess::Board = args[2].parse().unwrap();
        for mv in args[3].split_whitespace() {
            let m = crate::notation::parse(&b, mv).unwrap();
            b.play(m);
        }
        let n: u8 = args[4].parse().unwrap();
        let secs: f64 = args[5].parse().unwrap();
        let stop = std::sync::atomic::AtomicBool::new(false);
        let t = std::time::Instant::now();
        let td: u8 = std::env::var("TD").ok().and_then(|v| v.parse().ok()).unwrap_or(3);
        if std::env::var("PNS").is_ok() {
            let r = matesearch::prove_mate(&b, n, std::time::Duration::from_secs_f64(secs), &stop, td);
            match r {
                Some((m, nodes)) => println!("proved mate with {} ({} nodes, {:.1}s)", crate::notation::show(&b, m), nodes, t.elapsed().as_secs_f64()),
                None => println!("no proof ({:.1}s)", t.elapsed().as_secs_f64()),
            }
            return;
        }
        let r = matesearch::find_mate(&b, n, std::time::Duration::from_secs_f64(secs), &stop, td);
        match r {
            Some((m, k, nodes)) => println!("mate in {} with {} ({} nodes, {:.1}s)", k, crate::notation::show(&b, m), nodes, t.elapsed().as_secs_f64()),
            None => println!("no mate found ({:.1}s)", t.elapsed().as_secs_f64()),
        }
        return;
    }
    if args.len() > 1 && args[1] == "evalfen" {
        // one FEN per stdin line -> "classical nnue" from the side to move's view
        use std::io::BufRead;
        eval::set_engine_color(None);
        for line in std::io::stdin().lock().lines() {
            let line = line.unwrap();
            if let Ok(b) = line.trim().parse::<cozy_chess::Board>() {
                println!("{} {}  {}", eval::evaluate(&b), nnue::evaluate_fresh(&b), line.trim());
            }
        }
        return;
    }
    if args.len() > 1 && args[1] == "evalbench" {
        use std::hint::black_box;
        let b: cozy_chess::Board = "r1bq1rk1/pp2bppp/2n1pn2/3p4/2PP4/2N1PN2/PP1B1PPP/R2QKB1R w KQ - 0 8".parse().unwrap();
        eval::set_engine_color(Some(cozy_chess::Color::White));
        let n = 2_000_000;
        let t = std::time::Instant::now();
        for _ in 0..n { black_box(eval::evaluate(black_box(&b))); }
        println!("classical+personality {:.0} ns", t.elapsed().as_nanos() as f64 / n as f64);
        let t = std::time::Instant::now();
        for _ in 0..n { black_box(eval::personality(black_box(&b))); }
        println!("personality only      {:.0} ns", t.elapsed().as_nanos() as f64 / n as f64);
        let mut acc = nnue::Accumulator::default();
        acc.refresh(&b);
        let t = std::time::Instant::now();
        for _ in 0..n { black_box(black_box(&acc).evaluate(black_box(&b))); }
        println!("nnue output           {:.0} ns", t.elapsed().as_nanos() as f64 / n as f64);
        let t = std::time::Instant::now();
        for _ in 0..n { let mut a = nnue::Accumulator::default(); a.refresh(black_box(&b)); black_box(&a); }
        println!("nnue refresh          {:.0} ns", t.elapsed().as_nanos() as f64 / n as f64);
        let m = crate::notation::parse(&b, "c4d5").unwrap();
        let t = std::time::Instant::now();
        for _ in 0..n { let mut a = black_box(&acc).clone(); a.apply(black_box(&b), m); black_box(&a); }
        println!("nnue capture update   {:.0} ns", t.elapsed().as_nanos() as f64 / n as f64);
        return;
    }
    if args.len() > 1 && args[1] == "perft" {
        // perft "<fen>" <depth>: Chess960 castling rights are understood
        notation::CHESS960.store(true, std::sync::atomic::Ordering::Relaxed);
        let b = uci::parse_fen(&args[2].split_whitespace().collect::<Vec<_>>()).expect("fen");
        println!("{}", perft(&b, args[3].parse().unwrap()));
        return;
    }
    if args.len() > 1 && args[1] == "bench" {
        let h = std::thread::Builder::new().stack_size(64 * 1024 * 1024).spawn(bench).unwrap();
        let _ = h.join();
        return;
    }
    uci::uci_loop();
}

fn bench() {
    use cozy_chess::Board;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    let fens = [
        "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1",
        "r1bqkb1r/pppp1ppp/2n2n2/4p2Q/2B1P3/8/PPPP1PPP/RNB1K1NR w KQkq - 4 4",
        "r1bq1rk1/pp2bppp/2n1pn2/3p4/2PP4/2N1PN2/PP1B1PPP/R2QKB1R w KQ - 0 8",
        "r2q1rk1/pb1nbppp/1p2pn2/2pp4/2PP4/1PN1PN2/PB2BPPP/R2Q1RK1 w - - 0 10",
        "r1b2rk1/2q1bppp/p2ppn2/1p6/3BPP2/2NB4/PPPQ2PP/2KR3R w - - 0 13",
        "8/8/3k4/3p4/3P4/3K4/8/8 w - - 0 1",
    ];
    let depth: i32 = std::env::args().nth(2).and_then(|d| d.parse().ok()).unwrap_or(11);
    search::NUM_THREADS.store(1, Ordering::Relaxed);
    let start = std::time::Instant::now();
    let mut total = 0u64;
    for fen in fens {
        let board = Board::from_fen(fen, false).unwrap();
        search::clear_global_tt();
        let stop = Arc::new(AtomicBool::new(false));
        let tt = search::get_global_tt(search::TT_SIZE_MB.load(Ordering::Relaxed));
        let nodes = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let mut s = search::Searcher::new(tt, stop, Arc::clone(&nodes), true);
        eval::set_engine_color(Some(board.side_to_move()));
        for d in 1..=depth {
            s.search(&board, d, -search::INF, search::INF, 0, false);
        }
        total += s.nodes;
    }
    let ms = start.elapsed().as_millis().max(1);
    println!("{} nodes {} nps", total, total as u128 * 1000 / ms);
}

#[cfg(test)]
mod tests {
    use super::*;
    use cozy_chess::Board;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    fn board(fen: &str) -> Board {
        Board::from_fen(fen, false).unwrap()
    }

    /// Run a search on a big-stack thread (search recursion is deep).
    fn best(fen: &str, depth: i16, ms: u64) -> (String, i32) {
        let fen = fen.to_string();
        std::thread::Builder::new()
            .stack_size(64 * 1024 * 1024)
            .spawn(move || {
                let b = board(&fen);
                search::NUM_THREADS.store(1, Ordering::Relaxed);
                let stop = Arc::new(AtomicBool::new(false));
                let (mv, score) =
                    search::iterative_deepening(&b, &[b.hash()], depth, Some(Duration::from_millis(ms)), stop);
                let s = mv.map(|m| crate::notation::show(&b, m).to_string()).unwrap_or_default();
                (s, score)
            })
            .unwrap()
            .join()
            .unwrap()
    }

    fn eval_neutral(fen: &str) -> i32 {
        eval::set_engine_color(None);
        eval::evaluate(&board(fen))
    }

    #[test]
    fn prefers_sacrificial_mate() {
        let _g = crate::eval::test_lock();
        // Re8# mates at once, but Qd8+! Bxd8 Re8# is prettier
        let b: Board = "6k1/5ppp/5b2/8/8/3Q4/5PPP/4R1K1 w - - 0 1".parse().unwrap();
        let limits = search::Limits { depth: None, soft: Some(std::time::Duration::from_millis(500)), hard: Some(std::time::Duration::from_millis(1000)), nodes: None, asked: None, mate: None };
        let (m, score) = search::search_position(&b, &[], limits, std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)), false);
        assert!(score >= search::MATE_BOUND);
        assert_eq!(format!("{}", crate::notation::show(&b, m.unwrap())), "d3d8");
    }

    #[test]
    fn swindle_stays_in_time_and_legal() {
        let _g = crate::eval::test_lock();
        // White is clearly worse here; with swindles on it may pick a trickier move, but it must
        // still be legal and respect the hard time limit
        let b: Board = "5r1R/ppp2kp1/3p4/4npr1/4P3/2P4Q/PPq3PP/4R1K1 w - - 3 23".parse().unwrap();
        let limits = search::Limits { depth: None, soft: Some(std::time::Duration::from_millis(400)), hard: Some(std::time::Duration::from_millis(1200)), nodes: None, asked: None, mate: None };
        let t = std::time::Instant::now();
        let (m, score) = search::search_position(&b, &[], limits, std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)), false);
        assert!(t.elapsed() < std::time::Duration::from_millis(1500), "took {:?}", t.elapsed());
        assert!(score < 0, "expected a worse position, got {}", score);
        assert!(b.is_legal(m.unwrap()));
    }

    #[test]
    fn book_move_is_legal() {
        let _g = crate::eval::test_lock();
        let book = book::Book::new("ph-gambitbook.bin");
        let b = Board::default();
        let mv = book.get_move(&b).expect("book should have a move for startpos");
        let m = crate::notation::parse(&b, &mv).unwrap();
        assert!(b.is_legal(m));
    }

    #[test]
    fn eval_startpos_is_balanced() {
        let _g = crate::eval::test_lock();
        let s = eval_neutral("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
        assert!(s.abs() < 40, "startpos eval {}", s);
    }

    #[test]
    fn eval_is_color_symmetric() {
        let _g = crate::eval::test_lock();
        // Mirrored positions must evaluate identically when no engine side is set.
        let pairs = [
            (
                "r1bqkb1r/pppp1ppp/2n2n2/4p3/2B1P3/5N2/PPPP1PPP/RNBQK2R w KQkq - 4 4",
                "rnbqk2r/pppp1ppp/5n2/2b1p3/4P3/2N2N2/PPPP1PPP/R1BQKB1R b KQkq - 4 4",
            ),
            (
                "r4rk1/ppp2ppp/2n5/3q4/3P4/2PB1N2/P4PPP/R2Q1RK1 w - - 0 14",
                "r2q1rk1/p4ppp/2pb1n2/3p4/3Q4/2N5/PPP2PPP/R4RK1 b - - 0 14",
            ),
        ];
        for (a, b) in pairs {
            assert_eq!(eval_neutral(a), eval_neutral(b), "{} vs {}", a, b);
        }
    }

    #[test]
    fn eval_material_sanity() {
        let _g = crate::eval::test_lock();
        let up_knight = eval_neutral("rnbqkb1r/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
        assert!(up_knight > 200, "being a knight up should be clearly winning: {}", up_knight);
    }

    #[test]
    fn insufficient_material_is_draw() {
        let _g = crate::eval::test_lock();
        assert_eq!(eval_neutral("8/8/4k3/8/8/2B5/4K3/8 w - - 0 1"), 0);
        assert_eq!(eval_neutral("8/8/4k3/8/8/2N5/4K3/8 b - - 0 1"), 0);
    }

    #[test]
    fn exposed_king_is_penalised() {
        let _g = crate::eval::test_lock();
        // Same material; black king stripped of its pawn shield with white pieces aimed at it.
        let safe = eval_neutral("r1bq1rk1/pppp1ppp/2n2n2/2b1p3/2B1P3/2NP1N2/PPP2PPP/R1BQ1RK1 w - - 0 7");
        let open = eval_neutral("r1bq1rk1/pppp1p2/2n2n2/2b1p3/2B1P3/2NP1N2/PPP2PPP/R1BQ1RK1 w - - 0 7");
        assert!(open > safe + 30, "missing g/h pawns should hurt black: safe {} open {}", safe, open);
    }

    #[test]
    fn aggression_raises_attack_value() {
        let _g = crate::eval::test_lock();
        let fen = "r1bq1rk1/pppp1p2/2n2n1Q/2b1p3/2B1P3/2NP1N2/PPP2PPP/R4RK1 w - - 0 9";
        eval::set_engine_color(None);
        let neutral = eval::evaluate(&board(fen));
        eval::set_engine_color(Some(cozy_chess::Color::White));
        let aggro = eval::evaluate(&board(fen));
        eval::set_engine_color(None);
        assert!(aggro > neutral, "engine side should value its attack more: {} vs {}", aggro, neutral);
    }

    #[test]
    fn finds_mate_in_one() {
        let _g = crate::eval::test_lock();
        let (mv, score) = best("r1bqkbnr/pppp1ppp/2n5/4p3/2B1P3/5Q2/PPPP1PPP/RNB1K1NR w KQkq - 4 4", 6, 2000);
        assert_eq!(mv, "f3f7");
        assert!(score > search::MATE_BOUND);
    }

    #[test]
    fn finds_back_rank_mate() {
        let _g = crate::eval::test_lock();
        let (mv, _) = best("6k1/5ppp/8/8/8/8/5PPP/3R2K1 w - - 0 1", 6, 2000);
        assert_eq!(mv, "d1d8");
    }

    #[test]
    fn checkmated_side_has_no_move() {
        let _g = crate::eval::test_lock();
        let (mv, score) = best("rnb1kbnr/pppp1ppp/4p3/8/6Pq/5P2/PPPPP2P/RNBQKBNR w KQkq - 1 3", 4, 500);
        assert!(mv.is_empty());
        assert!(score < -search::MATE_BOUND);
    }

    #[test]
    fn greek_gift_sacrifice() {
        let _g = crate::eval::test_lock();
        // Classic Bxh7+ setup: Bxh7+ Kxh7 Ng5+ with the queen joining via h5.
        let (mv, score) = best("r1bq1rk1/pppn1ppp/4p3/3pP3/1b1P4/2NB1N2/PPP2PPP/R1BQK2R w KQ - 0 8", 30, 8000);
        assert_eq!(mv, "d3h7", "engine should find the Greek gift, score {}", score);
    }

    #[test]
    fn no_cheap_pawn_sacrifice_in_the_albin() {
        let _g = crate::eval::test_lock();
        // 1.d4 d5 2.c4 e5 3.dxe5 d4 4.Nf3 Nc6 5.a3 Be6 6.Qb3: 6...d3? only "attacks" e2 and loses
        // about three pawns; a single pawn must not earn the sacrifice bonus (v4.0 played it)
        let (mv, _) = best("r2qkbnr/ppp2ppp/2n1b3/4P3/2Pp4/PQ3N2/1P2PPPP/RNB1KB1R b KQkq - 2 6", 30, 2000);
        assert_ne!(mv, "d4d3");
    }

    #[test]
    fn does_not_hang_knight() {
        let _g = crate::eval::test_lock();
        // 1. e4 c6 2. Nf3 d5 3. d4 dxe4: the f3 knight is attacked and must move.
        let (mv, _) = best("rnbqkbnr/pp2pppp/2p5/8/3Pp3/5N2/PPP2PPP/RNBQKB1R w KQkq - 0 4", 30, 2000);
        assert!(["f3e5", "f3g5", "f3d2", "f3g1", "f3h4"].contains(&mv.as_str()), "played {}", mv);
    }

    #[test]
    fn see_values() {
        let _g = crate::eval::test_lock();
        let b = board("4k3/4b3/2n5/8/8/8/8/4R1K1 w - - 0 1");
        let m = crate::notation::parse(&b, "e1e7").unwrap();
        assert!(!search::see_ge(&b, m, 0), "Rxe7 loses the exchange");
        assert!(search::see_ge(&b, m, -200));

        let b = board("4k3/8/2p5/1B6/8/8/8/6K1 w - - 0 1");
        let m = crate::notation::parse(&b, "b5c6").unwrap();
        assert_eq!(search::see(&b, m), 100);

        let b = board("4k3/8/8/3PpP2/8/8/8/4K3 w - e6 0 2");
        let m = crate::notation::parse(&b, "d5e6").unwrap();
        assert_eq!(search::see(&b, m), 100);
    }

    #[test]
    fn castling_round_trip() {
        let _g = crate::eval::test_lock();
        let mut b = Board::default();
        for mv in ["e2e4", "e7e5", "g1f3", "b8c6", "f1c4", "f8c5"] {
            let m = crate::notation::parse(&b, mv).unwrap();
            b.play(m);
        }
        let m = crate::notation::parse(&b, "e1g1").unwrap();
        assert!(b.is_legal(m));
        assert_eq!(crate::notation::show(&b, m).to_string(), "e1g1");
    }

    #[test]
    fn repetition_is_handled() {
        let _g = crate::eval::test_lock();
        let mut b = Board::default();
        let mut hist = vec![b.hash()];
        for mv in ["g1f3", "g8f6", "f3g1", "f6g8"] {
            let m = crate::notation::parse(&b, mv).unwrap();
            b.play(m);
            hist.push(b.hash());
        }
        let stop = Arc::new(AtomicBool::new(false));
        let (mv, _) = std::thread::Builder::new()
            .stack_size(64 * 1024 * 1024)
            .spawn(move || search::iterative_deepening(&b, &hist, 4, Some(Duration::from_millis(500)), stop))
            .unwrap()
            .join()
            .unwrap();
        assert!(mv.is_some());
    }

    #[test]
    fn tt_round_trip() {
        let _g = crate::eval::test_lock();
        use cozy_chess::{Move, Square};
        let tt = search::TranspositionTable::new(1);
        let mv = Some(Move { from: Square::E2, to: Square::E4, promotion: None });
        tt.store(12345, mv, 100, 37, 5, search::Bound::Exact);
        let e = tt.probe(12345).unwrap();
        assert_eq!(e.mv, mv);
        assert_eq!(e.score, 100);
        assert_eq!(e.eval, 37);
        assert_eq!(e.depth, 5);
        assert_eq!(e.bound, search::Bound::Exact);
        assert!(tt.probe(54321).is_none());
    }

    #[test]
    fn multithreaded_search_returns_move() {
        let _g = crate::eval::test_lock();
        let r = std::thread::Builder::new()
            .stack_size(64 * 1024 * 1024)
            .spawn(|| {
                search::NUM_THREADS.store(3, Ordering::Relaxed);
                let b = Board::default();
                let stop = Arc::new(AtomicBool::new(false));
                let r = search::iterative_deepening(&b, &[], 6, Some(Duration::from_millis(1000)), stop);
                search::NUM_THREADS.store(1, Ordering::Relaxed);
                r
            })
            .unwrap()
            .join()
            .unwrap();
        assert!(r.0.is_some());
    }
    #[test]
    fn stalemate_box_needs_no_material_lead() {
        let _g = crate::eval::test_lock();
        // the Rxh1! study after 4.Bxg3: White's king has no move, the b2 pawn is stuck and
        // only the bishop is left, so taking it is stalemate
        let b = board("8/1k6/4p3/5p1p/1p6/1p4B1/pP6/K6n b - - 0 4");
        assert_eq!(eval::stalemate_box_scale(&b).map(|x| x.0), Some(cozy_chess::Color::White));
        // the same once the knight is gone and Black is only ahead in passed pawns
        let b = board("8/1k6/4p3/5p1p/1p6/1p6/pP3B2/K7 b - - 0 5");
        assert_eq!(eval::stalemate_box_scale(&b).map(|x| x.0), Some(cozy_chess::Color::White));
        // a king that can still move is not boxed in
        let b = board("8/1k6/4p3/5p1p/1p6/6B1/pP6/K6n b - - 0 4");
        assert!(eval::stalemate_box_scale(&b).is_none());
    }

    #[test]
    fn queen_left_hanging_is_a_sacrifice() {
        let _g = crate::eval::test_lock();
        // Byrne-Fischer 1956 after 17...Be6!!: the queen on b6 can be taken and is not won back
        let b = board("r3r1k1/pp3pbp/1qp1b1p1/2B5/2BP4/Q1n2N2/P4PPP/3R1K1R w - - 4 18");
        assert!(search::hangs_material(&b) >= 400);
        // after 17...Nb1 the queen hangs too, but Black takes White's queen back at once
        let b = board("r3r1k1/pp3pbp/1qp3p1/2B5/2BP2b1/Q4N2/P4PPP/1n1R1K1R w - - 4 18");
        assert!(search::hangs_material(&b) < 400);
    }

    #[test]
    fn goring_gambit_is_the_book_move() {
        let _g = crate::eval::test_lock();
        let book = book::Book::new("no-such-book.bin");
        let b = board("r1bqkbnr/pppp1ppp/2n5/8/3pP3/5N2/PPP2PPP/RNBQKB1R w KQkq - 0 4");
        for _ in 0..20 {
            assert_eq!(book.get_move(&b).as_deref(), Some("c2c3"));
        }
    }

    #[test]
    fn penrose_fortress_is_a_draw() {
        let _g = crate::eval::test_lock();
        // Penrose's Puzzle: Black has a queen, two rooks and three bishops, but everything except
        // the dark-squared bishops is walled in and White lives on the light squares
        let b: Board = "8/p7/kpP5/qrp1b3/rpP2b2/pP4b1/P3K3/8 w - - 0 1".parse().unwrap();
        assert!(eval::is_locked_fortress(&b));
        // ...but an ordinary middlegame with a material edge is not a fortress
        let n: Board = "rnbqkb1r/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1".parse().unwrap();
        assert!(!eval::is_locked_fortress(&n));
        // and a blocked position where the extra pieces can still move is not one either
        let c: Board = "r1bqk2r/pp3ppp/2n1p3/2ppP3/3P4/P1P2N2/2P2PPP/R1BQKB1R w KQkq - 0 9".parse().unwrap();
        assert!(!eval::is_locked_fortress(&c));
    }

    #[test]
    fn king_clamp_rewards_h6_and_a6() {
        let _g = crate::eval::test_lock();
        use std::sync::atomic::Ordering;
        eval::set_engine_color(Some(cozy_chess::Color::White));
        let saved = eval::KING_CLAMP.load(Ordering::Relaxed);
        let with = |fen: &str, c: i32| {
            eval::KING_CLAMP.store(c, Ordering::Relaxed);
            let b: Board = fen.parse().unwrap();
            eval::personality(&b)
        };
        // h6 against the castled king on g8 (black to move: the score is from black's view)
        let h6 = "r4rk1/ppp2p1p/2n3pP/8/8/8/PPP2PP1/R3R1K1 b - - 0 1";
        assert!(with(h6, 45) < with(h6, 0));
        // a6 against a king on b8
        let a6 = "1k1r3r/p1p2ppp/P1n5/8/8/8/1PP2PPP/3RR1K1 b - - 0 1";
        assert!(with(a6, 45) < with(a6, 0));
        eval::KING_CLAMP.store(saved, Ordering::Relaxed);
        eval::set_engine_color(None);
    }

    fn depth_search(fen: &str, depth: i32) -> (String, i32) {
        let b: Board = fen.parse().unwrap();
        let limits = search::Limits { depth: Some(depth), ..Default::default() };
        let (m, score) = search::search_position(&b, &[], limits, std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)), false);
        (format!("{}", crate::notation::show(&b, m.unwrap())), score)
    }

    #[test]
    fn mate_on_the_hundredth_half_move_is_a_mate() {
        let _g = crate::eval::test_lock();
        // Ra8# reaches the 50-move limit with checkmate: the mate stands
        let (m, score) = depth_search("7k/8/6K1/8/8/8/8/R7 w - - 99 80", 6);
        assert_eq!(m, "a1a8");
        assert_eq!(score, search::MATE - 1);
    }

    #[test]
    fn mate_with_a_minor_against_a_minor_is_a_mate() {
        let _g = crate::eval::test_lock();
        // bishop against knight is "insufficient material", yet Bb7 mates (the knight boxes in its king)
        let (m, score) = depth_search("knB5/8/1K6/8/8/8/8/8 w - - 0 1", 6);
        assert_eq!(m, "c8b7");
        assert_eq!(score, search::MATE - 1);
    }

    #[test]
    fn the_other_sides_last_score_is_not_taken_as_ours() {
        let _g = crate::eval::test_lock();
        use std::sync::atomic::Ordering;
        search::GAME_SACS[1].store(0, Ordering::Relaxed);
        // White, a queen up, searches: its score is far above WIN_SAC_AT
        let (_, score) = depth_search("6k1/5ppp/8/8/8/8/5PPP/3Q2K1 w - - 0 30", 6);
        assert!(score >= 400, "{}", score);
        // the next search is for Black, a queen down: Black must not play as the side that wins
        let black: Board = "6k1/5ppp/8/8/8/8/5PPP/3Q2K1 b - - 0 30".parse().unwrap();
        let p = search::sac_params_for(&black);
        search::LAST_SCORE.store(0, Ordering::Relaxed);
        search::LAST_OBJ.store(0, Ordering::Relaxed);
        assert!(!p.win, "{:?}", p);
    }

    #[test]
    fn sealed_wall_is_a_draw() {
        let _g = crate::eval::test_lock();
        // the end of Friedel's study: Black has two rooks and a bishop more, but the rammed pawn
        // chain lets nothing through
        let b: Board = "3k4/1r2p3/r2pPp2/b1pP1Pp1/1pP3Pp/pP2K2P/P7/8 b - - 0 6".parse().unwrap();
        assert!(eval::is_sealed_fortress(&b));
        // with a gap in the wall (no h-pawns) the rooks get in
        let o: Board = "3k4/1r2p3/r2pPp2/b1pP1Pp1/1pP3P1/pP2K3/P7/8 b - - 0 6".parse().unwrap();
        assert!(!eval::is_sealed_fortress(&o));
        // and the start of the study is no fortress yet
        let s: Board = "3B4/1r2p3/r2p1p2/bkp1P1p1/1p1P1PPp/p1P1K2P/PPB5/8 w - - 0 1".parse().unwrap();
        assert!(!eval::is_sealed_fortress(&s));
    }

    /// A timed search of `fen` as a position in a game (`hist`: the positions before it).
    fn game_search(fen: &str, hist: &[u64], ms: u64) -> String {
        let b: Board = fen.parse().unwrap();
        let t = std::time::Duration::from_millis(ms);
        let limits = search::Limits { soft: Some(t), hard: Some(t), ..Default::default() };
        let (m, _) = search::search_position(&b, hist, limits, std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)), false);
        format!("{}", crate::notation::show(&b, m.unwrap()))
    }

    #[test]
    fn a_won_game_without_a_sacrifice_gets_one_before_the_mate() {
        let _g = crate::eval::test_lock();
        use std::sync::atomic::Ordering;
        let fen = "6k1/pR6/8/8/8/8/4Q1K1/R7 w - - 1 41";
        let before: Board = "7k/pR6/8/8/8/8/4Q1K1/R7 b - - 0 40".parse().unwrap();
        search::OWED_OFFERS.store(0, Ordering::Relaxed);
        search::LAST_SCORE.store(0, Ordering::Relaxed);
        search::LAST_OBJ.store(0, Ordering::Relaxed);
        // no sacrifice yet this game: Qe8# can wait a move, a rook is given first
        search::GAME_SACS[0].store(0, Ordering::Relaxed);
        search::REAL_SACS[0].store(0, Ordering::Relaxed);
        let m = game_search(fen, &[before.hash()], 300);
        assert_ne!(m, "e2e8", "the mate should wait for a sacrifice");
        let b: Board = fen.parse().unwrap();
        let mv = crate::notation::parse(&b, &m).unwrap();
        assert!(!search::see_ge(&b, mv, -200), "{} gives nothing", m);
        // the offer can be declined: after three of them it just mates
        search::OWED_OFFERS.store(3, Ordering::Relaxed);
        assert_eq!(game_search(fen, &[before.hash()], 300), "e2e8");
        // with a sacrifice already made, it mates at once
        search::OWED_OFFERS.store(0, Ordering::Relaxed);
        search::GAME_SACS[0].store(1, Ordering::Relaxed);
        search::REAL_SACS[0].store(1, Ordering::Relaxed);
        assert_eq!(game_search(fen, &[before.hash()], 300), "e2e8");
        // and a bare position (analysis, no game) is simply solved
        search::GAME_SACS[0].store(0, Ordering::Relaxed);
        search::REAL_SACS[0].store(0, Ordering::Relaxed);
        assert_eq!(game_search(fen, &[], 300), "e2e8");
        search::OWED_OFFERS.store(0, Ordering::Relaxed);
        search::LAST_SCORE.store(0, Ordering::Relaxed);
        search::LAST_OBJ.store(0, Ordering::Relaxed);
    }

    #[test]
    fn a_draw_costs_more_until_the_first_sacrifice() {
        let _g = crate::eval::test_lock();
        use std::sync::atomic::Ordering;
        let b: Board = "r1bq1rk1/pp2bppp/2n1pn2/3p4/2PP4/2N1PN2/PP1B1PPP/R2QKB1R w KQ - 0 8".parse().unwrap();
        search::GAME_SACS[0].store(0, Ordering::Relaxed);
        let fresh = search::sac_params_ex(&b, false);
        let again = search::sac_params_ex(&b, true);
        assert!(fresh.contempt > 0 && again.contempt > fresh.contempt, "{:?} {:?}", fresh, again);
        // playing on is all it does: the appetite for a sacrifice is the same
        assert_eq!(fresh.bonus, again.bonus);
        search::GAME_SACS[0].store(1, Ordering::Relaxed);
        assert_eq!(search::sac_params_ex(&b, true).contempt, 0);
        search::GAME_SACS[0].store(0, Ordering::Relaxed);
    }

    #[test]
    fn a_side_tied_hand_and_foot_is_recognised() {
        let _g = crate::eval::test_lock();
        use cozy_chess::{Color, Piece};
        let pin = |fen: &str, c: Color| eval::frozen_pin(&fen.parse::<Board>().unwrap(), c);
        // Smyslov's study after 1.f6 Bxh3 2.c7 c3 3.Rd8 Bf5: the rook is pinned by a rook that
        // the pawn on c7 guards (Rxd8 cxd8=Q+), the king cannot leave it, the bishop must
        // watch c8
        assert_eq!(pin("3Rrk2/2P2p2/p4P2/2p2b2/8/2p5/P7/2K5 w - - 0 4", Color::Black), Some((Piece::Rook, true)));
        assert_eq!(pin("3Rrk2/2P2p2/p4P2/2p2b2/8/2p5/P7/2K5 w - - 0 4", Color::White), None);
        // ...and with king and rook one file on
        assert_eq!(pin("3R1rk1/2P2p2/p4P2/2p5/2p5/7b/P7/2K5 w - - 3 4", Color::Black), Some((Piece::Rook, true)));
        // the same with the colours turned round
        assert_eq!(pin("2k5/p7/2P5/8/2P2B2/P4p2/2p2P2/3rRK2 b - - 0 4", Color::White), Some((Piece::Rook, true)));
        // the bishop no longer watches the queening square: it is free, so only a tied pin
        assert_eq!(pin("3Rrk2/2P2p2/p4P2/2p5/8/1bp5/P7/2K5 w - - 0 4", Color::Black), Some((Piece::Rook, false)));
        // without the pawn on f7 the king steps there and holds the rook: no bind at all
        assert_eq!(pin("3Rrk2/2P5/p4P2/2p2b2/8/2p5/P7/2K5 w - - 0 4", Color::Black), None);
        // without the pawn on f6 it has e7
        assert_eq!(pin("3Rrk2/2P2p2/p7/2p2b2/8/2p5/P7/2K5 w - - 0 4", Color::Black), None);
        // without the pawn on c7 the rook simply takes
        assert_eq!(pin("3Rrk2/5p2/p4P2/2p2b2/8/2p5/P7/2K5 w - - 0 4", Color::Black), None);
        // a back-rank pin behind pawns that can still move is tied for now, not for good...
        assert_eq!(pin("R4bk1/5ppp/8/8/8/8/5PPP/6K1 b - - 0 1", Color::Black), Some((Piece::Bishop, false)));
        // ...and with luft the king just steps up
        assert_eq!(pin("R4bk1/5p1p/6p1/8/8/8/5PPP/6K1 b - - 0 1", Color::Black), None);
        // a pinned piece its king can walk round is no bind
        assert_eq!(pin("4k3/4n3/8/8/8/8/8/4R1K1 b - - 0 1", Color::Black), None);
        // queens on the board: not looked at
        assert_eq!(pin("3Rrk2/2P2p2/p4P2/2p2b2/8/2p5/P7/2K3q1 w - - 0 4", Color::Black), None);
        // the correction is the pinned piece, from the side to move's point of view
        let b: Board = "3Rrk2/2P2p2/p4P2/2p2b2/8/2p5/P7/2K5 w - - 0 4".parse().unwrap();
        assert_eq!(eval::frozen_pin_adj(&b, 100), 500);
        let b: Board = "3Rrk2/2P2p2/p4P2/2p2b2/8/2p5/P7/3K4 b - - 1 4".parse().unwrap();
        assert_eq!(eval::frozen_pin_adj(&b, 100), -500);
    }

    #[test]
    fn plaskett_tal_move_is_found_in_trouble() {
        let _g = crate::eval::test_lock();
        // Plaskett's Puzzle after 1.Nf6+ Kg7 2.Nh5+ Kg6: only 3.Bc2+!! wins (Tal solved it).
        // White looks lost here, which switches Tal mode on.
        if std::env::var("AGGRO_SLOW_TESTS").is_err() {
            return;
        }
        let mut b: Board = "8/3P3k/n2K3p/2p3n1/1b4N1/2p1p1P1/8/3B4 w - - 0 1".parse().unwrap();
        for m in ["g4f6", "h7g7", "f6h5", "g7g6"] {
            let mv = crate::notation::parse(&b, m).unwrap();
            b.play(mv);
        }
        let limits = search::Limits { depth: None, soft: Some(std::time::Duration::from_secs(30)), hard: Some(std::time::Duration::from_secs(30)), nodes: None, asked: None, mate: None };
        let (m, score) = search::search_position(&b, &[], limits, std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)), false);
        assert_eq!(format!("{}", crate::notation::show(&b, m.unwrap())), "d1c2", "score {}", score);
    }

}

#[cfg(test)]
mod nnue_tests {
    use cozy_chess::Board;

    /// Incremental accumulator updates must give exactly the same result as a full refresh,
    /// through captures, promotions, castling and en passant.
    #[test]
    fn incremental_matches_refresh() {
        let _g = crate::eval::test_lock();
        let mut seed = 0x2545F4914F6CDD1Du64;
        for _game in 0..200 {
            let mut b = Board::default();
            let mut acc = crate::nnue::Accumulator::default();
            acc.refresh(&b);
            for _ in 0..200 {
                let mut moves = Vec::new();
                b.generate_moves(|m| {
                    moves.extend(m);
                    false
                });
                if moves.is_empty() {
                    break;
                }
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                let m = moves[(seed % moves.len() as u64) as usize];
                let mut next = acc.clone();
                next.apply(&b, m);
                b.play_unchecked(m);
                let mut fresh = crate::nnue::Accumulator::default();
                fresh.refresh(&b);
                assert!(next.v == fresh.v, "mismatch after {} in {}", m, b);
                acc = next;
            }
        }
    }
    #[test]
    fn buried_bishop_is_recognised() {
        let _g = crate::eval::test_lock();
        // Salai's study after 4...cxb4: Black's bishop on a5 sits behind b6 and b4
        let b = cozy_chess::Board::from_fen("6k1/8/1pK4p/bP6/1p6/8/P1B2P2/8 w - - 0 5", false).unwrap();
        assert!(crate::eval::buried_bishop(&b));
        assert!(crate::nnue::is_ocb(&b));
        // the starting position of the study: both bishops can move
        let b = cozy_chess::Board::from_fen("4K1k1/8/1p5p/1Pp3b1/8/1P3P2/P1B2P2/8 w - - 0 1", false).unwrap();
        assert!(!crate::eval::buried_bishop(&b));
        assert!(!crate::nnue::is_ocb(&b));
        // a buried bishop with rooks on the board is not the second net's business
        let b = cozy_chess::Board::from_fen("6k1/8/1pK4p/bP6/1p6/8/P1B2P2/R6r w - - 0 5", false).unwrap();
        assert!(!crate::nnue::is_ocb(&b));
    }

    #[test]
    fn buried_bishop_ending_is_judged_by_the_second_net() {
        let _g = crate::eval::test_lock();
        // one f-pawn wins (the spare tempo f2-f3), the doubled f-pawns do not: the second net
        // has to tell them apart, the main net cannot
        let one = cozy_chess::Board::from_fen("6k1/8/1pK4p/bP6/1p6/8/P1B2P2/8 w - - 0 5", false).unwrap();
        let two = cozy_chess::Board::from_fen("6k1/8/1pK4p/bP6/1p6/5P2/P1B2P2/8 w - - 0 4", false).unwrap();
        assert!(crate::nnue::evaluate_fresh(&one) > crate::nnue::evaluate_fresh(&two) + 30, "{} {}", crate::nnue::evaluate_fresh(&one), crate::nnue::evaluate_fresh(&two));
    }

    #[test]
    fn sacrifice_count_takes_the_exchange_and_the_sham_sacrifice_but_not_a_trade() {
        let _g = crate::eval::test_lock();
        use cozy_chess::{Color::*, Square};
        let count = |mat: &[i32], caps: &[Option<Square>]| crate::uci::count_sacrifices(mat, &[White, Black, White, Black], caps, &[0; 4])[0];
        // rook takes knight, pawn takes rook: the exchange is a sacrifice
        assert_eq!(count(&[0, 320, -180, -180, -180], &[Some(Square::E5), Some(Square::E5), None, None]), 1);
        // a quiet move, the opponent takes a knight, we take back on the same square: a trade
        assert_eq!(count(&[0, 0, -320, 10, 10], &[None, Some(Square::F3), Some(Square::F3), None]), 0);
        // knight takes f7, king takes knight, queen takes a rook elsewhere: won back, still a sacrifice
        assert_eq!(count(&[0, 100, -220, 280, 280], &[Some(Square::F7), Some(Square::F7), Some(Square::A8), None]), 1);
        // a single pawn is not counted
        assert_eq!(count(&[0, 0, -100, -100, -100], &[None, Some(Square::E4), None, None]), 0);
    }

    #[test]
    fn the_opponent_promoting_is_not_our_sacrifice() {
        let _g = crate::eval::test_lock();
        use cozy_chess::Color::*;
        // position fen 8/8/8/8/8/k7/p7/7K w - - 0 1 moves h1g2 a2a1q: White did not give a queen away
        let sacs = crate::uci::count_sacrifices(&[-100, -100, -900], &[White, Black], &[None, None], &[0, 800]);
        assert_eq!(sacs, [0, 0]);
        // ...but a rook lost to a pawn that takes it and promotes is lost, even when the new queen is taken back
        let sacs = crate::uci::count_sacrifices(
            &[0, 0, -1300, -400, -400],
            &[White, Black, White, Black],
            &[None, Some(cozy_chess::Square::A1), Some(cozy_chess::Square::A1), None],
            &[0, 800, 0, 0],
        );
        assert_eq!(sacs, [1, 0]);
    }

    #[test]
    fn a_lower_rating_is_a_weaker_engine_all_the_way_down() {
        use crate::search::{weakness_at, ELO_MAX, ELO_MIN};
        assert!(weakness_at(0).is_none(), "full strength unless asked");
        let mut last: Option<crate::search::Weakness> = None;
        for elo in (ELO_MIN..=ELO_MAX).step_by(10) {
            let w = weakness_at(elo).unwrap();
            if let Some(l) = last {
                assert!(w.nodes >= l.nodes && w.noise <= l.noise && w.blind <= l.blind, "{elo}: {w:?} after {l:?}");
            }
            last = Some(w);
        }
    }
}
