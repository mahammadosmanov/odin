//! `odin` binary entry point.

fn main() {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("--version" | "-V") => println!("odin {}", env!("CARGO_PKG_VERSION")),
        _ => {
            eprintln!(
                "odin {}: not implemented yet. See docs/PLAN.md.",
                env!("CARGO_PKG_VERSION")
            );
            std::process::exit(2);
        }
    }
}
