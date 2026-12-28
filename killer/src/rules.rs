//! Small helpers on top of cozy-chess: moves in 16 bits, exchanges, attacks, piece keys.

use crate::nnue::{Change, Changes};
use cozy_chess::*;

pub const VAL: [i32; 6] = [100, 310, 330, 500, 950, 0];

/// The piece on a square, without a chain of unpredictable branches.
#[inline(always)]
pub fn on(b: &Board, s: Square) -> Option<Piece> {
    if !b.occupied().has(s) {
        return None;
    }
    let at = |p: Piece| (b.pieces(p).0 >> s as u32 & 1) as usize;
    Some(Piece::index(at(Piece::Knight) + 2 * at(Piece::Bishop) + 3 * at(Piece::Rook) + 4 * at(Piece::Queen) + 5 * at(Piece::King)))
}

pub fn pack(m: Move) -> u16 {
    (m.from as u16) | (m.to as u16) << 6 | m.promotion.map_or(0, |p| p as u16) << 12
}

pub fn unpack(m: u16) -> Move {
    let p = m >> 12;
    Move { from: Square::index(m as usize & 63), to: Square::index(m as usize >> 6 & 63), promotion: (p != 0).then(|| Piece::index(p as usize)) }
}

#[inline]
pub fn is_castle(b: &Board, m: Move) -> bool {
    b.colors(b.side_to_move()).has(m.to)
}

/// The piece a move takes, en passant included.
#[inline]
pub fn victim(b: &Board, m: Move) -> Option<Piece> {
    if is_castle(b, m) {
        return None;
    }
    on(b, m.to).or_else(|| (m.from.file() != m.to.file() && b.pieces(Piece::Pawn).has(m.from)).then_some(Piece::Pawn))
}

#[inline]
pub fn is_noisy(b: &Board, m: Move) -> bool {
    m.promotion == Some(Piece::Queen) || victim(b, m).is_some()
}

pub fn changes(b: &Board, m: Move) -> Changes {
    let us = b.side_to_move();
    let p = on(b, m.from).unwrap();
    let c = |color, piece, sq| Some(Change { color, piece, sq });
    if is_castle(b, m) {
        let (k, r) = if m.to.file() > m.from.file() { (File::G, File::F) } else { (File::C, File::D) };
        let rank = m.from.rank();
        return Changes { add: [c(us, Piece::King, Square::new(k, rank)), c(us, Piece::Rook, Square::new(r, rank))], sub: [c(us, Piece::King, m.from), c(us, Piece::Rook, m.to)] };
    }
    let taken = match on(b, m.to) {
        Some(v) => c(!us, v, m.to),
        None if p == Piece::Pawn && m.from.file() != m.to.file() => c(!us, Piece::Pawn, Square::new(m.to.file(), m.from.rank())),
        None => None,
    };
    Changes { add: [c(us, m.promotion.unwrap_or(p), m.to), None], sub: [c(us, p, m.from), taken] }
}

/// Everything `by` attacks, and what its lesser pieces attack: [pawns, minors too, rooks too].
pub fn attacks(b: &Board, by: Color) -> [BitBoard; 4] {
    let occ = b.occupied() & !b.colored_pieces(!by, Piece::King);
    let mut pawns = BitBoard::EMPTY;
    for s in b.colored_pieces(by, Piece::Pawn) {
        pawns |= get_pawn_attacks(s, by);
    }
    let mut minors = pawns;
    for s in b.colored_pieces(by, Piece::Knight) {
        minors |= get_knight_moves(s);
    }
    for s in b.colored_pieces(by, Piece::Bishop) {
        minors |= get_bishop_moves(s, occ);
    }
    let mut rooks = minors;
    for s in b.colored_pieces(by, Piece::Rook) {
        rooks |= get_rook_moves(s, occ);
    }
    let mut all = rooks | get_king_moves(b.king(by));
    for s in b.colored_pieces(by, Piece::Queen) {
        all |= get_rook_moves(s, occ) | get_bishop_moves(s, occ);
    }
    [pawns, minors, rooks, all]
}

/// Does the exchange started by `m` win at least `goal`?
pub fn see(b: &Board, m: Move, goal: i32) -> bool {
    if is_castle(b, m) {
        return goal <= 0;
    }
    let mut p = on(b, m.from).unwrap();
    let vic = victim(b, m);
    let mut bal = vic.map_or(0, |v| VAL[v as usize]) - goal;
    if let Some(q) = m.promotion {
        bal += VAL[q as usize] - VAL[0];
        p = q;
    }
    if bal < 0 {
        return false;
    }
    bal -= VAL[p as usize];
    if bal >= 0 {
        return true;
    }
    let mut occ = (b.occupied() & !m.from.bitboard()) | m.to.bitboard();
    if vic.is_some() && on(b, m.to).is_none() {
        occ &= !Square::new(m.to.file(), m.from.rank()).bitboard();
    }
    let diag = b.pieces(Piece::Bishop) | b.pieces(Piece::Queen);
    let line = b.pieces(Piece::Rook) | b.pieces(Piece::Queen);
    let mut att = (get_pawn_attacks(m.to, Color::White) & b.colored_pieces(Color::Black, Piece::Pawn))
        | (get_pawn_attacks(m.to, Color::Black) & b.colored_pieces(Color::White, Piece::Pawn))
        | (get_knight_moves(m.to) & b.pieces(Piece::Knight))
        | (get_king_moves(m.to) & b.pieces(Piece::King))
        | (get_bishop_moves(m.to, occ) & diag)
        | (get_rook_moves(m.to, occ) & line);
    let mut stm = !b.side_to_move();
    loop {
        att &= occ;
        let own = att & b.colors(stm);
        if own.is_empty() {
            break;
        }
        let mut pc = Piece::King;
        for x in [Piece::Pawn, Piece::Knight, Piece::Bishop, Piece::Rook, Piece::Queen] {
            if !(own & b.pieces(x)).is_empty() {
                pc = x;
                break;
            }
        }
        occ &= !(own & b.pieces(pc)).next_square().unwrap().bitboard();
        if matches!(pc, Piece::Pawn | Piece::Bishop | Piece::Queen) {
            att |= get_bishop_moves(m.to, occ) & diag;
        }
        if matches!(pc, Piece::Rook | Piece::Queen) {
            att |= get_rook_moves(m.to, occ) & line;
        }
        stm = !stm;
        bal = -bal - 1 - VAL[pc as usize];
        if bal >= 0 {
            // a king cannot take into a defended square
            if pc == Piece::King && !(att & occ & b.colors(stm)).is_empty() {
                stm = !stm;
            }
            break;
        }
    }
    b.side_to_move() != stm
}

const fn rnd(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E3779B97F4A7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D049BB133111EB);
    x ^ (x >> 31)
}

static RND: [u64; 1024] = {
    let mut t = [0; 1024];
    let mut i = 0;
    while i < 1024 {
        t[i] = rnd(((i >> 9) as u64) << 16 | ((i >> 6 & 7) as u64) << 8 | (i & 63) as u64);
        i += 1;
    }
    t
};

/// Keys of parts of the position, for the tables that learn how wrong the evaluation is.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Keys {
    pub pawn: u64,
    pub minor: u64,
    pub side: [u64; 2],
}

impl Keys {
    fn flip(&mut self, c: Change) {
        let k = RND[(c.color as usize) << 9 | (c.piece as usize) << 6 | c.sq as usize];
        match c.piece {
            Piece::Pawn => self.pawn ^= k,
            p => {
                self.side[c.color as usize] ^= k;
                if matches!(p, Piece::Knight | Piece::Bishop | Piece::King) {
                    self.minor ^= k;
                }
            }
        }
    }

    pub fn of(b: &Board) -> Keys {
        let mut k = Keys::default();
        for color in [Color::White, Color::Black] {
            for piece in Piece::ALL {
                for sq in b.colored_pieces(color, piece) {
                    k.flip(Change { color, piece, sq });
                }
            }
        }
        k
    }

    /// Where the position lives in the transposition table.
    #[inline]
    pub fn place(&self, stm: Color) -> u64 {
        self.pawn ^ self.side[0].rotate_left(1) ^ self.side[1].rotate_left(1) ^ if stm == Color::White { 0 } else { 0x9E3779B97F4A7C15 }
    }

    pub fn after(mut self, ch: &Changes) -> Keys {
        for c in ch.add.iter().chain(&ch.sub).flatten() {
            self.flip(*c);
        }
        self
    }
}
