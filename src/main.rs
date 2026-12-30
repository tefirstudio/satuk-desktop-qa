#![forbid(unsafe_code)]

fn main() {
    std::process::exit(satukqa::cli::run(std::env::args().skip(1)));
}
