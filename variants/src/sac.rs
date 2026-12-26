//! Real sacrifices: material given up on purpose that stays given up. This file knows when one has
//! been played, which moves offer one, and whether a planned line really goes through with it.

use crate::eval::see;
use crate::pos::{Variant::*, *};

/// Plain piece values in centipawns. In crazyhouse a lost piece also joins the other side's hand,
/// so pieces are worth less there and every loss counts twice.
fn worth(v: Variant) -> [i32; 6] {
    if v == Crazyhouse { [100, 220, 230, 280, 480, 0] } else { [100, 300, 300, 500, 900, 0] }
}

/// What counts as a sacrifice: two pawns (crazyhouse: a piece for a pawn).
fn enough(v: Variant) -> i32 {
    if v == Crazyhouse { 235 } else { 200 }
}

/// Material of side `c` less the other side's, hands included.
pub fn balance(p: &Pos, c: usize) -> i32 {
    let w = worth(p.v);
    let side = |c: usize| -> i32 {
        (0..5)
            .map(|q| {
                let fake = if p.v == Crazyhouse && q > 0 { (p.by[c][q] & p.promoted).count_ones() as i32 } else { 0 };
                w[q] * (p.by[c][q].count_ones() as i32 + p.pocket[c][q] as i32) - fake * (w[q] - 100)
            })
            .sum()
    };
    side(c) - side(c ^ 1)
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Story {
    /// no real sacrifice yet
    Owed,
    /// material was given up in the last moves; not yet clear whether for good
    Open,
    /// the game has had its sacrifice
    Done,
}

/// Has the side to move sacrificed in this game?
pub fn story(p: &Pos, moves: &[(Pos, Move)]) -> Story {
    let us = p.stm;
    let mut h: Vec<i32> = moves.iter().map(|(q, _)| balance(q, us)).collect();
    h.push(balance(p, us));
    let need = enough(p.v);
    let n = h.len() - 1; // the present
    let mut s = Story::Owed;
    let mut k = if n % 2 == 0 { 2 } else { 3 };
    while k + 2 <= n {
        // move k was ours: is what it gave up still gone at our next three turns?
        let base = h[k].min(h[k - 2]);
        if base >= -need / 2 - 1 && (k + 2..=(k + 6).min(n)).step_by(2).all(|j| h[j] - base <= -need) {
            if k + 6 <= n {
                return Story::Done;
            }
            s = Story::Open;
        }
        k += 2;
    }
    s
}

/// Does the move let the other side win two pawns or more on the spot?
pub fn offers(p: &Pos, m: Move) -> bool {
    let c = p.make(m);
    if p.v == Atomic {
        return see(p, m) <= -200;
    }
    let us = p.stm;
    let got = balance(&c, us) - balance(p, us);
    let mut l = List::new();
    c.moves(&mut l, c.check == false);
    let mut worst = 0;
    for &r in l.as_slice() {
        if r.kind() == 1 || r.drop().is_some() || c.mail[r.to()] == NONE {
            continue;
        }
        let x = see(&c, r);
        if x > worst && c.legal(r) {
            worst = x;
        }
    }
    got - worst <= if p.v == Crazyhouse { -230 } else { -190 }
}

/// Follows a line from `p`: does the material given up stay gone at the side's next turns?
/// None: the line is too short to tell, or the offer is not taken.
pub fn goes_through(p: &Pos, line: &[Move]) -> Option<bool> {
    let us = p.stm;
    let base = balance(p, us);
    let mut q = p.clone();
    let mut seen = None;
    for (i, &m) in line.iter().take(7).enumerate() {
        q = q.make(m);
        if i % 2 == 1 {
            let gone = balance(&q, us) - base <= -enough(p.v);
            if !gone {
                return if seen.is_some() { Some(false) } else { None };
            }
            seen = Some(true);
        }
    }
    seen
}
