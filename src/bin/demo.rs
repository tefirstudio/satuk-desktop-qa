#![forbid(unsafe_code)]

fn main() {
    std::process::exit(satukqa::demo::run(std::env::args().skip(1)));
}
