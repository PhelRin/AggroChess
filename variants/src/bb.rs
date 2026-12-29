//! Bitboards and attack sets. Square 0 is a1, 7 is h1, 63 is h8.

pub const FILE_A: u64 = 0x0101_0101_0101_0101;
pub const FILE_H: u64 = FILE_A << 7;
pub const RANK_1: u64 = 0xFF;
pub const RANK_8: u64 = 0xFF << 56;
/// d4, e4, d5, e5
pub const HILL: u64 = (1 << 27) | (1 << 28) | (1 << 35) | (1 << 36);

const fn step(sq: usize, steps: &[(i32, i32)]) -> u64 {
    let (f, r) = ((sq & 7) as i32, (sq >> 3) as i32);
    let mut b = 0;
    let mut i = 0;
    while i < steps.len() {
        let (x, y) = (f + steps[i].0, r + steps[i].1);
        if x >= 0 && x < 8 && y >= 0 && y < 8 {
            b |= 1u64 << (y * 8 + x);
        }
        i += 1;
    }
    b
}

const fn table(steps: &[(i32, i32)]) -> [u64; 64] {
    let mut t = [0; 64];
    let mut s = 0;
    while s < 64 {
        t[s] = step(s, steps);
        s += 1;
    }
    t
}

pub static KNIGHT: [u64; 64] = table(&[(1, 2), (2, 1), (2, -1), (1, -2), (-1, -2), (-2, -1), (-2, 1), (-1, 2)]);
pub static KING: [u64; 64] = table(&[(1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0), (-1, -1), (0, -1), (1, -1)]);
/// Squares a pawn of the colour attacks.
pub static PAWN: [[u64; 64]; 2] = [table(&[(-1, 1), (1, 1)]), table(&[(-1, -1), (1, -1)])];

/// The four lines through a square (file, rank, diagonal, antidiagonal), the square left out.
static LINES: [[u64; 64]; 4] = {
    let mut t = [[0; 64]; 4];
    let dirs = [(0, 1), (1, 0), (1, 1), (1, -1)];
    let mut d = 0;
    while d < 4 {
        let mut s = 0;
        while s < 64 {
            let mut b = 0;
            let mut sign = -1;
            while sign <= 1 {
                let (mut f, mut r) = ((s & 7) as i32, (s >> 3) as i32);
                loop {
                    f += dirs[d].0 * sign;
                    r += dirs[d].1 * sign;
                    if f < 0 || f > 7 || r < 0 || r > 7 {
                        break;
                    }
                    b |= 1u64 << (r * 8 + f);
                }
                sign += 2;
            }
            t[d][s] = b;
            s += 1;
        }
        d += 1;
    }
    t
};

/// What a line piece sees along file, diagonal or antidiagonal, up to and including the first
/// blocker each way: the subtraction trick, once on the board and once on its upside-down image.
#[inline(always)]
fn line(d: usize, s: usize, occ: u64) -> u64 {
    let mask = LINES[d][s];
    let up = occ & mask;
    let down = up.swap_bytes();
    (up.wrapping_sub(1 << s) ^ down.wrapping_sub(1 << (s ^ 56)).swap_bytes()) & mask
}

/// The same along a rank, by the file and the six inner squares.
static ALONG: [[u8; 64]; 8] = {
    let mut t = [[0; 64]; 8];
    let mut f = 0;
    while f < 8 {
        let mut o = 0;
        while o < 64 {
            let occ = o << 1;
            let mut b = 0u32;
            let mut x = f as i32 + 1;
            while x < 8 {
                b |= 1 << x;
                if occ >> x & 1 != 0 {
                    break;
                }
                x += 1;
            }
            x = f as i32 - 1;
            while x >= 0 {
                b |= 1 << x;
                if occ >> x & 1 != 0 {
                    break;
                }
                x -= 1;
            }
            t[f][o] = b as u8;
            o += 1;
        }
        f += 1;
    }
    t
};

#[inline(always)]
pub fn rook(s: usize, occ: u64) -> u64 {
    line(0, s, occ) | (ALONG[s & 7][(occ >> ((s & 56) + 1) & 63) as usize] as u64) << (s & 56)
}

#[inline(always)]
pub fn bishop(s: usize, occ: u64) -> u64 {
    line(2, s, occ) | line(3, s, occ)
}

/// The squares strictly between two squares on one line (empty when they share none).
pub fn between(a: usize, b: usize) -> u64 {
    for d in 0..4 {
        if LINES[d][a] >> b & 1 != 0 {
            return if d == 1 { rook(a, 1 << b) & rook(b, 1 << a) & LINES[1][a] } else { line(d, a, 1 << b) & line(d, b, 1 << a) };
        }
    }
    0
}

/// Squares of a set, lowest first.
pub struct Bits(pub u64);
impl Iterator for Bits {
    type Item = usize;
    #[inline(always)]
    fn next(&mut self) -> Option<usize> {
        if self.0 == 0 {
            return None;
        }
        let s = self.0.trailing_zeros() as usize;
        self.0 &= self.0 - 1;
        Some(s)
    }
}
