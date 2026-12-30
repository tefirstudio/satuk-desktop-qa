#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
}

pub const NEAR_WHITE: Color = Color {
    red: 0xf7,
    green: 0xf7,
    blue: 0xf7,
};

pub const BRIGHT_WHITE: Color = Color {
    red: 0xff,
    green: 0xff,
    blue: 0xff,
};

impl Color {
    pub const fn new(red: u8, green: u8, blue: u8) -> Self {
        Self { red, green, blue }
    }

    pub fn parse(name: &str) -> Option<Self> {
        let color = match name.to_ascii_lowercase().as_str() {
            "white" => Color::new(0xff, 0xff, 0xff),
            "red" => Color::new(0xff, 0x00, 0x00),
            "green" => Color::new(0x00, 0xff, 0x00),
            "blue" => Color::new(0x00, 0x00, 0xff),
            "yellow" => Color::new(0xff, 0xff, 0x00),
            "black" => Color::new(0x00, 0x00, 0x00),
            _ => return None,
        };
        Some(color)
    }

    pub fn pixel(&self) -> u32 {
        ((self.red as u32) << 16) | ((self.green as u32) << 8) | self.blue as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_colors_parse_case_insensitively() {
        assert_eq!(Color::parse("white"), Some(BRIGHT_WHITE));
        assert_eq!(Color::parse("RED"), Some(Color::new(0xff, 0, 0)));
        assert_eq!(Color::parse("Green"), Some(Color::new(0, 0xff, 0)));
        assert_eq!(Color::parse("blue"), Some(Color::new(0, 0, 0xff)));
        assert_eq!(Color::parse("yellow"), Some(Color::new(0xff, 0xff, 0)));
        assert_eq!(Color::parse("BLACK"), Some(Color::new(0, 0, 0)));
    }

    #[test]
    fn unknown_colors_are_rejected() {
        assert_eq!(Color::parse("magenta"), None);
        assert_eq!(Color::parse(""), None);
        assert_eq!(Color::parse("ff0000"), None);
    }

    #[test]
    fn backgrounds_are_bright_by_default() {
        let near_white = NEAR_WHITE;
        assert!(near_white.red > 0xf0 && near_white.green > 0xf0 && near_white.blue > 0xf0);
        assert_eq!(BRIGHT_WHITE, Color::new(0xff, 0xff, 0xff));
    }

    #[test]
    fn pixels_pack_into_the_truecolor_layout() {
        assert_eq!(Color::new(0xff, 0x00, 0x00).pixel(), 0xff0000);
        assert_eq!(Color::new(0x00, 0x80, 0x01).pixel(), 0x008001);
        assert_eq!(BRIGHT_WHITE.pixel(), 0xffffff);
    }
}
