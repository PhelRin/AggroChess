//! Moves and castling rights as a GUI writes them, in standard chess and in Chess960.
//!
//! Inside the engine castling is always "the king takes his own rook" (`e1h1`). A GUI expects
//! `e1g1` in standard chess and the king-takes-rook form once it has set `UCI_Chess960`.

use cozy_chess::{Board, Color, File, Move, MoveParseError, Rank};
use std::sync::atomic::{AtomicBool, Ordering};

/// `UCI_Chess960`: castling is written king-takes-rook, and castling rights may name any rook.
pub static CHESS960: AtomicBool = AtomicBool::new(false);

pub fn chess960() -> bool {
    CHESS960.load(Ordering::Relaxed)
}

/// The move as the GUI expects it.
pub fn show(board: &Board, mv: Move) -> String {
    if chess960() {
        mv.to_string()
    } else {
        cozy_chess::util::display_uci_move(board, mv).to_string()
    }
}

/// Reads a move of the GUI. In Chess960 `e1h1` castles; `e1g1` is still understood when the king
/// cannot simply walk there.
pub fn parse(board: &Board, s: &str) -> Result<Move, MoveParseError> {
    if chess960() {
        let raw: Move = s.parse()?;
        if board.is_legal(raw) {
            return Ok(raw);
        }
    }
    cozy_chess::util::parse_uci_move(board, s)
}

/// Castling rights of a Chess960 FEN as rook files (Shredder-FEN, what `Board::from_fen` reads).
/// `K` and `Q` mean the outermost rook on that side of the king (X-FEN); a letter A to H names the
/// rook's file. Rights without such a rook, or with the king off his first rank, are dropped.
pub fn shredder_rights(placement: &str, rights: &str) -> String {
    let rows: Vec<Vec<Option<char>>> = placement
        .split('/')
        .map(|r| {
            r.chars()
                .flat_map(|c| match c.to_digit(10) {
                    Some(n) => vec![None; n as usize],
                    None => vec![Some(c)],
                })
                .collect()
        })
        .collect();
    let mut out = String::new();
    for color in [Color::White, Color::Black] {
        let white = color == Color::White;
        let own = |c: char| if white { c.to_ascii_uppercase() } else { c.to_ascii_lowercase() };
        let Some(row) = (if white { rows.last() } else { rows.first() }) else { continue };
        let Some(king) = row.iter().position(|&c| c == Some(own('k'))) else { continue };
        let rook = |f: usize| row.get(f).copied().flatten() == Some(own('r'));
        let (mut short, mut long) = (None, None);
        for c in rights.chars().filter(|c| c.is_ascii_uppercase() == white) {
            match c.to_ascii_lowercase() {
                'k' => short = short.or((king + 1..row.len()).rev().find(|&f| rook(f))),
                'q' => long = long.or((0..king).find(|&f| rook(f))),
                l @ 'a'..='h' => {
                    let f = l as usize - 'a' as usize;
                    if rook(f) {
                        if f > king { short = short.or(Some(f)) } else { long = long.or(Some(f)) }
                    }
                }
                _ => {}
            }
        }
        for f in [short, long].into_iter().flatten() {
            out.push(own((b'a' + f as u8) as char));
        }
    }
    if out.is_empty() { "-".into() } else { out }
}

/// Could this position have come from the standard start (as far as castling can tell)?
pub fn standard_castling(board: &Board) -> bool {
    [Color::White, Color::Black].into_iter().all(|c| {
        let r = board.castle_rights(c);
        let king_home = board.king(c) == cozy_chess::Square::new(File::E, Rank::First.relative_to(c));
        (r.short.is_none() || (r.short == Some(File::H) && king_home)) && (r.long.is_none() || (r.long == Some(File::A) && king_home))
    })
}
