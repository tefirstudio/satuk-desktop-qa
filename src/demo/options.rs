use crate::catalog::Catalog;
use crate::demo::colors::{self, Color};
use std::path::PathBuf;

pub const DEFAULT_TITLE: &str = "Satuk demo";
pub const DEFAULT_WIDTH: u32 = 480;
pub const DEFAULT_HEIGHT: u32 = 320;
pub const MIN_WIDTH: u32 = 80;
pub const MIN_HEIGHT: u32 = 60;
pub const MAX_SECONDS: u64 = 86_400;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    X11,
    Wayland,
}

impl Backend {
    pub fn name(self) -> &'static str {
        match self {
            Backend::X11 => "x11",
            Backend::Wayland => "wayland",
        }
    }

    pub fn parse(value: &str, catalog: &Catalog) -> Result<Self, String> {
        match value.to_ascii_lowercase().as_str() {
            "x11" => Ok(Backend::X11),
            "wayland" => Ok(Backend::Wayland),
            other => Err(catalog.message("demo.unknown_backend", &[("backend", other)])),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Options {
    pub backend: Backend,
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub dialog: bool,
    pub parent: Option<u32>,
    pub bright: bool,
    pub color: Option<Color>,
    pub seconds: Option<u64>,
    pub log: Option<PathBuf>,
}

impl Options {
    pub fn background(&self) -> Color {
        if let Some(color) = self.color {
            color
        } else if self.bright {
            colors::BRIGHT_WHITE
        } else {
            colors::NEAR_WHITE
        }
    }

    pub fn app_id(&self) -> &'static str {
        "satuk-demo"
    }

    pub fn window_class(&self) -> (&'static str, &'static str) {
        ("satuk-demo", "Satuk Demo")
    }
}

pub fn parse(arguments: &[String], catalog: &Catalog) -> Result<Options, String> {
    let Some(first) = arguments.first() else {
        return Err(catalog.message("demo.missing_backend", &[]));
    };
    let backend = Backend::parse(first, catalog)?;
    let mut options = Options {
        backend,
        title: DEFAULT_TITLE.to_string(),
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
        dialog: false,
        parent: None,
        bright: false,
        color: None,
        seconds: None,
        log: None,
    };
    let mut index = 1;
    while index < arguments.len() {
        let argument = arguments[index].as_str();
        let value = match argument {
            "--title" | "--size" | "--parent" | "--color" | "--seconds" | "--log" => {
                index += 1;
                let Some(value) = arguments.get(index) else {
                    return Err(catalog.message("demo.missing_argument", &[("name", argument)]));
                };
                value.as_str()
            }
            "--dialog" | "--bright" => {
                apply_flag(&mut options, argument);
                index += 1;
                continue;
            }
            other => {
                return Err(catalog.message("demo.unknown_option", &[("name", other)]));
            }
        };
        match argument {
            "--title" => options.title = value.to_string(),
            "--size" => {
                let (width, height) = parse_size(value, catalog)?;
                options.width = width;
                options.height = height;
            }
            "--parent" => {
                let pid = value
                    .parse::<u32>()
                    .map_err(|_| catalog.message("demo.invalid_parent", &[("value", value)]))?;
                if pid == 0 {
                    return Err(catalog.message("demo.invalid_parent", &[("value", value)]));
                }
                options.parent = Some(pid);
            }
            "--color" => {
                let color = Color::parse(value)
                    .ok_or_else(|| catalog.message("demo.invalid_color", &[("value", value)]))?;
                options.color = Some(color);
            }
            "--seconds" => {
                let seconds = value
                    .parse::<u64>()
                    .map_err(|_| catalog.message("demo.invalid_seconds", &[("value", value)]))?;
                if seconds == 0 || seconds > MAX_SECONDS {
                    return Err(catalog.message("demo.invalid_seconds", &[("value", value)]));
                }
                options.seconds = Some(seconds);
            }
            "--log" => options.log = Some(PathBuf::from(value)),
            _ => unreachable!("flags are matched above"),
        }
        index += 1;
    }
    if options.width < MIN_WIDTH || options.height < MIN_HEIGHT {
        let value = value_of_size(options.width, options.height);
        return Err(catalog.message("demo.invalid_size", &[("value", &value)]));
    }
    Ok(options)
}

fn value_of_size(width: u32, height: u32) -> String {
    format!("{width}x{height}")
}

fn apply_flag(options: &mut Options, argument: &str) {
    match argument {
        "--dialog" => options.dialog = true,
        "--bright" => options.bright = true,
        _ => unreachable!("flags are matched above"),
    }
}

fn parse_size(value: &str, catalog: &Catalog) -> Result<(u32, u32), String> {
    let invalid = || catalog.message("demo.invalid_size", &[("value", value)]);
    let Some((width, height)) = value.split_once('x') else {
        return Err(invalid());
    };
    let width = width.parse::<u32>().map_err(|_| invalid())?;
    let height = height.parse::<u32>().map_err(|_| invalid())?;
    if width == 0 || height == 0 {
        return Err(invalid());
    }
    Ok((width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> Catalog {
        Catalog::from_lookup(|_| None)
    }

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn defaults_are_a_brighter_than_white_window() {
        let options = parse(&args(&["x11"]), &catalog()).expect("parse");
        assert_eq!(options.backend, Backend::X11);
        assert_eq!(options.title, DEFAULT_TITLE);
        assert_eq!(
            (options.width, options.height),
            (DEFAULT_WIDTH, DEFAULT_HEIGHT)
        );
        assert!(!options.dialog);
        assert!(options.parent.is_none());
        assert!(!options.bright);
        assert_eq!(options.color, None);
        assert_eq!(options.seconds, None);
        assert!(options.log.is_none());
        assert_eq!(options.background(), colors::NEAR_WHITE);
        assert_eq!(options.app_id(), "satuk-demo");
        assert_eq!(options.window_class(), ("satuk-demo", "Satuk Demo"));
    }

    #[test]
    fn every_option_is_accepted() {
        let options = parse(
            &args(&[
                "wayland",
                "--title",
                "Probe",
                "--size",
                "320x240",
                "--dialog",
                "--parent",
                "4321",
                "--bright",
                "--color",
                "red",
                "--seconds",
                "12",
                "--log",
                "/tmp/satuk-demo-events.jsonl",
            ]),
            &catalog(),
        )
        .expect("parse");
        assert_eq!(options.backend, Backend::Wayland);
        assert_eq!(options.title, "Probe");
        assert_eq!((options.width, options.height), (320, 240));
        assert!(options.dialog);
        assert_eq!(options.parent, Some(4321));
        assert!(options.bright);
        assert_eq!(options.color, Some(Color::new(0xff, 0, 0)));
        assert_eq!(options.seconds, Some(12));
        assert_eq!(
            options.log,
            Some(PathBuf::from("/tmp/satuk-demo-events.jsonl"))
        );
        assert_eq!(options.background(), Color::new(0xff, 0, 0));
    }

    #[test]
    fn bright_selects_white_when_no_color_is_given() {
        let options = parse(&args(&["x11", "--bright"]), &catalog()).expect("parse");
        assert_eq!(options.background(), colors::BRIGHT_WHITE);
    }

    #[test]
    fn backends_parse_case_insensitively_and_reject_unknowns() {
        let catalog = catalog();
        assert_eq!(Backend::parse("X11", &catalog), Ok(Backend::X11));
        assert_eq!(Backend::parse("Wayland", &catalog), Ok(Backend::Wayland));
        let error = Backend::parse("mir", &catalog).unwrap_err();
        assert_eq!(error, "Unknown backend: mir");
    }

    #[test]
    fn missing_backend_and_values_are_localized_errors() {
        let catalog = catalog();
        let error = parse(&[], &catalog).unwrap_err();
        assert_eq!(error, "No backend was given; expected x11 or wayland");
        let error = parse(&args(&["x11", "--title"]), &catalog).unwrap_err();
        assert_eq!(error, "Missing argument: --title");
        let error = parse(&args(&["x11", "--mystery"]), &catalog).unwrap_err();
        assert_eq!(error, "Unknown option: --mystery");
    }

    #[test]
    fn invalid_values_are_rejected_with_detail() {
        let catalog = catalog();
        for (arguments, expected) in [
            (
                vec!["x11", "--size", "3x"],
                "Invalid size: 3x (expected WxH)",
            ),
            (
                vec!["x11", "--size", "a-b"],
                "Invalid size: a-b (expected WxH)",
            ),
            (
                vec!["x11", "--size", "0x10"],
                "Invalid size: 0x10 (expected WxH)",
            ),
            (
                vec!["x11", "--size", "10x0"],
                "Invalid size: 10x0 (expected WxH)",
            ),
            (vec!["x11", "--color", "pink"], "Invalid color: pink"),
            (vec!["x11", "--seconds", "0"], "Invalid seconds: 0"),
            (vec!["x11", "--seconds", "x"], "Invalid seconds: x"),
            (vec!["x11", "--parent", "0"], "Invalid parent process id: 0"),
            (
                vec!["x11", "--parent", "abc"],
                "Invalid parent process id: abc",
            ),
            (
                vec!["x11", "--size", "40x40"],
                "Invalid size: 40x40 (expected WxH)",
            ),
        ] {
            let error = parse(&args(&arguments), &catalog).unwrap_err();
            assert_eq!(error, expected, "arguments {arguments:?}");
        }
        let error = parse(&args(&["x11", "--seconds", "86401"]), &catalog).unwrap_err();
        assert_eq!(error, "Invalid seconds: 86401");
    }

    #[test]
    fn sizes_at_the_minimum_are_accepted() {
        let options = parse(&args(&["x11", "--size", "80x60"]), &catalog()).expect("parse");
        assert_eq!((options.width, options.height), (80, 60));
    }
}
