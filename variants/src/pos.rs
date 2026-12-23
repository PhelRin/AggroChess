//! Positions, moves and the rules of the seven variants.

use crate::bb::{self, Bits};

pub const P: usize = 0;
pub const N: usize = 1;
pub const B: usize = 2;
pub const R: usize = 3;
pub const Q: usize = 4;
pub const K: usize = 5;
pub const NONE: u8 = 6;
pub const NO_SQ: u8 = 64;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Variant {
    Crazyhouse,
    Atomic,
    Antichess,
    Horde,
    KingOfTheHill,
    ThreeCheck,
    RacingKings,
}
use Variant::*;

pub const VARIANTS: [Variant; 7] = [Crazyhouse, Atomic, Antichess, Horde, KingOfTheHill, ThreeCheck, RacingKings];

impl Variant {
    /// The name GUIs use under `UCI_Variant`.
    pub fn uci(self) -> &'static str {
        ["crazyhouse", "atomic", "antichess", "horde", "kingofthehill", "3check", "racingkings"][self as usize]
    }
    pub fn from_name(s: &str) -> Option<Variant> {
        let n: String = s.to_lowercase().chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        Some(match n.as_str() {
            "crazyhouse" | "zh" | "house" => Crazyhouse,
            "atomic" => Atomic,
            "antichess" | "giveaway" => Antichess,
            "horde" => Horde,
            "kingofthehill" | "koth" => KingOfTheHill,
            "3check" | "threecheck" => ThreeCheck,
            "racingkings" | "race" => RacingKings,
            _ => return None,
        })
    }
    pub fn start_fen(self) -> &'static str {
        match self {
            Crazyhouse => "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR[] w KQkq - 0 1",
            Antichess => "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w - - 0 1",
            Horde => "rnbqkbnr/pppppppp/8/1PP2PP1/PPPPPPPP/PPPPPPPP/PPPPPPPP/PPPPPPPP w kq - 0 1",
            ThreeCheck => "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 3+3 0 1",
            RacingKings => "8/8/8/8/8/8/krbnNBRK/qrbnNBRQ w - - 0 1",
            _ => "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1",
        }
    }
}

/// A move in 16 bits: to (6), from (6), kind (4). Kinds: 0 plain, 1 castling (`to` is the king's
/// target square), 2-6 promotion to N B R Q K, 8-12 drop of P N B R Q (`from` unused).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Move(pub u16);

impl Move {
    pub const NULL: Move = Move(0);
    #[inline(always)]
    pub fn new(from: usize, to: usize, kind: u16) -> Move {
        Move(to as u16 | (from as u16) << 6 | kind << 12)
    }
    #[inline(always)]
    pub fn to(self) -> usize {
        (self.0 & 63) as usize
    }
    #[inline(always)]
    pub fn from(self) -> usize {
        (self.0 >> 6 & 63) as usize
    }
    #[inline(always)]
    pub fn kind(self) -> u16 {
        self.0 >> 12
    }
    #[inline(always)]
    pub fn promo(self) -> Option<usize> {
        let k = self.kind();
        (2..=6).contains(&k).then(|| k as usize - 1)
    }
    #[inline(always)]
    pub fn drop(self) -> Option<usize> {
        let k = self.kind();
        (k >= 8).then(|| k as usize - 8)
    }
    pub fn is_null(self) -> bool {
        self.0 == 0
    }
}

pub fn sq_name(s: usize) -> String {
    format!("{}{}", (b'a' + (s & 7) as u8) as char, (b'1' + (s >> 3) as u8) as char)
}

fn parse_sq(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    (b.len() == 2 && (b'a'..=b'h').contains(&b[0]) && (b'1'..=b'8').contains(&b[1])).then(|| (b[1] - b'1') as usize * 8 + (b[0] - b'a') as usize)
}

impl std::fmt::Display for Move {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.is_null() {
            return f.write_str("0000");
        }
        if let Some(p) = self.drop() {
            return write!(f, "{}@{}", ["P", "N", "B", "R", "Q"][p], sq_name(self.to()));
        }
        write!(f, "{}{}", sq_name(self.from()), sq_name(self.to()))?;
        match self.promo() {
            Some(p) => f.write_str(["p", "n", "b", "r", "q", "k"][p]),
            None => Ok(()),
        }
    }
}

// ---- Zobrist keys ----
const fn mix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}
const fn keys<const L: usize>(seed: u64) -> [u64; L] {
    let mut t = [0; L];
    let mut i = 0;
    while i < L {
        t[i] = mix(seed.wrapping_add((i as u64).wrapping_mul(0x1234_5678_9ABC_DEF1)));
        i += 1;
    }
    t
}
static Z_PIECE: [u64; 768] = keys(1);
static Z_POCKET: [u64; 2 * 5 * 32] = keys(2);
static Z_EP: [u64; 8] = keys(3);
static Z_CASTLE: [u64; 4] = keys(4);
static Z_CHECKS: [u64; 8] = keys(5);
static Z_PROMO: [u64; 64] = keys(6);
const Z_STM: u64 = mix(77);

#[derive(Clone)]
pub struct Pos {
    pub v: Variant,
    /// side to move: 0 white, 1 black
    pub stm: usize,
    pub by: [[u64; 6]; 2],
    pub col: [u64; 2],
    pub mail: [u8; 64],
    /// castling rights: [colour][0 short, 1 long]
    pub castle: [[bool; 2]; 2],
    pub ep: u8,
    pub half: u16,
    pub full: u16,
    /// crazyhouse: pieces in hand
    pub pocket: [[u8; 5]; 2],
    /// crazyhouse: promoted pieces (they go to the pocket as pawns)
    pub promoted: u64,
    /// three-check: checks given
    pub checks: [u8; 2],
    /// is the side to move in check (always false where kings are ordinary or missing)
    pub check: bool,
    pub hash: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum End {
    Win,
    Loss,
    Draw,
}

pub struct List {
    pub m: [Move; 512],
    pub n: usize,
}
impl List {
    pub fn new() -> List {
        List { m: [Move::NULL; 512], n: 0 }
    }
    #[inline(always)]
    pub fn push(&mut self, m: Move) {
        if self.n < 512 {
            self.m[self.n] = m;
            self.n += 1;
        }
    }
    pub fn as_slice(&self) -> &[Move] {
        &self.m[..self.n]
    }
}

impl Pos {
    pub fn start(v: Variant) -> Pos {
        Pos::from_fen(v, v.start_fen()).unwrap()
    }

    #[inline(always)]
    pub fn occ(&self) -> u64 {
        self.col[0] | self.col[1]
    }

    #[inline(always)]
    pub fn king(&self, c: usize) -> Option<usize> {
        let k = self.by[c][K];
        (k != 0).then(|| k.trailing_zeros() as usize)
    }

    #[inline(always)]
    fn put(&mut self, c: usize, p: usize, s: usize) {
        self.by[c][p] |= 1 << s;
        self.col[c] |= 1 << s;
        self.mail[s] = p as u8;
        self.hash ^= Z_PIECE[c * 384 + p * 64 + s];
    }

    #[inline(always)]
    fn take(&mut self, c: usize, s: usize) -> usize {
        let p = self.mail[s] as usize;
        self.by[c][p] &= !(1 << s);
        self.col[c] &= !(1 << s);
        self.mail[s] = NONE;
        self.hash ^= Z_PIECE[c * 384 + p * 64 + s];
        if self.promoted >> s & 1 != 0 {
            self.promoted ^= 1 << s;
            self.hash ^= Z_PROMO[s];
        }
        p
    }

    #[inline(always)]
    fn set_pocket(&mut self, c: usize, p: usize, n: u8) {
        self.hash ^= Z_POCKET[(c * 5 + p) * 32 + self.pocket[c][p] as usize];
        self.pocket[c][p] = n.min(31);
        self.hash ^= Z_POCKET[(c * 5 + p) * 32 + self.pocket[c][p] as usize];
    }

    /// Pieces of colour `by` attacking `s`.
    pub fn attackers(&self, s: usize, by: usize, occ: u64) -> u64 {
        let b = &self.by[by];
        (bb::PAWN[by ^ 1][s] & b[P])
            | (bb::KNIGHT[s] & b[N])
            | (bb::KING[s] & b[K])
            | (bb::bishop(s, occ) & (b[B] | b[Q]))
            | (bb::rook(s, occ) & (b[R] | b[Q]))
    }

    /// Would a king of the other colour on `s` stand in check from `by`?
    fn king_hit(&self, s: usize, by: usize, occ: u64) -> bool {
        if self.v == Atomic && bb::KING[s] & self.by[by][K] != 0 {
            return false; // touching kings: taking would blow up both
        }
        self.attackers(s, by, occ) != 0
    }

    pub fn in_check(&self, c: usize) -> bool {
        if self.v == Antichess {
            return false;
        }
        match self.king(c) {
            Some(k) => self.king_hit(k, c ^ 1, self.occ()),
            None => false,
        }
    }

    /// Does the variant's own rule already decide this position? From the side to move's view.
    pub fn variant_end(&self) -> Option<End> {
        let (us, them) = (self.stm, self.stm ^ 1);
        match self.v {
            Atomic if self.by[us][K] == 0 => Some(End::Loss),
            Atomic if self.by[them][K] == 0 => Some(End::Win),
            Antichess if self.col[us] == 0 => Some(End::Win),
            Antichess if self.col[them] == 0 => Some(End::Loss),
            Horde if self.col[0] == 0 => Some(if us == 0 { End::Loss } else { End::Win }),
            KingOfTheHill if self.by[them][K] & bb::HILL != 0 => Some(End::Loss),
            KingOfTheHill if self.by[us][K] & bb::HILL != 0 => Some(End::Win),
            ThreeCheck if self.checks[them] >= 3 => Some(End::Loss),
            ThreeCheck if self.checks[us] >= 3 => Some(End::Win),
            RacingKings => {
                let goal = |c: usize| self.by[c][K] & bb::RANK_8 != 0;
                match (goal(0), goal(1)) {
                    (true, true) => Some(End::Draw),
                    (false, true) => Some(if us == 1 { End::Win } else { End::Loss }),
                    // Black, to move, may still reach the last rank at once and draw
                    (true, false) if us == 1 => {
                        let k = self.king(1).unwrap();
                        let reach = bb::KING[k] & bb::RANK_8 & !self.col[1];
                        let can = Bits(reach).any(|t| {
                            let occ = self.occ() & !(1 << k) | 1 << t;
                            self.attackers(t, 0, occ) & !(1u64 << t) == 0 && self.legal(Move::new(k, t, 0))
                        });
                        if can { None } else { Some(End::Loss) }
                    }
                    (true, false) => Some(End::Win),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// The position after `m` (pseudo-legal moves are fine).
    pub fn make(&self, m: Move) -> Pos {
        let mut n = self.clone();
        let (us, them) = (self.stm, self.stm ^ 1);
        n.half += 1;
        if self.ep != NO_SQ {
            n.hash ^= Z_EP[self.ep as usize & 7];
            n.ep = NO_SQ;
        }
        let to = m.to();
        if let Some(p) = m.drop() {
            n.put(us, p, to);
            n.set_pocket(us, p, self.pocket[us][p] - 1);
            if p == P {
                n.half = 0;
            }
        } else {
            let from = m.from();
            let was_promoted = self.promoted >> from & 1 != 0;
            let p = n.take(us, from);
            if m.kind() == 1 {
                let short = to > from;
                let base = from & 56;
                let (rf, rt) = if short { (base + 7, base + 5) } else { (base, base + 3) };
                n.take(us, rf);
                n.put(us, K, to);
                n.put(us, R, rt);
            } else {
                let mut cap_sq = to;
                if p == P && to as u8 == self.ep {
                    cap_sq = if us == 0 { to - 8 } else { to + 8 };
                }
                let captured = self.mail[cap_sq] != NONE;
                if captured {
                    let as_pawn = self.promoted >> cap_sq & 1 != 0;
                    let c = n.take(them, cap_sq);
                    n.half = 0;
                    if self.v == Crazyhouse && c != K {
                        let into = if as_pawn { P } else { c };
                        let have = n.pocket[us][into];
                        n.set_pocket(us, into, have + 1);
                    }
                }
                if captured && self.v == Atomic {
                    // the capturing piece is gone already; so is every piece but pawns around it
                    for s in Bits(bb::KING[to] & n.occ()) {
                        if n.mail[s] as usize != P {
                            let c = (n.col[1] >> s & 1) as usize;
                            n.take(c, s);
                        }
                    }
                } else {
                    n.put(us, m.promo().unwrap_or(p), to);
                    if self.v == Crazyhouse && (was_promoted || m.promo().is_some()) {
                        n.promoted |= 1 << to;
                        n.hash ^= Z_PROMO[to];
                    }
                }
                if p == P {
                    n.half = 0;
                    if to.abs_diff(from) == 16 && (8..56).contains(&from) {
                        let e = (to + from) / 2;
                        if bb::PAWN[us][e] & n.by[them][P] != 0 {
                            n.ep = e as u8;
                            n.hash ^= Z_EP[e & 7];
                        }
                    }
                }
            }
        }
        // castling rights go with their king or rook
        for c in 0..2 {
            for side in 0..2 {
                if n.castle[c][side] {
                    let base = c * 56;
                    let rook = base + if side == 0 { 7 } else { 0 };
                    if n.by[c][K] >> (base + 4) & 1 == 0 || n.by[c][R] >> rook & 1 == 0 {
                        n.castle[c][side] = false;
                        n.hash ^= Z_CASTLE[c * 2 + side];
                    }
                }
            }
        }
        if us == 1 {
            n.full += 1;
        }
        n.stm = them;
        n.hash ^= Z_STM;
        n.check = n.in_check(them);
        if self.v == ThreeCheck && n.check && n.checks[us] < 3 {
            n.hash ^= Z_CHECKS[us * 4 + n.checks[us] as usize];
            n.checks[us] += 1;
            n.hash ^= Z_CHECKS[us * 4 + n.checks[us] as usize];
        }
        n
    }

    /// Passes the move (null-move search only).
    pub fn pass(&self) -> Pos {
        let mut n = self.clone();
        if n.ep != NO_SQ {
            n.hash ^= Z_EP[n.ep as usize & 7];
            n.ep = NO_SQ;
        }
        n.half += 1;
        n.stm ^= 1;
        n.hash ^= Z_STM;
        n.check = n.in_check(n.stm);
        n
    }

    /// Was the move that led to `after` allowed, as far as the kings are concerned?
    pub fn ok_after(&self, after: &Pos) -> bool {
        let us = self.stm;
        match self.v {
            Antichess => true,
            Atomic => after.by[us][K] != 0 && (after.by[us ^ 1][K] == 0 || !after.in_check(us)),
            RacingKings => !after.check && !after.in_check(us),
            _ => !after.in_check(us),
        }
    }

    pub fn legal(&self, m: Move) -> bool {
        self.ok_after(&self.make(m))
    }

    /// Captures are compulsory in antichess: is there one?
    fn must_capture(&self) -> bool {
        let us = self.stm;
        let enemy = self.col[us ^ 1];
        let occ = self.occ();
        let ep = if self.ep != NO_SQ { 1u64 << self.ep } else { 0 };
        for p in 0..6 {
            for s in Bits(self.by[us][p]) {
                let a = piece_attacks(p, us, s, occ);
                if a & (enemy | if p == P { ep } else { 0 }) != 0 {
                    return true;
                }
            }
        }
        false
    }

    /// Pseudo-legal moves (kings may be left in check: see `ok_after`). With `noisy`, only
    /// captures and promotions.
    pub fn moves(&self, l: &mut List, noisy: bool) {
        let (us, them) = (self.stm, self.stm ^ 1);
        let occ = self.occ();
        let enemy = self.col[them];
        let forced = self.v == Antichess && self.must_capture();
        let targets = if noisy || forced { enemy } else { !self.col[us] };
        let b = &self.by[us];

        // pawns
        let last = if us == 0 { bb::RANK_8 } else { bb::RANK_1 };
        let ep = if self.ep != NO_SQ { 1u64 << self.ep } else { 0 };
        for s in Bits(b[P]) {
            let mut t = bb::PAWN[us][s] & (enemy | ep);
            if !forced {
                let one = if us == 0 { (1u64 << s) << 8 } else { (1u64 << s) >> 8 } & !occ;
                if one != 0 {
                    t |= if noisy { one & last } else { one };
                    let r = s >> 3;
                    let home = if us == 0 { r == 1 || (self.v == Horde && r == 0) } else { r == 6 };
                    if home && !noisy {
                        t |= if us == 0 { one << 8 } else { one >> 8 } & !occ;
                    }
                }
            }
            for to in Bits(t) {
                if last >> to & 1 != 0 {
                    for k in [5, 4, 3, 2] {
                        l.push(Move::new(s, to, k));
                    }
                    if self.v == Antichess {
                        l.push(Move::new(s, to, 6));
                    }
                } else {
                    l.push(Move::new(s, to, 0));
                }
            }
        }
        for s in Bits(b[N]) {
            for to in Bits(bb::KNIGHT[s] & targets) {
                l.push(Move::new(s, to, 0));
            }
        }
        for s in Bits(b[B] | b[Q]) {
            for to in Bits(bb::bishop(s, occ) & targets) {
                l.push(Move::new(s, to, 0));
            }
        }
        for s in Bits(b[R] | b[Q]) {
            for to in Bits(bb::rook(s, occ) & targets) {
                l.push(Move::new(s, to, 0));
            }
        }
        for s in Bits(b[K]) {
            let t = if self.v == Atomic { targets & !enemy } else { targets };
            for to in Bits(bb::KING[s] & t) {
                l.push(Move::new(s, to, 0));
            }
        }
        if noisy {
            return;
        }
        // castling
        if !self.check {
            for side in 0..2 {
                if self.castle[us][side] {
                    let k = us * 56 + 4;
                    let (clear, a, b) = if side == 0 { (0b110_0000u64, k + 1, k + 2) } else { (0b1110, k - 1, k - 2) };
                    if occ & clear << (us * 56) == 0 && !self.king_hit(a, them, occ) && !self.king_hit(b, them, occ) {
                        l.push(Move::new(k, b, 1));
                    }
                }
            }
        }
        // drops
        if self.v == Crazyhouse && self.pocket[us] != [0; 5] {
            let mut t = !occ;
            if self.check {
                // only a drop between the king and a single sliding attacker helps
                let k = self.king(us).unwrap_or(0);
                let a = self.attackers(k, them, occ);
                t = if a.count_ones() == 1 { bb::between(k, a.trailing_zeros() as usize) } else { 0 };
            }
            for p in (0..5).rev() {
                if self.pocket[us][p] > 0 {
                    let t = if p == P { t & !(bb::RANK_1 | bb::RANK_8) } else { t };
                    for to in Bits(t) {
                        l.push(Move::new(0, to, 8 + p as u16));
                    }
                }
            }
        }
    }

    pub fn legal_moves(&self) -> Vec<Move> {
        let mut l = List::new();
        self.moves(&mut l, false);
        l.as_slice().iter().copied().filter(|&m| self.legal(m)).collect()
    }

    /// How the game stands, for the side to move, when it is over by the rules (repetition and
    /// the fifty-move rule aside).
    pub fn outcome(&self) -> Option<End> {
        if let Some(e) = self.variant_end() {
            return Some(e);
        }
        if self.legal_moves().is_empty() {
            return Some(self.no_moves());
        }
        None
    }

    /// The result for the side to move when it has no legal move.
    pub fn no_moves(&self) -> End {
        if self.v == Antichess {
            End::Win
        } else if self.check {
            End::Loss
        } else {
            End::Draw
        }
    }

    pub fn parse_move(&self, s: &str) -> Option<Move> {
        let lower = s.to_lowercase();
        self.legal_moves().into_iter().find(|m| {
            let t = m.to_string().to_lowercase();
            // castling is also understood as king takes rook
            t == lower || (m.kind() == 1 && lower == format!("{}{}", sq_name(m.from()), sq_name(if m.to() > m.from() { m.from() + 3 } else { m.from() - 4 })))
        })
    }

    pub fn from_fen(v: Variant, fen: &str) -> Result<Pos, String> {
        let mut f = fen.split_whitespace();
        let board = f.next().ok_or("empty FEN")?;
        let mut p = Pos {
            v,
            stm: 0,
            by: [[0; 6]; 2],
            col: [0; 2],
            mail: [NONE; 64],
            castle: [[false; 2]; 2],
            ep: NO_SQ,
            half: 0,
            full: 1,
            pocket: [[0; 5]; 2],
            promoted: 0,
            checks: [0; 2],
            check: false,
            hash: 0,
        };
        for c in 0..2 {
            for q in 0..5 {
                p.hash ^= Z_POCKET[(c * 5 + q) * 32];
            }
        }
        // the pocket: "[QRpp]" after the board, or a ninth "rank"
        let (rows, mut hand) = match board.split_once('[') {
            Some((a, b)) => (a, b.trim_end_matches(']').to_string()),
            None => (board, String::new()),
        };
        let mut rows: Vec<&str> = rows.split('/').collect();
        if rows.len() == 9 {
            hand = rows.pop().unwrap().to_string();
        }
        if rows.len() != 8 {
            return Err("the board needs eight ranks".into());
        }
        let piece = |c: char| "pnbrqk".find(c.to_ascii_lowercase()).map(|i| (c.is_ascii_lowercase() as usize, i));
        for (i, row) in rows.iter().enumerate() {
            let mut x = 0;
            for c in row.chars() {
                if let Some(n) = c.to_digit(10) {
                    x += n as usize;
                } else if c == '~' {
                    if x == 0 {
                        return Err("misplaced ~".into());
                    }
                    let s = (7 - i) * 8 + x - 1;
                    p.promoted |= 1 << s;
                    p.hash ^= Z_PROMO[s];
                } else {
                    let (col, q) = piece(c).ok_or_else(|| format!("unknown piece {c}"))?;
                    if x > 7 {
                        return Err("rank too long".into());
                    }
                    p.put(col, q, (7 - i) * 8 + x);
                    x += 1;
                }
            }
            if x != 8 {
                return Err("rank of the wrong length".into());
            }
        }
        if v == Crazyhouse {
            for c in hand.chars().filter(|c| *c != '-') {
                let (col, q) = piece(c).filter(|x| x.1 < 5).ok_or("bad pocket")?;
                let n = p.pocket[col][q];
                p.set_pocket(col, q, n + 1);
            }
        }
        if f.next().unwrap_or("w") == "b" {
            p.stm = 1;
            p.hash ^= Z_STM;
        }
        if v != Antichess && v != RacingKings {
            for c in f.next().unwrap_or("-").chars() {
                let col = c.is_ascii_lowercase() as usize;
                let side = match c.to_ascii_lowercase() {
                    'k' | 'h' => 0,
                    'q' | 'a' => 1,
                    _ => continue,
                };
                let base = col * 56;
                let home = p.by[col][K] >> (base + 4) & 1 != 0 && p.by[col][R] >> (base + if side == 0 { 7 } else { 0 }) & 1 != 0;
                if home && !p.castle[col][side] {
                    p.castle[col][side] = true;
                    p.hash ^= Z_CASTLE[col * 2 + side];
                }
            }
        } else {
            f.next();
        }
        if let Some(e) = f.next().and_then(parse_sq) {
            // kept only when a pawn can really take
            let them = p.stm ^ 1;
            let pushed = if them == 0 { e + 8 } else { e.wrapping_sub(8) };
            if pushed < 64 && p.by[them][P] >> pushed & 1 != 0 && bb::PAWN[them][e] & p.by[p.stm][P] != 0 {
                p.ep = e as u8;
                p.hash ^= Z_EP[e & 7];
            }
        }
        // three-check: "3+3" (checks left, before the clocks) or "+0+0" (checks given, at the end)
        let mut nums = Vec::new();
        for t in f {
            if let Some((a, b)) = t.trim_start_matches('+').split_once('+') {
                if let (Ok(a), Ok(b)) = (a.parse::<u8>(), b.parse::<u8>()) {
                    p.checks = if t.starts_with('+') { [a.min(3), b.min(3)] } else { [3 - a.min(3), 3 - b.min(3)] };
                }
            } else if let Ok(n) = t.parse::<i64>() {
                nums.push(n);
            }
        }
        if v != ThreeCheck {
            p.checks = [0; 2];
        }
        for c in 0..2 {
            p.hash ^= Z_CHECKS[c * 4 + p.checks[c] as usize];
        }
        p.half = nums.first().map_or(0, |&n| n.clamp(0, 1000)) as u16;
        p.full = nums.get(1).map_or(1, |&n| n.clamp(1, 60000)) as u16;
        // kings
        let kings = [p.by[0][K].count_ones(), p.by[1][K].count_ones()];
        let fine = match v {
            Antichess => true,
            Horde => kings == [0, 1],
            Atomic => kings[0] <= 1 && kings[1] <= 1 && kings != [0, 0],
            _ => kings == [1, 1],
        };
        if !fine {
            return Err("wrong number of kings".into());
        }
        if v != Horde && v != Antichess && (p.by[0][P] | p.by[1][P]) & (bb::RANK_1 | bb::RANK_8) != 0 {
            return Err("pawn on the first or last rank".into());
        }
        if v != Antichess && p.in_check(p.stm ^ 1) {
            return Err("the side not to move is in check".into());
        }
        p.check = p.in_check(p.stm);
        Ok(p)
    }

    pub fn fen(&self) -> String {
        let mut s = String::new();
        for r in (0..8).rev() {
            let mut gap = 0;
            for x in 0..8 {
                let q = r * 8 + x;
                if self.mail[q] == NONE {
                    gap += 1;
                    continue;
                }
                if gap > 0 {
                    s += &gap.to_string();
                    gap = 0;
                }
                let c = b"PNBRQK"[self.mail[q] as usize] as char;
                s.push(if self.col[1] >> q & 1 != 0 { c.to_ascii_lowercase() } else { c });
                if self.promoted >> q & 1 != 0 {
                    s.push('~');
                }
            }
            if gap > 0 {
                s += &gap.to_string();
            }
            if r > 0 {
                s.push('/');
            }
        }
        if self.v == Crazyhouse {
            s.push('[');
            for c in 0..2 {
                for p in (0..5).rev() {
                    for _ in 0..self.pocket[c][p] {
                        let x = b"PNBRQ"[p] as char;
                        s.push(if c == 1 { x.to_ascii_lowercase() } else { x });
                    }
                }
            }
            s.push(']');
        }
        s += if self.stm == 0 { " w " } else { " b " };
        let mut any = false;
        for (c, side, ch) in [(0, 0, 'K'), (0, 1, 'Q'), (1, 0, 'k'), (1, 1, 'q')] {
            if self.castle[c][side] {
                s.push(ch);
                any = true;
            }
        }
        if !any {
            s.push('-');
        }
        s.push(' ');
        s += &if self.ep == NO_SQ { "-".to_string() } else { sq_name(self.ep as usize) };
        if self.v == ThreeCheck {
            s += &format!(" {}+{}", 3 - self.checks[0], 3 - self.checks[1]);
        }
        s + &format!(" {} {}", self.half, self.full)
    }
}

#[inline(always)]
pub fn piece_attacks(p: usize, c: usize, s: usize, occ: u64) -> u64 {
    match p {
        P => bb::PAWN[c][s],
        N => bb::KNIGHT[s],
        B => bb::bishop(s, occ),
        R => bb::rook(s, occ),
        Q => bb::bishop(s, occ) | bb::rook(s, occ),
        _ => bb::KING[s],
    }
}

pub fn perft(p: &Pos, d: u32) -> u64 {
    if d == 0 {
        return 1;
    }
    if p.variant_end().is_some() {
        return 0;
    }
    let mut l = List::new();
    p.moves(&mut l, false);
    let mut n = 0;
    for &m in l.as_slice() {
        let c = p.make(m);
        if p.ok_after(&c) {
            n += perft(&c, d - 1);
        }
    }
    n
}
