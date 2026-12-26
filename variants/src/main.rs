mod bb;
mod eval;
mod net;
mod pos;
mod sac;
mod search;
mod tune;
mod uci;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.get(1).map(|s| s.as_str()) == Some("perftd") {
        // reads "variant;fen;depth" lines
        for l in std::io::stdin().lines().map_while(Result::ok) {
            let f: Vec<&str> = l.split(';').collect();
            let v = pos::Variant::from_name(f[0]).unwrap();
            match pos::Pos::from_fen(v, f[1]) {
                Ok(p) => println!("{} {}", pos::perft(&p, f[2].parse().unwrap()), p.fen()),
                Err(e) => println!("-1 {e}"),
            }
        }
        return;
    }
    match a.get(1).map(|s| s.as_str()) {
        Some("datagen") => tune::datagen(&a[2..]),
        Some("tune") => tune::tune(&a[2..]),
        _ => uci::run(),
    }
}
