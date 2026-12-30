use crate::demo::keys::{self, CONTROL_L, KeyboardMapping, SHIFT_L};
use std::thread;
use std::time::Duration;
use x11rb::connection::Connection;
use x11rb::errors::{ConnectError, ConnectionError, ReplyError};
use x11rb::protocol::xproto::{
    ClientMessageData, ClientMessageEvent, ConfigureWindowAux, ConnectionExt, EventMask, InputFocus,
};
use x11rb::protocol::xtest;
use x11rb::rust_connection::RustConnection;

pub struct PlannedEvent {
    pub pressed: bool,
    pub keysym: u32,
    pub pause: Duration,
}

pub struct InjectionPlan {
    pub events: Vec<PlannedEvent>,
    pub unsupported: Vec<char>,
}

impl Default for InjectionPlan {
    fn default() -> Self {
        Self::new()
    }
}

impl InjectionPlan {
    pub fn new() -> Self {
        Self {
            events: Vec::new(),
            unsupported: Vec::new(),
        }
    }

    pub fn expected_pairs(&self) -> Vec<(bool, String)> {
        self.events
            .iter()
            .map(|event| (event.pressed, keys::name_for_keysym(event.keysym)))
            .collect()
    }

    pub fn injectable_count(&self) -> usize {
        self.events.len()
    }
}

pub trait KeyResolver {
    fn resolve(&self, keysym: u32) -> Option<(u32, bool)>;
}

impl KeyResolver for KeyboardMapping {
    fn resolve(&self, keysym: u32) -> Option<(u32, bool)> {
        KeyboardMapping::resolve(self, keysym)
    }
}

pub fn plan_text(plan: &mut InjectionPlan, text: &str, resolver: &impl KeyResolver) {
    for character in text.chars() {
        let Some(canonical) = keys::keysym_for_char(character) else {
            plan.unsupported.push(character);
            continue;
        };
        let resolved = resolver.resolve(canonical).map(|_| canonical).or_else(|| {
            let unicode = keys::unicode_keysym(character);
            resolver.resolve(unicode).map(|_| unicode)
        });
        match resolved {
            Some(keysym) if shift_column(keysym, resolver) => {
                push(plan, true, SHIFT_L);
                push(plan, true, keysym);
                push(plan, false, keysym);
                push(plan, false, SHIFT_L);
            }
            Some(keysym) => {
                push(plan, true, keysym);
                push(plan, false, keysym);
            }
            None => plan.unsupported.push(character),
        }
    }
}

fn shift_column(keysym: u32, resolver: &impl KeyResolver) -> bool {
    resolver.resolve(keysym).is_some_and(|(_, shift)| shift)
}

pub fn plan_chord(
    plan: &mut InjectionPlan,
    keysym: u32,
    shift: bool,
    control: bool,
    resolver: &impl KeyResolver,
) {
    if resolver.resolve(keysym).is_none() {
        return;
    }
    if control {
        push(plan, true, CONTROL_L);
    }
    if shift {
        push(plan, true, SHIFT_L);
    }
    push(plan, true, keysym);
    push(plan, false, keysym);
    if shift {
        push(plan, false, SHIFT_L);
    }
    if control {
        push(plan, false, CONTROL_L);
    }
}

pub fn plan_hold(
    plan: &mut InjectionPlan,
    keysym: u32,
    hold: Duration,
    resolver: &impl KeyResolver,
) {
    if resolver.resolve(keysym).is_none() {
        return;
    }
    push_pause(plan, true, keysym, hold);
    push(plan, false, keysym);
}

pub fn plan_tap(plan: &mut InjectionPlan, keysym: u32, resolver: &impl KeyResolver) {
    if resolver.resolve(keysym).is_none() {
        return;
    }
    push(plan, true, keysym);
    push(plan, false, keysym);
}

pub fn plan_gap(plan: &mut InjectionPlan, gap: Duration) {
    if let Some(last) = plan.events.last_mut() {
        last.pause += gap;
    }
}

fn push(plan: &mut InjectionPlan, pressed: bool, keysym: u32) {
    plan.events.push(PlannedEvent {
        pressed,
        keysym,
        pause: Duration::ZERO,
    });
}

pub fn push_event(plan: &mut InjectionPlan, pressed: bool, keysym: u32, pause: Duration) {
    plan.events.push(PlannedEvent {
        pressed,
        keysym,
        pause,
    });
}

fn push_pause(plan: &mut InjectionPlan, pressed: bool, keysym: u32, pause: Duration) {
    plan.events.push(PlannedEvent {
        pressed,
        keysym,
        pause,
    });
}

pub fn keyboard_mapping(connection: &RustConnection) -> Result<KeyboardMapping, ReplyError> {
    let setup = connection.setup();
    let first = setup.min_keycode;
    let count = setup
        .max_keycode
        .saturating_sub(setup.min_keycode)
        .saturating_add(1);
    let cookie = connection.get_keyboard_mapping(first, count)?;
    let reply = cookie.reply()?;
    Ok(KeyboardMapping::from_mapping(
        first as u32,
        reply.keysyms_per_keycode as u32,
        reply.keysyms,
    ))
}

pub struct Injector {
    connection: RustConnection,
    root: u32,
}

impl Injector {
    pub fn connect(display: Option<&str>) -> Result<Self, ConnectError> {
        let (connection, screen) = RustConnection::connect(display)?;
        let root = connection.setup().roots[screen].root;
        Ok(Self { connection, root })
    }

    pub fn focus_window(&self, window: u32) -> Result<(), ReplyError> {
        let cookie = self
            .connection
            .set_input_focus(InputFocus::PARENT, window, 0u32)?;
        cookie.check()
    }

    pub fn configure_window(&self, window: u32, width: u32, height: u32) -> Result<(), ReplyError> {
        let cookie = self.connection.configure_window(
            window,
            &ConfigureWindowAux::new().width(width).height(height),
        )?;
        cookie.check()
    }

    pub fn send_delete_window(
        &self,
        window: u32,
        wm_protocols: u32,
        wm_delete_window: u32,
    ) -> Result<(), ReplyError> {
        let event = ClientMessageEvent::new(
            32,
            window,
            wm_protocols,
            ClientMessageData::from([wm_delete_window, 0, 0, 0, 0]),
        );
        let cookie = x11rb::protocol::xproto::send_event(
            &self.connection,
            false,
            window,
            EventMask::NO_EVENT,
            event,
        )?;
        cookie.check()
    }

    pub fn fake_key(&self, pressed: bool, keycode: u8) -> Result<(), ReplyError> {
        let event_type = if pressed {
            x11rb::protocol::xproto::KEY_PRESS_EVENT
        } else {
            x11rb::protocol::xproto::KEY_RELEASE_EVENT
        };
        let cookie =
            xtest::fake_input(&self.connection, event_type, keycode, 0, self.root, 0, 0, 0)?;
        cookie.check()
    }

    pub fn intern_atom(&self, name: &str) -> Result<u32, ReplyError> {
        let cookie = self.connection.intern_atom(false, name.as_bytes())?;
        Ok(cookie.reply()?.atom)
    }

    pub fn keyboard_mapping(&self) -> Result<KeyboardMapping, ReplyError> {
        keyboard_mapping(&self.connection)
    }

    pub fn flush(&self) -> Result<(), ConnectionError> {
        self.connection.flush()
    }

    pub fn run_plan(
        &self,
        plan: &InjectionPlan,
        mapping: &KeyboardMapping,
        shift_keycode: u8,
    ) -> Result<(), ReplyError> {
        let mut shift_down = false;
        for event in &plan.events {
            let Some((keycode, needs_shift)) = mapping.resolve(event.keysym) else {
                continue;
            };
            if needs_shift && event.pressed && !shift_down {
                self.fake_key(true, shift_keycode)?;
                shift_down = true;
            }
            self.fake_key(event.pressed, keycode as u8)?;
            if event.keysym == SHIFT_L && !needs_shift {
                shift_down = event.pressed;
            }
            if event.pressed && !event.pause.is_zero() {
                thread::sleep(event.pause);
            }
        }
        if shift_down {
            self.fake_key(false, shift_keycode)?;
        }
        self.connection.flush()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct FakeResolver {
        table: HashMap<u32, (u32, bool)>,
    }

    impl KeyResolver for FakeResolver {
        fn resolve(&self, keysym: u32) -> Option<(u32, bool)> {
            self.table.get(&keysym).copied()
        }
    }

    fn resolver() -> FakeResolver {
        let mut table = HashMap::new();
        table.insert(0x61u32, (38u32, false));
        table.insert(0x62u32, (56u32, false));
        table.insert(0x41u32, (38u32, true));
        table.insert(0x21u32, (11u32, true));
        table.insert(0x2bu32, (30u32, true));
        table.insert(keys::GBREVE_LOWER, (34u32, false));
        table.insert(keys::IDOTLESS, (35u32, false));
        table.insert(keys::IABOVEDOT, (26u32, false));
        FakeResolver { table }
    }

    #[test]
    fn plain_text_produces_press_release_pairs() {
        let mut plan = InjectionPlan::new();
        plan_text(&mut plan, "ab", &resolver());
        let pairs = plan.expected_pairs();
        assert_eq!(pairs.len(), 4);
        assert_eq!(pairs[0], (true, "a".to_string()));
        assert_eq!(pairs[1], (false, "a".to_string()));
        assert_eq!(pairs[2], (true, "b".to_string()));
        assert!(plan.unsupported.is_empty());
    }

    #[test]
    fn shifted_characters_wrap_with_shift_events() {
        let mut plan = InjectionPlan::new();
        plan_text(&mut plan, "A", &resolver());
        let pairs = plan.expected_pairs();
        assert_eq!(
            pairs,
            vec![
                (true, "Shift_L".to_string()),
                (true, "A".to_string()),
                (false, "A".to_string()),
                (false, "Shift_L".to_string()),
            ]
        );
    }

    #[test]
    fn turkish_text_resolves_through_the_table() {
        let mut plan = InjectionPlan::new();
        plan_text(&mut plan, "ığ", &resolver());
        let pairs = plan.expected_pairs();
        assert_eq!(pairs[0], (true, "ı".to_string()));
        assert_eq!(pairs[1], (false, "ı".to_string()));
        assert_eq!(pairs[2], (true, "ğ".to_string()));
    }

    #[test]
    fn turkish_text_falls_back_to_unicode_plane_keysyms() {
        struct UnicodeOnly;
        impl KeyResolver for UnicodeOnly {
            fn resolve(&self, keysym: u32) -> Option<(u32, bool)> {
                let unicode = (0x100_0000..=0x1ff_ffff).contains(&keysym);
                unicode.then_some((keysym, false))
            }
        }
        let mut plan = InjectionPlan::new();
        plan_text(&mut plan, "ığöç", &UnicodeOnly);
        assert!(plan.unsupported.is_empty());
        let pairs = plan.expected_pairs();
        assert_eq!(pairs[0], (true, "ı".to_string()));
        assert_eq!(pairs[2], (true, "ğ".to_string()));
        assert_eq!(pairs[4], (true, "ö".to_string()));
        assert_eq!(pairs[6], (true, "ç".to_string()));
    }

    #[test]
    fn unresolvable_characters_are_reported_as_unsupported() {
        let mut plan = InjectionPlan::new();
        plan_text(&mut plan, "é€", &resolver());
        assert_eq!(plan.unsupported, vec!['é', '€']);
        assert!(plan.events.is_empty());
    }

    #[test]
    fn chords_carry_modifier_presses_in_order() {
        let mut plan = InjectionPlan::new();
        plan_chord(&mut plan, 0x41, true, true, &resolver());
        let pairs = plan.expected_pairs();
        assert_eq!(pairs[0], (true, "Control_L".to_string()));
        assert_eq!(pairs[1], (true, "Shift_L".to_string()));
        assert_eq!(pairs[2], (true, "A".to_string()));
        assert_eq!(pairs[3], (false, "A".to_string()));
        assert_eq!(pairs[4], (false, "Shift_L".to_string()));
        assert_eq!(pairs[5], (false, "Control_L".to_string()));
    }

    #[test]
    fn holds_carry_a_pause_between_press_and_release() {
        let mut plan = InjectionPlan::new();
        plan_hold(&mut plan, 0x61, Duration::from_millis(4), &resolver());
        assert_eq!(plan.events.len(), 2);
        assert!(plan.events[0].pressed);
        assert_eq!(plan.events[0].pause, Duration::from_millis(4));
        assert!(!plan.events[1].pressed);
        assert!(plan.events[1].pause.is_zero());
    }

    #[test]
    fn gaps_extend_the_pause_of_the_last_event() {
        let mut plan = InjectionPlan::new();
        plan_tap(&mut plan, 0x61, &resolver());
        plan_gap(&mut plan, Duration::from_millis(25));
        plan_tap(&mut plan, 0x61, &resolver());
        assert_eq!(plan.events[1].pause, Duration::from_millis(25));
        assert_eq!(plan.events[3].pause, Duration::ZERO);
    }

    #[test]
    fn expected_pairs_match_the_documented_names() {
        let mut plan = InjectionPlan::new();
        plan_text(&mut plan, "!+", &resolver());
        let pairs = plan.expected_pairs();
        assert_eq!(
            pairs,
            vec![
                (true, "Shift_L".to_string()),
                (true, "exclam".to_string()),
                (false, "exclam".to_string()),
                (false, "Shift_L".to_string()),
                (true, "Shift_L".to_string()),
                (true, "plus".to_string()),
                (false, "plus".to_string()),
                (false, "Shift_L".to_string()),
            ]
        );
    }

    #[test]
    fn injectable_count_matches_the_plan_size() {
        let mut plan = InjectionPlan::new();
        plan_text(&mut plan, "abc", &resolver());
        assert_eq!(plan.injectable_count(), 4);
        assert_eq!(plan.unsupported, vec!['c']);
    }
}
