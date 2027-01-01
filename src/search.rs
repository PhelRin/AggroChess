//! AggroChess search: iterative deepening + aspiration windows + PVS with
//! standard modern pruning, shared transposition table and Lazy SMP.
//!
//! Sacrifice-friendly details:
//! * SEE-based pruning is depth-limited, so a sacrifice is only pruned when
//!   there isn't enough depth left to prove it works anyway.
//! * Quiet moves that bring a piece into the enemy king zone get a much more
//!   lenient SEE threshold and are reduced less by LMR.
//! * Checks are extended, and quiescence search looks at quiet checks.
//! * Draws are scored with contempt from the engine's point of view.

use crate::eval::{self, SEE_VALUE};
use crate::nnue::{self, Accumulator};
use cozy_chess::{BitBoard, Board, Color, Move, Piece, Square};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

pub const MAX_PLY: usize = 128;
pub const INF: i32 = 32000;
pub const MATE: i32 = 30000;
pub const MATE_BOUND: i32 = MATE - 1000;

pub static TT_SIZE_MB: AtomicUsize = AtomicUsize::new(128);
pub static NUM_THREADS: AtomicUsize = AtomicUsize::new(1);
/// Draw score penalty (centipawns) from the engine's point of view.
pub static CONTEMPT: AtomicI32 = AtomicI32::new(50);
/// Root bonus (centipawns) for moves that give up material. 0 = off.
pub static SACRIFICE_BONUS: AtomicI32 = AtomicI32::new(300);
/// A sacrifice only gets the bonus if its line scores at least this much.
pub static SAC_FLOOR: AtomicI32 = AtomicI32::new(-100);
/// ...and at a long think, which can follow a sacrifice that does not look sound at first.
pub static SAC_FLOOR_DEEP: AtomicI32 = AtomicI32::new(-100);
/// UCI_LimitStrength and UCI_Elo: 0 = full strength, otherwise the rating to play at.
pub static LIMIT_ELO: AtomicI32 = AtomicI32::new(0);
/// Development: the three numbers of `weakness` by hand (-1 = by the rating).
pub static WEAK_BY_HAND: [AtomicI32; 3] = [const { AtomicI32::new(-1) }; 3];

/// How a weaker AggroChess plays: it looks at fewer positions, judges them less exactly
/// (`noise`, centipawns either way) and overlooks moves the way people do (`blind`, in
/// thousandths). The appetite for sacrifices stays what it is.
#[derive(Clone, Copy, Debug)]
pub struct Weakness {
    pub nodes: u64,
    pub noise: i32,
    pub blind: i32,
}

pub fn weakness() -> Option<Weakness> {
    let hand: Vec<i32> = WEAK_BY_HAND.iter().map(|x| x.load(Ordering::Relaxed)).collect();
    if hand[0] > 0 {
        return Some(Weakness { nodes: hand[0] as u64, noise: hand[1].max(0), blind: hand[2].max(0) });
    }
    weakness_at(LIMIT_ELO.load(Ordering::Relaxed))
}

pub fn weakness_at(elo: i32) -> Option<Weakness> {
    if elo == 0 {
        return None;
    }
    let elo = elo.clamp(ELO_MIN, ELO_MAX);
    let i = WEAKNESS.iter().rposition(|x| x.0 <= elo).unwrap().min(WEAKNESS.len() - 2);
    let (a, z) = (WEAKNESS[i], WEAKNESS[i + 1]);
    let t = (elo - a.0) as f64 / (z.0 - a.0) as f64;
    let mix = |a: f64, z: f64| a + (z - a) * t;
    Some(Weakness {
        nodes: mix(a.1.ln(), z.1.ln()).exp() as u64,
        noise: mix(a.2, z.2).round() as i32,
        blind: mix(a.3, z.3).round() as i32,
    })
}

pub const ELO_MIN: i32 = 800;
pub const ELO_MAX: i32 = 2400;
/// Rating, positions looked at, noise, moves overlooked in a thousand. Measured in matches with
/// Stockfish 19 at the UCI_Elo of the same number (from 1320 up; below that against itself).
const WEAKNESS: [(i32, f64, f64, f64); 9] = [
    (800, 220.0, 145.0, 240.0),
    (1000, 450.0, 105.0, 170.0),
    (1200, 1000.0, 75.0, 115.0),
    (1400, 2200.0, 52.0, 75.0),
    (1600, 10500.0, 21.0, 25.0),
    (1800, 26000.0, 11.0, 11.0),
    (2000, 47000.0, 6.0, 6.0),
    (2200, 100000.0, 3.0, 3.0),
    (2400, 320000.0, 0.0, 0.0),
];

/// Evaluate with the NNUE (plus the personality layer) instead of the classical evaluation.
pub static USE_NNUE: AtomicBool = AtomicBool::new(true);

// ---------------------------------------------------------------------------
// Transposition table
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Bound {
    None = 0,
    Upper = 1,
    Lower = 2,
    Exact = 3,
}

#[derive(Clone, Copy, Debug)]
pub struct TTData {
    pub mv: Option<Move>,
    pub score: i32,
    pub eval: i32,
    pub depth: i32,
    pub bound: Bound,
}

struct TTEntry {
    key: AtomicU64,
    data: AtomicU64,
}

pub struct TranspositionTable {
    entries: Vec<TTEntry>,
    buckets: usize,
    age: AtomicU8,
    mb: usize,
}

const EVAL_NONE: i32 = -32001;

fn pack_move(mv: Option<Move>) -> u64 {
    match mv {
        None => 0,
        Some(m) => {
            let promo = match m.promotion {
                None => 0,
                Some(Piece::Knight) => 1,
                Some(Piece::Bishop) => 2,
                Some(Piece::Rook) => 3,
                _ => 4,
            };
            (m.from as u64) | ((m.to as u64) << 6) | (promo << 12)
        }
    }
}

fn unpack_move(v: u64) -> Option<Move> {
    let v = v & 0xFFFF;
    if v == 0 {
        return None;
    }
    let from = Square::index((v & 63) as usize);
    let to = Square::index(((v >> 6) & 63) as usize);
    let promotion = match (v >> 12) & 7 {
        1 => Some(Piece::Knight),
        2 => Some(Piece::Bishop),
        3 => Some(Piece::Rook),
        4 => Some(Piece::Queen),
        _ => None,
    };
    Some(Move { from, to, promotion })
}

impl TranspositionTable {
    pub fn new(mb: usize) -> Self {
        let bytes = mb.max(1) * 1024 * 1024;
        let entries = (bytes / std::mem::size_of::<TTEntry>()).max(2);
        let buckets = (entries / 2).max(1);
        let mut v = Vec::with_capacity(buckets * 2);
        for _ in 0..buckets * 2 {
            v.push(TTEntry { key: AtomicU64::new(0), data: AtomicU64::new(0) });
        }
        Self { entries: v, buckets, age: AtomicU8::new(0), mb }
    }

    pub fn mb(&self) -> usize {
        self.mb
    }

    pub fn clear(&self) {
        for e in &self.entries {
            e.key.store(0, Ordering::Relaxed);
            e.data.store(0, Ordering::Relaxed);
        }
        self.age.store(0, Ordering::Relaxed);
    }

    pub fn new_search(&self) {
        let a = self.age.load(Ordering::Relaxed);
        self.age.store((a + 1) & 63, Ordering::Relaxed);
    }

    #[inline]
    fn bucket(&self, hash: u64) -> usize {
        (((hash as u128) * (self.buckets as u128)) >> 64) as usize * 2
    }

    fn decode(data: u64) -> TTData {
        TTData {
            mv: unpack_move(data),
            score: ((data >> 16) & 0xFFFF) as u16 as i16 as i32,
            eval: ((data >> 32) & 0xFFFF) as u16 as i16 as i32,
            depth: ((data >> 48) & 0xFF) as u8 as i8 as i32,
            bound: match (data >> 56) & 3 {
                1 => Bound::Upper,
                2 => Bound::Lower,
                3 => Bound::Exact,
                _ => Bound::None,
            },
        }
    }

    /// Start loading the entries of a position that is about to be searched.
    #[inline]
    pub fn prefetch(&self, hash: u64) {
        #[cfg(target_arch = "x86_64")]
        // SAFETY: a prefetch is only a hint, and the address is inside the table
        unsafe {
            use std::arch::x86_64::{_mm_prefetch, _MM_HINT_T0};
            _mm_prefetch(self.entries.as_ptr().add(self.bucket(hash)) as *const i8, _MM_HINT_T0);
        }
        #[cfg(not(target_arch = "x86_64"))]
        let _ = hash;
    }

    pub fn probe(&self, hash: u64) -> Option<TTData> {
        let b = self.bucket(hash);
        for i in 0..2 {
            let e = &self.entries[b + i];
            let data = e.data.load(Ordering::Relaxed);
            let key = e.key.load(Ordering::Relaxed);
            if data != 0 && key ^ data == hash {
                return Some(Self::decode(data));
            }
        }
        None
    }

    pub fn store(&self, hash: u64, mv: Option<Move>, score: i32, eval: i32, depth: i32, bound: Bound) {
        let b = self.bucket(hash);
        let age = self.age.load(Ordering::Relaxed) as u64;
        let mut target = b;
        let mut worst = i32::MAX;
        for i in 0..2 {
            let e = &self.entries[b + i];
            let data = e.data.load(Ordering::Relaxed);
            let key = e.key.load(Ordering::Relaxed);
            if data == 0 {
                target = b + i;
                break;
            }
            if key ^ data == hash {
                let old = Self::decode(data);
                // keep the deeper entry unless the new one is exact / newer
                if bound != Bound::Exact && depth + 3 < old.depth && (data >> 58) == age {
                    return;
                }
                let mv = mv.or(old.mv);
                self.write(b + i, hash, mv, score, eval, depth, bound, age);
                return;
            }
            let old_age = (data >> 58) & 63;
            let age_diff = ((age + 64 - old_age) & 63) as i32;
            let old_depth = ((data >> 48) & 0xFF) as u8 as i8 as i32;
            let value = old_depth - 8 * age_diff;
            if value < worst {
                worst = value;
                target = b + i;
            }
        }
        self.write(target, hash, mv, score, eval, depth, bound, age);
    }

    #[allow(clippy::too_many_arguments)]
    fn write(&self, i: usize, hash: u64, mv: Option<Move>, score: i32, eval: i32, depth: i32, bound: Bound, age: u64) {
        let data = pack_move(mv)
            | (((score.clamp(-32000, 32000) as i16) as u16 as u64) << 16)
            | (((eval.clamp(-32001, 32000) as i16) as u16 as u64) << 32)
            | (((depth.clamp(-1, 127) as i8) as u8 as u64) << 48)
            | ((bound as u64) << 56)
            | (age << 58);
        // data is never zero because the bound or depth bits are set for real entries;
        // force a bit so an empty-move upper bound at depth 0 is still distinguishable.
        let data = if data == 0 { 1 << 63 } else { data };
        let e = &self.entries[i];
        e.key.store(hash ^ data, Ordering::Relaxed);
        e.data.store(data, Ordering::Relaxed);
    }

    pub fn hashfull(&self) -> usize {
        let n = self.entries.len().min(2000);
        let age = self.age.load(Ordering::Relaxed) as u64;
        let mut c = 0;
        for e in &self.entries[..n] {
            let d = e.data.load(Ordering::Relaxed);
            if d != 0 && (d >> 58) == age {
                c += 1;
            }
        }
        c * 1000 / n
    }
}

static GLOBAL_TT: RwLock<Option<Arc<TranspositionTable>>> = RwLock::new(None);

pub fn get_global_tt(mb: usize) -> Arc<TranspositionTable> {
    if let Ok(lock) = GLOBAL_TT.read() {
        if let Some(tt) = lock.as_ref() {
            if tt.mb() == mb {
                return Arc::clone(tt);
            }
        }
    }
    let mut lock = GLOBAL_TT.write().unwrap();
    if let Some(tt) = lock.as_ref() {
        if tt.mb() == mb {
            return Arc::clone(tt);
        }
    }
    let tt = Arc::new(TranspositionTable::new(mb));
    *lock = Some(Arc::clone(&tt));
    tt
}

pub fn clear_global_tt() {
    if let Ok(lock) = GLOBAL_TT.read() {
        if let Some(tt) = lock.as_ref() {
            tt.clear();
        }
    }
    *LEARNED.lock().unwrap() = None;
}

/// What one search has learned about which moves work (the history tables) is the next
/// search's to start from: two plies on, most of it still holds. Cleared with the hash table
/// (a new game).
pub static KEEP_HISTORY: AtomicBool = AtomicBool::new(true);
struct Learned {
    history: Box<[[[i32; 64]; 64]; 2]>,
    cont_hist: Vec<i16>,
    capt_hist: Box<[[[i32; 6]; 64]; 12]>,
    counter: Box<[[Option<Move>; 64]; 12]>,
    corr_hist: Vec<i32>,
}
static LEARNED: std::sync::Mutex<Option<Learned>> = std::sync::Mutex::new(None);

#[inline]
fn score_to_tt(score: i32, ply: usize) -> i32 {
    if score >= MATE_BOUND {
        score + ply as i32
    } else if score <= -MATE_BOUND {
        score - ply as i32
    } else {
        score
    }
}

#[inline]
fn score_from_tt(score: i32, ply: usize) -> i32 {
    if score >= MATE_BOUND {
        score - ply as i32
    } else if score <= -MATE_BOUND {
        score + ply as i32
    } else {
        score
    }
}

// ---------------------------------------------------------------------------
// Move helpers
// ---------------------------------------------------------------------------

#[inline]
pub fn is_capture(board: &Board, mv: Move) -> bool {
    let them = board.colors(!board.side_to_move());
    if them.has(mv.to) {
        return true;
    }
    // en passant
    board.piece_on(mv.from) == Some(Piece::Pawn) && mv.from.file() != mv.to.file()
}

#[inline]
fn captured_piece(board: &Board, mv: Move) -> Piece {
    if board.colors(!board.side_to_move()).has(mv.to) {
        board.piece_on(mv.to).unwrap_or(Piece::Pawn)
    } else {
        Piece::Pawn // en passant
    }
}

#[inline]
fn is_castle(board: &Board, mv: Move) -> bool {
    board.colors(board.side_to_move()).has(mv.to)
}

fn attackers_to(board: &Board, sq: Square, occ: u64) -> u64 {
    let b = sq.bitboard().0;
    let pawns = board.pieces(Piece::Pawn).0;
    let w = board.colors(Color::White).0;
    let bl = board.colors(Color::Black).0;
    let bq = (board.pieces(Piece::Bishop) | board.pieces(Piece::Queen)).0;
    let rq = (board.pieces(Piece::Rook) | board.pieces(Piece::Queen)).0;
    (eval::pawn_attacks(b, Color::Black) & pawns & w)
        | (eval::pawn_attacks(b, Color::White) & pawns & bl)
        | (cozy_chess::get_knight_moves(sq).0 & board.pieces(Piece::Knight).0)
        | (cozy_chess::get_king_moves(sq).0 & board.pieces(Piece::King).0)
        | (cozy_chess::get_bishop_moves(sq, BitBoard(occ)).0 & bq)
        | (cozy_chess::get_rook_moves(sq, BitBoard(occ)).0 & rq)
}

/// True when `defender`'s king has no flight square: every square next to it is either
/// occupied by its own pieces or attacked by the other side. A trapped king is where
/// quiet "nothing" moves can be mating threats, so those must not be pruned away.
/// Does the quiet move `m` (no capture, promotion, castling or en passant) give check?
/// Worked out from bitboards instead of playing the move: direct checks by the moved piece
/// and discovered checks by our sliders through the square it left.
#[inline]
fn quiet_gives_check(board: &Board, m: Move, piece: Piece, child_occ: u64) -> bool {
    let us = board.side_to_move();
    let k = board.king(!us);
    let kb = k.bitboard().0;
    if piece != Piece::King && piece_attacks(piece, us, m.to, child_occ) & kb != 0 {
        return true;
    }
    // discovered: one of our sliders now sees the king (the moved piece is no longer on
    // `from`; if it is a slider on `to` it was covered above)
    let ours = board.colors(us).0 & !m.from.bitboard().0;
    let diag = (board.pieces(Piece::Bishop) | board.pieces(Piece::Queen)).0 & ours;
    let line = (board.pieces(Piece::Rook) | board.pieces(Piece::Queen)).0 & ours;
    let bocc = BitBoard(child_occ);
    (cozy_chess::get_bishop_moves(k, bocc).0 & diag != 0) || (cozy_chess::get_rook_moves(k, bocc).0 & line != 0)
}

/// Number of squares the king of `defender` could step to (capped at 3).
fn king_flights(board: &Board, defender: Color) -> u32 {
    let k = board.king(defender);
    let own = board.colors(defender).0;
    let enemy = board.colors(!defender).0;
    let occ = board.occupied().0 ^ k.bitboard().0;
    let mut squares = cozy_chess::get_king_moves(k).0 & !own;
    let mut n = 0;
    while squares != 0 {
        let sq = Square::index((squares.trailing_zeros()) as usize);
        squares &= squares - 1;
        if attackers_to(board, sq, occ) & enemy == 0 {
            n += 1;
            if n >= 3 {
                break;
            }
        }
    }
    n
}

fn king_trapped(board: &Board, defender: Color) -> bool {
    let k = board.king(defender);
    let own = board.colors(defender).0;
    let enemy = board.colors(!defender).0;
    let occ = board.occupied().0 ^ k.bitboard().0;
    let mut squares = cozy_chess::get_king_moves(k).0 & !own;
    while squares != 0 {
        let sq = Square::index((squares.trailing_zeros()) as usize);
        squares &= squares - 1;
        if attackers_to(board, sq, occ) & enemy == 0 {
            return false;
        }
    }
    true
}

/// Does the side NOT to move on `board` threaten mate in one (if it were its turn)?
fn mate_threat(board: &Board) -> bool {
    let nb = match board.null_move() {
        Some(b) => b,
        None => return false,
    };
    let mut found = false;
    nb.generate_moves(|mvs| {
        for m in mvs {
            let mut c = nb.clone();
            c.play_unchecked(m);
            if !c.checkers().is_empty() && !c.generate_moves(|_| true) {
                found = true;
                return true;
            }
        }
        false
    });
    found
}

/// After a move (the opponent now to move in `child`), can the opponent win material
/// (a capture worth two pawns or more by static exchange)? Then the move was a sacrifice.
pub fn leaves_material(child: &Board) -> bool {
    let them = child.colors(!child.side_to_move()).0;
    let mut found = false;
    child.generate_moves(|mvs| {
        for m in mvs {
            if them & m.to.bitboard().0 != 0 && see_ge(child, m, 200) {
                found = true;
                return true;
            }
        }
        false
    });
    found
}

/// Root moves for Tal's look: sacrifices of a piece or more (the moved piece, or something left
/// hanging) that check the king or land next to it with at least three attack units aimed at it.
fn tal_candidates(board: &Board, root_moves: &[Move]) -> Vec<Move> {
    tal_candidates_ex(board, root_moves, TAL_LOOK_QUIET.load(Ordering::Relaxed))
}

fn all_moves(b: &Board) -> Vec<Move> {
    let mut v = Vec::new();
    b.generate_moves(|mvs| {
        v.extend(mvs);
        false
    });
    v
}

fn tal_candidates_ex(board: &Board, root_moves: &[Move], quiet_too: bool) -> Vec<Move> {
    let stm = board.side_to_move();
    let ezone = eval::king_zone(board, !stm);
    let mut out: Vec<(i32, Move)> = Vec::new();
    for &m in root_moves {
        let piece = match board.piece_on(m.from) {
            Some(p) => p,
            None => continue,
        };
        if piece == Piece::King || m.promotion.is_some() {
            continue;
        }
        let mut child = board.clone();
        child.play_unchecked(m);
        let gives_check = !child.checkers().is_empty();
        let near = ezone & m.to.bitboard().0 != 0
            || piece_attacks(piece, stm, m.to, child.occupied().0) & ezone != 0;
        // Endgame breakthrough: a piece thrown in front of the enemy pawns (Shirov's
        // ...Bh3!!) to deflect them and run a passed pawn through. Only with little
        // material left, where such a sacrifice is the theme and not a blunder.
        if ENDGAME_LOOK.load(Ordering::Relaxed)
            && piece != Piece::Pawn
            && board.pieces(Piece::Queen).is_empty()
            && eval::non_pawn_material(board, stm) <= 500
            && eval::non_pawn_material(board, !stm) <= 500
            && !see_ge(board, m, -250)
            && {
                // thrown at a pawn that holds back our own pawns (two or more of them on its
                // file or the files next to it): taking the piece lets them through
                let takers = cozy_chess::get_pawn_attacks(m.to, stm) & board.colors(!stm) & board.pieces(Piece::Pawn);
                let ours = board.colors(stm) & board.pieces(Piece::Pawn);
                takers.into_iter().any(|t| {
                    let f = t.file() as i32;
                    ours.into_iter().filter(|p| (p.file() as i32 - f).abs() <= 1).count() >= 2
                })
            }
        {
            out.push((5_000 - see(board, m), m));
            continue;
        }
        if !gives_check && !near {
            continue;
        }
        let big = !see_ge(board, m, -250) || leaves_material_at(&child, 300);
        if !big {
            continue;
        }
        if gives_check || (quiet_too && attack_units(&child, stm, ezone) >= 3) {
            // checks first, then the biggest sacrifices
            out.push((gives_check as i32 * 10_000 - see(board, m), m));
        }
    }
    out.sort_by(|a, b| b.0.cmp(&a.0));
    out.into_iter().take(2).map(|x| x.1).collect()
}

/// Tal's (and Fischer's 17...Be6!!) kind of sacrifice: after a move the opponent (to move in
/// `child`) can take something that the mover does not simply win back with a capture of its
/// own. Returns the most material the opponent nets that way, in centipawns (0 = nothing).
pub fn hangs_material(child: &Board) -> i32 {
    let ours = child.colors(!child.side_to_move()).0;
    let mut best = 0;
    child.generate_moves(|mvs| {
        for m in mvs {
            if ours & m.to.bitboard().0 == 0 {
                continue;
            }
            let won = eval::SEE_VALUE[child.piece_on(m.to).unwrap() as usize];
            if won <= best || !see_ge(child, m, best + 1) {
                continue;
            }
            // what we take back at once (the capturer, or anything else that hangs)
            let mut after = child.clone();
            after.play_unchecked(m);
            let theirs = after.colors(!after.side_to_move()).0;
            let mut back = 0;
            after.generate_moves(|rs| {
                for r in rs {
                    if theirs & r.to.bitboard().0 != 0 {
                        back = back.max(see(&after, r));
                    }
                }
                false
            });
            best = best.max(won - back);
        }
        false
    });
    best
}

/// Like `leaves_material`, with the gain threshold given.
fn leaves_material_at(child: &Board, gain: i32) -> bool {
    let them = child.colors(!child.side_to_move()).0;
    let mut found = false;
    child.generate_moves(|mvs| {
        for m in mvs {
            if them & m.to.bitboard().0 != 0 && see_ge(child, m, gain) {
                found = true;
                return true;
            }
        }
        false
    });
    found
}

/// Static exchange evaluation: is the material outcome of `mv` >= `threshold`?
pub fn see_ge(board: &Board, mv: Move, threshold: i32) -> bool {
    if is_castle(board, mv) {
        return 0 >= threshold;
    }
    let from = mv.from;
    let to = mv.to;
    let moved = match board.piece_on(from) {
        Some(p) => p,
        None => return false,
    };
    let mut gain = if is_capture(board, mv) { SEE_VALUE[captured_piece(board, mv) as usize] } else { 0 };
    let mut moved_val = SEE_VALUE[moved as usize];
    if let Some(p) = mv.promotion {
        gain += SEE_VALUE[p as usize] - SEE_VALUE[0];
        moved_val = SEE_VALUE[p as usize];
    }
    let mut swap = gain - threshold;
    if swap < 0 {
        return false;
    }
    swap = moved_val - swap;
    if swap <= 0 {
        return true;
    }

    let mut occ = board.occupied().0 ^ from.bitboard().0 ^ to.bitboard().0;
    if moved == Piece::Pawn && from.file() != to.file() && board.piece_on(to).is_none() {
        // en passant: remove the captured pawn
        let cap = Square::new(to.file(), from.rank());
        occ ^= cap.bitboard().0;
    }
    let bq = (board.pieces(Piece::Bishop) | board.pieces(Piece::Queen)).0;
    let rq = (board.pieces(Piece::Rook) | board.pieces(Piece::Queen)).0;
    let mut attackers = attackers_to(board, to, occ);
    let mut stm = board.side_to_move();
    let mut res = 1;

    loop {
        stm = !stm;
        attackers &= occ;
        let my = attackers & board.colors(stm).0;
        if my == 0 {
            break;
        }
        res ^= 1;
        let mut found = None;
        for p in [Piece::Pawn, Piece::Knight, Piece::Bishop, Piece::Rook, Piece::Queen, Piece::King] {
            let bb = my & board.pieces(p).0;
            if bb != 0 {
                found = Some((p, bb & bb.wrapping_neg()));
                break;
            }
        }
        let (p, lsb) = found.unwrap();
        if p == Piece::King {
            return if attackers & board.colors(!stm).0 != 0 { res ^ 1 == 1 } else { res == 1 };
        }
        swap = SEE_VALUE[p as usize] - swap;
        if swap < res {
            break;
        }
        occ ^= lsb;
        if matches!(p, Piece::Pawn | Piece::Bishop | Piece::Queen) {
            attackers |= cozy_chess::get_bishop_moves(to, BitBoard(occ)).0 & bq;
        }
        if matches!(p, Piece::Rook | Piece::Queen) {
            attackers |= cozy_chess::get_rook_moves(to, BitBoard(occ)).0 & rq;
        }
    }
    res == 1
}

/// Old-style SEE value (kept for tests / external callers).
pub fn see(board: &Board, mv: Move) -> i32 {
    // binary search on the threshold
    let (mut lo, mut hi): (i32, i32) = (-2000, 2000);
    while lo < hi {
        let mid = (lo + hi + 1).div_euclid(2);
        if see_ge(board, mv, mid) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    lo
}

/// The sacrifice settings for one search.
#[derive(Clone, Copy, Debug)]
pub struct SacParams {
    pub bonus: i32,
    pub floor: i32,
    pub units: i32,
    /// any material sacrifice gets (half) the bonus, not only ones aimed at the king
    pub any: bool,
    /// bonus for a sacrifice that follows our own sacrifice within the search (a chain)
    pub chain: i32,
    /// winning with no sacrifice yet: any sacrifice that keeps the game won gets the full bonus
    pub win: bool,
    /// extra contempt for a draw (on top of CONTEMPT) while the game has had no sacrifice
    pub contempt: i32,
}

impl SacParams {
    pub fn base() -> Self {
        SacParams {
            bonus: SACRIFICE_BONUS.load(Ordering::Relaxed),
            floor: if deep() { SAC_FLOOR_DEEP.load(Ordering::Relaxed) } else { SAC_FLOOR.load(Ordering::Relaxed) },
            units: SAC_FULL_UNITS.load(Ordering::Relaxed),
            any: false,
            chain: chain_bonus(),
            win: false,
            contempt: 0,
        }
    }
}

/// Sacrifices AggroChess has already made in the current game, by colour (worked out from the
/// game's moves by the UCI layer, with the same rule the match statistics use).
pub static GAME_SACS: [AtomicI32; 2] = [AtomicI32::new(0), AtomicI32::new(0)];
/// Score of the engine's previous search in this game (its own point of view).
pub static LAST_SCORE: AtomicI32 = AtomicI32::new(0);
/// The same without the sacrifice bonus: what the engine objectively thought of its last move.
pub static LAST_OBJ: AtomicI32 = AtomicI32::new(0);
/// The side to move in that search (0 White, 1 Black). Read the two scores with `last_scores`.
pub static LAST_SIDE: AtomicI32 = AtomicI32::new(0);

/// What a search leaves for the next one: (LAST_SCORE, LAST_OBJ, LAST_SIDE).
pub fn last_state() -> (i32, i32, i32) {
    (LAST_SCORE.load(Ordering::Relaxed), LAST_OBJ.load(Ordering::Relaxed), LAST_SIDE.load(Ordering::Relaxed))
}

pub fn set_last_state((score, obj, side): (i32, i32, i32)) {
    LAST_SCORE.store(score, Ordering::Relaxed);
    LAST_OBJ.store(obj, Ordering::Relaxed);
    LAST_SIDE.store(side, Ordering::Relaxed);
}

/// The reply to expect after `best` (for "bestmove ... ponder ..."): the second move of the
/// last principal variation when it starts with `best`, else the hash table's move.
pub fn ponder_move(board: &Board, best: Move) -> Option<Move> {
    let mut child = board.clone();
    if !board.is_legal(best) {
        return None;
    }
    child.play_unchecked(best);
    let pv = LAST_PV.lock().unwrap().clone();
    let from_pv = if pv.len() >= 2 && pv[0] == best { Some(pv[1]) } else { None };
    let candidate = from_pv.or_else(|| {
        let tt = GLOBAL_TT.read().ok()?.as_ref().map(Arc::clone)?;
        tt.probe(child.hash()).and_then(|e| e.mv)
    })?;
    child.is_legal(candidate).then_some(candidate)
}

/// LAST_SCORE and LAST_OBJ from `stm`'s point of view. They were read as the engine's own
/// scores even when the previous search was for the other side (analysis stepping through a
/// game, or one engine playing both sides): a side a queen down then took itself for winning.
pub fn last_scores(stm: Color) -> (i32, i32) {
    let (score, obj) = (LAST_SCORE.load(Ordering::Relaxed), LAST_OBJ.load(Ordering::Relaxed));
    if LAST_SIDE.load(Ordering::Relaxed) == stm as i32 { (score, obj) } else { (-score, -obj) }
}
/// Every game should have a sacrifice: until AggroChess has made one, its appetite grows with
/// every move, and faster when the game is already decided.
pub static SAC_PRESSURE: AtomicBool = AtomicBool::new(true);
/// Pressure tuning: the move it starts at, and growth per move.
pub static PRESSURE_START: AtomicI32 = AtomicI32::new(20);
pub static PRESSURE_STEP: AtomicI32 = AtomicI32::new(15);
/// Winning without having sacrificed (own score at least this, 0 = off): every material
/// sacrifice that keeps the line at or above WIN_SAC_FLOOR gets the full bonus, so a won
/// game still has its sacrifice before it ends.
/// Judge a line by its worth without any sacrifice bonus (floor, winning, decided).
pub static LINE_WORTH: AtomicBool = AtomicBool::new(true);
pub static WIN_SAC_AT: AtomicI32 = AtomicI32::new(400);
/// Giving material back counts: see `sac_params_for`.
pub static GIVE_BACK: AtomicBool = AtomicBool::new(true);
pub static WIN_SAC_FLOOR: AtomicI32 = AtomicI32::new(300);
/// ...and far ahead, the bonus grows with the lead (part of the margin above the floor), since a
/// stretched evaluation makes every give-away look dearer than its material.
pub static WIN_SAC_NOW: AtomicBool = AtomicBool::new(true);
/// Sacrifice bonus once AggroChess has already sacrificed in this game (-1 = unchanged); +56 Elo at long time controls over keeping the full bonus.
pub static AFTER_SAC_BONUS: AtomicI32 = AtomicI32::new(60);
/// Chained sacrifices (Tal): a sacrifice within CHAIN_MOVES of our own moves after another
/// one keeps (at least) this bonus. -1 = the normal sacrifice bonus.
pub static CHAIN_BONUS: AtomicI32 = AtomicI32::new(150);
pub static CHAIN_MOVES: AtomicI32 = AtomicI32::new(2);
/// ...but only while the sacrifice is working: our previous search scored at least this.
pub static CHAIN_MIN: AtomicI32 = AtomicI32::new(50);
/// Own moves since each side's latest sacrifice in the game (set by the UCI layer).
pub static LAST_SAC_AGO: [AtomicI32; 2] = [AtomicI32::new(1000), AtomicI32::new(1000)];

fn chain_bonus() -> i32 {
    let c = CHAIN_BONUS.load(Ordering::Relaxed);
    if c < 0 { SACRIFICE_BONUS.load(Ordering::Relaxed) } else { c }
}

/// A game must not end before its sacrifice. Until AggroChess has made one, a draw is worth
/// this much less to it (centipawns on top of CONTEMPT), and when the position on the board
/// has been there before (one more time and the game is over) NOSAC_REPEAT_CONTEMPT less.
/// It plays on; it does not throw a piece to do so (the appetite stays as it is). 0 = off.
pub static NOSAC_CONTEMPT: AtomicI32 = AtomicI32::new(25);
pub static NOSAC_REPEAT_CONTEMPT: AtomicI32 = AtomicI32::new(100);
/// ...and a game that is won (a forced mate) or lost (being mated) without one gets it on the
/// way out: see `owed_sacrifice`.
pub static SEEK_SAC: AtomicBool = AtomicBool::new(true);
/// The move it starts to look, what counts as won, and what has to be left of it (centipawns).
/// Only in games that are clearly won: looking in level games too cost about 120 Elo.
pub static SEEK_FROM: AtomicI32 = AtomicI32::new(12);
pub static SEEK_WON: AtomicI32 = AtomicI32::new(400);
pub static RESUME_MAIN: AtomicBool = AtomicBool::new(true);
pub static OWED_KEEP: AtomicI32 = AtomicI32::new(400);
/// Real sacrifices made in this game, by colour: material given up on purpose that stayed given
/// up. A won game without one gets a look for one. (GAME_SACS goes by the looser, older count and
/// sets the appetite: with the strict count there it kept on giving after losing a piece.)
pub static REAL_SACS: [AtomicI32; 2] = [AtomicI32::new(0), AtomicI32::new(0)];
pub static PRESS_BY: AtomicI32 = AtomicI32::new(0);
pub static MEANT: AtomicBool = AtomicBool::new(true);
pub static SEEK_KEEP: AtomicI32 = AtomicI32::new(250);
/// How many moves the game has seen (set by the UCI layer), and what the engine thought its
/// position was worth when it moved, by that number: a sacrifice is one only when it was meant.
pub static GAME_PLY: AtomicI32 = AtomicI32::new(0);
pub static WORTH_LOG: std::sync::Mutex<Vec<Option<i32>>> = std::sync::Mutex::new(Vec::new());

fn log_worth(worth: i32) {
    let ply = GAME_PLY.load(Ordering::Relaxed).clamp(0, 2000) as usize;
    let mut log = WORTH_LOG.lock().unwrap();
    log.truncate(ply);
    log.resize(ply, None);
    log.push(Some(worth));
}

/// The balance in points a sacrifice is measured from, by colour (set by the UCI layer).
pub static SAC_BASE: [AtomicI32; 2] = [AtomicI32::new(100), AtomicI32::new(100)];

/// Material balance in points (1 3 3 5 9), as people count it.
pub fn points(board: &Board, side: Color) -> i32 {
    [(Piece::Pawn, 1), (Piece::Knight, 3), (Piece::Bishop, 3), (Piece::Rook, 5), (Piece::Queen, 9)]
        .iter()
        .map(|&(p, v)| v * (board.colored_pieces(side, p).len() as i32 - board.colored_pieces(!side, p).len() as i32))
        .sum()
}
pub static OWED_SAC: AtomicBool = AtomicBool::new(true);
/// How often this game a mate has been put off for a sacrifice (reset with a new game).
pub static OWED_OFFERS: AtomicI32 = AtomicI32::new(0);

/// Sacrifice settings for a search from `board` (AggroChess to move).
pub fn sac_params_for(board: &Board) -> SacParams {
    sac_params_ex(board, false)
}

/// `repeated`: the position has already been on the board in this game.
pub fn sac_params_ex(board: &Board, repeated: bool) -> SacParams {
    let mut p = SacParams::base();
    if p.bonus <= 0 || !SAC_PRESSURE.load(Ordering::Relaxed) {
        return p;
    }
    if GAME_SACS[board.side_to_move() as usize].load(Ordering::Relaxed) == 0 {
        p.contempt = if repeated { NOSAC_REPEAT_CONTEMPT.load(Ordering::Relaxed) } else { NOSAC_CONTEMPT.load(Ordering::Relaxed) }.max(0);
    }
    let (last_score, last_obj) = last_scores(board.side_to_move());
    if GAME_SACS[board.side_to_move() as usize].load(Ordering::Relaxed) > 0 {
        // The game already has its sacrifice: from now on a sacrifice has to be (nearly)
        // sound on its own merits, so the appetite drops to the after-sacrifice level.
        let after = AFTER_SAC_BONUS.load(Ordering::Relaxed);
        let ago = LAST_SAC_AGO[board.side_to_move() as usize].load(Ordering::Relaxed);
        if ago <= CHAIN_MOVES.load(Ordering::Relaxed) && last_obj >= CHAIN_MIN.load(Ordering::Relaxed) {
            // we sacrificed a move or two ago and the attack is working (our last search
            // already liked the position): the next sacrifice continues the chain
            p.bonus = p.bonus.max(p.chain);
        } else if after >= 0 {
            p.bonus = after.min(p.bonus);
        }
        return p;
    }
    // Ahead in material with no sacrifice yet, and not clearly winning: the opponent gave
    // something first and has play for it. Giving part of it back is the classical defence
    // and it is a sacrifice too, so any material sacrifice that keeps the game about level
    // gets the full bonus. (The games that ended without a sacrifice were nearly all of this
    // kind: the other side sacrificed, AggroChess sat on the material until the game was over.)
    if GIVE_BACK.load(Ordering::Relaxed)
        && board.fullmove_number() >= 16
        && eval::material_balance(board, board.side_to_move()) >= 200
        && last_score < WIN_SAC_AT.load(Ordering::Relaxed)
    {
        p.any = true;
        p.win = true;
        p.floor = p.floor.max(-100);
    }
    let moves = board.fullmove_number() as i32 - PRESSURE_START.load(Ordering::Relaxed);
    // (what the position is worth, not what the search hoped to be paid in bonuses)
    let last_score = if LINE_WORTH.load(Ordering::Relaxed) { last_obj } else { last_score };
    let last = last_score.abs();
    // a decided game ends soon (and a sacrifice costs little there): hurry
    // (a won game owes its sacrifice from +4 on: the quick wins were the games that ended without one)
    let decided = if last >= 600 || last_score >= WIN_SAC_AT.load(Ordering::Relaxed).max(1) { 30 } else if last >= 300 { 12 } else { 0 };
    let t = (moves.max(0) + decided).min(30);
    if t == 0 {
        return p;
    }
    let step = PRESSURE_STEP.load(Ordering::Relaxed);
    p.bonus += step * t;
    p.floor -= step * t * 2 / 3;
    // when already well behind, every line scores below the usual floor: measure from where we are
    let own = last_score;
    if own < 0 {
        p.floor = p.floor.min(own - 250);
    }
    if t >= 6 {
        p.units = p.units.min(2);
    }
    if t >= 12 {
        p.units = 1;
        p.any = true;
    }
    let win_at = WIN_SAC_AT.load(Ordering::Relaxed);
    if win_at > 0 && own >= win_at {
        p.any = true;
        p.win = true;
        p.floor = p.floor.max(WIN_SAC_FLOOR.load(Ordering::Relaxed));
        // far ahead, the evaluation is stretched and every give-away costs more than its
        // material: let the sacrifice spend part of the margin above the floor
        let obj = last_obj;
        if WIN_SAC_NOW.load(Ordering::Relaxed) && obj > p.floor && obj < MATE_BOUND {
            p.bonus = p.bonus.max(((obj - p.floor) * 3 / 5).min(2000));
        }
    }
    p
}

/// Attack units (knight/bishop/rook 1, queen 2) aimed at the king for the full sacrifice bonus.
pub static SAC_FULL_UNITS: AtomicI32 = AtomicI32::new(3);

/// Search sacrifice candidates at the root one ply deeper.
pub static SAC_VERIFY: AtomicBool = AtomicBool::new(false);

/// Mating nets: when the enemy king has no flight square, quiet moves are not pruned (they may
/// be mating threats), and a boxed-in king does not try the null move.
/// UCI `go searchmoves`: when not empty, only these root moves are searched.
pub static ROOT_FILTER: std::sync::Mutex<Vec<Move>> = std::sync::Mutex::new(Vec::new());

/// Root sacrifices that fail low in the null-window search are searched again as PV moves.
pub static SAC_PV: AtomicBool = AtomicBool::new(true);

/// At a long think, a root move that leaves a rook or the queen to be taken (and not won back
/// at once) counts as a sacrifice.
pub static HANG_SACS: AtomicBool = AtomicBool::new(true);
/// Root moves that leave material hanging (not only the moved piece) count as sacrifices.
pub static TAL_SACS: AtomicBool = AtomicBool::new(false);

/// Recognise locked fortresses (Penrose's Puzzle) as draws.
pub static FORTRESS: AtomicBool = AtomicBool::new(true);
/// Also recognise sealed pawn walls (every pawn rammed, nothing can cross: Friedel's study).
pub static SEALED: AtomicBool = AtomicBool::new(true);
/// No null move for a side with a single piece (plus pawns): queen against rook and similar
/// endings are decided by zugzwang (Amann's study), which the null move cannot see.
pub static ZUGZWANG_GUARD: AtomicBool = AtomicBool::new(false);
/// Null-move verification (zugzwang safety): in endings where the side to move has at most
/// this many pieces besides pawns and king, a null-move cutoff at depth >= NULL_VERIFY_DEPTH is
/// only trusted after a reduced search without the null move for that side confirms it.
/// 0 = off.
pub static NULL_VERIFY: AtomicI32 = AtomicI32::new(0);
/// See `disagree` in the search: the static verdict's lead over the window from which later
/// moves are searched without reductions in a long think. 0 = off, which is the default: it
/// is part of the work on Smyslov's 1.f6!! and is used when labelling training positions
/// (`label` switches it on), not yet in play.
pub static DISAGREE_MARGIN: AtomicI32 = AtomicI32::new(0);
/// Second look: a fall of at least this many centipawns between two depths of a long think
/// is searched again with an empty table (0 = off).
pub static COLLAPSE_LOOK: AtomicI32 = AtomicI32::new(0);
/// Training tool (AGGRO_EVALDUMP=<file>, AGGRO_EVALDUMP_N=<n>): every n-th position the search
/// evaluates is written to the file, to get positions out of real search trees (used as
/// anchors when the net is trained further, see trainer/themes).
pub static EVAL_DUMP: AtomicBool = AtomicBool::new(false);
static EVAL_DUMP_COUNT: AtomicU64 = AtomicU64::new(0);
static EVAL_DUMP_EVERY: AtomicU64 = AtomicU64::new(1000);
static EVAL_DUMP_FILE: Mutex<Option<std::io::BufWriter<std::fs::File>>> = Mutex::new(None);

pub fn init_eval_dump() {
    if let Ok(path) = std::env::var("AGGRO_EVALDUMP") {
        let f = std::fs::OpenOptions::new().create(true).append(true).open(path).expect("AGGRO_EVALDUMP file");
        *EVAL_DUMP_FILE.lock().unwrap() = Some(std::io::BufWriter::new(f));
        if let Some(n) = std::env::var("AGGRO_EVALDUMP_N").ok().and_then(|v| v.parse().ok()) {
            EVAL_DUMP_EVERY.store(n, Ordering::Relaxed);
        }
        EVAL_DUMP.store(true, Ordering::Relaxed);
    }
}

pub fn flush_eval_dump() {
    use std::io::Write;
    if let Some(f) = EVAL_DUMP_FILE.lock().unwrap().as_mut() {
        let _ = f.flush();
    }
}

#[cold]
fn dump_eval_position(board: &Board) {
    use std::io::Write;
    if EVAL_DUMP_COUNT.fetch_add(1, Ordering::Relaxed) % EVAL_DUMP_EVERY.load(Ordering::Relaxed) == 0 {
        if let Some(f) = EVAL_DUMP_FILE.lock().unwrap().as_mut() {
            let _ = writeln!(f, "{}", board);
        }
    }
}

/// Debug: print every root move's score (AGGRO_DBGROOT=1).
pub static DBG_ROOT: AtomicBool = AtomicBool::new(false);
pub static NULL_VERIFY_DEPTH: AtomicI32 = AtomicI32::new(8);
/// Recognise stalemate fortresses (boxed-in king, frozen pawns, one piece left).
pub static STALEMATE_BOX: AtomicBool = AtomicBool::new(true);
/// Let the evaluation fade towards a draw as the fifty-move count grows (deep searches).
pub static RULE50_FADE: AtomicBool = AtomicBool::new(true);
/// Rescue look: in a lost endgame (quick score at or below -RESCUE_BELOW), RESCUE_PCT of the
/// time goes to searching up to RESCUE_MAX material-returning moves on their own.
pub static RESCUE: AtomicBool = AtomicBool::new(true);
pub static RESCUE_BELOW: AtomicI32 = AtomicI32::new(100);
pub static RESCUE_PCT: AtomicI32 = AtomicI32::new(85);
pub static RESCUE_MAX: AtomicI32 = AtomicI32::new(4);
/// Rescue look, first a short look at every giveaway (this share of the look's time, %), and
/// the ones more than RESCUE_DROP below the main move are dropped.
pub static RESCUE_QUICK_PCT: AtomicI32 = AtomicI32::new(0);
/// A giveaway this far below the main search's own score is hopeless.
pub static RESCUE_HOPELESS: AtomicI32 = AtomicI32::new(400);
pub static RESCUE_DROP: AtomicI32 = AtomicI32::new(400);
/// A Tal's-look candidate this far below the quick score (after a short look of its own) is
/// hopeless: in a lost endgame it makes way for the rescue look.
pub static TAL_HOPELESS: AtomicI32 = AtomicI32::new(600);
/// Hash table for each move of the rescue look (MB).
pub static RESCUE_TT_MB: AtomicI32 = AtomicI32::new(64);

/// Dev diagnostics: AGGRO_NOPRUNE bitmask turns prunings off (1 rfp, 2 razor, 4 null, 8 quiet
/// pruning, 16 lmr, 32 singular/multicut, 64 hash-table cutoffs).
fn noprune(bit: u32) -> bool {
    static M: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *M.get_or_init(|| std::env::var("AGGRO_NOPRUNE").ok().and_then(|v| v.parse().ok()).unwrap_or(0)) & bit != 0
}

fn lone_piece(board: &Board, c: Color) -> bool {
    (board.colors(c) & !board.pieces(Piece::Pawn) & !board.pieces(Piece::King)).len() == 1
}
/// Root moves re-searched at full depth with an open window when the best so far is a draw.
pub static ROOT_DRAW_ESCAPE: AtomicI32 = AtomicI32::new(0);
/// How many material-giving root moves get a principal-variation re-search per iteration
/// while the best so far is that bad.
pub static ROOT_RESEARCH_MAX: AtomicI32 = AtomicI32::new(3);
/// ...and root moves are not reduced while the best so far is this bad (centipawns).
pub static ROOT_FULL_BELOW: AtomicI32 = AtomicI32::new(100_000);
/// Endgame bishops that cannot move at all are worth this much less (centipawns, 0 = off).
pub static DEAD_BISHOP: AtomicI32 = AtomicI32::new(200);
/// A piece pinned for good (see `eval::frozen_pin`) counts this many percent less. 0 = off.
pub static FROZEN_PIN: AtomicI32 = AtomicI32::new(100);
/// What the search does about a pin for good (bits): 1 the pinned side does not pass, 2 the
/// side holding the pin has no move pruned or reduced, 4 no reverse futility for the pinned side.
pub static FROZEN_MODE: AtomicI32 = AtomicI32::new(7);
/// Minor-piece endgames (at most one minor per side, no rooks or queens): the net saw few of
/// them and misjudges passed pawns against a lone bishop, so the classical evaluation (which
/// knows about passers, their king support and the square rule) is mixed in.
/// 0 = off, otherwise the classical share in percent.
pub static EG_BLEND: AtomicI32 = AtomicI32::new(0);
/// 0 = only minor-against-pawns endings, 1 = every ending with at most one minor per side.
pub static EG_BLEND_WIDE: AtomicBool = AtomicBool::new(false);
/// Experimental: fewer reductions in minor-piece endings.
pub static EG_LMR: AtomicI32 = AtomicI32::new(0);
/// Draw escape: on the principal variation, when the best move so far only draws, a move
/// that fails low against that draw is searched again with an open lower bound. Against a
/// draw score the null-window search lets the other side "prove" a draw by repetition in
/// lines where the winning plan is just beyond the reduced depth (Shirov's ...Bh3!!).
/// Scale the net's verdict in opposite-coloured bishop endings (see `eval::ocb_scale`).
pub static OCB_SCALE: AtomicBool = AtomicBool::new(true);
/// Tal's look also takes piece sacrifices that break through pawns in the endgame.
pub static ENDGAME_LOOK: AtomicBool = AtomicBool::new(true);
/// Tal's look also for non-checking sacrifices with a big attack behind them (off: they
/// are common in attacking positions and almost never better, so the look cost time).
pub static TAL_LOOK_QUIET: AtomicBool = AtomicBool::new(false);
/// Tal's look only when there is time for it (ms of hard limit for the move). The
/// sacrifices it is for need depth 17+ to be seen at all; in a fast game the look would
/// only take time from the main search.
pub static TAL_LOOK_MIN_MS: AtomicI32 = AtomicI32::new(4000);
/// Hash size (MB) of Tal's look's own search.
pub static LOOK_TT_MB: AtomicI32 = AtomicI32::new(16);
/// Mate probe: when the engine is a lot of material down (a sacrifice or worse), its own
/// positions in the search are checked by the threat-space mate prover. Material lost for a
/// mating attack only pays off if the mate is there, and the alpha-beta search finds long
/// mates of quiet threats (Plaskett's Puzzle) far too late. Value: node budget per probe
/// (0 = off).
pub static MATE_PROBE: AtomicI32 = AtomicI32::new(2000);
pub static MATE_PROBE_DEFICIT: AtomicI32 = AtomicI32::new(900);
pub static MATE_PROBE_DEPTH: AtomicI32 = AtomicI32::new(6);
/// Tal's re-search of failed sacrifices also on our moves along the principal variation, up
/// to this ply (a combination often starts with checks before the real sacrifice).
pub static SAC_PV_PLY: AtomicI32 = AtomicI32::new(0);
const MATE_PROBE_VISITS: u32 = 12;
/// The mate prover's share of the search effort, in percent of the search's nodes.
pub static MATE_PROBE_SHARE: AtomicI32 = AtomicI32::new(15);
pub static MATE_PROBES: AtomicU64 = AtomicU64::new(0);
/// Quiet tries in Tal's look: how many quiet root moves that prepare a sacrifice (or threaten
/// mate in one) get a look as well (0 = none).
pub static QUIET_TRIES: AtomicI32 = AtomicI32::new(3);
/// Tal mode (mate-threat extensions) inside Tal's look.
pub static LOOK_TAL: AtomicBool = AtomicBool::new(false);
pub static DRAW_ESCAPE: AtomicI32 = AtomicI32::new(2);
/// A best score this close to the draw score counts as a draw for the draw escapes (the
/// fifty-move fade and repetitions a few plies apart make a draw score drift; 0 = exactly).
pub static DRAWISH: AtomicI32 = AtomicI32::new(0);
/// Correction history: percent of the learned correction that is applied (0 = off). Not in a
/// long think: the studies are solved by searches that were tuned without it, and three of
/// them (Plaskett's 1.Nf6+, Shirov's 47...Bh3, Amann's 1.Qd8) were lost with it on there.
pub static CORR_HIST: AtomicI32 = AtomicI32::new(100);
/// ...and of the corrections learned by each side's pieces (0 = off).
pub static CORR_PIECES: AtomicI32 = AtomicI32::new(0);
/// The largest difference one search result may teach it (centipawns).
const CORR_LIMIT: i32 = 256;
/// Entries of one correction table (pawns; White's pieces; Black's pieces), two a key (side to move).
const CORR_SIZE: usize = 2 * 16384;
/// Values that hang on a repetition with a position above the node are not kept in the table.
pub static GHI: AtomicBool = AtomicBool::new(false);
/// The draw escape below the root applies in endgames with at most this much non-pawn
/// material a side (centipawns).
pub static DRAW_ESC_NPM: AtomicI32 = AtomicI32::new(500);

fn minor_ending(board: &Board) -> bool {
    if !(board.pieces(Piece::Rook) | board.pieces(Piece::Queen)).is_empty() {
        return false;
    }
    let minors = board.pieces(Piece::Knight) | board.pieces(Piece::Bishop);
    let w = (minors & board.colors(Color::White)).len();
    let b = (minors & board.colors(Color::Black)).len();
    if w > 1 || b > 1 || w + b == 0 {
        return false;
    }
    EG_BLEND_WIDE.load(Ordering::Relaxed) || w + b == 1
}

pub static MATE_NET: AtomicBool = AtomicBool::new(true);

/// Tal mode: when AggroChess is clearly worse (its last completed iteration scored below
/// TAL_MODE_BELOW), it spends effort on Tal's way out: quiet moves in a mating net are not
/// pruned, a boxed-in king facing mate is searched deeper, and a sacrificial check or king
/// attack at the root that failed a quick test gets a full second look. These cost too much
/// search speed to use all the time; when already in trouble, a hidden resource is worth more.
pub static TAL_MODE: AtomicBool = AtomicBool::new(false);
pub static TAL_MODE_BELOW: AtomicI32 = AtomicI32::new(-150);

/// The cheap mating-net guards (no futility/late-move pruning of quiet moves, no razoring,
/// when the enemy king has no flight square) also outside Tal mode.
/// Captures in the enemy king zone that lose material are reduced less (late-move reductions).
pub static ZONE_SAC_LMR: AtomicBool = AtomicBool::new(false);

pub static ZONE_SAC_ORDER: AtomicBool = AtomicBool::new(true);

/// Tal's look (see search_position) and the share of the thinking time it gets.
pub static TAL_LOOK: AtomicBool = AtomicBool::new(true);
pub static TAL_LOOK_PCT: AtomicI32 = AtomicI32::new(30);
pub static TAL_LOOK_PCT_PROMISING: AtomicI32 = AtomicI32::new(45);

pub static NET_ALWAYS: AtomicBool = AtomicBool::new(true);

/// Deep-think mode: the v4.3 additions (Tal's look and the mating-net, sacrifice, fortress
/// and endgame search changes) are for long thinks, where the positions they are about can
/// actually be searched out. With little time per move the search is exactly 4.1's, which
/// keeps fast-game strength where it was.
pub static DEEP: AtomicBool = AtomicBool::new(false);
/// Thinking time per move (ms of the hard limit) from which deep mode is on.
pub static DEEP_MIN_MS: AtomicI32 = AtomicI32::new(4000);

/// Debug: AGGRO_TRACE="e2e4 e7e5 ..." prints what the search does at the node this line leads
/// to (from root depth AGGRO_TRACE_D on).
fn trace_line() -> &'static [String] {
    static T: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    T.get_or_init(|| std::env::var("AGGRO_TRACE").map(|v| v.split_whitespace().map(|x| x.to_string()).collect()).unwrap_or_default())
}
fn trace_depth() -> i32 {
    static D: std::sync::OnceLock<i32> = std::sync::OnceLock::new();
    *D.get_or_init(|| std::env::var("AGGRO_TRACE_D").ok().and_then(|v| v.parse().ok()).unwrap_or(0))
}

#[inline]
fn deep() -> bool {
    DEEP.load(Ordering::Relaxed)
}

#[inline]
fn pv_node_excluded(excluded: Option<Move>) -> bool {
    excluded.is_some()
}

#[inline]
fn stm_is_root(board: &Board, root: Color) -> bool {
    board.side_to_move() == root
}

#[inline]
fn net_always() -> bool {
    NET_ALWAYS.load(Ordering::Relaxed) && MATE_NET.load(Ordering::Relaxed) && deep()
}

#[inline]
fn tal_mode() -> bool {
    TAL_MODE.load(Ordering::Relaxed)
}
/// Root sacrifice candidates are searched to full depth (no late-move reduction).
pub static SAC_FULL_DEPTH: AtomicBool = AtomicBool::new(true);

/// Whether the sacrifice bonus is scaled by the attack the sacrifice brings.
pub static SAC_NEEDS_ATTACK: AtomicBool = AtomicBool::new(true);

/// Attack units `us` has aimed at the enemy king zone `ezone` on `board`: knights, bishops and
/// rooks count 1, queens 2.
fn attack_units(board: &Board, us: Color, ezone: u64) -> u32 {
    let occ = board.occupied().0;
    let mut units = 0;
    for p in [Piece::Knight, Piece::Bishop, Piece::Rook, Piece::Queen] {
        for sq in board.colored_pieces(us, p) {
            if piece_attacks(p, us, sq, occ) & ezone != 0 {
                units += if p == Piece::Queen { 2 } else { 1 };
            }
        }
    }
    units
}

/// Squares attacked by a piece of type `p` standing on `s`.
#[inline]
fn piece_attacks(p: Piece, color: Color, s: Square, occ: u64) -> u64 {
    match p {
        Piece::Pawn => eval::pawn_attacks(s.bitboard().0, color),
        Piece::Knight => cozy_chess::get_knight_moves(s).0,
        Piece::Bishop => cozy_chess::get_bishop_moves(s, BitBoard(occ)).0,
        Piece::Rook => cozy_chess::get_rook_moves(s, BitBoard(occ)).0,
        Piece::Queen => {
            cozy_chess::get_bishop_moves(s, BitBoard(occ)).0 | cozy_chess::get_rook_moves(s, BitBoard(occ)).0
        }
        Piece::King => cozy_chess::get_king_moves(s).0,
    }
}

struct MoveList {
    moves: [Move; 256],
    scores: [i32; 256],
    len: usize,
}

impl MoveList {
    fn new() -> Self {
        // Every node has one of these: filling 1.8 kB that `push` is about to write anyway cost
        // a few percent of the whole search.
        // SAFETY: only `moves[..len]` and `scores[..len]` are ever read, and `push` writes both.
        unsafe {
            let mut l = std::mem::MaybeUninit::<Self>::uninit();
            std::ptr::addr_of_mut!((*l.as_mut_ptr()).len).write(0);
            l.assume_init()
        }
    }
    #[inline]
    fn push(&mut self, m: Move) {
        if self.len < 256 {
            self.moves[self.len] = m;
            self.scores[self.len] = 0;
            self.len += 1;
        }
    }
    /// Bring `m` to the front (it is searched before the others are even scored).
    fn to_front(&mut self, m: Move) -> bool {
        match self.moves[..self.len].iter().position(|&x| x == m) {
            Some(i) => {
                self.moves[..self.len].swap(0, i);
                true
            }
            None => false,
        }
    }
    /// Drop the moves from index `i` on that `keep` turns down.
    fn retain_from(&mut self, i: usize, keep: impl Fn(Move) -> bool) {
        let mut n = i;
        for j in i..self.len {
            if keep(self.moves[j]) {
                self.moves[n] = self.moves[j];
                self.scores[n] = self.scores[j];
                n += 1;
            }
        }
        self.len = n;
    }
    /// Selection sort step: bring the best remaining move to index `i`.
    #[inline]
    fn pick(&mut self, i: usize) -> Move {
        let mut best = i;
        for j in (i + 1)..self.len {
            if self.scores[j] > self.scores[best] {
                best = j;
            }
        }
        self.moves.swap(i, best);
        self.scores.swap(i, best);
        self.moves[i]
    }
}

// ---------------------------------------------------------------------------
// Searcher
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct StackEntry {
    eval: i32,
    mv: Option<Move>,
    /// piece*64+to index of the move made at this ply (for continuation history), or usize::MAX
    cont: usize,
    excluded: Option<Move>,
}

const NO_CONT: usize = usize::MAX;
const HIST_MAX: i32 = 16384;

pub struct Searcher {
    pub tt: Arc<TranspositionTable>,
    pub stop: Arc<AtomicBool>,
    /// The stop flag of the search this one runs inside (looks and forcing lines have their own
    /// flag for their own time limit, but a "stop" from the GUI must end them too).
    pub parent_stop: Option<Arc<AtomicBool>>,
    /// A look that runs side by side with others (several threads) keeps its own Tal mode
    /// instead of the shared switch, so the looks can't switch it for each other.
    pub own_tal: Option<bool>,
    pub shared_nodes: Arc<AtomicU64>,
    pub nodes: u64,
    main: bool,
    start: Instant,
    hard_limit: Option<Duration>,
    node_limit: Option<u64>,
    /// a weaker AggroChess (see `Weakness`): every node is counted, and moves are overlooked
    count_all: bool,
    blind: u64,

    history: Box<[[[i32; 64]; 64]; 2]>,
    cont_hist: Vec<i16>,
    capt_hist: Box<[[[i32; 6]; 64]; 12]>,
    killers: [[Option<Move>; 2]; MAX_PLY + 2],
    counter: Box<[[Option<Move>; 64]; 12]>,
    stack: [StackEntry; MAX_PLY + 4],
    pv: Box<[[Option<Move>; MAX_PLY + 1]; MAX_PLY + 1]>,
    pv_len: [usize; MAX_PLY + 1],
    /// sacrifice bonuses along the best line from here: the line's real worth is its score less these
    pv_sb: [i32; MAX_PLY + 1],
    pub hashes: Vec<u64>,
    root_color: Color,
    root_depth: i32,
    pub seldepth: usize,
    lmr: Box<[[i32; 64]; 64]>,
    acc: Vec<Accumulator>,
    acc_key: Vec<u64>,
    nnue: bool,
    sac: SacParams,
    /// the mate prover for desperate positions (see MATE_PROBE), made on first use
    mate: Option<Box<crate::matesearch::MateSearch<'static>>>,
    mate_probed: std::collections::HashMap<u64, u32>,
    /// the prover's node count when this searcher took it over (its share is counted from there)
    mate_base: u64,
    /// the root move being searched is a sacrifice (a sacrifice two plies later is a chain)
    root_sac: bool,
    /// sacrifice bonus included in the root's best score (so the objective score is known)
    root_best_sb: i32,
    /// The best root move of the iteration in progress and its score, once one has raised
    /// alpha: an iteration cut off by the clock still knows the move that beat the old one.
    root_partial: Option<(Move, i32)>,
    /// root moves to search (empty = all), for Tal's look
    root_only: Vec<Move>,
    /// null-move verification: no null move for `nmp_color` before this ply
    nmp_min_ply: usize,
    nmp_color: Color,
    /// How often this search has cleared the table for a second look (see `aspiration`).
    second_looks: u32,
    /// Repetition bookkeeping: the lowest ply of a position on the current path that a draw by
    /// repetition found below the node being searched went back to (usize::MAX: none). A value
    /// that hangs on such a position above the node is only true on this path.
    rep_taint: usize,
    /// number of positions before the root in `hashes`
    hist_base: usize,
    trace_ply: Option<usize>,
    /// Correction history: by pawn structure and side to move, how far the search's verdict
    /// was from the static evaluation (in 1/256 centipawn).
    corr_hist: Vec<i32>,
}

#[inline]
fn pc12(color: Color, p: Piece) -> usize {
    color as usize * 6 + p as usize
}

impl Searcher {
    pub fn new(tt: Arc<TranspositionTable>, stop: Arc<AtomicBool>, shared_nodes: Arc<AtomicU64>, main: bool) -> Self {
        let mut lmr = Box::new([[0i32; 64]; 64]);
        for d in 1..64 {
            for m in 1..64 {
                lmr[d][m] = (0.75 + (d as f64).ln() * (m as f64).ln() / 2.25) as i32;
            }
        }
        Self {
            tt,
            stop,
            parent_stop: None,
            own_tal: None,
            shared_nodes,
            nodes: 0,
            main,
            start: Instant::now(),
            hard_limit: None,
            node_limit: None,
            count_all: false,
            blind: 0,
            history: Box::new([[[0; 64]; 64]; 2]),
            cont_hist: vec![0; 768 * 768],
            capt_hist: Box::new([[[0; 6]; 64]; 12]),
            killers: [[None; 2]; MAX_PLY + 2],
            counter: Box::new([[None; 64]; 12]),
            stack: [StackEntry { eval: EVAL_NONE, mv: None, cont: NO_CONT, excluded: None }; MAX_PLY + 4],
            pv: Box::new([[None; MAX_PLY + 1]; MAX_PLY + 1]),
            pv_len: [0; MAX_PLY + 1],
            pv_sb: [0; MAX_PLY + 1],
            hashes: Vec::with_capacity(1024),
            root_color: Color::White,
            root_depth: 0,
            seldepth: 0,
            lmr,
            acc: vec![Accumulator::default(); MAX_PLY + 8],
            acc_key: vec![0; MAX_PLY + 8],
            nnue: USE_NNUE.load(Ordering::Relaxed),
            sac: SacParams::base(),
            root_only: Vec::new(),
            nmp_min_ply: 0,
            nmp_color: Color::White,
            second_looks: 0,
            rep_taint: usize::MAX,
            hist_base: 0,
            trace_ply: None,
            corr_hist: vec![0; 3 * CORR_SIZE],
            mate: None,
            mate_probed: std::collections::HashMap::new(),
            mate_base: 0,
            root_sac: false,
            root_best_sb: 0,
            root_partial: None,
        }
    }

    /// Make sure the accumulator for `ply` matches `board` (refresh it from scratch if not).
    #[inline]
    fn ensure_acc(&mut self, board: &Board, ply: usize) {
        if self.nnue && self.acc_key[ply] != board.hash() {
            self.acc[ply].refresh(board);
            self.acc_key[ply] = board.hash();
        }
    }

    /// Build the child's accumulator incrementally from the parent's.
    #[inline]
    fn push_acc(&mut self, board: &Board, m: Move, child: &Board, ply: usize) {
        if self.nnue && self.acc_key[ply] == board.hash() {
            let (lo, hi) = self.acc.split_at_mut(ply + 1);
            hi[0].apply_from(&lo[ply], board, m);
            self.acc_key[ply + 1] = child.hash();
        }
    }

    /// Static evaluation from the side to move's point of view.
    #[inline]
    fn static_eval(&mut self, board: &Board, ply: usize) -> i32 {
        if EVAL_DUMP.load(Ordering::Relaxed) {
            dump_eval_position(board);
        }
        if FORTRESS.load(Ordering::Relaxed)
            && deep()
            && (eval::is_locked_fortress(board) || (SEALED.load(Ordering::Relaxed) && eval::is_sealed_fortress(board)))
        {
            return 0;
        }
        if self.nnue {
            if eval::is_insufficient_material(board) {
                return 0;
            }
            // Against a bare king the net has no idea how to drive it into a corner (it hardly
            // ever saw such positions in training); the classical evaluation's mop-up does.
            // The same goes for other sparse endgames without pawns (5 pieces or fewer, kings
            // included, like queen against rook): the net saw few of them, the classical
            // evaluation handles them well. Pawn endgames stay with the net.
            let w = board.colors(Color::White);
            let b = board.colors(Color::Black);
            if w.len() == 1
                || b.len() == 1
                || (board.occupied().len() <= 5 && board.pieces(Piece::Pawn).is_empty())
            {
                return eval::evaluate(board);
            }
            // opposite-coloured bishop endings with a buried bishop have a net of their own
            // (see nnue.rs)
            let ocb = eval::ocb_scale(board);
            let mut nn = if ocb.is_some() && nnue::OCB_NET_ON.load(Ordering::Relaxed) && eval::buried_bishop(board) {
                nnue::evaluate_ocb(board)
            } else {
                self.ensure_acc(board, ply);
                self.acc[ply].evaluate(board)
            };
            if OCB_SCALE.load(Ordering::Relaxed) && deep() {
                if let Some(f) = ocb {
                    nn = nn * f / 64;
                }
            }
            if STALEMATE_BOX.load(Ordering::Relaxed) && deep() {
                if let Some((weak, f)) = eval::stalemate_box_scale(board) {
                    // only what the boxed side is behind is scaled down. The personality layer
                    // is left out: it counts the boxed king's "danger" (no flight squares,
                    // enemy men close by), and that is exactly what keeps it safe. With it in,
                    // the walled-in king looked lost whenever the enemy king came near, and
                    // searches swung between a draw and a loss from one depth to the next.
                    let v = nn;
                    if (weak == board.side_to_move()) == (v < 0) {
                        return (v * f / 64).clamp(-(MATE_BOUND - 2000), MATE_BOUND - 2000);
                    }
                }
            }
            let dead = DEAD_BISHOP.load(Ordering::Relaxed);
            if dead > 0 && deep() {
                nn += eval::dead_bishop_adj(board, dead);
            }
            let mut v = nn + eval::personality(board) + eval::noise(board);
            let mix = EG_BLEND.load(Ordering::Relaxed);
            if mix > 0 && minor_ending(board) {
                v = (v * (100 - mix) + eval::evaluate(board) * mix) / 100;
            }
            let frozen = FROZEN_PIN.load(Ordering::Relaxed);
            if frozen > 0 && deep() {
                v += eval::frozen_pin_adj(board, frozen);
            }
            // No progress for many moves means a fortress or a shuffle: the evaluation fades
            // towards a draw as the fifty-move count grows (deep searches only)
            if RULE50_FADE.load(Ordering::Relaxed) && deep() {
                let hm = board.halfmove_clock() as i32;
                if hm > 8 {
                    v = v * (200 - hm.min(100)) / 192;
                }
            }
            // a static evaluation must never look like a mate score
            v.clamp(-(MATE_BOUND - 2000), MATE_BOUND - 2000)
        } else {
            eval::evaluate(board)
        }
    }

    #[inline]
    fn check_time(&mut self) {
        if self.count_all {
            // a few hundred positions are all there is: count every one (the first depth is
            // always finished)
            if self.root_depth > 1 && self.node_limit.is_some_and(|n| self.nodes >= n) {
                self.stop.store(true, Ordering::Relaxed);
            }
        }
        if self.nodes & 1023 == 0 {
            self.shared_nodes.fetch_add(1024, Ordering::Relaxed);
            if let Some(p) = &self.parent_stop {
                if p.load(Ordering::Relaxed) {
                    self.stop.store(true, Ordering::Relaxed);
                }
            }
            if self.main {
                if let Some(h) = self.hard_limit {
                    if self.start.elapsed() >= h {
                        self.stop.store(true, Ordering::Relaxed);
                    }
                }
                if let Some(n) = self.node_limit {
                    if self.shared_nodes.load(Ordering::Relaxed) >= n {
                        self.stop.store(true, Ordering::Relaxed);
                    }
                }
            }
        }
    }

    /// Does a weaker player miss this move here? The same answer each time within one search.
    /// Taking back is hardly ever missed, long and backward moves are more often.
    fn overlooks(&self, board: &Board, m: Move, ply: usize) -> bool {
        let mut h = board.hash() ^ eval::NOISE_SEED.load(Ordering::Relaxed).rotate_left(17) ^ ((m.from as u64) << 6 | m.to as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        h ^= h >> 33;
        h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
        h ^= h >> 33;
        let mut p = self.blind;
        if ply > 0 && self.stack[ply - 1].mv.is_some_and(|x| x.to == m.to) {
            p /= 6;
        } else {
            let (df, dr) = ((m.from.file() as i32 - m.to.file() as i32).abs(), m.to.rank() as i32 - m.from.rank() as i32);
            let back = if board.side_to_move() == Color::White { dr < 0 } else { dr > 0 };
            if df.max(dr.abs()) >= 4 {
                p = p * 3 / 2;
            }
            if back {
                p = p * 4 / 3;
            }
        }
        h % 1000 < p.min(950)
    }

    /// The 50-move rule and a lack of mating material end the game in a draw, but not when
    /// the move that got there gave checkmate: the mate stands (FIDE 9.3, 9.6). Checking for
    /// it costs a move generation only in a draw that is in check.
    fn draw_or_mated(&self, board: &Board, ply: usize) -> i32 {
        if !board.checkers().is_empty() && !board.generate_moves(|_| true) {
            -MATE + ply as i32
        } else {
            self.draw_score(board)
        }
    }

    #[inline]
    fn draw_score(&self, board: &Board) -> i32 {
        let c = CONTEMPT.load(Ordering::Relaxed) + self.sac.contempt;
        if board.side_to_move() == self.root_color {
            -c
        } else {
            c
        }
    }

    /// A repetition of an earlier position: `Some(ply)` of that position on the current path
    /// (`usize::MAX` for a position of the game before the root, which is the same on every
    /// path of this search).
    fn repetition_ply(&self, board: &Board) -> Option<usize> {
        let h = board.hash();
        let n = self.hashes.len();
        let limit = (board.halfmove_clock() as usize).min(n);
        let mut i = 2;
        while i <= limit {
            if self.hashes[n - i] == h {
                return Some(if n - i >= self.hist_base { n - i - self.hist_base } else { usize::MAX });
            }
            i += 2;
        }
        None
    }

    #[inline]
    fn cont_index(prev: usize, cur: usize) -> usize {
        prev * 768 + cur
    }

    #[inline]
    fn corr_index(board: &Board) -> usize {
        let wp = board.colored_pieces(Color::White, Piece::Pawn).0;
        let bp = board.colored_pieces(Color::Black, Piece::Pawn).0;
        let k = wp.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ bp.wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
        ((k >> 50) as usize) * 2 + board.side_to_move() as usize
    }

    /// The pieces (not pawns) of one colour, for the second and third correction tables.
    #[inline]
    fn corr_piece_index(board: &Board, c: Color) -> usize {
        let own = board.colors(c).0;
        let k = (board.pieces(Piece::Knight).0 & own).wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ (board.pieces(Piece::Bishop).0 & own).wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
            ^ (board.pieces(Piece::Rook).0 & own).wrapping_mul(0x1656_67B1_9E37_79F9)
            ^ (board.pieces(Piece::Queen).0 & own).wrapping_mul(0x27D4_EB2F_1656_67C5)
            ^ (board.pieces(Piece::King).0 & own).wrapping_mul(0x8546_1D5F_4B2C_9A3B);
        CORR_SIZE * (1 + c as usize) + ((k >> 50) as usize) * 2 + board.side_to_move() as usize
    }

    /// The static evaluation with the correction history's adjustment.
    #[inline]
    fn corrected(&self, board: &Board, raw: i32) -> i32 {
        let w = CORR_HIST.load(Ordering::Relaxed);
        if w <= 0 || raw == EVAL_NONE || deep() {
            return raw;
        }
        let mut c = self.corr_hist[Self::corr_index(board)] * w;
        let w2 = CORR_PIECES.load(Ordering::Relaxed);
        if w2 > 0 {
            c += (self.corr_hist[Self::corr_piece_index(board, Color::White)] + self.corr_hist[Self::corr_piece_index(board, Color::Black)]) * w2;
        }
        (raw + c / (256 * 100)).clamp(-(MATE_BOUND - 2000), MATE_BOUND - 2000)
    }

    fn update_correction(&mut self, board: &Board, depth: i32, diff: i32) {
        let w = (depth + 1).min(16);
        let target = diff.clamp(-CORR_LIMIT, CORR_LIMIT) * 256;
        let mut idx = [Self::corr_index(board), 0, 0];
        let mut n = 1;
        if CORR_PIECES.load(Ordering::Relaxed) > 0 {
            idx[1] = Self::corr_piece_index(board, Color::White);
            idx[2] = Self::corr_piece_index(board, Color::Black);
            n = 3;
        }
        for &i in &idx[..n] {
            let e = &mut self.corr_hist[i];
            *e = (*e * (256 - w) + target * w) / 256;
        }
    }

    fn quiet_score(&self, board: &Board, m: Move, ply: usize) -> i32 {
        let stm = board.side_to_move();
        let p = board.piece_on(m.from).unwrap();
        let cur = pc12(stm, p) * 64 + m.to as usize;
        let mut s = self.history[stm as usize][m.from as usize][m.to as usize];
        if ply >= 1 && self.stack[ply - 1].cont != NO_CONT {
            s += self.cont_hist[Self::cont_index(self.stack[ply - 1].cont, cur)] as i32;
        }
        if ply >= 2 && self.stack[ply - 2].cont != NO_CONT {
            s += self.cont_hist[Self::cont_index(self.stack[ply - 2].cont, cur)] as i32;
        }
        s
    }

    fn score_moves(&self, board: &Board, list: &mut MoveList, from: usize, tt_move: Option<Move>, ply: usize) {
        let stm = board.side_to_move();
        let them = !stm;
        let ek = board.king(them);
        let occ = board.occupied().0;
        let knight_chk = cozy_chess::get_knight_moves(ek).0;
        let bishop_chk = cozy_chess::get_bishop_moves(ek, BitBoard(occ)).0;
        let rook_chk = cozy_chess::get_rook_moves(ek, BitBoard(occ)).0;
        let pawn_chk = eval::pawn_attacks(ek.bitboard().0, them);
        let ezone = eval::king_zone(board, them);
        let counter = if ply >= 1 {
            match (self.stack[ply - 1].mv, self.stack[ply - 1].cont) {
                (Some(_), c) if c != NO_CONT => self.counter[c / 64][c % 64],
                _ => None,
            }
        } else {
            None
        };

        for i in from..list.len {
            let m = list.moves[i];
            let s = if Some(m) == tt_move {
                20_000_000
            } else if let Some(promo) = m.promotion {
                if promo == Piece::Queen {
                    5_000_000
                } else {
                    -5_000_000
                }
            } else if is_capture(board, m) {
                let victim = captured_piece(board, m);
                let attacker = board.piece_on(m.from).unwrap();
                let base = SEE_VALUE[victim as usize] * 10 - SEE_VALUE[attacker as usize] / 10;
                let ch = self.capt_hist[pc12(stm, attacker)][m.to as usize][victim as usize];
                if see_ge(board, m, -50) {
                    4_000_000 + base + ch / 16
                } else if ezone & m.to.bitboard().0 != 0 && ZONE_SAC_ORDER.load(Ordering::Relaxed) && deep() {
                    // a capture next to the king that gives material (Rxh7!, Bxh7+) is tried
                    // with the good moves: it is a sacrifice, not a bad trade
                    2_950_000 + base + ch / 16
                } else {
                    -4_000_000 + base + ch / 16
                }
            } else if Some(m) == self.killers[ply][0] {
                3_000_000
            } else if Some(m) == self.killers[ply][1] {
                2_900_000
            } else if Some(m) == counter {
                2_800_000
            } else {
                let p = board.piece_on(m.from).unwrap();
                let mut s = self.quiet_score(board, m, ply);
                let to = m.to.bitboard().0;
                let checks = match p {
                    Piece::Pawn => pawn_chk,
                    Piece::Knight => knight_chk,
                    Piece::Bishop => bishop_chk,
                    Piece::Rook => rook_chk,
                    Piece::Queen => bishop_chk | rook_chk,
                    Piece::King => 0,
                };
                if to & checks != 0 {
                    s += 6000;
                }
                if p != Piece::King && p != Piece::Pawn && piece_attacks(p, stm, m.to, occ) & ezone != 0 {
                    s += 2500;
                }
                s
            };
            list.scores[i] = s;
        }
    }

    fn update_quiet_stats(&mut self, board: &Board, best: Move, quiets: &[Move], depth: i32, ply: usize) {
        let stm = board.side_to_move();
        let bonus = (16 * depth * depth + 32 * depth).min(1600);
        let apply = |v: &mut i32, b: i32| {
            *v += b - *v * b.abs() / HIST_MAX;
        };
        let prev1 = if ply >= 1 { self.stack[ply - 1].cont } else { NO_CONT };
        let prev2 = if ply >= 2 { self.stack[ply - 2].cont } else { NO_CONT };
        for &m in quiets {
            let b = if m == best { bonus } else { -bonus };
            apply(&mut self.history[stm as usize][m.from as usize][m.to as usize], b);
            let p = board.piece_on(m.from).unwrap();
            let cur = pc12(stm, p) * 64 + m.to as usize;
            for prev in [prev1, prev2] {
                if prev != NO_CONT {
                    let i = Self::cont_index(prev, cur);
                    let mut v = self.cont_hist[i] as i32;
                    apply(&mut v, b);
                    self.cont_hist[i] = v.clamp(-HIST_MAX, HIST_MAX) as i16;
                }
            }
        }
        if self.killers[ply][0] != Some(best) {
            self.killers[ply][1] = self.killers[ply][0];
            self.killers[ply][0] = Some(best);
        }
        if prev1 != NO_CONT {
            self.counter[prev1 / 64][prev1 % 64] = Some(best);
        }
    }

    fn update_capture_stats(&mut self, board: &Board, best: Option<Move>, captures: &[Move], depth: i32) {
        let stm = board.side_to_move();
        let bonus = (16 * depth * depth + 32 * depth).min(1600);
        for &m in captures {
            let b = if Some(m) == best { bonus } else { -bonus };
            let attacker = board.piece_on(m.from).unwrap();
            let victim = captured_piece(board, m);
            let v = &mut self.capt_hist[pc12(stm, attacker)][m.to as usize][victim as usize];
            *v += b - *v * b.abs() / HIST_MAX;
        }
    }

    #[inline]
    fn update_pv(&mut self, ply: usize, m: Move) {
        self.pv[ply][ply] = Some(m);
        let next_len = self.pv_len[ply + 1].max(ply + 1);
        for i in (ply + 1)..next_len.min(MAX_PLY) {
            self.pv[ply][i] = self.pv[ply + 1][i];
        }
        self.pv_len[ply] = next_len.min(MAX_PLY);
    }

    pub fn search(&mut self, board: &Board, depth: i32, alpha: i32, beta: i32, ply: usize, cut_node: bool) -> i32 {
        if ply == 0 {
            self.hist_base = self.hashes.len();
        }
        let outer = self.rep_taint;
        self.rep_taint = usize::MAX;
        let tr = trace_line();
        let on = !tr.is_empty()
            && ply == tr.len()
            && self.root_depth >= trace_depth()
            && (0..ply).all(|i| self.stack[i].mv.map_or(tr[i] == "null", |m| format!("{}", m) == tr[i]));
        let outer_trace = self.trace_ply;
        self.trace_ply = if on { Some(ply) } else { None };
        if on {
            eprintln!("trace  eval {} in_check {} {}", self.static_eval(board, ply), !board.checkers().is_empty(), board);
            eprintln!("trace> rd {} depth {} window [{}, {}] cut {} tt {:?}", self.root_depth, depth, alpha, beta, cut_node, self.tt.probe(board.hash()));
        }
        let r = self.search_inner(board, depth, alpha, beta, ply, cut_node);
        if on {
            eprintln!("trace< rd {} depth {} window [{}, {}] -> {} taint {}", self.root_depth, depth, alpha, beta, r, self.rep_taint as i64);
        }
        self.trace_ply = outer_trace;
        // what this node's value hangs on above it is passed up; a cycle that closes at this
        // node or below it is this position's own business
        let t = self.rep_taint;
        self.rep_taint = outer.min(if t < ply { t } else { usize::MAX });
        r
    }

    fn search_inner(&mut self, board: &Board, mut depth: i32, mut alpha: i32, mut beta: i32, ply: usize, cut_node: bool) -> i32 {
        let pv_node = beta - alpha > 1;
        let root = ply == 0;
        self.pv_len[ply] = ply;
        self.pv_sb[ply] = 0;

        let in_check = !board.checkers().is_empty();
        if in_check && ply < MAX_PLY - 8 {
            depth += 1;
        }
        if depth <= 0 {
            return self.qsearch(board, alpha, beta, ply, 0);
        }
        // mate threat extension: a boxed-in king facing mate in one gets one more ply, so long
        // chains of quiet mating threats (Plaskett's Puzzle) are followed to the end

        self.nodes += 1;
        self.check_time();
        if ply > self.seldepth {
            self.seldepth = ply;
        }
        self.ensure_acc(board, ply);

        if !root {
            if self.stop.load(Ordering::Relaxed) {
                return 0;
            }
            if let Some(at) = self.repetition_ply(board) {
                if GHI.load(Ordering::Relaxed) {
                    self.rep_taint = self.rep_taint.min(at);
                }
                return self.draw_score(board);
            }
            if board.halfmove_clock() >= 100 || eval::is_insufficient_material(board) {
                return self.draw_or_mated(board, ply);
            }
            if ply >= MAX_PLY - 2 {
                return if in_check { 0 } else { self.static_eval(board, ply) };
            }
            // mate distance pruning
            alpha = alpha.max(-MATE + ply as i32);
            beta = beta.min(MATE - ply as i32 - 1);
            if alpha >= beta {
                return alpha;
            }
        }

        let excluded = self.stack[ply].excluded;
        let hash = board.hash();
        let tt = if excluded.is_none() { self.tt.probe(hash) } else { None };
        let tt_move = tt.and_then(|e| e.mv).filter(|&m| board.is_legal(m));
        let tt_score = tt.map(|e| score_from_tt(e.score, ply)).unwrap_or(-INF);

        if let Some(e) = tt {
            if !pv_node && !noprune(64) && e.depth >= depth && board.halfmove_clock() < 90 {
                let cut = match e.bound {
                    Bound::Exact => true,
                    Bound::Lower => tt_score >= beta,
                    Bound::Upper => tt_score <= alpha,
                    Bound::None => false,
                };
                if cut {
                    return tt_score;
                }
            }
        }

        // static evaluation (`raw_eval` is what the evaluation says and what the table keeps;
        // `static_eval` has the correction history's adjustment on top)
        let raw_eval;
        let static_eval;
        let mut eval_est;
        if in_check {
            raw_eval = EVAL_NONE;
            static_eval = EVAL_NONE;
            eval_est = -INF;
        } else {
            raw_eval = match tt {
                Some(e) if e.eval != EVAL_NONE => e.eval,
                _ => self.static_eval(board, ply),
            };
            static_eval = self.corrected(board, raw_eval);
            eval_est = static_eval;
            if let Some(e) = tt {
                let use_tt = match e.bound {
                    Bound::Exact => true,
                    Bound::Lower => tt_score > eval_est,
                    Bound::Upper => tt_score < eval_est,
                    Bound::None => false,
                };
                if use_tt && tt_score.abs() < MATE_BOUND {
                    eval_est = tt_score;
                }
            } else if excluded.is_none() {
                self.tt.store(hash, None, 0, raw_eval, -1, Bound::None);
            }
        }
        // Mate threat: a boxed-in king facing mate in one is not pruned on its material lead
        // (reverse futility, null move) and gets one more ply, so long chains of quiet mating
        // threats (Plaskett's Puzzle) are followed to the end. Only checked where it matters:
        // on the principal variation, and where the side to move looks good enough to prune.
        let threatened = !in_check
            && ply > 0
            && (pv_node || eval_est >= beta)
            && self.tal_mode()
            && king_trapped(board, board.side_to_move())
            && mate_threat(board);
        if threatened && (ply as i32) < 2 * self.root_depth {
            depth += 1;
        }
        // mate probe (deep mode): far behind in material, look for a forced mate
        if deep()
            && !root
            && !pv_node_excluded(excluded)
            && ply <= 12
            && depth >= MATE_PROBE_DEPTH.load(Ordering::Relaxed)
            && stm_is_root(board, self.root_color)
            && king_flights(board, !board.side_to_move()) <= 1
            && eval::material_balance(board, board.side_to_move()) <= -MATE_PROBE_DEFICIT.load(Ordering::Relaxed)
        {
            let budget = MATE_PROBE.load(Ordering::Relaxed);
            // each visit probes again with a bigger budget (the prover's table keeps what it
            // learned), so positions the search keeps coming back to get looked at harder
            let visits = {
                let v = self.mate_probed.entry(hash).or_insert(0);
                *v += 1;
                *v
            };
            let budget = budget * visits as i32;
            // the prover never gets more than a share of the search's own effort
            let spent = self.mate.as_ref().map_or(0, |m| m.nodes()).saturating_sub(self.mate_base);
            let allowed = self.nodes * MATE_PROBE_SHARE.load(Ordering::Relaxed) as u64 / 100 + 20_000;
            if budget > 0 && visits <= MATE_PROBE_VISITS && spent < allowed {
                MATE_PROBES.fetch_add(1, Ordering::Relaxed);
                let ms = self.mate.get_or_insert_with(|| Box::new(crate::matesearch::probe_searcher()));
                if let Some((_, n)) = ms.probe_mate(board, 14, budget as u64) {
                    let score = MATE - ply as i32 - (2 * n as i32 - 1);
                    self.tt.store(hash, None, score_to_tt(score, ply), raw_eval, MAX_PLY as i32, Bound::Exact);
                    return score;
                }
            }
        }
        self.stack[ply].eval = static_eval;
        let improving = !in_check
            && ply >= 2
            && self.stack[ply - 2].eval != EVAL_NONE
            && static_eval > self.stack[ply - 2].eval;

        self.killers[ply + 1] = [None; 2];
        self.stack[ply + 1].excluded = None;

        let stm = board.side_to_move();
        let has_pieces = eval::non_pawn_material(board, stm) > 0;
        // In a stalemate box (no king move, frozen pawns, one piece left) that piece is all the
        // side can move, and it cannot be taken: nothing it does loses material, and it may have
        // to find the one square that holds, so none of its moves are pruned or reduced, and
        // it never passes.
        let boxed = deep() && STALEMATE_BOX.load(Ordering::Relaxed) && !in_check && eval::stalemate_boxed(board, stm);
        // A pin for good (see `eval::frozen_pin`): the pinned side has little it can do, so a
        // pass tells nothing about its position (zugzwang decides these), and the side holding
        // the pin wins by quiet moves alone, so none of them are pruned or reduced away.
        let fmode = FROZEN_MODE.load(Ordering::Relaxed);
        let (frozen_stm, frozen_them) = if deep() && fmode != 0 && board.pieces(Piece::Queen).is_empty() {
            (eval::frozen_pin(board, stm).is_some(), eval::frozen_pin(board, !stm).is_some())
        } else {
            (false, false)
        };
        let binder = frozen_them && fmode & 2 != 0;

        if !pv_node && !in_check && excluded.is_none() && !threatened {
            // reverse futility pruning
            if !noprune(1) && !(frozen_stm && fmode & 4 != 0) && depth <= 8 && eval_est.abs() < MATE_BOUND && eval_est - (80 * depth - 60 * improving as i32) >= beta {
                return eval_est;
            }
            // razoring
            if !noprune(2) && depth <= 3 && has_pieces && eval_est + 200 + 150 * depth <= alpha
                && !(net_always() && king_trapped(board, !stm))
            {
                let q = self.qsearch(board, alpha, alpha + 1, ply, 0);
                if q <= alpha {
                    return q;
                }
            }
            // null move pruning
            if !noprune(4) && depth >= 3
                && eval_est >= beta
                && static_eval >= beta - 20 * depth + 100
                && has_pieces
                && ply >= 1
                && self.stack[ply - 1].mv.is_some()
                && beta.abs() < MATE_BOUND
                && !(self.tal_mode() && king_trapped(board, stm))
                && !boxed
                && !(frozen_stm && fmode & 1 != 0)
                && !(deep() && ZUGZWANG_GUARD.load(Ordering::Relaxed) && lone_piece(board, stm))
                && (ply >= self.nmp_min_ply || stm != self.nmp_color)
            {
                if let Some(nb) = board.null_move() {
                    let r = 3 + depth / 3 + ((eval_est - beta) / 200).min(3);
                    self.stack[ply].mv = None;
                    self.stack[ply].cont = NO_CONT;
                    self.hashes.push(hash);
                    if self.nnue && self.acc_key[ply] == hash {
                        let (lo, hi) = self.acc.split_at_mut(ply + 1);
                        hi[0].v = lo[ply].v;
                        self.acc_key[ply + 1] = nb.hash();
                    }
                    let s = -self.search(&nb, depth - r, -beta, -beta + 1, ply + 1, !cut_node);
                    self.hashes.pop();
                    if self.stop.load(Ordering::Relaxed) {
                        return 0;
                    }
                    if s >= beta {
                        let s = if s >= MATE_BOUND { beta } else { s };
                        let nv = NULL_VERIFY.load(Ordering::Relaxed) as u32;
                        let few = (board.colors(stm) & !board.pieces(Piece::Pawn) & !board.pieces(Piece::King)).len() <= nv;
                        if nv == 0 || !few || depth < NULL_VERIFY_DEPTH.load(Ordering::Relaxed) || self.nmp_min_ply > 0 {
                            return s;
                        }
                        // verify: the same reduced depth, but this side may not pass again for a while
                        self.nmp_min_ply = ply + (3 * (depth - r).max(1) / 4) as usize;
                        self.nmp_color = stm;
                        let v = self.search(board, depth - r, beta - 1, beta, ply, false);
                        self.nmp_min_ply = 0;
                        if self.stop.load(Ordering::Relaxed) {
                            return 0;
                        }
                        if v >= beta {
                            return s;
                        }
                    }
                }
            }
        }

        // internal iterative reduction
        if depth >= 4 && tt_move.is_none() && excluded.is_none() && (pv_node || cut_node) {
            depth -= 1;
        }

        let mut list = MoveList::new();
        board.generate_moves(|mvs| {
            for m in mvs {
                list.push(m);
            }
            false
        });
        if list.len == 0 {
            return if in_check { -MATE + ply as i32 } else { self.draw_score(board) };
        }
        // The table's move goes first, and often it is the only one searched: the others are
        // scored once it has failed to cut.
        let mut scored = !tt_move.is_some_and(|m| list.to_front(m));
        if scored {
            self.score_moves(board, &mut list, 0, tt_move, ply);
        }

        let them = !stm;
        let ezone = eval::king_zone(board, them);
        let occ = board.occupied().0;
        let lmp_limit = (3 + depth * depth) / if improving { 1 } else { 2 };
        // Sacrifice appetite: full at the root, 60% on the engine's next move, so it also
        // steers towards positions where a sacrifice will be available.
        // A boxed side offers nothing: its one piece cannot be taken (taking it is stalemate),
        // so a move that "hangs" it next to the enemy king is no sacrifice. Rewarding those
        // moves made a lost-looking shuffle look like an attack, and those values were kept in
        // the hash table and came back elsewhere in the tree.
        let sac_bonus = if boxed {
            0
        } else if root {
            self.sac.bonus
        } else if ply == 2 && stm == self.root_color {
            if self.root_sac { self.sac.bonus.max(self.sac.chain) } else { self.sac.bonus }
        } else if ply == 4 && stm == self.root_color {
            self.sac.bonus / 2
        } else {
            0
        };

        let mut best_score = -INF;
        let mut best_move: Option<Move> = None;
        let mut move_count = 0usize;
        let mut quiets: [Move; 64] = [Move { from: Square::A1, to: Square::A1, promotion: None }; 64];
        let mut nquiets = 0usize;
        let mut captures: [Move; 32] = [Move { from: Square::A1, to: Square::A1, promotion: None }; 32];
        let mut ncaptures = 0usize;
        let mut skip_quiets = false;
        let orig_alpha = alpha;
        let tal = self.tal_mode();
        let mate_net = net_always() || tal;
        let mut sac_researches = 0;
        let mut draw_researches = 0;
        let draw_here = self.draw_score(board);
        let dm = DRAWISH.load(Ordering::Relaxed);
        let drawish = |b: i32| if dm == 0 { b == draw_here } else { b > -INF && (b - draw_here).abs() <= dm };
        // only in endgames, where "no progress" is the danger (in the middlegame a draw on
        // the board is a perpetual, and the other moves are searched well enough)
        let draw_escape = if pv_node
            && depth >= 10
            && board.pieces(Piece::Queen).is_empty()
            && eval::non_pawn_material(board, Color::White) <= DRAW_ESC_NPM.load(Ordering::Relaxed)
            && eval::non_pawn_material(board, Color::Black) <= DRAW_ESC_NPM.load(Ordering::Relaxed)
        {
            if deep() { DRAW_ESCAPE.load(Ordering::Relaxed) } else { 0 }
        } else if root && depth >= 10 && deep() {
            // at the root a draw is never taken without a real look at the alternatives:
            // a quiet winning try (Amann's Qd8!) is otherwise only seen through reductions
            ROOT_DRAW_ESCAPE.load(Ordering::Relaxed)
        } else {
            0
        };
        let mut enemy_net: Option<bool> = None;
        // Long thinks: the static verdict says the side to move is far above the window, and
        // yet this node is still looking for a move (no null-move or first-move cutoff). That
        // is what a zugzwang battle looks like from inside (Smyslov's 1.f6!!: a rook tied up
        // for twenty moves while both sides count pawn tempi); it only applies in endgames
        // without queens, with at most a rook and a minor piece a side, and for a side that
        // is not ahead in material (its lead is a bind, not a count; otherwise such nodes are
        // tactics, and plentiful). The later moves are then not
        // reduced or pruned: a reduced look refutes the one winning tempo move with a bound
        // left in the table by a shallower search, at every depth, for as long as it is reduced.
        let disagree = {
            let margin = DISAGREE_MARGIN.load(Ordering::Relaxed);
            margin > 0
                && deep()
                && !root
                && !in_check
                && static_eval != EVAL_NONE
                && static_eval >= alpha + margin
                && board.pieces(Piece::Queen).is_empty()
                && eval::non_pawn_material(board, Color::White) <= 850
                && eval::non_pawn_material(board, Color::Black) <= 850
                && eval::material_balance(board, stm) <= 0
        };

        let root_filter: Vec<Move> = if !root {
            Vec::new()
        } else if !self.root_only.is_empty() {
            self.root_only.clone()
        } else {
            ROOT_FILTER.lock().unwrap().clone()
        };
        let mut next = 0;
        let mut overlooked = false;
        while next < list.len {
            let i = next;
            next += 1;
            let m = if i == 0 && !scored {
                list.moves[0]
            } else {
                if !scored {
                    self.score_moves(board, &mut list, 1, tt_move, ply);
                    scored = true;
                }
                list.pick(i)
            };
            if Some(m) == excluded {
                continue;
            }
            if !root_filter.is_empty() && !root_filter.contains(&m) {
                continue;
            }
            let capture = is_capture(board, m);
            let quiet = !capture && m.promotion.is_none();
            if quiet && skip_quiets {
                continue;
            }
            if self.blind != 0 && !root && !in_check && self.overlooks(board, m, ply) {
                overlooked = true;
                continue;
            }
            let piece = board.piece_on(m.from).unwrap();

            // Quiet moves (most of which get pruned) are judged without playing them: the
            // board copy is only made for moves that are actually searched.
            let simple_quiet = quiet && !(piece == Piece::King && board.colors(stm).has(m.to));
            let mut child_slot: Option<Board> = None;
            let (gives_check, child_occ) = if simple_quiet {
                let child_occ = (occ & !m.from.bitboard().0) | m.to.bitboard().0;
                (quiet_gives_check(board, m, piece, child_occ), child_occ)
            } else {
                let mut c = board.clone();
                c.play_unchecked(m);
                let gc = !c.checkers().is_empty();
                let o = c.occupied().0;
                child_slot = Some(c);
                (gc, o)
            };
            let attacks_zone = quiet
                && piece != Piece::King
                && piece_attacks(piece, stm, m.to, child_occ) & ezone != 0
                && piece_attacks(piece, stm, m.from, occ) & ezone == 0;

            move_count += 1;
            let hist = if quiet { self.quiet_score(board, m, ply) } else { 0 };

            // ---- pruning at shallow depth ----
            if !noprune(8) && !root && best_score > -MATE_BOUND && has_pieces && !boxed && !binder && !disagree {
                let lmr_d = (depth - 1 - self.lmr[depth.min(63) as usize][move_count.min(63)]).max(0);
                if quiet && !gives_check {
                    let lmp = move_count as i32 > lmp_limit && !attacks_zone;
                    let futile = !in_check && lmr_d <= 7 && eval_est + 100 + 90 * lmr_d + hist / 128 <= alpha;
                    // in a mating net, quiet moves may be mating threats: keep them
                    if (lmp || futile) && !(mate_net && *enemy_net.get_or_insert_with(|| king_trapped(board, them))) {
                        if lmp {
                            skip_quiets = true;
                            // none of the quiet moves left is looked at again
                            list.retain_from(next, |x| x.promotion.is_some() || is_capture(board, x));
                        }
                        continue;
                    }
                    let threshold = if attacks_zone { -60 * depth * depth } else { -25 * lmr_d * lmr_d };
                    if !see_ge(board, m, threshold) && !(tal && *enemy_net.get_or_insert_with(|| king_trapped(board, them))) {
                        continue;
                    }
                } else if depth <= 8 {
                    let threshold = if gives_check {
                        if stm == self.root_color { -200 * depth } else { -120 * depth }
                    } else {
                        -90 * depth
                    };
                    if !see_ge(board, m, threshold) {
                        continue;
                    }
                }
            }

            let child = match child_slot {
                Some(c) => c,
                None => {
                    let mut c = board.clone();
                    c.play_unchecked(m);
                    debug_assert_eq!(gives_check, !c.checkers().is_empty(), "quiet_gives_check {:?}", m);
                    c
                }
            };

            self.tt.prefetch(child.hash());

            // ---- extensions ----
            let mut ext = 0;
            if !noprune(32) && !root
                && depth >= 8
                && Some(m) == tt_move
                && excluded.is_none()
                && (ply as i32) < 2 * self.root_depth
            {
                if let Some(e) = tt {
                    if e.depth >= depth - 3 && matches!(e.bound, Bound::Lower | Bound::Exact) && tt_score.abs() < MATE_BOUND {
                        let s_beta = tt_score - 2 * depth;
                        self.stack[ply].excluded = Some(m);
                        let s = self.search(board, (depth - 1) / 2, s_beta - 1, s_beta, ply, cut_node);
                        self.stack[ply].excluded = None;
                        if self.stop.load(Ordering::Relaxed) {
                            return 0;
                        }
                        if s < s_beta {
                            ext = 1;
                        } else if s_beta >= beta {
                            return s_beta;
                        } else if tt_score >= beta {
                            ext = -1;
                        }
                    }
                }
            }

            // sacrifice extension: a material-losing move aimed at the enemy king is
            // verified one ply deeper instead of being dismissed (checks are already extended)
            if ext == 0
                && !gives_check
                && depth >= 4
                && (ply as i32) < self.root_depth
                && ((quiet && attacks_zone) || (capture && ezone & m.to.bitboard().0 != 0))
                && !see_ge(board, m, -100)
            {
                ext = 1;
            }
            let new_depth = depth - 1 + ext;
            self.push_acc(board, m, &child, ply);
            self.stack[ply].mv = Some(m);
            self.stack[ply].cont = pc12(stm, piece) * 64 + m.to as usize;
            self.hashes.push(hash);

            // Sacrifice appetite (root only): a move aimed at the enemy king (a check,
            // landing in the king zone, or attacking it) that gives up material is judged
            // `sb` centipawns better than it is. The search window is shifted for that
            // move so alpha-beta stays exact, and the bonus is only granted if the line
            // is not clearly bad for us.
            let sb = if sac_bonus > 0
                && (gives_check
                    || ezone & m.to.bitboard().0 != 0
                    || (piece != Piece::King
                        && piece_attacks(piece, stm, m.to, child.occupied().0) & ezone != 0))
                // a piece for two pawns (Morphy's Nxb5!) or more: a single pawn is not a sacrifice
                && !see_ge(board, m, -110)
            {
                if SAC_NEEDS_ATTACK.load(Ordering::Relaxed) {
                    // Scale the bonus by how much attack the sacrifice brings: a sacrifice with
                    // several pieces aimed at the king is a real attack, a lone piece is a spite sac.
                    let units = attack_units(&child, stm, ezone) as i32;
                    let full = self.sac.units;
                    if units >= full {
                        sac_bonus
                    } else if units == full - 1 {
                        sac_bonus * 3 / 5
                    } else {
                        sac_bonus / 4
                    }
                } else {
                    sac_bonus
                }
            } else if sac_bonus > 0
                && piece == Piece::Rook
                && matches!(board.piece_on(m.to), Some(Piece::Knight) | Some(Piece::Bishop))
                && !see_ge(board, m, -90)
            {
                // exchange sacrifice (Rxf6!, Rxc3!): a rook for a minor piece to wreck the
                // pawns or open lines, even when it isn't aimed straight at the king
                sac_bonus
            } else if root
                && sac_bonus > 0
                && deep()
                && HANG_SACS.load(Ordering::Relaxed)
                && piece != Piece::King
                && hangs_material(&child) >= 400
            {
                // a rook or the queen deliberately left to be taken (Fischer's 17...Be6!!): at a
                // long think this is a sacrifice wherever it is aimed, at half the bonus
                sac_bonus / 2
            } else if root && sac_bonus > 0 && TAL_SACS.load(Ordering::Relaxed) && leaves_material(&child) {
                // Tal's kind of sacrifice: the moved piece is safe, but something else is left
                // hanging (a piece, the exchange, two pawns) for the attack
                let units = attack_units(&child, stm, ezone) as i32;
                let full = self.sac.units;
                if units >= full {
                    sac_bonus * 3 / 4
                } else if units == full - 1 {
                    sac_bonus * 2 / 5
                } else {
                    sac_bonus / 6
                }
            } else if sac_bonus > 0 && self.sac.any && piece != Piece::King && !see_ge(board, m, -150) {
                // under sacrifice pressure, any real material sacrifice counts (at a discount,
                // in full when the game is won anyway and the line stays won)
                if self.sac.win { sac_bonus } else { sac_bonus / 2 }
            } else if root && sac_bonus > 0 && (gives_check || attacks_zone || capture) {
                12 // forcing tie-break: among near-equal moves prefer the forcing one
            } else {
                0
            };
            // verify sacrifice candidates at the root one ply deeper before trusting them
            let new_depth = if root && sb > 12 && SAC_VERIFY.load(Ordering::Relaxed) { new_depth + 1 } else { new_depth };
            if root {
                self.root_sac = sb > 12;
            }
            let (wa, wb) = (alpha - sb, beta - sb); // search window for this move
            let mut score;
            let full_sac = root && (sb > 12 || (tal && gives_check)) && SAC_FULL_DEPTH.load(Ordering::Relaxed) && deep();
            // at the root, when the best so far is a draw, every alternative gets its full depth:
            // a quiet winning try is invisible through reductions (Amann's Qd8!)
            // the same when the best so far is clearly bad: hidden resources (a sacrifice into a
            // stalemate fortress) are what a worse position needs
            let no_draw_lmr = root
                && deep()
                && depth >= 10
                && ROOT_DRAW_ESCAPE.load(Ordering::Relaxed) > 0
                && (drawish(best_score) || (best_score > -INF && best_score <= -ROOT_FULL_BELOW.load(Ordering::Relaxed)));
            if !noprune(16) && depth >= 3 && move_count > 1 + root as usize && (quiet || !see_ge(board, m, 0)) && !full_sac && !no_draw_lmr && !boxed && !binder && !disagree {
                let mut r = self.lmr[depth.min(63) as usize][move_count.min(63)];
                if !improving {
                    r += 1;
                }
                if cut_node {
                    r += 1;
                }
                if pv_node {
                    r -= 1;
                }
                if gives_check {
                    r -= 1;
                }
                if quiet {
                    if Some(m) == self.killers[ply][0] || Some(m) == self.killers[ply][1] {
                        r -= 1;
                    }
                    r -= hist / 8000;
                    if attacks_zone {
                        r -= 1;
                    }
                    if enemy_net == Some(true) {
                        r -= 1;
                    }
                } else if capture && ezone & m.to.bitboard().0 != 0 && ZONE_SAC_LMR.load(Ordering::Relaxed) {
                    // a capture next to the king that gives material back (Rxh7!) is a
                    // sacrifice to rip the king open, not a bad trade: barely reduce it
                    r -= 2;
                }
                let egl = EG_LMR.load(Ordering::Relaxed);
                if egl > 0 && minor_ending(board) {
                    r -= egl;
                }
                let d = (new_depth - r).clamp(1, new_depth.max(1));
                score = -self.search(&child, d, -wa - 1, -wa, ply + 1, true);
                if score > wa && d < new_depth {
                    score = -self.search(&child, new_depth, -wa - 1, -wa, ply + 1, !cut_node);
                }
            } else if !pv_node || move_count > 1 {
                score = -self.search(&child, new_depth, -wa - 1, -wa, ply + 1, !cut_node);
            } else {
                score = -INF;
            }
            if pv_node && (move_count == 1 || score > wa) {
                score = -self.search(&child, new_depth, -wb, -wa, ply + 1, false);
            } else if (root || (pv_node && (ply as i32) <= SAC_PV_PLY.load(Ordering::Relaxed) && stm == self.root_color))
                && move_count > 1
                && depth >= 12
                && sac_researches < if no_draw_lmr { ROOT_RESEARCH_MAX.load(Ordering::Relaxed) } else { 1 }
                && tal
                && SAC_PV.load(Ordering::Relaxed)
                && (gives_check || sb > 12 || (no_draw_lmr && !see_ge(board, m, -150)))
                && score > wa - 1000
                && leaves_material(&child)
            {
                sac_researches += 1;
                if root && std::env::var("AGGRO_DBG").is_ok() {
                    eprintln!("dbg d{} research {} (null-window {} vs alpha {})", depth, m, score, wa);
                }
                // Tal's rule: a sacrifice at the root gets a real look. A null-window search
                // prunes the quiet, long-term follow-ups a sacrifice relies on, so a sacrificing
                // move that failed low is searched again as a principal variation.
                // with an open lower bound: a narrow window here decides what gets pruned below
                score = -self.search(&child, new_depth, -wb, INF, ply + 1, false);
                if root && std::env::var("AGGRO_DBG").is_ok() {
                    eprintln!("dbg d{} research {} -> {} (window up to {})", depth, m, score, wb);
                }
            } else if pv_node
                && move_count > 1
                && depth >= 10
                && draw_researches < draw_escape
                && stm == self.root_color
                && drawish(best_score)
                && score > best_score - if root { 1000 } else { 300 }
                && !self.stop.load(Ordering::Relaxed)
            {
                draw_researches += 1;
                score = -self.search(&child, new_depth, -wb, INF, ply + 1, false);
            }
            // The bonuses for the sacrifices still to come in this line are no part of its worth:
            // without this a line could sit two bonuses below the floor and still be paid for.
            let later = if pv_node && score > wa && LINE_WORTH.load(Ordering::Relaxed) { self.pv_sb[ply + 1] } else { 0 };
            let mut sb_added = 0;
            if sb != 0 && score >= wb && score < self.sac.floor && deep() && !self.stop.load(Ordering::Relaxed) {
                // The shifted window failed high, but below the floor the bonus does not apply:
                // the score is only a bound, so it must not be used as the move's value. Search
                // the move again with the true window.
                score = -self.search(&child, new_depth, -beta, -alpha, ply + 1, false);
            } else if sb != 0 && score - later >= self.sac.floor && score.abs() < MATE_BOUND {
                score += sb;
                sb_added = sb;
            }
            self.hashes.pop();

            if self.stop.load(Ordering::Relaxed) {
                return 0;
            }
            if root && DBG_ROOT.load(Ordering::Relaxed) {
                eprintln!("dbgroot d{} {} score {} window [{}, {}] best {} nodes {}", depth, m, score, alpha, beta, best_score, self.nodes);
                if std::env::var("AGGRO_DBGPV").map_or(false, |v| v == format!("{}", m)) {
                    let pv: Vec<String> = (1..self.pv_len[1]).filter_map(|i| self.pv[1][i]).map(|x| format!("{}", x)).collect();
                    eprintln!("dbgpv {}", pv.join(" "));
                }
            }

            if self.trace_ply == Some(ply) {
                eprintln!("trace    {} -> {} (alpha {} best {}) nodes {}", m, score, alpha, best_score, self.nodes);
            }
            if score > best_score {
                best_score = score;
                if score > alpha {
                    best_move = Some(m);
                    if root {
                        self.root_best_sb = sb_added + if LINE_WORTH.load(Ordering::Relaxed) && pv_node { self.pv_sb[ply + 1] } else { 0 };
                        self.root_partial = Some((m, score));
                    }
                    if pv_node {
                        self.update_pv(ply, m);
                        self.pv_sb[ply] = sb_added + self.pv_sb[ply + 1];
                    }
                    if score >= beta {
                        break;
                    }
                    alpha = score;
                }
            }

            // moves that did not cause a cutoff get a history malus later
            if quiet && nquiets < 63 {
                quiets[nquiets] = m;
                nquiets += 1;
            } else if capture && ncaptures < 31 {
                captures[ncaptures] = m;
                ncaptures += 1;
            }
        }

        if move_count == 0 && overlooked {
            return if static_eval != EVAL_NONE { static_eval } else { alpha };
        }
        if move_count == 0 {
            // only the excluded move was legal (singular search)
            return if excluded.is_some() { alpha } else if in_check { -MATE + ply as i32 } else { self.draw_score(board) };
        }

        if let Some(bm) = best_move {
            if best_score >= beta {
                if !is_capture(board, bm) && bm.promotion.is_none() {
                    if nquiets < 64 {
                        quiets[nquiets] = bm;
                        nquiets += 1;
                    }
                    self.update_quiet_stats(board, bm, &quiets[..nquiets], depth, ply);
                    self.update_capture_stats(board, None, &captures[..ncaptures], depth);
                } else {
                    if ncaptures < 32 && is_capture(board, bm) {
                        captures[ncaptures] = bm;
                        ncaptures += 1;
                    }
                    self.update_capture_stats(board, Some(bm), &captures[..ncaptures], depth);
                }
            }
        }

        // A value that hangs on a repetition with a position above this node is true on this
        // path only, so it is not kept: kept, a draw found by shuffling back to an earlier
        // position is handed to every other path that reaches this position, at whatever depth
        // the shuffle was "searched" to, and progress that needs real depth is never looked for.
        if excluded.is_none() && self.rep_taint >= ply {
            let bound = if best_score >= beta {
                Bound::Lower
            } else if pv_node && best_score > orig_alpha {
                Bound::Exact
            } else {
                Bound::Upper
            };
            self.tt.store(hash, best_move, score_to_tt(best_score, ply), raw_eval, depth, bound);
            // correction history: where the search's verdict differs from the static one in a
            // quiet position, positions with the same pawns are likely off the same way
            if CORR_HIST.load(Ordering::Relaxed) > 0
                && !deep()
                && !in_check
                && raw_eval != EVAL_NONE
                && best_score.abs() < MATE_BOUND
                && best_move.map_or(true, |m| !is_capture(board, m) && m.promotion.is_none())
                && !(bound == Bound::Lower && best_score <= static_eval)
                && !(bound == Bound::Upper && best_score >= static_eval)
            {
                self.update_correction(board, depth, best_score - static_eval);
            }
        }
        best_score
    }

    pub fn qsearch(&mut self, board: &Board, mut alpha: i32, beta: i32, ply: usize, qply: usize) -> i32 {
        if ply <= MAX_PLY {
            self.pv_len[ply] = ply;
        self.pv_sb[ply] = 0;
        }
        self.nodes += 1;
        self.check_time();
        if self.stop.load(Ordering::Relaxed) {
            return 0;
        }
        if ply > self.seldepth {
            self.seldepth = ply;
        }
        let in_check = !board.checkers().is_empty();
        if ply >= MAX_PLY - 2 {
            return if in_check { 0 } else { self.static_eval(board, ply) };
        }
        self.ensure_acc(board, ply);
        if eval::is_insufficient_material(board) {
            return self.draw_or_mated(board, ply);
        }

        let hash = board.hash();
        let tt = self.tt.probe(hash);
        if let Some(e) = tt {
            let s = score_from_tt(e.score, ply);
            let cut = match e.bound {
                Bound::Exact => true,
                Bound::Lower => s >= beta,
                Bound::Upper => s <= alpha,
                Bound::None => false,
            };
            if cut && e.bound != Bound::None {
                return s;
            }
        }

        let stm = board.side_to_move();
        // Stalemate is invisible to a captures-only search; check it when it is plausible.
        if !in_check && eval::non_pawn_material(board, stm) == 0 {
            let mut any = false;
            board.generate_moves(|mvs| {
                any = !mvs.is_empty();
                any
            });
            if !any {
                return self.draw_score(board);
            }
        }
        let mut best_score;
        let raw_eval;
        let static_eval;
        if in_check {
            best_score = -MATE + ply as i32;
            raw_eval = EVAL_NONE;
            static_eval = EVAL_NONE;
        } else {
            raw_eval = match tt {
                Some(e) if e.eval != EVAL_NONE => e.eval,
                _ => self.static_eval(board, ply),
            };
            static_eval = self.corrected(board, raw_eval);
            best_score = static_eval;
            if let Some(e) = tt {
                let s = score_from_tt(e.score, ply);
                let better = match e.bound {
                    Bound::Exact => true,
                    Bound::Lower => s > best_score,
                    Bound::Upper => s < best_score,
                    Bound::None => false,
                };
                if better && s.abs() < MATE_BOUND {
                    best_score = s;
                }
            }
            if best_score >= beta {
                return best_score;
            }
            if best_score > alpha {
                alpha = best_score;
            }
        }

        // generate moves
        let mut list = MoveList::new();
        let them = !stm;
        let enemy = board.colors(them).0;
        let promo_rank = match stm {
            Color::White => 0xFF00_0000_0000_0000u64,
            Color::Black => 0xFFu64,
        };
        let ep = board.en_passant().map(|f| {
            let r = if stm == Color::White { cozy_chess::Rank::Sixth } else { cozy_chess::Rank::Third };
            Square::new(f, r).bitboard().0
        }).unwrap_or(0);
        let want_checks = !in_check && qply == 0;
        let (knight_chk, bishop_chk, rook_chk, pawn_chk) = if want_checks {
            let ek = board.king(them);
            let occ = BitBoard(board.occupied().0);
            (
                cozy_chess::get_knight_moves(ek).0,
                cozy_chess::get_bishop_moves(ek, occ).0,
                cozy_chess::get_rook_moves(ek, occ).0,
                eval::pawn_attacks(ek.bitboard().0, them),
            )
        } else {
            (0, 0, 0, 0)
        };
        board.generate_moves(|mut mvs| {
            if !in_check {
                let mut mask = enemy;
                if mvs.piece == Piece::Pawn {
                    mask |= promo_rank | ep;
                }
                if want_checks {
                    mask |= match mvs.piece {
                        Piece::Pawn => pawn_chk,
                        Piece::Knight => knight_chk,
                        Piece::Bishop => bishop_chk,
                        Piece::Rook => rook_chk,
                        Piece::Queen => bishop_chk | rook_chk,
                        Piece::King => 0,
                    };
                }
                mvs.to &= BitBoard(mask);
            }
            for m in mvs {
                list.push(m);
            }
            false
        });

        // order: captures by MVV-LVA, then checks
        for i in 0..list.len {
            let m = list.moves[i];
            list.scores[i] = if is_capture(board, m) {
                let v = captured_piece(board, m);
                let a = board.piece_on(m.from).unwrap();
                100_000 + SEE_VALUE[v as usize] * 10 - SEE_VALUE[a as usize] / 10
            } else if m.promotion == Some(Piece::Queen) {
                90_000
            } else if in_check {
                self.quiet_score(board, m, ply)
            } else {
                0
            };
        }

        let mut best_move = None;
        let mut legal = 0;
        for i in 0..list.len {
            let m = list.pick(i);
            legal += 1;
            if self.blind != 0 && !in_check && self.overlooks(board, m, ply) {
                continue;
            }
            if !in_check {
                let capture = is_capture(board, m);
                if let Some(p) = m.promotion {
                    if p != Piece::Queen {
                        continue;
                    }
                }
                if capture {
                    // delta pruning
                    let gain = SEE_VALUE[captured_piece(board, m) as usize];
                    if m.promotion.is_none() && static_eval + gain + 200 <= alpha {
                        continue;
                    }
                }
                if !see_ge(board, m, 0) {
                    continue;
                }
            }
            let mut child = board.clone();
            child.play_unchecked(m);
            if !in_check && !is_capture(board, m) && m.promotion.is_none() && child.checkers().is_empty() {
                continue; // not actually a check (should not happen often)
            }
            self.tt.prefetch(child.hash());
            self.push_acc(board, m, &child, ply);
            self.stack[ply].mv = Some(m);
            self.stack[ply].cont = pc12(stm, board.piece_on(m.from).unwrap()) * 64 + m.to as usize;
            let score = -self.qsearch(&child, -beta, -alpha, ply + 1, qply + 1);
            if self.stop.load(Ordering::Relaxed) {
                return 0;
            }
            if score > best_score {
                best_score = score;
                if score > alpha {
                    best_move = Some(m);
                    if score >= beta {
                        break;
                    }
                    alpha = score;
                }
            }
        }
        if in_check && legal == 0 {
            return -MATE + ply as i32;
        }

        let bound = if best_score >= beta { Bound::Lower } else { Bound::Upper };
        self.tt.store(hash, best_move, score_to_tt(best_score, ply), raw_eval, 0, bound);
        best_score
    }

    #[inline]
    fn tal_mode(&self) -> bool {
        match self.own_tal {
            Some(t) => t,
            None => tal_mode(),
        }
    }

    fn root_pv(&self) -> Vec<Move> {
        (0..self.pv_len[0]).filter_map(|i| self.pv[0][i]).collect()
    }
}

// ---------------------------------------------------------------------------
// Tal's forcing lines
// ---------------------------------------------------------------------------

/// Priming: in deep mode, when the position looks bad, our checks are followed a few plies
/// down their main lines, and positions there with a big checking sacrifice on (Plaskett's
/// 3.Bc2+!! after 1.Nf6+ Kg7 2.Nh5+ Kg6) are searched first as positions of their own. The
/// results go into the shared hash table, so the main search then knows what those lines
/// are worth. Inside the main search such a position is only ever a side line, searched with
/// a window set elsewhere and too little depth for a sacrifice whose point is 25 plies away.
pub static PRIME: AtomicBool = AtomicBool::new(true);
pub static LOOK_PRIME: AtomicBool = AtomicBool::new(true);
pub static LOOK_PRIME_PCT: AtomicI32 = AtomicI32::new(50);
pub static PRIME_PCT: AtomicI32 = AtomicI32::new(35);

fn sub_search(tt: &Arc<TranspositionTable>, board: &Board, hist: &[u64], sac: SacParams, budget: Duration, root_only: Vec<Move>, max_depth: i32) -> Option<(i32, i32, Vec<Move>)> {
    sub_search_ex(tt, board, hist, sac, budget, root_only, max_depth, false)
}

/// `own_tal`: the search keeps its Tal mode to itself (for searches that run side by side).
#[allow(clippy::too_many_arguments)]
fn sub_search_ex(tt: &Arc<TranspositionTable>, board: &Board, hist: &[u64], sac: SacParams, budget: Duration, root_only: Vec<Move>, max_depth: i32, own_tal: bool) -> Option<(i32, i32, Vec<Move>)> {
    if budget < Duration::from_millis(10) {
        return None;
    }
    let stop = Arc::new(AtomicBool::new(false));
    let mut t = Searcher::new(Arc::clone(tt), Arc::clone(&stop), Arc::new(AtomicU64::new(0)), true);
    t.parent_stop = parent_stop();
    t.sac = sac;
    t.hashes = hist.to_vec();
    t.root_color = board.side_to_move();
    t.start = Instant::now();
    t.hard_limit = Some(budget);
    t.root_only = root_only;
    let mut sc = 0;
    let mut last = None;
    if own_tal {
        t.own_tal = Some(false);
    }
    for depth in 1..=max_depth {
        t.root_depth = depth;
        let tal = MATE_NET.load(Ordering::Relaxed) && depth > 8 && sc < TAL_MODE_BELOW.load(Ordering::Relaxed);
        if own_tal {
            t.own_tal = Some(tal);
        } else {
            TAL_MODE.store(tal, Ordering::Relaxed);
        }
        sc = aspiration(&mut t, board, depth, sc);
        if stop.load(Ordering::Relaxed) {
            break;
        }
        last = Some((sc, depth, t.root_pv()));
        if sc.abs() >= MATE_BOUND || (depth >= 14 && sc >= SUB_GOAL.with(|g| g.get())) {
            break;
        }
    }
    if !own_tal {
        TAL_MODE.store(false, Ordering::Relaxed);
    }
    last
}

/// Runs `job(i)` for every i in 0..n on `threads` threads (this one included), each thread
/// taking the next index when it is free. The results come back in index order. The other
/// threads see the same GUI stop as this one.
/// Starts a search thread with the deep-recursion stack. When the system will not give
/// another thread (a memory limit, a 32-bit address space: each thread reserves 64 MB of stack)
/// this returns None and the caller goes on with the threads it has. It used to `expect`, and
/// with panic = "abort" one helper the system refused ended the whole engine mid-game.
///
/// AGGRO_TEST_SPAWN_LIMIT=n (a test hook) refuses every thread after the first n, so the tests
/// can check this path; a real refusal (ulimit -v) also exhausts the heap at random.
pub fn spawn_search_thread<F: FnOnce() + Send + 'static>(f: F) -> Option<std::thread::JoinHandle<()>> {
    static WARNED: AtomicBool = AtomicBool::new(false);
    static SPAWNED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    static LIMIT: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let limit = *LIMIT.get_or_init(|| std::env::var("AGGRO_TEST_SPAWN_LIMIT").ok().and_then(|v| v.parse().ok()).unwrap_or(usize::MAX));
    let spawned = if SPAWNED.fetch_add(1, Ordering::Relaxed) >= limit {
        Err(std::io::Error::other("refused by AGGRO_TEST_SPAWN_LIMIT"))
    } else {
        std::thread::Builder::new().stack_size(64 * 1024 * 1024).spawn(f)
    };
    match spawned {
        Ok(h) => Some(h),
        Err(e) => {
            if !WARNED.swap(true, Ordering::Relaxed) {
                out!("info string could not start another search thread ({}), searching with fewer", e);
            }
            None
        }
    }
}

fn run_parallel<T: Send + 'static>(n: usize, threads: usize, job: Arc<dyn Fn(usize) -> T + Send + Sync>) -> Vec<Option<T>> {
    let results: Arc<Mutex<Vec<Option<T>>>> = Arc::new(Mutex::new((0..n).map(|_| None).collect()));
    let cursor = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let ps = parent_stop();
    let work = {
        let results = Arc::clone(&results);
        let cursor = Arc::clone(&cursor);
        move || loop {
            let i = cursor.fetch_add(1, Ordering::Relaxed);
            if i >= n {
                break;
            }
            let r = job(i);
            results.lock().unwrap()[i] = Some(r);
        }
    };
    let work = Arc::new(work);
    let mut handles = Vec::new();
    for _ in 1..threads.min(n).max(1) {
        let w = Arc::clone(&work);
        let ps = ps.clone();
        let Some(handle) = spawn_search_thread(move || {
            PARENT_STOP.with(|p| *p.borrow_mut() = ps);
            w();
        }) else {
            break;
        };
        handles.push(handle);
    }
    work();
    for h in handles {
        let _ = h.join();
    }
    let mut r = results.lock().unwrap();
    std::mem::take(&mut *r)
}

/// One move of the rescue look: a search of `c` alone with a fresh table and searcher, so
/// every move gets the same clean look (judged against each other, not against the main
/// search's crowded tree).
fn rescue_one(s: &mut Searcher, _stop: &Arc<AtomicBool>, board: &Board, c: Move, budget: Duration, _start: Instant) -> Option<(i32, i32, Vec<Move>)> {
    if budget < Duration::from_millis(5) {
        return None;
    }
    let tt = Arc::new(TranspositionTable::new(RESCUE_TT_MB.load(Ordering::Relaxed).clamp(1, 1024) as usize));
    sub_search(&tt, board, &s.hashes, s.sac, budget, vec![c], MAX_PLY as i32 - 8)
}

thread_local! {
    /// A sub search stops early once its score reaches this (from depth 14 on).
    static SUB_GOAL: std::cell::Cell<i32> = const { std::cell::Cell::new(i32::MAX) };
    /// The stop flag of the search running on this thread (set by search_position), so the
    /// separate searches it starts (forcing lines, Tal's look, rescue look) stop with it.
    static PARENT_STOP: std::cell::RefCell<Option<Arc<AtomicBool>>> = std::cell::RefCell::new(None);
}

fn parent_stop() -> Option<Arc<AtomicBool>> {
    PARENT_STOP.with(|p| p.borrow().clone())
}

/// Forcing lines are not followed when the quick score is at least this.
pub static QUICK_SURE: AtomicI32 = AtomicI32::new(100);
/// Share of the forcing lines' time when the position looks about level.
pub static PRIME_LEVEL_PCT: AtomicI32 = AtomicI32::new(60);

/// Does our next move on this line (the third ply) give up a piece or more?
fn prepares_sacrifice(board: &Board, line: &[Move]) -> bool {
    if line.len() < 3 {
        return false;
    }
    let mut b = board.clone();
    for &m in &line[..2] {
        if !b.is_legal(m) {
            return false;
        }
        b.play_unchecked(m);
    }
    b.is_legal(line[2]) && b.piece_on(line[2].from) != Some(Piece::King) && !see_ge(&b, line[2], -250)
}

/// The quiet tries' short search of one move. It stops at the first depth (from 8 on) whose
/// line has a sacrifice behind the move: one ply deeper the line may show something else, and
/// a sacrifice that was seen once is worth the look.
fn scan_try(tt: &Arc<TranspositionTable>, board: &Board, hist: &[u64], sac: SacParams, budget: Duration, m: Move) -> Option<(i32, i32, Vec<Move>)> {
    let start = Instant::now();
    let mut last = None;
    for depth in 8..=12 {
        let r = sub_search_ex(tt, board, hist, sac, budget.saturating_sub(start.elapsed()), vec![m], depth, true);
        match r {
            Some(r) if r.1 >= 8 => {
                let hit = prepares_sacrifice(board, &r.2);
                let short = r.1 < depth;
                last = Some(r);
                if hit || short {
                    break;
                }
            }
            _ => break,
        }
    }
    last
}

fn prime_forcing_lines(board: &Board, hist: &[u64], tt: &Arc<TranspositionTable>, sac: SacParams, budget: Duration, print_info: bool) -> Option<i32> {
    let start = Instant::now();
    let left = |start: Instant| budget.saturating_sub(start.elapsed());
    // 1. are we in trouble?
    let quick = match sub_search(tt, board, hist, sac, budget / 8, Vec::new(), 12) {
        Some(q) => q,
        None => return None,
    };
    // Clearly in trouble: the forcing lines get all of their time. About level: a quick score is
    // often a repetition that isn't there (Plaskett's puzzle looks like a draw up to depth 13
    // and lost from 14 on), so they are still followed, and a checking sacrifice found at the
    // end of one gets part of the time. Most positions have no such line: that costs nothing.
    let trouble = quick.0 < TAL_MODE_BELOW.load(Ordering::Relaxed);
    if quick.0 >= QUICK_SURE.load(Ordering::Relaxed) || quick.0.abs() >= MATE_BOUND {
        return Some(quick.0);
    }
    let budget = if trouble { budget } else { budget * PRIME_LEVEL_PCT.load(Ordering::Relaxed).clamp(0, 100) as u32 / 100 };
    // 2. our checks, the most forcing first
    let mut checks: Vec<(usize, Move)> = Vec::new();
    board.generate_moves(|mvs| {
        for m in mvs {
            let mut c = board.clone();
            c.play_unchecked(m);
            if !c.checkers().is_empty() {
                let mut n = 0;
                c.generate_moves(|r| {
                    n += r.len();
                    false
                });
                checks.push((n, m));
            }
        }
        false
    });
    checks.sort_by_key(|x| x.0);
    // 3. follow each check's main line; collect our positions with a checking sacrifice
    let mut targets: Vec<(Board, Vec<u64>)> = Vec::new();
    for &(_, c) in checks.iter().take(3) {
        let line = match sub_search(tt, board, hist, sac, budget / 16, vec![c], 12) {
            Some(l) => l.2,
            None => continue,
        };
        let mut b = board.clone();
        let mut h = hist.to_vec();
        for (i, &m) in line.iter().enumerate().take(4) {
            h.push(b.hash());
            b.play_unchecked(m);
            if i % 2 == 1 && !tal_candidates(&b, &{
                let mut v = Vec::new();
                b.generate_moves(|mvs| {
                    v.extend(mvs);
                    false
                });
                v
            })
            .is_empty()
                && !targets.iter().any(|t| t.0.hash() == b.hash())
            {
                targets.push((b.clone(), h.clone()));
            }
        }
    }
    targets.truncate(2);
    // A checking sacrifice on the board right now comes first, with half of the time: when it
    // turns a lost game round there is nothing left to prepare.
    if trouble {
        let mut all = Vec::new();
        board.generate_moves(|mvs| {
            all.extend(mvs);
            false
        });
        let sacs = tal_candidates(board, &all);
        if !sacs.is_empty() {
            let goal = quick.0.max(0) + 200;
            SUB_GOAL.with(|g| g.set(goal));
            let own = sub_search(tt, board, hist, sac, left(start) / 2, sacs, MAX_PLY as i32 - 8);
            SUB_GOAL.with(|g| g.set(i32::MAX));
            if let Some((sc, d, pv)) = own {
                if print_info && std::env::var("AGGRO_LOOKDBG").is_ok() {
                    out!("info string sacrifice first: {} scores {} at depth {}", pv_string(board, &pv), sc, d);
                }
                if sc >= goal {
                    return Some(quick.0);
                }
            }
        }
    }
    // 4. search them on their own, into the shared table
    let n = targets.len() as u32;
    for (i, (tb, th)) in targets.iter().enumerate() {
        let each = left(start) / (n - i as u32);
        // the sacrifices the line was followed for come first, on their own: among all the
        // moves of the position they get to the depth they need too late
        let began = Instant::now();
        let mut all = Vec::new();
        tb.generate_moves(|mvs| {
            all.extend(mvs);
            false
        });
        let sacs = tal_candidates(tb, &all);
        // (they get up to three quarters of the time, and stop as soon as they turn the game
        // round: Plaskett's 3.Bc2+!! needs one second in some runs and five in others)
        let own = if sacs.is_empty() {
            None
        } else {
            SUB_GOAL.with(|g| g.set(quick.0.max(0) + 200));
            let own = sub_search(tt, tb, th, sac_params_for(tb), each * 3 / 4, sacs, MAX_PLY as i32 - 8);
            SUB_GOAL.with(|g| g.set(i32::MAX));
            own
        };
        let solved = own.as_ref().map_or(false, |x| x.0 >= quick.0.max(0) + 200);
        if print_info && std::env::var("AGGRO_LOOKDBG").is_ok() {
            if let Some((sc, d, pv)) = &own {
                out!("info string line's sacrifice: {} scores {} at depth {}", pv_string(tb, pv), sc, d);
            }
        }
        let rest = each.saturating_sub(began.elapsed());
        let r = sub_search(tt, tb, th, sac_params_for(tb), if solved { rest.min(each / 10) } else { rest }, Vec::new(), MAX_PLY as i32 - 8);
        if print_info {
            if let Some((sc, d, pv)) = r {
                out!("info string forcing line: {} scores {} at depth {}", pv_string(tb, &pv), sc, d);
            }
        }
    }
    Some(quick.0)
}

/// Rescue candidates (lost endgames): root moves that give material back, a piece thrown in or
/// an exchange sacrificed, the way studies save hopeless positions (a stalemate box, a
/// fortress). The smallest sacrifices first.
fn rescue_candidates(board: &Board, root_moves: &[Move]) -> Vec<Move> {
    let mut out: Vec<(i32, Move)> = Vec::new();
    for &m in root_moves {
        match board.piece_on(m.from) {
            Some(Piece::King) | Some(Piece::Pawn) | None => continue,
            _ => {}
        }
        if m.promotion.is_some() || see_ge(board, m, -150) {
            continue;
        }
        out.push((see(board, m), m));
    }
    out.sort_by(|a, b| b.0.cmp(&a.0));
    out.into_iter().take(RESCUE_MAX.load(Ordering::Relaxed).max(1) as usize).map(|x| x.1).collect()
}

// ---------------------------------------------------------------------------
// Iterative deepening driver
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default)]
pub struct Limits {
    pub depth: Option<i32>,
    /// Target time: don't start a new iteration after this (scaled by stability).
    pub soft: Option<Duration>,
    /// Absolute maximum time for this move.
    pub hard: Option<Duration>,
    pub nodes: Option<u64>,
    /// The time the GUI asked for ("go movetime"), before the safety margin is taken off. The
    /// long-think features are switched on by this, so "movetime 4000" is a 4-second think.
    pub asked: Option<Duration>,
    /// "go mate N": stop as soon as a mate in N moves or fewer is found.
    pub mate: Option<i32>,
}

fn format_score(score: i32) -> String {
    if score >= MATE_BOUND {
        format!("mate {}", (MATE - score + 1) / 2)
    } else if score <= -MATE_BOUND {
        format!("mate -{}", (MATE + score) / 2)
    } else {
        format!("cp {}", score)
    }
}

fn pv_string(board: &Board, pv: &[Move]) -> String {
    let mut b = board.clone();
    let mut out = Vec::new();
    for &m in pv {
        if !b.is_legal(m) {
            break;
        }
        out.push(format!("{}", crate::notation::show(&b, m)));
        b.play_unchecked(m);
    }
    out.join(" ")
}

/// Backwards-compatible entry point (used by tests).
pub fn iterative_deepening(
    board: &Board,
    history_hashes: &[u64],
    max_depth: i16,
    time_limit: Option<Duration>,
    stop: Arc<AtomicBool>,
) -> (Option<Move>, i32) {
    let limits = Limits { depth: Some(max_depth as i32), soft: time_limit, hard: time_limit, nodes: None, asked: None, mate: None };
    search_position(board, history_hashes, limits, stop, false)
}

/// Infinite analysis gets the long-think insight too: it first runs a full timed search of
/// INFINITE_LOOK_MS (forcing lines, Tal's look and all) and then keeps searching without a
/// limit. A sacrifice found by the timed part is kept, and shown, as long as the open-ended
/// search has nothing better.
pub static INFINITE_LOOK_MS: AtomicI32 = AtomicI32::new(30_000);
static INF_CARRY: std::sync::Mutex<Option<(i32, Vec<Move>)>> = std::sync::Mutex::new(None);
static LAST_PV: std::sync::Mutex<Vec<Move>> = std::sync::Mutex::new(Vec::new());

pub fn search_position(
    board: &Board,
    history_hashes: &[u64],
    limits: Limits,
    stop: Arc<AtomicBool>,
    print_info: bool,
) -> (Option<Move>, i32) {
    let infinite = limits.hard.is_none() && limits.soft.is_none() && limits.depth.is_none() && limits.nodes.is_none() && limits.mate.is_none();
    let first = INFINITE_LOOK_MS.load(Ordering::Relaxed);
    if !infinite || first <= 0 || !ROOT_FILTER.lock().unwrap().is_empty() {
        return search_position_inner(board, history_hashes, limits, stop, print_info);
    }
    let v = Duration::from_millis(first as u64);
    let timed = Limits { depth: None, soft: Some(v), hard: Some(v), nodes: None, asked: None, mate: None };
    let (bm1, sc1) = search_position_inner(board, history_hashes, timed, Arc::clone(&stop), print_info);
    if stop.load(Ordering::Relaxed) || bm1.is_none() {
        return (bm1, sc1);
    }
    let pv1 = {
        let p = LAST_PV.lock().unwrap().clone();
        if p.first() == bm1.as_ref() { p } else { bm1.into_iter().collect() }
    };
    *INF_CARRY.lock().unwrap() = Some((sc1, pv1));
    let (bm2, sc2) = search_position_inner(board, history_hashes, limits, stop, print_info);
    if let Some((c_sc, c_pv)) = INF_CARRY.lock().unwrap().take() {
        if Some(c_pv[0]) != bm2 && carry_beats(c_sc, sc2) {
            return (Some(c_pv[0]), c_sc);
        }
    }
    (bm2, sc2)
}

fn carry_beats(carry: i32, score: i32) -> bool {
    (carry > score + 30 && carry.abs() < MATE_BOUND) || (carry >= MATE_BOUND && carry > score)
}

fn search_position_inner(
    board: &Board,
    history_hashes: &[u64],
    limits: Limits,
    stop: Arc<AtomicBool>,
    print_info: bool,
) -> (Option<Move>, i32) {
    let start = Instant::now();
    // `stop` is the GUI's "stop". This search's own time limits stop it through a flag of its
    // own, so a time-out here never looks like a "stop" to the caller (infinite analysis goes on
    // after its timed first part), while a "stop" reaches every search started from here.
    let gui_stop = stop;
    let stop = Arc::new(AtomicBool::new(gui_stop.load(Ordering::Relaxed)));
    PARENT_STOP.with(|p| *p.borrow_mut() = Some(Arc::clone(&gui_stop)));
    LAST_SWINDLE.store(false, Ordering::Relaxed);
    let tt = get_global_tt(TT_SIZE_MB.load(Ordering::Relaxed));
    tt.new_search();
    let mut limits = limits;
    // a move of a game at a limited strength; analysis is never weakened
    let weak = if limits.hard.is_some() { weakness() } else { None };
    let tt = if weak.is_some() { Arc::new(TranspositionTable::new(4)) } else { tt };
    if let Some(w) = weak {
        limits.nodes = Some(limits.nodes.map_or(w.nodes, |n| n.min(w.nodes)));
        eval::NOISE.store(w.noise, Ordering::Relaxed);
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(1);
        eval::NOISE_SEED.store(seed, Ordering::Relaxed);
    } else {
        eval::NOISE.store(0, Ordering::Relaxed);
    }
    eval::set_engine_color(Some(board.side_to_move()));

    // history before the root (exclude the root position itself)
    let mut hist: Vec<u64> = history_hashes.to_vec();
    if hist.last() == Some(&board.hash()) {
        hist.pop();
    }

    let mut root_moves = Vec::new();
    board.generate_moves(|mvs| {
        root_moves.extend(mvs);
        false
    });
    if root_moves.is_empty() {
        let score = if board.checkers().is_empty() { 0 } else { -MATE };
        return (None, score);
    }

    // deep mode: a long think (or open-ended analysis)
    let deep_mode = match limits.asked.or(limits.hard) {
        Some(h) => h >= Duration::from_millis(DEEP_MIN_MS.load(Ordering::Relaxed).max(0) as u64),
        None => limits.depth.is_none() && limits.nodes.is_none(),
    };
    let deep_mode = deep_mode && weak.is_none();
    DEEP.store(deep_mode, Ordering::Relaxed);
    TAL_MODE.store(false, Ordering::Relaxed);

    let max_depth = limits.depth.unwrap_or(MAX_PLY as i32 - 8).clamp(1, MAX_PLY as i32 - 8);
    let nodes = Arc::new(AtomicU64::new(0));
    let in_game = !hist.is_empty();
    crate::nnue::choose_net(board);
    let mut sac = sac_params_ex(board, hist.contains(&board.hash()));
    if hist.is_empty() {
        // a bare position (analysis, a test suite): no game to save from a draw
        sac.contempt = 0;
    }

    // Tal's look: big sacrifices against the king (a piece or more, with a real attack behind
    // them) are searched again on their own at the end, with part of the time. Inside the full
    // search they are only ever tested against a window set by the other moves, and that
    // window decides what gets pruned below them, so a sacrifice that needs depth is missed.
    let mut tal_cands = if TAL_LOOK.load(Ordering::Relaxed)
        && deep_mode
        && sac.bonus > 0
        && weak.is_none()
        && limits.asked.or(limits.hard).map_or(false, |h| h >= Duration::from_millis(TAL_LOOK_MIN_MS.load(Ordering::Relaxed) as u64))
        && limits.nodes.is_none()
        && limits.depth.is_none()
        && ROOT_FILTER.lock().unwrap().is_empty()
    {
        tal_candidates(board, &root_moves)
    } else {
        Vec::new()
    };
    // A fixed time for each move and a won game that still owes its sacrifice: a quarter of the
    // time is kept back for looking for one (with a clock the look simply runs a little over).
    let seek_hard = limits.hard;
    if in_game
        && limits.hard.is_some()
        && limits.soft == limits.hard
        && SEEK_SAC.load(Ordering::Relaxed)
        && weak.is_none()
        && sac.bonus > 0
        && REAL_SACS[board.side_to_move() as usize].load(Ordering::Relaxed) == 0
        && board.fullmove_number() as i32 >= SEEK_FROM.load(Ordering::Relaxed)
        && LAST_OBJ.load(Ordering::Relaxed) >= SEEK_WON.load(Ordering::Relaxed)
        && LAST_OBJ.load(Ordering::Relaxed) < MATE_BOUND
    {
        limits.hard = limits.hard.map(|h| h * 3 / 4);
        limits.soft = limits.hard;
    }
    let full_hard = limits.hard;
    let full_soft = limits.soft;
    let look_pct = TAL_LOOK_PCT.load(Ordering::Relaxed).clamp(1, 50);
    if !tal_cands.is_empty() {
        let keep = (100 - look_pct) as u32;
        limits.hard = limits.hard.map(|h| h * keep / 100);
        limits.soft = limits.soft.map(|h| h * keep / 100);
    }

    let mut s = Searcher::new(Arc::clone(&tt), Arc::clone(&stop), Arc::clone(&nodes), true);
    if KEEP_HISTORY.load(Ordering::Relaxed) {
        if let Some(l) = LEARNED.lock().unwrap().take() {
            s.history = l.history;
            s.cont_hist = l.cont_hist;
            s.capt_hist = l.capt_hist;
            s.counter = l.counter;
            s.corr_hist = l.corr_hist;
        }
    }
    s.parent_stop = Some(Arc::clone(&gui_stop));
    s.sac = sac;
    if print_info && (sac.bonus != SACRIFICE_BONUS.load(Ordering::Relaxed) || sac.any) {
        out!("info string sacrifice appetite {} (no sacrifice yet this game)", sac.bonus);
    }
    s.hashes = hist;
    s.root_color = board.side_to_move();
    s.start = start;
    s.hard_limit = limits.hard;
    s.node_limit = limits.nodes;
    if let Some(w) = weak {
        s.blind = w.blind as u64;
        s.count_all = true;
    }

    // ---- Tal's forcing lines (deep mode, in trouble) ----
    let mut quick_score: Option<i32> = None;
    if deep_mode && PRIME.load(Ordering::Relaxed) && weak.is_none() && ROOT_FILTER.lock().unwrap().is_empty() {
        let base = full_hard;
        if let Some(h) = base {
            quick_score = prime_forcing_lines(board, &s.hashes, &tt, sac, h * PRIME_PCT.load(Ordering::Relaxed).clamp(0, 60) as u32 / 100, print_info);
        }
    }
    // A lost endgame with a checking sacrifice that only loses the piece: such a candidate
    // must not keep the rescue look out. Each one gets a short look first, and the ones far
    // below the quick score are dropped (with none left, the time goes to the rescue look).
    let mut endgame_both = false;
    if let (Some(q), Some(h)) = (quick_score, full_hard) {
        if !tal_cands.is_empty()
            && RESCUE.load(Ordering::Relaxed)
            && q <= -RESCUE_BELOW.load(Ordering::Relaxed)
            && q > -MATE_BOUND
            && board.pieces(Piece::Queen).is_empty()
            && !rescue_candidates(board, &root_moves).is_empty()
        {
            let each = h / 40;
            tal_cands.retain(|&c| {
                let qtt = Arc::new(TranspositionTable::new(8));
                match sub_search(&qtt, board, &s.hashes, sac, each, vec![c], 10) {
                    Some((sc, d, _)) => {
                        if print_info && std::env::var("AGGRO_LOOKDBG").is_ok() {
                            out!("info string look first {} d{} {} (quick {})", crate::notation::show(board, c), d, sc, q);
                        }
                        sc >= q - TAL_HOPELESS.load(Ordering::Relaxed) || sc >= MATE_BOUND
                    }
                    None => true,
                }
            });
            if tal_cands.is_empty() {
                limits.hard = full_hard;
                limits.soft = full_soft;
                s.hard_limit = full_hard;
            } else {
                // a sacrifice that survived its short look does not keep the rescue look out
                // either: both run, the rescue look in the main search's share of the time
                endgame_both = true;
            }
        }
    }
    // ---- rescue look: lost endgames keep time back for giving material back ----
    let rescue_cands: Vec<Move> = match quick_score {
        // Tal's look comes first: with a sacrifice to look at, the time stays with it
        // (whether the position is lost is asked after every iteration of the main search:
        // the quick score alone can be too rosy, and then the look would never start)
        Some(q) if RESCUE.load(Ordering::Relaxed)
            && (tal_cands.is_empty() || endgame_both)
            && q < MATE_BOUND
            && q > -MATE_BOUND
            && board.pieces(Piece::Queen).is_empty()
            && full_hard.is_some() =>
        {
            rescue_candidates(board, &root_moves)
        }
        _ => Vec::new(),
    };
    if print_info && std::env::var("AGGRO_LOOKDBG").is_ok() {
        out!("info string quick {:?} rescue candidates {} tal candidates {}", quick_score, rescue_cands.len(), tal_cands.len());
    }
    // the look only takes its share of the time while the main search still finds the position
    // lost (after each iteration); a resource the main search finds itself keeps all the time
    let rescue_keep = (100 - RESCUE_PCT.load(Ordering::Relaxed).clamp(10, 80)) as u32;
    let main_hard = s.hard_limit;
    let mut rescue_cut: Option<Duration> = None;

    // helper threads start only now: the forcing lines above are searched on their own first,
    // so the helpers neither take the CPU from them nor crowd their results out of the table
    let num_threads = if weak.is_some() { 1 } else { NUM_THREADS.load(Ordering::Relaxed).max(1) };

    let mut handles = Vec::new();
    for t in 1..num_threads {
        let b = board.clone();
        let h = s.hashes.clone();
        let tt = Arc::clone(&tt);
        let stop = Arc::clone(&stop);
        let nodes = Arc::clone(&nodes);
        let Some(handle) = spawn_search_thread(move || {
            let mut s = Searcher::new(tt, stop, nodes, false);
            s.sac = sac;
            s.hashes = h;
            s.root_color = b.side_to_move();
            let mut d = 1 + (t % 2) as i32;
            let mut score = 0;
            while d <= max_depth && !s.stop.load(Ordering::Relaxed) {
                s.root_depth = d;
                score = aspiration(&mut s, &b, d, score);
                d += 1;
            }
        }) else {
            break;
        };
        handles.push(handle);
    }

    let mut best_move = Some(ROOT_FILTER.lock().unwrap().first().copied().unwrap_or(root_moves[0]));
    let mut best_score = 0;
    let mut prev_best: Option<Move> = None;
    let mut once_best: Vec<Move> = Vec::new();
    let mut stability = 0;
    let mut prev_score = 0;
    let mut done_depth = 0;

    TAL_MODE.store(false, Ordering::Relaxed);
    for depth in 1..=max_depth {
        s.root_depth = depth;
        s.seldepth = 0;
        TAL_MODE.store(
            MATE_NET.load(Ordering::Relaxed) && deep() && depth > 8 && best_score < TAL_MODE_BELOW.load(Ordering::Relaxed),
            Ordering::Relaxed,
        );
        s.root_partial = None;
        let score = aspiration(&mut s, board, depth, best_score);
        if stop.load(Ordering::Relaxed) && depth > 1 {
            // partial iteration: keep the move from the last completed one, unless another
            // move already beat its score in this one (Salai's 1.f4!! turns up at depth 29,
            // close to the end of the main search's time: a cut-off iteration lost it)
            if let Some((m, sc)) = s.root_partial {
                if Some(m) != best_move && sc > best_score && board.is_legal(m) {
                    best_move = Some(m);
                    best_score = sc;
                    let pv = s.root_pv();
                    let pv = if pv.first() == Some(&m) { pv } else { vec![m] };
                    *LAST_PV.lock().unwrap() = pv.clone();
                    if print_info {
                        out!("info depth {} score {} pv {}", depth, format_score(sc), pv_string(board, &pv));
                    }
                }
            }
            break;
        }
        let pv = s.root_pv();
        if let Some(&m) = pv.first() {
            best_move = Some(m);
            if depth >= 10 && once_best.last() != Some(&m) {
                once_best.push(m);
            }
        }
        best_score = score;
        done_depth = depth;
        *LAST_PV.lock().unwrap() = pv.clone();
        // infinite analysis: a sacrifice the timed first part found stays on show while
        // nothing better turns up
        let (score, pv) = match INF_CARRY.lock().unwrap().as_ref() {
            Some((c_sc, c_pv)) if limits.hard.is_none() && carry_beats(*c_sc, score) && c_pv.first() != pv.first() => (*c_sc, c_pv.clone()),
            _ => (score, pv),
        };

        let elapsed = start.elapsed();
        if print_info {
            let total_nodes = nodes.load(Ordering::Relaxed) + (s.nodes & 1023);
            let ms = elapsed.as_millis().max(1);
            out!(
                "info depth {} seldepth {} score {} nodes {} nps {} hashfull {} time {} pv {}",
                depth,
                s.seldepth,
                // what the line is worth: the sacrifice bonus picks moves, it is no advantage
                format_score(if score.abs() < MATE_BOUND { score - s.root_best_sb } else { score }),
                total_nodes,
                (total_nodes as u128 * 1000 / ms) as u64,
                tt.hashfull(),
                ms,
                pv_string(board, &pv)
            );
        }

        if let Some(n) = limits.mate {
            // "go mate N": a mate in N moves is a mate in 2N-1 plies
            if best_score >= MATE_BOUND && MATE - best_score <= 2 * n - 1 {
                break;
            }
        }
        if best_score.abs() >= MATE_BOUND && depth >= 8 && limits.soft.is_some() {
            // a forced mate was found deep enough; no need to keep thinking
            let mate_dist = MATE - best_score.abs();
            if mate_dist < depth {
                break;
            }
        }

        // time management
        if best_move == prev_best {
            stability += 1;
        } else {
            stability = 0;
        }
        prev_best = best_move;
        if let Some(soft) = limits.soft {
            let mut factor = match stability {
                0 => 1.6,
                1 => 1.2,
                2 => 1.0,
                3 => 0.85,
                _ => 0.7,
            };
            if depth > 4 && best_score < prev_score - 30 {
                factor *= 1.3;
            }
            if root_moves.len() == 1 {
                factor = 0.1;
            }
            if elapsed.as_secs_f64() > soft.as_secs_f64() * factor {
                break;
            }
        }
        prev_score = best_score;
        if !rescue_cands.is_empty() && depth >= 14 {
            let lost = best_score <= -RESCUE_BELOW.load(Ordering::Relaxed) && best_score > -MATE_BOUND;
            if !lost {
                s.hard_limit = main_hard;
                rescue_cut = None;
            } else if rescue_cut.is_none() {
                // from now on the main search keeps its share of the time that is left
                let now = start.elapsed();
                rescue_cut = main_hard.map(|h| now + h.saturating_sub(now) * rescue_keep / 100);
                s.hard_limit = rescue_cut;
            }
            if lost && rescue_cut.map_or(false, |h| start.elapsed() >= h) {
                break;
            }
        }
    }

    stop.store(true, Ordering::Relaxed);
    for h in handles {
        let _ = h.join();
    }

    let resume_ok = RESUME_MAIN.load(Ordering::Relaxed) && num_threads == 1 && full_hard.is_some() && full_soft == full_hard && deep_mode;
    let main_move = best_move;
    // ---- rescue look ----
    // (side by side, the looks can finish well before the hard limit when some find a mate
    // fast; the time left then must not go to the swindle, which would overrule them)
    let mut rescue_ran_par = false;
    if !rescue_cands.is_empty()
        && best_score.abs() < MATE_BOUND
        && best_score <= -RESCUE_BELOW.load(Ordering::Relaxed)
        && rescue_cut.is_some()
    {
        // with a sacrifice still to look at, the rescue look stays inside the main search's
        // share: the rest is Tal's look's
        let hard = if tal_cands.is_empty() { full_hard.unwrap() } else { main_hard.or(full_hard).unwrap() };
        let min_depth = (done_depth - 4).min(16);
        let mut cands: Vec<Move> = rescue_cands.iter().copied().filter(|&m| Some(m) != best_move).collect();
        // the ones the main search itself preferred at some depth come first, the latest foremost
        cands.sort_by_key(|m| std::cmp::Reverse(once_best.iter().rposition(|x| x == m).map_or(0, |i| i + 1)));
        // 1. a short look at each giveaway: the ones far below the main move are dropped
        let quick = hard.saturating_sub(start.elapsed()) * RESCUE_QUICK_PCT.load(Ordering::Relaxed).clamp(0, 50) as u32 / 100 / cands.len().max(1) as u32;
        let mut keep = Vec::new();
        if RESCUE_QUICK_PCT.load(Ordering::Relaxed) <= 0 {
            keep = cands.clone();
        }
        // With several threads the moves are looked at side by side, each by its own search
        // with its own table: the same time over fewer rounds, so every look gets deeper.
        let (r_hashes, r_sac) = (s.hashes.clone(), s.sac);
        // `quick`: every look gets the same time. Otherwise a look takes, when it starts, its
        // share of what is left up to the hard limit (as on one thread), so time a short look
        // leaves over goes to the ones after it.
        let rescue_par = |cs: &[Move], quick: Option<Duration>| -> Vec<Option<(i32, i32, Vec<Move>)>> {
            let workers = num_threads.min(cs.len()).max(1);
            let n = cs.len();
            let mb = RESCUE_TT_MB.load(Ordering::Relaxed).clamp(1, 1024) as usize;
            let mb = mb.min(256 / workers).max(mb.min(16));
            let (b, h, sp, cs) = (board.clone(), r_hashes.clone(), r_sac, cs.to_vec());
            let r = run_parallel(n, workers, Arc::new(move |i| {
                let each = quick.unwrap_or_else(|| hard.saturating_sub(start.elapsed()) / (n - i).div_ceil(workers) as u32);
                let tt = Arc::new(TranspositionTable::new(mb));
                sub_search_ex(&tt, &b, &h, sp, each, vec![cs[i]], MAX_PLY as i32 - 8, true)
            }));
            r.into_iter().map(|x| x.flatten()).collect()
        };
        if num_threads > 1 && RESCUE_QUICK_PCT.load(Ordering::Relaxed) > 0 && !cands.is_empty() {
            let res = rescue_par(&cands, Some(quick * cands.len() as u32 / cands.len().div_ceil(num_threads.min(cands.len())) as u32));
            for (&c, r) in cands.iter().zip(res) {
                if let Some((sc, d, _)) = r {
                    if print_info && std::env::var("AGGRO_LOOKDBG").is_ok() {
                        out!("info string rescue quick {} {} at depth {}", c, sc, d);
                    }
                    if sc >= best_score - RESCUE_DROP.load(Ordering::Relaxed) {
                        keep.push(c);
                    }
                }
            }
        }
        for &c in cands.iter().filter(|_| num_threads == 1 && RESCUE_QUICK_PCT.load(Ordering::Relaxed) > 0) {
            if let Some((sc, d, _)) = rescue_one(&mut s, &stop, board, c, quick, start) {
                if print_info && std::env::var("AGGRO_LOOKDBG").is_ok() {
                    out!("info string rescue quick {} {} at depth {}", c, sc, d);
                }
                if sc >= best_score - RESCUE_DROP.load(Ordering::Relaxed) {
                    keep.push(c);
                }
            }
        }
        // 2. the main search's move and the survivors, each searched alone with an equal share:
        // the main search's own score is from a shallower look, so it is not the yardstick
        if !keep.is_empty() {
            let mut order = vec![best_move.unwrap()];
            order.extend(keep);
            let n = order.len() as u32;
            let mut reference: Option<i32> = None;
            let mut par = if num_threads > 1 {
                rescue_ran_par = true;
                rescue_par(&order, None)
            } else {
                Vec::new()
            };
            let main_score = best_score;
            let mut second: Option<(i32, Move, Arc<TranspositionTable>)> = None;
            for (i, &c) in order.iter().enumerate() {
                let r = if num_threads > 1 {
                    par[i].take()
                } else {
                    // the main move's look only sets the bar (and the main search has already
                    // searched it): it gets half a share, the giveaways one each. A fortress
                    // like 1.Nc6!! bxc6 2.Nxg5 Rxg5+ 3.Kh8 shows only a ply or two deeper than
                    // an equal share reached at 30 s on one thread.
                    let left = hard.saturating_sub(start.elapsed());
                    // (the one the main search itself preferred at some depth gets a double share
                    // and is not given up early)
                    let liked = i > 0 && once_best.contains(&c);
                    let each = if i == 0 { left / (2 * n - 1) } else if liked { left * 2 / (n - i as u32 + 1) } else { left / (n - i as u32) };
                    let tt = Arc::new(TranspositionTable::new(RESCUE_TT_MB.load(Ordering::Relaxed).clamp(1, 1024) as usize));
                    let t0 = Instant::now();
                    // a giveaway that is hopeless after a third of its time is given up, and
                    // what it leaves goes to the others
                    let short = sub_search(&tt, board, &s.hashes, s.sac, if i == 0 || liked { each } else { each / 3 }, vec![c], MAX_PLY as i32 - 8);
                    let hopeless = !liked && short.as_ref().map_or(true, |x| x.1 < 12 || x.0 < main_score - RESCUE_HOPELESS.load(Ordering::Relaxed));
                    let r = if i == 0 || hopeless || liked { short } else { sub_search(&tt, board, &s.hashes, s.sac, each.saturating_sub(t0.elapsed()), vec![c], MAX_PLY as i32 - 8).or(short) };
                    if let (true, Some((sc, _, _))) = (i > 0 && !hopeless, &r) {
                        if second.as_ref().map_or(true, |x| *sc > x.0) {
                            second = Some((*sc, c, Arc::clone(&tt)));
                        }
                    }
                    r
                };
                if let Some((sc, d, pv)) = r {
                    if print_info {
                        out!("info string rescue look: {} scores {} at depth {}", pv_string(board, &pv), sc, d);
                    }
                    if d < min_depth {
                        continue;
                    }
                    if i == 0 {
                        // the main move is judged by the more pessimistic of its two looks: in a
                        // lost position the look is there to find a resource
                        if sc.abs() < MATE_BOUND {
                            reference = Some(sc.min(best_score));
                        }
                        continue;
                    }
                    let bar = reference.unwrap_or(best_score);
                    // (and never one far below what the main search found its own move worth)
                    let sane = sc > main_score - RESCUE_HOPELESS.load(Ordering::Relaxed);
                    if (sc > bar + 30 && sane && sc.abs() < MATE_BOUND) || sc >= MATE_BOUND {
                        best_move = Some(c);
                        best_score = sc;
                        reference = Some(sc);
                        *LAST_PV.lock().unwrap() = pv.clone();
                        if print_info {
                            out!("info depth {} score {} pv {}", d, format_score(sc), pv_string(board, &pv));
                        }
                    }
                }
            }
            // Nothing better yet and time left over: the best of the giveaways goes on from
            // where its look stopped (its table is still full). A fortress often shows only a
            // ply or two deeper.
            if let (true, Some((_, c, tt))) = (best_move == main_move && resume_ok, second) {
                let left = hard.saturating_sub(start.elapsed());
                if left >= hard / 12 {
                    if let Some((sc, d, pv)) = sub_search(&tt, board, &s.hashes, s.sac, left, vec![c], MAX_PLY as i32 - 8) {
                        if print_info {
                            out!("info string rescue look, again: {} scores {} at depth {}", pv_string(board, &pv), sc, d);
                        }
                        let bar = reference.unwrap_or(best_score);
                        if d >= min_depth && sc > bar + 30 && sc > main_score - RESCUE_HOPELESS.load(Ordering::Relaxed) {
                            best_move = Some(c);
                            best_score = sc;
                            *LAST_PV.lock().unwrap() = pv.clone();
                            if print_info {
                                out!("info depth {} score {} pv {}", d, format_score(sc), pv_string(board, &pv));
                            }
                        }
                    }
                }
            }
        }
    }

    // ---- Tal's look ----
    // (with a fixed time for the move the look also runs without a sacrifice to look at: the
    // main search stops early when its move is stable, and the quiet tries get what is left)
    let fixed_time = full_hard.is_some() && full_soft == full_hard;
    let look_anyway = fixed_time
        && deep_mode
        && weak.is_none()
        && TAL_LOOK.load(Ordering::Relaxed)
        && QUIET_TRIES.load(Ordering::Relaxed) > 0
        && limits.nodes.is_none()
        && limits.depth.is_none()
        && ROOT_FILTER.lock().unwrap().is_empty()
        && rescue_cands.is_empty();
    if (!tal_cands.is_empty() || look_anyway) && best_score.abs() < MATE_BOUND {
        let used = start.elapsed();
        let pct = look_pct as u32;
        // the sacrifices' share: what the main search kept back for them
        let mut sac_budget = if tal_cands.is_empty() { Duration::ZERO } else { used * pct / (100 - pct) };
        let mut budget = sac_budget;
        if let Some(h) = full_hard {
            sac_budget = sac_budget.min(h.saturating_sub(used));
            budget = sac_budget;
            // a fixed time for the move ("go movetime"): there is no clock to save for, so the
            // look takes all that the main search left (the sacrifices at least 60% of it)
            if fixed_time {
                budget = h.saturating_sub(used);
                if !tal_cands.is_empty() {
                    sac_budget = sac_budget.max(budget * 3 / 5);
                }
            }
        }
        let cands: Vec<Move> = tal_cands.iter().copied().filter(|&m| Some(m) != best_move).collect();
        if (!cands.is_empty() || look_anyway) && budget >= Duration::from_millis(20) {
            // the look is a plain search of the sacrifice: Tal mode's extra depth on threats
            // only slows a single-move search down
            TAL_MODE.store(LOOK_TAL.load(Ordering::Relaxed), Ordering::Relaxed);
            let look_dbg = std::env::var("AGGRO_LOOKDBG").is_ok();
            let look_start = Instant::now();
            // A quick look at each candidate first: one that is hopeless even then (far below
            // the best move) is dropped, so the real look goes to the others.
            let cands: Vec<Move> = if cands.len() > 1 && num_threads > 1 {
                // side by side: the same time over fewer rounds
                let workers = num_threads.min(cands.len());
                let quick = sac_budget / 12 * cands.len() as u32 / cands.len().div_ceil(workers) as u32;
                let (b, h, cs) = (board.clone(), s.hashes.clone(), cands.clone());
                let res = run_parallel(cands.len(), workers, Arc::new(move |i| {
                    let qtt = Arc::new(TranspositionTable::new(8));
                    sub_search_ex(&qtt, &b, &h, sac, quick, vec![cs[i]], 10, true)
                }));
                if quick >= Duration::from_millis(10) {
                    // as after the one-thread filter's searches
                    TAL_MODE.store(false, Ordering::Relaxed);
                }
                cands
                    .iter()
                    .zip(res)
                    .filter(|(&c, r)| match r.as_ref().and_then(|x| x.as_ref()) {
                        Some(&(sc, d, _)) => {
                            if look_dbg {
                                out!("info string look quick {} d{} {}", crate::notation::show(board, c), d, sc);
                            }
                            sc >= best_score - 900
                        }
                        None => true,
                    })
                    .map(|(&c, _)| c)
                    .collect()
            } else if cands.len() > 1 {
                let quick = sac_budget / 12;
                cands
                    .iter()
                    .copied()
                    .filter(|&c| {
                        let qtt = Arc::new(TranspositionTable::new(8));
                        match sub_search(&qtt, board, &s.hashes, sac, quick, vec![c], 10) {
                            Some((sc, d, _)) => {
                                if look_dbg {
                                    out!("info string look quick {} d{} {}", crate::notation::show(board, c), d, sc);
                                }
                                sc >= best_score - 900
                            }
                            None => true,
                        }
                    })
                    .collect()
            } else {
                cands
            };
            // Quiet tries: root moves that are not sacrifices themselves but prepare one (in a
            // short search of the move alone, our next move on its main line gives up a piece
            // or more), or that threaten mate at once. The main search only ever saw them
            // reduced and against the best move's window, which is how a quiet move with a
            // sacrifice behind it (Amann's 1.Qd8! and 2.Qf6!!) stays hidden. They join the
            // look after the sacrifices, with the time those left over.
            let mut cands = cands;
            let n_sac = cands.len();
            let want = QUIET_TRIES.load(Ordering::Relaxed).max(0) as usize;
            let mut tries_done = want == 0;
            let mut ci = 0;
            loop {
                if ci >= cands.len() {
                    if tries_done {
                        break;
                    }
                    tries_done = true;
                    let left = budget.saturating_sub(look_start.elapsed());
                    // each scan search needs depth 8 to count: at a tenth of what is left it can
                    // fall short (Amann's 1.Qd8! was found in some runs and not in others), so
                    // up to two fifths of it go to the scan, 200 ms a move at most
                    let n_root = root_moves.len().max(1) as u32;
                    let scan = (left / 10 / n_root).max((left * 2 / 5 / n_root).min(Duration::from_millis(200)));
                    if cands.len() >= 3 || scan < Duration::from_millis(12) || best_score.abs() >= MATE_BOUND {
                        break;
                    }
                    let mut tries: Vec<(i32, Move)> = Vec::new();
                    // with several threads the scan's searches run side by side (each a little
                    // longer, in less time all told)
                    let mut scanned: Vec<Option<Option<(i32, i32, Vec<Move>)>>> = Vec::new();
                    if num_threads > 1 {
                        let ms: Vec<Move> = root_moves
                            .iter()
                            .copied()
                            .filter(|&m| {
                                if Some(m) == best_move || tal_cands.contains(&m) || is_capture(board, m) || m.promotion.is_some() {
                                    return false;
                                }
                                let mut child = board.clone();
                                child.play_unchecked(m);
                                child.checkers().is_empty()
                            })
                            .collect();
                        let workers = num_threads.min(ms.len()).max(1);
                        let per = (scan * workers as u32).min(Duration::from_millis(80));
                        let (b, h, ms2) = (board.clone(), s.hashes.clone(), ms.clone());
                        let res = run_parallel(ms.len(), workers, Arc::new(move |i| {
                            let qtt = Arc::new(TranspositionTable::new(4));
                            scan_try(&qtt, &b, &h, sac, per, ms2[i])
                        }));
                        if per >= Duration::from_millis(10) && !ms.is_empty() {
                            TAL_MODE.store(false, Ordering::Relaxed);
                        }
                        let mut res = res.into_iter();
                        for &m in &root_moves {
                            scanned.push(if ms.contains(&m) { res.next().flatten() } else { None });
                        }
                    }
                    // One thread: all the moves are searched one depth at a time, round after round,
                    // until the scan's time is up. A move leaves the round when its line shows a
                    // sacrifice. (Move after move, the ones at the end of the list had less time
                    // left, and Amann's 1.Qd8! needs depth 11 to show 2.Qf6!!.)
                    if num_threads == 1 {
                        let scan_start = Instant::now();
                        let scan_all = scan * n_root;
                        scanned = vec![None; root_moves.len()];
                        let mut open: Vec<(usize, Arc<TranspositionTable>)> = Vec::new();
                        for (mi, &m) in root_moves.iter().enumerate() {
                            if Some(m) == best_move || tal_cands.contains(&m) || is_capture(board, m) || m.promotion.is_some() {
                                continue;
                            }
                            let mut child = board.clone();
                            child.play_unchecked(m);
                            if child.checkers().is_empty() {
                                open.push((mi, Arc::new(TranspositionTable::new(2))));
                            }
                        }
                        'rounds: for depth in 8..=12 {
                            let mut still = Vec::new();
                            for (mi, qtt) in open {
                                let left = scan_all.saturating_sub(scan_start.elapsed());
                                if left < Duration::from_millis(10) {
                                    break 'rounds;
                                }
                                let r = sub_search(&qtt, board, &s.hashes, sac, left.min(Duration::from_millis(250)), vec![root_moves[mi]], depth);
                                if let Some(r) = r {
                                    if r.1 >= 8 {
                                        let hit = prepares_sacrifice(board, &r.2);
                                        scanned[mi] = Some(Some(r));
                                        if hit {
                                            continue;
                                        }
                                    }
                                }
                                still.push((mi, qtt));
                            }
                            open = still;
                        }
                    }
                    for (mi, &m) in root_moves.iter().enumerate() {
                        if Some(m) == best_move || tal_cands.contains(&m) || is_capture(board, m) || m.promotion.is_some() {
                            continue;
                        }
                        let mut child = board.clone();
                        child.play_unchecked(m);
                        if !child.checkers().is_empty() {
                            continue;
                        }
                        let found = scanned.get_mut(mi).and_then(|x| x.take()).flatten();
                        let (sc, line) = match found {
                            Some((sc, d, line)) if d >= 8 => (sc, line),
                            _ => continue,
                        };
                        let prepared = prepares_sacrifice(board, &line);
                        if prepared || mate_threat(&child) {
                            tries.push((sc, m));
                        }
                    }
                    tries.sort_by(|a, b| b.0.cmp(&a.0));
                    if look_dbg {
                        out!("info string look tries: {}", tries.iter().map(|(sc, m)| format!("{} {}", crate::notation::show(board, *m), sc)).collect::<Vec<_>>().join(", "));
                    }
                    for &(_, m) in tries.iter().take(want) {
                        if cands.len() >= 3 {
                            break;
                        }
                        cands.push(m);
                    }
                    continue;
                }
                let cand = cands[ci];
                // What is left of the look's time, shared by the candidates still to come (a
                // hopeless candidate given up early leaves its time to the next one). The
                // sacrifices come first and share their own part; the quiet tries get the rest.
                let is_try = ci >= n_sac;
                let each = if is_try {
                    budget.saturating_sub(look_start.elapsed()) / (cands.len() - ci) as u32
                } else {
                    sac_budget.saturating_sub(look_start.elapsed()) / (n_sac - ci) as u32
                };
                let look_stop = Arc::new(AtomicBool::new(false));
                // (with helpers the look's table fills that much faster: it grows with them, up to four)
                let look_tt = Arc::new(TranspositionTable::new(LOOK_TT_MB.load(Ordering::Relaxed) as usize * num_threads.min(4)));
                let cand_start = Instant::now();
                // The sacrifice's own follow-up sacrifice (Qf6+ Bxf6 gxf6+ Kg8, and now
                // Rxh7!): a short search finds the main line, and our next position on it with
                // a sacrifice of its own is searched first, into the look's table.
                if LOOK_PRIME.load(Ordering::Relaxed) && each >= Duration::from_millis(500) {
                    if let Some((_, _, line)) = sub_search(&look_tt, board, &s.hashes, sac, each / 10, vec![cand], 12) {
                        // the deepest such position on the line (two or four plies on)
                        let mut b = board.clone();
                        let mut h = s.hashes.clone();
                        let mut target = None;
                        for (i, &m) in line.iter().enumerate().take(4) {
                            h.push(b.hash());
                            b.play_unchecked(m);
                            if i % 2 == 1 && !tal_candidates_ex(&b, &all_moves(&b), true).is_empty() {
                                target = Some((b.clone(), h.clone()));
                            }
                        }
                        if let Some((b, h)) = target {
                            let r = sub_search(&look_tt, &b, &h, sac_params_for(&b), each * LOOK_PRIME_PCT.load(Ordering::Relaxed).clamp(0, 90) as u32 / 100, Vec::new(), MAX_PLY as i32 - 8);
                            if look_dbg {
                                if let Some((sc, d, pv)) = r {
                                    out!("info string look prime {} d{} {}", pv_string(&b, &pv), d, sc);
                                }
                            }
                        }
                    }
                }
                let each = each.saturating_sub(cand_start.elapsed());
                let mut t = Searcher::new(Arc::clone(&look_tt), Arc::clone(&look_stop), Arc::new(AtomicU64::new(0)), true);
                t.parent_stop = parent_stop();
                t.sac = sac;
                t.hashes = s.hashes.clone();
                t.root_color = board.side_to_move();
                t.start = Instant::now();
                t.hard_limit = Some(each);
                t.root_only = vec![cand];
                // the look goes on with the main search's mate prover: what that has already
                // worked out about the mating nets is not thrown away
                t.mate = s.mate.take();
                t.mate_base = t.mate.as_ref().map_or(0, |m| m.nodes());
                // With several threads, helpers search the same sacrifice alongside into the
                // look's table (as the main search's helpers do), and stop with the look.
                let mut look_helpers = Vec::new();
                for ht in 1..num_threads {
                    let (b, h, tt, st) = (board.clone(), s.hashes.clone(), Arc::clone(&look_tt), Arc::clone(&look_stop));
                    let ps = parent_stop();
                    let Some(handle) = spawn_search_thread(move || {
                        PARENT_STOP.with(|p| *p.borrow_mut() = ps.clone());
                        let mut u = Searcher::new(tt, st, Arc::new(AtomicU64::new(0)), false);
                        u.parent_stop = ps;
                        u.sac = sac;
                        u.hashes = h;
                        u.root_color = b.side_to_move();
                        u.root_only = vec![cand];
                        let mut d = 1 + (ht % 2) as i32;
                        let mut score = 0;
                        while d <= max_depth && !u.stop.load(Ordering::Relaxed) {
                            u.root_depth = d;
                            score = aspiration(&mut u, &b, d, score);
                            d += 1;
                        }
                    }) else {
                        break;
                    };
                    look_helpers.push(handle);
                }
                let mut sc = 0;
                let mut last = None;
                let mut before = -INF;
                for depth in 1..=max_depth {
                    t.root_depth = depth;
                    sc = aspiration(&mut t, board, depth, sc);
                    if look_stop.load(Ordering::Relaxed) {
                        break;
                    }
                    before = last.as_ref().map_or(-INF, |l: &(i32, i32, Vec<Move>)| l.0);
                    last = Some((sc, depth, t.root_pv()));
                    // hopeless: far below the best move even after a real search
                    // (with a fixed time the last one is given up too: the main search goes on)
                    if depth >= 12 && sc < best_score - 900 && sc.abs() < MATE_BOUND && (ci + 1 < cands.len() || resume_ok) {
                        break;
                    }
                    if depth >= 17 && sc < best_score - 600 && sc < -300 && best_score > -300 && sc.abs() < MATE_BOUND && resume_ok {
                        break;
                    }
                    if look_dbg {
                        out!("info string look {} d{} {} t{} pv {}", crate::notation::show(board, cand), depth, sc, start.elapsed().as_millis(), pv_string(board, &t.root_pv()));
                    }
                }
                look_stop.store(true, Ordering::Relaxed);
                for h in look_helpers {
                    let _ = h.join();
                }
                s.mate = t.mate.take();
                if let Some((sc, d, pv)) = last {
                    if print_info {
                        out!("info string Tal's look: {} scores {} at depth {}", crate::notation::show(board, cand), sc, d);
                    }
                    // A quiet try has to be as well founded as the main move: searched about as
                    // deep, and better at its last two depths (a short search of one move alone
                    // is often too rosy).
                    // A sacrifice searched about as deep as the main move only has to be as good
                    // (both scores are on the same scale): a tie goes to the sacrifice.
                    // And when both win clearly, the sacrifice is what this engine plays: it may be
                    // up to three quarters of a pawn behind the quiet win.
                    let both_win = best_score >= 300 && sc >= 300;
                    let bar = if !is_try && d >= done_depth - 4 { best_score - if both_win { 75 } else { 1 } } else { best_score + 30 };
                    let sound = !is_try || (d >= done_depth - 3 && d >= 12 && before > best_score + 30);
                    if sound && (sc > bar && d >= 10 && sc.abs() < MATE_BOUND || (sc >= MATE_BOUND && sc > best_score)) {
                        best_move = Some(cand);
                        best_score = sc;
                        *LAST_PV.lock().unwrap() = pv.clone();
                        if print_info {
                            out!("info depth {} score {} pv {}", d, format_score(sc), pv_string(board, &pv));
                        }
                    }
                }
                ci += 1;
            }
        }
    }

    // ---- time left over goes back to the main search ----
    // The looks can end early (a sacrifice given up as hopeless, no quiet move worth a try).
    // With a fixed time for the move there is nothing to save it for: the main search carries
    // on from where it stopped, its table still full.
    if resume_ok && best_move == main_move && best_score.abs() < MATE_BOUND && !gui_stop.load(Ordering::Relaxed) {
        let h = full_hard.unwrap();
        if h.saturating_sub(start.elapsed()) >= h / 20 {
            s.stop = Arc::new(AtomicBool::new(false));
            s.hard_limit = Some(h);
            s.root_only.clear();
            let mut depth = done_depth + 1;
            while depth <= max_depth && best_score.abs() < MATE_BOUND {
                s.root_depth = depth;
                s.root_partial = None;
                TAL_MODE.store(MATE_NET.load(Ordering::Relaxed) && best_score < TAL_MODE_BELOW.load(Ordering::Relaxed), Ordering::Relaxed);
                let sc = aspiration(&mut s, board, depth, best_score);
                let stopped = s.stop.load(Ordering::Relaxed);
                let found = if stopped { s.root_partial.filter(|&(m, v)| Some(m) != best_move && v > best_score) } else { s.root_pv().first().map(|&m| (m, sc)) };
                if let Some((m, v)) = found.filter(|&(m, _)| board.is_legal(m)) {
                    best_move = Some(m);
                    best_score = v;
                    let pv = s.root_pv();
                    let pv = if pv.first() == Some(&m) { pv } else { vec![m] };
                    *LAST_PV.lock().unwrap() = pv.clone();
                    if print_info {
                        out!("info depth {} score {} time {} pv {}", depth, format_score(v), start.elapsed().as_millis(), pv_string(board, &pv));
                    }
                }
                if stopped {
                    break;
                }
                done_depth = depth;
                depth += 1;
            }
            TAL_MODE.store(false, Ordering::Relaxed);
        }
    }

    if std::env::var("AGGRO_LOOKDBG").is_ok() && print_info {
        out!("info string mate probes {}", MATE_PROBES.swap(0, Ordering::Relaxed));
    }
    // ---- finish beautifully ----
    // With a forced mate in hand, prefer a mate that starts with a sacrifice (a queen sac
    // above all), as long as it still mates within two moves of the fastest mate.
    if best_score >= MATE_BOUND && s.node_limit.is_none() && BEAUTIFUL_MATES.load(Ordering::Relaxed) {
        if let Some(bm) = best_move {
            let mate_plies = MATE - best_score;
            // no sacrifice yet this game: a mating sacrifice may take a little longer, and it has
            // to be a real one (two pawns or more), so the game gets its sacrifice
            let nosac = REAL_SACS[board.side_to_move() as usize].load(Ordering::Relaxed) == 0;
            let (slack, min_loss) = if nosac { (8, -200) } else { (4, -90) };
            if mate_plies <= 11 + (slack - 4) && see_ge(board, bm, min_loss) {
                // "go mate N" asked for a mate in N moves: a prettier mate must not be longer
                let slack = limits.mate.map_or(slack, |n| slack.min(2 * n - 1 - mate_plies).max(0));
                let budget = limits
                    .hard
                    .map(|h| (h / 10).min(Duration::from_millis(300)))
                    .unwrap_or(Duration::from_millis(300));
                if budget >= Duration::from_millis(20) {
                    s.stop = Arc::new(AtomicBool::new(false));
                    s.hard_limit = Some(start.elapsed() + budget);
                    let target = MATE - (mate_plies + slack);
                    let d = (mate_plies + slack - 1).min(20);
                    s.root_depth = d;
                    let stm = board.side_to_move();
                    let mut best_sac: Option<(i32, Move)> = None;
                    for &m in &root_moves {
                        if m == bm || see_ge(board, m, min_loss) {
                            continue;
                        }
                        let piece = board.piece_on(m.from).unwrap();
                        let mut child = board.clone();
                        child.play_unchecked(m);
                        s.hashes.push(board.hash());
                        s.stack[0].mv = Some(m);
                        s.stack[0].cont = pc12(stm, piece) * 64 + m.to as usize;
                        let sc = -s.search(&child, d, -target, -target + 1, 1, false);
                        s.hashes.pop();
                        if s.stop.load(Ordering::Relaxed) {
                            break;
                        }
                        if sc >= target {
                            let beauty = -see(board, m) + if piece == Piece::Queen { 500 } else { 0 };
                            if best_sac.map_or(true, |(b, _)| beauty > b) {
                                best_sac = Some((beauty, m));
                            }
                        }
                    }
                    if let Some((_, m)) = best_sac {
                        if print_info {
                            out!(
                                "info string sacrificial mate {} instead of {}",
                                crate::notation::show(board, m),
                                crate::notation::show(board, bm)
                            );
                        }
                        best_move = Some(m);
                    }
                }
            }
        }
    }
    // ---- the sacrifice this game still owes, while it is being played ----
    // A game that is clearly won and has had no real sacrifice gets a look at every one there is
    // on the board, each on its own and judged without any bonus. It is played when the material
    // stays given up along the best line and the game stays clearly won.
    let worth = if best_score.abs() < MATE_BOUND { best_score - s.root_best_sb } else { best_score };
    if SEEK_SAC.load(Ordering::Relaxed)
        && in_game
        && weak.is_none()
        && sac.bonus > 0
        && best_score.abs() < MATE_BOUND
        && limits.hard.is_some()
        && s.node_limit.is_none()
        && limits.depth.is_none()
        && limits.mate.is_none()
        && ROOT_FILTER.lock().unwrap().is_empty()
        && REAL_SACS[board.side_to_move() as usize].load(Ordering::Relaxed) == 0
        && board.fullmove_number() as i32 >= SEEK_FROM.load(Ordering::Relaxed)
        && done_depth >= 6
        && worth >= SEEK_WON.load(Ordering::Relaxed)
    {
        let stm = board.side_to_move();
        let base = SAC_BASE[stm as usize].load(Ordering::Relaxed).min(points(board, stm));
        let target = SEEK_KEEP.load(Ordering::Relaxed);
        let left = seek_hard.map_or(Duration::ZERO, |h| h.saturating_sub(start.elapsed()));
        let budget = (start.elapsed() * 2 / 5).min(left / 2).min(Duration::from_millis(1500));
        if base >= -1 && budget >= Duration::from_millis(5) {
            let real = |line: &[Move]| -> bool {
                // the balance at our next three turns
                let mut b = board.clone();
                let mut turns = 0;
                for (i, &m) in line.iter().enumerate() {
                    if !b.is_legal(m) {
                        break;
                    }
                    b.play_unchecked(m);
                    if i % 2 == 1 {
                        if points(&b, stm) - base > -2 {
                            return false;
                        }
                        turns += 1;
                        if turns == 3 {
                            break;
                        }
                    }
                }
                turns >= 1
            };
            let already = best_move.map_or(false, |bm| {
                let pv = LAST_PV.lock().unwrap().clone();
                pv.first() == Some(&bm) && pv.len() >= 6 && real(&pv)
            });
            if !already {
                s.stop = Arc::new(AtomicBool::new(false));
                s.hard_limit = Some(start.elapsed() + budget);
                let bonus = s.sac;
                s.sac.bonus = 0;
                let d = (done_depth - 2).clamp(5, 14);
                let mut found: Option<(i32, Move)> = None;
                'seek: for &m in &root_moves {
                    let piece = board.piece_on(m.from).unwrap();
                    if Some(m) == best_move || piece == Piece::King {
                        continue;
                    }
                    let mut child = board.clone();
                    child.play_unchecked(m);
                    if child.status() != cozy_chess::GameStatus::Ongoing || (see_ge(board, m, -150) && hangs_material(&child) < 200) {
                        continue;
                    }
                    s.hashes.push(board.hash());
                    s.stack[0].mv = Some(m);
                    s.stack[0].cont = pc12(stm, piece) * 64 + m.to as usize;
                    let goal = found.map_or(target, |(f, _)| f);
                    let mut sc = -INF;
                    let mut line: Vec<Move> = vec![m];
                    for dd in [d / 2, d] {
                        s.root_depth = dd;
                        sc = -s.search(&child, dd, -goal, -goal + 1, 1, false);
                        if sc < goal || s.stop.load(Ordering::Relaxed) {
                            break;
                        }
                    }
                    if sc >= goal && !s.stop.load(Ordering::Relaxed) {
                        // an exact score and the line that goes with it
                        sc = -s.search(&child, d, -INF, -goal + 1, 1, false);
                        line.extend((1..s.pv_len[1]).filter_map(|i| s.pv[1][i]));
                    }
                    s.hashes.pop();
                    if s.stop.load(Ordering::Relaxed) {
                        break 'seek;
                    }
                    if sc >= goal && (sc >= MATE_BOUND || real(&line)) && found.map_or(true, |(f, _)| sc > f) {
                        found = Some((sc, m));
                    }
                }
                s.sac = bonus;
                if let Some((sc, m)) = found {
                    if print_info {
                        out!(
                            "info string a sacrifice for this game: {} ({}) instead of {} ({})",
                            crate::notation::show(board, m),
                            sc,
                            best_move.map_or(String::new(), |bm| crate::notation::show(board, bm)),
                            worth
                        );
                        out!("info depth {} score {} pv {}", d, format_score(sc), crate::notation::show(board, m));
                    }
                    best_move = Some(m);
                    best_score = sc;
                    s.root_best_sb = 0;
                }
            }
        }
    }
    // ---- the sacrifice a decided game still owes ----
    // A forced mate in hand, or being mated, and no sacrifice yet in this game: the game is
    // over either way, so it gets its sacrifice on the way out. Winning, any move that gives
    // up two pawns' worth or more and still wins (+4 at the least) will do: the mate
    // can wait a move. Being mated, one that does not bring the mate any closer.
    if OWED_SAC.load(Ordering::Relaxed)
        && in_game
        && weak.is_none()
        && sac.bonus > 0
        && BEAUTIFUL_MATES.load(Ordering::Relaxed)
        && limits.hard.is_some()
        && best_score.abs() >= MATE_BOUND
        && s.node_limit.is_none()
        && limits.depth.is_none()
        && limits.mate.is_none()
        && ROOT_FILTER.lock().unwrap().is_empty()
        && REAL_SACS[board.side_to_move() as usize].load(Ordering::Relaxed) == 0
        && best_move.map_or(false, |bm| see_ge(board, bm, -200))
    {
        let bm = best_move.unwrap();
        let winning = best_score > 0;
        let budget = limits.hard.map(|h| (h / 5).min(Duration::from_millis(1000))).unwrap_or(Duration::from_millis(300));
        if budget >= Duration::from_millis(10) {
            s.stop = Arc::new(AtomicBool::new(false));
            s.hard_limit = Some(start.elapsed() + budget);
            let mate_plies = MATE - best_score.abs();
            let (target, d) = if winning { (OWED_KEEP.load(Ordering::Relaxed), (done_depth - 4).clamp(6, 16)) } else { (best_score, (mate_plies + 1).clamp(2, 24)) };
            s.root_depth = d;
            let stm = board.side_to_move();
            let mut owed: Option<(i32, Move)> = None;
            for &m in &root_moves {
                let piece = board.piece_on(m.from).unwrap();
                if m == bm || piece == Piece::King || see_ge(board, m, -200) {
                    continue;
                }
                let mut child = board.clone();
                child.play_unchecked(m);
                s.hashes.push(board.hash());
                s.stack[0].mv = Some(m);
                s.stack[0].cont = pc12(stm, piece) * 64 + m.to as usize;
                let sc = -s.search(&child, d, -target, -target + 1, 1, false);
                s.hashes.pop();
                if s.stop.load(Ordering::Relaxed) {
                    break;
                }
                if sc >= target {
                    // a sacrifice that has to be taken is one for sure: after every reply we
                    // are a pawn and a half or more down on what we had (the rule the
                    // sacrifice count goes by)
                    let before = eval::material_balance(board, stm);
                    let mut forced = true;
                    child.generate_moves(|mvs| {
                        for r in mvs {
                            let mut g = child.clone();
                            g.play_unchecked(r);
                            if eval::material_balance(&g, stm) > before - 150 {
                                forced = false;
                                return true;
                            }
                        }
                        false
                    });
                    // a mate put off for an offer that need not be taken: a few times a game
                    // at most, or an opponent who never takes would never be mated
                    if winning && !forced && OWED_OFFERS.load(Ordering::Relaxed) >= 3 {
                        continue;
                    }
                    let beauty = forced as i32 * 10_000 - see(board, m) + if piece == Piece::Queen { 500 } else { 0 };
                    if owed.map_or(true, |(b, _)| beauty > b) {
                        owed = Some((beauty, m));
                    }
                }
            }
            if let Some((_, m)) = owed {
                if print_info {
                    out!(
                        "info string no sacrifice yet this game: {} instead of {}",
                        crate::notation::show(board, m),
                        crate::notation::show(board, bm)
                    );
                }
                best_move = Some(m);
                if winning {
                    OWED_OFFERS.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }
    // ---- swindle when worse ----
    // When AggroChess is clearly worse, it doesn't just play the objectively "least bad" move:
    // among moves that are nearly as good, it picks the one that sets the most traps, i.e. where
    // the most of the opponent's natural replies (captures and checks count extra) would throw
    // their advantage away.
    if SWINDLE.load(Ordering::Relaxed)
        && !rescue_ran_par
        && s.node_limit.is_none()
        && best_score <= -SWINDLE_MIN
        && best_score > -SWINDLE_MAX
        && root_moves.len() >= 2
        && done_depth >= 5
    {
        if let (Some(bm), Some(soft), Some(hard)) = (best_move, limits.soft, limits.hard) {
            let left = hard.saturating_sub(start.elapsed());
            let budget = (soft / 2).min(left * 3 / 5).min(Duration::from_millis(2000));
            if budget >= Duration::from_millis(60) {
                if let Some((m, rate, best_rate)) = swindle_pick(&mut s, board, &root_moves, bm, best_score, done_depth, budget, start) {
                    if print_info {
                        out!(
                            "info string swindle {} (traps {:.0}%) instead of {} ({:.0}%)",
                            crate::notation::show(board, m),
                            rate * 100.0,
                            crate::notation::show(board, bm),
                            best_rate * 100.0
                        );
                    }
                    best_move = Some(m);
                    if print_info {
                        // GUIs expect the last line shown to start with the move played
                        out!("info depth {} score {} pv {}", done_depth, format_score(best_score), crate::notation::show(board, m));
                    }
                    LAST_SWINDLE.store(true, Ordering::Relaxed);
                }
            }
        }
    }
    LAST_SIDE.store(board.side_to_move() as i32, Ordering::Relaxed);
    LAST_SCORE.store(best_score, Ordering::Relaxed);
    LAST_OBJ.store(if best_score.abs() < MATE_BOUND { best_score - s.root_best_sb } else { best_score }, Ordering::Relaxed);
    if in_game {
        log_worth(LAST_OBJ.load(Ordering::Relaxed));
    }
    if KEEP_HISTORY.load(Ordering::Relaxed) {
        let Searcher { history, cont_hist, capt_hist, counter, corr_hist, .. } = s;
        *LEARNED.lock().unwrap() = Some(Learned { history, cont_hist, capt_hist, counter, corr_hist });
    }
    (best_move, best_score)
}

/// Look for a trickier move than `bm` when worse. Returns (move, its trap rate, bm's trap rate).
#[allow(clippy::too_many_arguments)]
fn swindle_pick(
    s: &mut Searcher,
    board: &Board,
    root_moves: &[Move],
    bm: Move,
    best_score: i32,
    done_depth: i32,
    budget: Duration,
    start: Instant,
) -> Option<(Move, f64, f64)> {
    let behind = -best_score;
    // how much worse than the best move a candidate may be (more slack when the game is lost anyway)
    let margin = (30 + behind / 8).min(150);
    let t_cand = best_score - margin;
    // a reply "falls for it" if it hands back at least half the deficit (and at least 1.5 pawns)
    let gain = (behind / 2).max(150);
    let stm = board.side_to_move();
    let deadline = start.elapsed() + budget;
    s.stop = Arc::new(AtomicBool::new(false));

    // 1. candidates: the best move plus up to 5 others that are nearly as good (forcing moves first)
    let mut others: Vec<Move> = root_moves.iter().copied().filter(|&m| m != bm).collect();
    others.sort_by_key(|&m| {
        let mut c = board.clone();
        c.play_unchecked(m);
        let check = !c.checkers().is_empty();
        -(check as i32 * 2 + is_capture(board, m) as i32)
    });
    let dc = (done_depth - 3).clamp(2, 10);
    s.hard_limit = Some(start.elapsed() + budget * 2 / 5);
    let mut cands = vec![bm];
    for &m in &others {
        if cands.len() >= 6 {
            break;
        }
        let piece = board.piece_on(m.from).unwrap();
        let mut child = board.clone();
        child.play_unchecked(m);
        s.hashes.push(board.hash());
        s.stack[0].mv = Some(m);
        s.stack[0].cont = pc12(stm, piece) * 64 + m.to as usize;
        s.root_depth = dc + 1;
        let opp = s.search(&child, dc, -t_cand, -t_cand + 1, 1, false);
        s.hashes.pop();
        if s.stop.load(Ordering::Relaxed) {
            break;
        }
        if -opp >= t_cand {
            cands.push(m);
        }
    }
    if cands.len() < 2 {
        return None;
    }

    // 2. trap rate of each candidate
    s.stop.store(false, Ordering::Relaxed);
    s.hard_limit = Some(deadline);
    let dr = (done_depth / 2).clamp(2, 6);
    let mut rates: Vec<(Move, f64)> = Vec::new();
    'cand: for &m in &cands {
        let piece = board.piece_on(m.from).unwrap();
        let mut child = board.clone();
        child.play_unchecked(m);
        let mut replies = Vec::new();
        child.generate_moves(|mvs| {
            replies.extend(mvs);
            false
        });
        if replies.is_empty() {
            continue;
        }
        // the score after the opponent's best reply, at the same depth the replies are checked;
        // a reply falls for the trap if it does much worse for them than that
        s.hashes.push(board.hash());
        s.stack[0].mv = Some(m);
        s.stack[0].cont = pc12(stm, piece) * 64 + m.to as usize;
        s.root_depth = dr + 2;
        let base = -s.search(&child, dr + 1, -INF, INF, 1, false);
        s.hashes.pop();
        if s.stop.load(Ordering::Relaxed) {
            break 'cand;
        }
        let t_trap = base + gain;
        let (mut fall, mut total) = (0.0f64, 0.0f64);
        for &r in &replies {
            let mut gc = child.clone();
            gc.play_unchecked(r);
            let natural = if !gc.checkers().is_empty() {
                2.0
            } else if is_capture(&child, r) {
                3.0
            } else {
                1.0
            };
            total += natural;
            s.hashes.push(board.hash());
            s.hashes.push(child.hash());
            s.stack[0].mv = Some(m);
            s.stack[0].cont = pc12(stm, piece) * 64 + m.to as usize;
            let rp = child.piece_on(r.from).unwrap();
            s.stack[1].mv = Some(r);
            s.stack[1].cont = pc12(!stm, rp) * 64 + r.to as usize;
            s.root_depth = dr + 2;
            let v = s.search(&gc, dr, t_trap - 1, t_trap, 2, false);
            s.hashes.pop();
            s.hashes.pop();
            if s.stop.load(Ordering::Relaxed) {
                break 'cand;
            }
            if v >= t_trap {
                fall += natural;
            }
        }
        rates.push((m, fall / total));
    }
    let best_rate = rates.iter().find(|(m, _)| *m == bm).map(|x| x.1)?;
    let (m, rate) = rates.iter().copied().filter(|(m, _)| *m != bm).fold(None, |acc: Option<(Move, f64)>, x| match acc {
        Some(a) if a.1 >= x.1 => Some(a),
        _ => Some(x),
    })?;
    if rate >= 0.2 && rate >= best_rate + 0.15 {
        Some((m, rate, best_rate))
    } else {
        None
    }
}

/// Play for traps when clearly worse (between these scores, in centipawns). Analysis turns it off.
pub static SWINDLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
/// Whether the last search picked a swindle move.
pub static LAST_SWINDLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
const SWINDLE_MIN: i32 = 150;
const SWINDLE_MAX: i32 = 2500;

/// Prefer sacrificial mates over the fastest one ("finish beautifully"). Analysis turns it off.
pub static BEAUTIFUL_MATES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// A self-contained node-limited search for data generation: its own TT, one thread, no
/// personality tricks at the root beyond what the global settings say. Iterates until
/// `soft_nodes` have been searched (finishing the iteration in progress, hard-capped at
/// `hard_nodes`). Returns (best move, score from the side to move's view).
pub struct NodeSearcher {
    s: Searcher,
}

impl NodeSearcher {
    pub fn new(tt_mb: usize) -> Self {
        let tt = Arc::new(TranspositionTable::new(tt_mb));
        let s = Searcher::new(tt, Arc::new(AtomicBool::new(false)), Arc::new(AtomicU64::new(0)), true);
        Self { s }
    }

    /// Nodes of the latest search.
    pub fn nodes(&self) -> u64 {
        self.s.nodes
    }

    pub fn new_game(&mut self) {
        self.s.tt.clear();
        self.s.history = Box::new([[[0; 64]; 64]; 2]);
        self.s.cont_hist.iter_mut().for_each(|v| *v = 0);
        self.s.capt_hist = Box::new([[[0; 6]; 64]; 12]);
        self.s.counter = Box::new([[None; 64]; 12]);
    }

    pub fn search(&mut self, board: &Board, history: &[u64], soft_nodes: u64, hard_nodes: u64) -> (Option<Move>, i32) {
        let s = &mut self.s;
        s.tt.new_search();
        s.stop.store(false, Ordering::Relaxed);
        s.shared_nodes.store(0, Ordering::Relaxed);
        s.nodes = 0;
        s.hashes.clear();
        s.hashes.extend_from_slice(history);
        if s.hashes.last() == Some(&board.hash()) {
            s.hashes.pop();
        }
        s.root_color = board.side_to_move();
        s.start = Instant::now();
        s.hard_limit = None;
        s.node_limit = Some(hard_nodes);
        s.killers = [[None; 2]; MAX_PLY + 2];
        let mut best_move = None;
        let mut best_score = 0;
        for depth in 1..=(MAX_PLY as i32 - 8) {
            s.root_depth = depth;
            s.seldepth = 0;
            let score = aspiration(s, board, depth, best_score);
            if s.stop.load(Ordering::Relaxed) && depth > 1 {
                break;
            }
            if let Some(&m) = s.root_pv().first() {
                best_move = Some(m);
            }
            best_score = score;
            if s.nodes >= soft_nodes || best_score.abs() >= MATE_BOUND {
                break;
            }
        }
        if best_move.is_none() {
            board.generate_moves(|mvs| {
                best_move = mvs.into_iter().next();
                true
            });
        }
        (best_move, best_score)
    }
}

fn aspiration(s: &mut Searcher, board: &Board, depth: i32, prev: i32) -> i32 {
    if let Ok(v) = std::env::var("AGGRO_DBGWIN") {
        let mut it = v.split(',').map(|x| x.parse::<i32>().unwrap());
        let lo = it.next().unwrap();
        let hi = it.next().unwrap_or(lo + 1);
        return s.search(board, depth, lo, hi, 0, false);
    }
    let mut second_look = false;
    loop {
        let mut delta = 20;
        let (mut alpha, mut beta) = if depth >= 5 && prev.abs() < MATE_BOUND {
            (prev - delta, prev + delta)
        } else {
            (-INF, INF)
        };
        let score = loop {
            let score = s.search(board, depth, alpha, beta, 0, false);
            if s.stop.load(Ordering::Relaxed) {
                return score;
            }
            if score <= alpha {
                beta = (alpha + beta) / 2;
                alpha = (score - delta).max(-INF);
            } else if score >= beta {
                beta = (score + delta).min(INF);
            } else {
                break score;
            }
            delta += delta;
            if delta > 1000 {
                alpha = -INF;
                beta = INF;
            }
        };
        // Second look (long thinks): when the score collapses from one depth to the next, the
        // fall is searched once more with an empty table. In positions decided by zugzwang a
        // chain of shallow fail-low bounds left in the table can keep "refuting" the winning
        // move at every later depth without ever being searched again (the null move's
        // reduction grows with the depth, so the old entries always look deep enough).
        let fall = COLLAPSE_LOOK.load(Ordering::Relaxed);
        if second_look
            || fall <= 0
            || !deep()
            || depth < 10
            || prev.abs() >= MATE_BOUND
            || score.abs() >= MATE_BOUND
            || score > prev - fall
            || s.second_looks >= 3
        {
            return score;
        }
        second_look = true;
        s.second_looks += 1;
        s.tt.clear();
    }
}
