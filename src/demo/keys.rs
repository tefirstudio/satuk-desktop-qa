use std::collections::HashMap;
use std::sync::OnceLock;

pub const BACKSPACE: u32 = 0xff08;
pub const TAB: u32 = 0xff09;
pub const RETURN: u32 = 0xff0d;
pub const ESCAPE: u32 = 0xff1b;
pub const DELETE: u32 = 0xffff;
pub const SHIFT_L: u32 = 0xffe1;
pub const SHIFT_R: u32 = 0xffe2;
pub const CONTROL_L: u32 = 0xffe3;
pub const CONTROL_R: u32 = 0xffe4;
pub const CAPS_LOCK: u32 = 0xffe5;
pub const ALT_L: u32 = 0xffe9;
pub const ALT_R: u32 = 0xffea;
pub const SUPER_L: u32 = 0xffeb;
pub const SUPER_R: u32 = 0xffec;
pub const GBREVE: u32 = 0x02ab;
pub const GBREVE_LOWER: u32 = 0x02bb;
pub const IABOVEDOT: u32 = 0x02a9;
pub const IDOTLESS: u32 = 0x02b9;
pub const SCEDILLA: u32 = 0x01aa;
pub const SCEDILLA_LOWER: u32 = 0x01ba;

const NAMED_KEYS: &[(u32, &str, Option<char>)] = &[
    (BACKSPACE, "BackSpace", Some('\u{0008}')),
    (TAB, "Tab", Some('\t')),
    (RETURN, "Return", Some('\r')),
    (ESCAPE, "Escape", Some('\u{001b}')),
    (DELETE, "Delete", Some('\u{007f}')),
    (SHIFT_L, "Shift_L", None),
    (SHIFT_R, "Shift_R", None),
    (CONTROL_L, "Control_L", None),
    (CONTROL_R, "Control_R", None),
    (CAPS_LOCK, "Caps_Lock", None),
    (ALT_L, "Alt_L", None),
    (ALT_R, "Alt_R", None),
    (SUPER_L, "Super_L", None),
    (SUPER_R, "Super_R", None),
    (GBREVE, "Ğ", Some('\u{011e}')),
    (GBREVE_LOWER, "ğ", Some('\u{011f}')),
    (IABOVEDOT, "İ", Some('\u{0130}')),
    (IDOTLESS, "ı", Some('\u{0131}')),
    (SCEDILLA, "Ş", Some('\u{015e}')),
    (SCEDILLA_LOWER, "ş", Some('\u{015f}')),
    (0x0020, "space", Some(' ')),
    (0x0021, "exclam", Some('!')),
    (0x0022, "quotedbl", Some('"')),
    (0x0027, "apostrophe", Some('\'')),
    (0x002b, "plus", Some('+')),
    (0x002c, "comma", Some(',')),
    (0x002d, "minus", Some('-')),
    (0x002e, "period", Some('.')),
    (0x002f, "slash", Some('/')),
    (0x003b, "semicolon", Some(';')),
    (0x003d, "equal", Some('=')),
    (0x005b, "bracketleft", Some('[')),
    (0x005c, "backslash", Some('\\')),
    (0x005d, "bracketright", Some(']')),
    (0x0060, "grave", Some('`')),
];

pub fn name_for_keysym(keysym: u32) -> String {
    if let Some((_, name, _)) = NAMED_KEYS.iter().find(|entry| entry.0 == keysym) {
        return (*name).to_string();
    }
    if (0x21..=0x7e).contains(&keysym) {
        return char::from_u32(keysym)
            .map(|character| character.to_string())
            .unwrap_or_else(|| hex_keysym(keysym));
    }
    if (0xa0..=0xff).contains(&keysym) {
        return char::from_u32(keysym)
            .map(|character| character.to_string())
            .unwrap_or_else(|| hex_keysym(keysym));
    }
    if (0x100_0000..=0x1ff_ffff).contains(&keysym) {
        let codepoint = keysym - 0x100_0000;
        if let Some(character) = char::from_u32(codepoint) {
            return character.to_string();
        }
    }
    hex_keysym(keysym)
}

fn hex_keysym(keysym: u32) -> String {
    format!("keysym-0x{keysym:x}")
}

pub fn keysym_for_name(name: &str) -> Option<u32> {
    if let Some((keysym, _, _)) = NAMED_KEYS.iter().find(|entry| entry.1 == name) {
        return Some(*keysym);
    }
    let mut characters = name.chars();
    let first = characters.next()?;
    if characters.next().is_none() {
        let codepoint = first as u32;
        if (0x20..=0x7e).contains(&codepoint) || (0xa0..=0xff).contains(&codepoint) {
            return Some(codepoint);
        }
        if let Some(unicode) = char::from_u32(codepoint) {
            return Some(0x100_0000 + unicode as u32);
        }
    }
    None
}

pub fn unicode_keysym(character: char) -> u32 {
    0x100_0000 + character as u32
}

pub fn keysym_for_char(character: char) -> Option<u32> {
    let codepoint = character as u32;
    if (0x20..=0x7e).contains(&codepoint) || (0xa0..=0xff).contains(&codepoint) {
        return Some(codepoint);
    }
    NAMED_KEYS
        .iter()
        .find(|entry| entry.2 == Some(character))
        .map(|entry| entry.0)
}

pub fn modifier_names(state: u16) -> Vec<&'static str> {
    const NAMES: [&str; 8] = [
        "shift", "lock", "control", "mod1", "mod2", "mod3", "mod4", "mod5",
    ];
    NAMES
        .iter()
        .enumerate()
        .filter(|(bit, _)| state & (1 << bit) != 0)
        .map(|(_, name)| *name)
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyboardMapping {
    min_keycode: u32,
    per_keycode: usize,
    keysyms: Vec<u32>,
}

impl KeyboardMapping {
    pub fn from_mapping(min_keycode: u32, per_keycode: u32, keysyms: Vec<u32>) -> Self {
        Self {
            min_keycode,
            per_keycode: per_keycode.max(1) as usize,
            keysyms,
        }
    }

    fn columns_for(&self, keycode: u32) -> Option<&[u32]> {
        if keycode < self.min_keycode {
            return None;
        }
        let index = (keycode - self.min_keycode) as usize;
        let start = index.checked_mul(self.per_keycode)?;
        let end = start.checked_add(self.per_keycode)?;
        self.keysyms.get(start..end)
    }

    pub fn keysym_for_keycode(&self, keycode: u32, shifted: bool) -> Option<u32> {
        let columns = self.columns_for(keycode)?;
        if shifted && self.per_keycode >= 2 && columns[1] != 0 {
            return Some(columns[1]);
        }
        if columns[0] != 0 {
            return Some(columns[0]);
        }
        None
    }

    pub fn resolve(&self, keysym: u32) -> Option<(u32, bool)> {
        for keycode in
            self.min_keycode..self.min_keycode + (self.keysyms.len() / self.per_keycode) as u32
        {
            let columns = self.columns_for(keycode)?;
            for (column, column_keysym) in columns.iter().take(2).enumerate() {
                if *column_keysym == keysym {
                    return Some((keycode, column == 1));
                }
            }
        }
        None
    }

    pub fn all_keysyms(&self) -> impl Iterator<Item = u32> + '_ {
        self.keysyms.iter().copied().filter(|keysym| *keysym != 0)
    }
}

fn known_names() -> &'static HashMap<String, u32> {
    static TABLE: OnceLock<HashMap<String, u32>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = HashMap::new();
        for (keysym, name, _) in NAMED_KEYS {
            table.insert((*name).to_string(), *keysym);
        }
        table
    })
}

pub fn named_keysym_count() -> usize {
    known_names().len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latin1_keysyms_use_their_codepoints() {
        assert_eq!(keysym_for_char('a'), Some(0x61));
        assert_eq!(keysym_for_char('Z'), Some(0x5a));
        assert_eq!(keysym_for_char('9'), Some(0x39));
        assert_eq!(keysym_for_char(' '), Some(0x20));
        assert_eq!(keysym_for_char('ö'), Some(0xf6));
        assert_eq!(keysym_for_char('ç'), Some(0xe7));
        assert_eq!(name_for_keysym(0x61), "a");
        assert_eq!(name_for_keysym(0x31), "1");
        assert_eq!(name_for_keysym(0xf6), "ö");
    }

    #[test]
    fn turkish_keysyms_resolve_through_the_table() {
        assert_eq!(keysym_for_char('ğ'), Some(GBREVE_LOWER));
        assert_eq!(keysym_for_char('Ğ'), Some(GBREVE));
        assert_eq!(keysym_for_char('ı'), Some(IDOTLESS));
        assert_eq!(keysym_for_char('İ'), Some(IABOVEDOT));
        assert_eq!(keysym_for_char('ş'), Some(SCEDILLA_LOWER));
        assert_eq!(keysym_for_char('Ş'), Some(SCEDILLA));
        assert_eq!(name_for_keysym(GBREVE_LOWER), "ğ");
        assert_eq!(name_for_keysym(IABOVEDOT), "İ");
        assert_eq!(name_for_keysym(SCEDILLA_LOWER), "ş");
        assert_eq!(name_for_keysym(0x100_0000 + 0x131), "ı");
        assert_eq!(name_for_keysym(0x100_0000 + 0x11f), "ğ");
        assert_eq!(name_for_keysym(0x100_0000 + 0x15f), "ş");
    }

    #[test]
    fn control_keys_have_canonical_names() {
        assert_eq!(name_for_keysym(RETURN), "Return");
        assert_eq!(name_for_keysym(ESCAPE), "Escape");
        assert_eq!(name_for_keysym(SHIFT_L), "Shift_L");
        assert_eq!(name_for_keysym(CONTROL_R), "Control_R");
        assert_eq!(name_for_keysym(BACKSPACE), "BackSpace");
        assert_eq!(keysym_for_name("Return"), Some(RETURN));
        assert_eq!(keysym_for_name("Shift_L"), Some(SHIFT_L));
        assert_eq!(keysym_for_name("plus"), Some(0x2b));
        assert_eq!(keysym_for_name("ö"), Some(0xf6));
        assert_eq!(keysym_for_name("ı"), Some(IDOTLESS));
    }

    #[test]
    fn unknown_keysyms_get_a_stable_hex_name() {
        assert_eq!(name_for_keysym(0x1234), "keysym-0x1234");
        assert_eq!(name_for_keysym(0), "keysym-0x0");
        assert_eq!(keysym_for_name("keysym-0x1234"), None);
    }

    #[test]
    fn unicode_keysym_plane_maps_to_characters() {
        let keysym = 0x100_0000 + 0x1bd;
        let expected = char::from_u32(0x1bd).expect("valid codepoint").to_string();
        assert_eq!(name_for_keysym(keysym), expected);
    }

    #[test]
    fn modifier_names_follow_the_state_bits() {
        assert!(modifier_names(0).is_empty());
        assert_eq!(modifier_names(1), vec!["shift"]);
        assert_eq!(modifier_names(4), vec!["control"]);
        assert_eq!(modifier_names(0x41), vec!["shift", "mod4"]);
        assert_eq!(modifier_names(0x07), vec!["shift", "lock", "control"]);
    }

    #[test]
    fn mapping_picks_the_shift_column_only_when_requested() {
        let mapping = KeyboardMapping::from_mapping(10, 2, vec![0x61, 0x41, 0x32, 0x22]);
        assert_eq!(mapping.keysym_for_keycode(10, false), Some(0x61));
        assert_eq!(mapping.keysym_for_keycode(10, true), Some(0x41));
        assert_eq!(mapping.keysym_for_keycode(11, false), Some(0x32));
        assert_eq!(mapping.keysym_for_keycode(11, true), Some(0x22));
        assert_eq!(mapping.keysym_for_keycode(12, false), None);
        assert_eq!(mapping.keysym_for_keycode(9, false), None);
    }

    #[test]
    fn mapping_without_shift_column_falls_back_to_base() {
        let mapping = KeyboardMapping::from_mapping(8, 1, vec![0x61, 0x62]);
        assert_eq!(mapping.keysym_for_keycode(8, true), Some(0x61));
        assert_eq!(mapping.keysym_for_keycode(9, true), Some(0x62));
    }

    #[test]
    fn mapping_resolves_keycode_and_shift_for_a_keysym() {
        let mapping = KeyboardMapping::from_mapping(10, 2, vec![0x61, 0x41, 0x32, 0x22]);
        assert_eq!(mapping.resolve(0x61), Some((10, false)));
        assert_eq!(mapping.resolve(0x41), Some((10, true)));
        assert_eq!(mapping.resolve(0x22), Some((11, true)));
        assert_eq!(mapping.resolve(0x7a), None);
    }

    #[test]
    fn named_keysym_count_matches_the_table() {
        assert!(named_keysym_count() >= NAMED_KEYS.len());
    }
}
