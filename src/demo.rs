use crate::catalog::Catalog;

pub mod colors;
pub mod compare;
pub mod compositor;
pub mod events;
pub mod inject;
pub mod keys;
pub mod options;
pub mod replay;
pub mod scenario;

pub use options::{Backend, Options};

pub fn run<I>(arguments: I) -> i32
where
    I: IntoIterator<Item = String>,
{
    let arguments: Vec<String> = arguments.into_iter().collect();
    let catalog = Catalog::detect();
    let options = match options::parse(&arguments, &catalog) {
        Ok(options) => options,
        Err(message) => {
            eprintln!("{}", catalog.error_prefix(&message));
            return 2;
        }
    };
    match options.backend {
        Backend::X11 => x11::run(&options, &catalog),
        Backend::Wayland => wayland::run(&options, &catalog),
    }
}

pub fn usage(catalog: &Catalog) -> String {
    catalog.message("usage.demo", &[])
}

mod wayland;
mod x11;
