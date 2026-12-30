use crate::catalog::Catalog;

pub fn run<I>(arguments: I) -> i32
where
    I: IntoIterator<Item = String>,
{
    let catalog = Catalog::detect();
    let _ = arguments.into_iter().count();
    eprintln!("{}", catalog.error_prefix("demo placeholder"));
    2
}
