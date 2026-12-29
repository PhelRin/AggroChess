//! Checks: the network's running sums, the piece keys and the exchange counter.
use crate::nnue::{Changes, Stack};
use crate::rules::*;
use cozy_chess::*;

#[test]
fn sums_and_keys_follow_the_moves() {
    let mut x = 88172645463325252u64;
    let mut n = 0;
    for _ in 0..200 {
        let mut b = Board::default();
        let mut s = Stack::new();
        s.reset(&b);
        let mut k = Keys::of(&b);
        for ply in 0..120 {
            let mut ms = vec![];
            b.generate_moves(|m| {
                ms.extend(m);
                false
            });
            if ms.is_empty() {
                break;
            }
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let m = ms[x as usize % ms.len()];
            assert_eq!(unpack(pack(m)), m);
            let ch = changes(&b, m);
            b.play_unchecked(m);
            s.push(&b, ch);
            k = k.after(&ch);
            assert_eq!(k, Keys::of(&b));
            if ply % 3 == 0 {
                let mut t = Stack::new();
                t.reset(&b);
                assert_eq!(s.evaluate(&b), t.evaluate(&b), "{b}");
                n += 1;
            }
            if let Some(c) = b.null_move() {
                s.push(&c, Changes::default());
                let mut t = Stack::new();
                t.reset(&c);
                assert_eq!(s.evaluate(&c), t.evaluate(&c));
                s.pop();
            }
        }
    }
    assert!(n > 3000);
}

#[test]
fn exchanges() {
    for (fen, m, v) in [
        ("4k3/8/8/3p4/8/8/3R4/3K4 w - - 0 1", "d2d5", 100),
        ("4k3/8/4p3/3p4/8/8/3R4/3K4 w - - 0 1", "d2d5", -400),
        ("4k3/3r4/8/3p4/8/8/3R4/2KR4 w - - 0 1", "d2d5", 100),
        ("3rk3/8/8/3p4/4P3/8/3R4/3K4 w - - 0 1", "e4d5", 100),
        ("1k1r3q/1ppn3p/p4b2/4p3/8/P2N2P1/1PP1R1BP/2K1Q3 w - - 0 1", "d3e5", -210),
        ("1k1r4/1pp4p/p7/4p3/8/P5P1/1PP4P/2K1R3 w - - 0 1", "e1e5", 100),
        ("4k3/8/8/3Pp3/8/8/8/4K3 w - e6 0 1", "d5e6", 100),
    ] {
        let b = Board::from_fen(fen, false).unwrap();
        let m: Move = m.parse().unwrap();
        assert!(see(&b, m, v), "{fen} {m} >= {v}");
        assert!(!see(&b, m, v + 1), "{fen} {m} < {}", v + 1);
    }
}
