use crate::catalog::Catalog;
use crate::demo::events::{EventLog, PRESS, RELEASE};
use crate::demo::keys::{self, KeyboardMapping};
use crate::demo::options::Options;
use std::env;
use std::sync::Arc;
use std::thread;
use std::time::Duration;
use x11rb::connection::Connection;
use x11rb::errors::ReplyError;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageData, ClientMessageEvent, ConnectionExt, CreateGCAux, CreateWindowAux,
    EventMask, KeyPressEvent, PropMode, Rectangle, WindowClass,
};
use x11rb::rust_connection::RustConnection;

pub const EXIT_USAGE: i32 = 2;
pub const EXIT_DISPLAY: i32 = 4;
pub const EXIT_CONNECTION: i32 = 5;
const PMIN_SIZE: u32 = 16;
const SIZE_HINT_FIELDS: usize = 18;
const SHIFT_MASK: u16 = 0x1;
const DESTROYED: &str = "destroyed";

struct AtomSet {
    wm_protocols: u32,
    delete_window: u32,
    net_wm_name: u32,
    utf8_string: u32,
    window_type: u32,
    type_normal: u32,
    type_dialog: u32,
    transient_for: u32,
    quit: u32,
}

struct WindowGeometry {
    width: u32,
    height: u32,
}

pub fn run(options: &Options, catalog: &Catalog) -> i32 {
    let display = env::var("DISPLAY").unwrap_or_else(|_| "default".to_string());
    let (connection, screen_index) = match RustConnection::connect(None) {
        Ok(result) => result,
        Err(_) => {
            eprintln!(
                "{}",
                catalog
                    .error_prefix(&catalog.message("demo.x11_connect", &[("display", &display)]))
            );
            return EXIT_DISPLAY;
        }
    };
    let connection = Arc::new(connection);
    let log = match EventLog::open(options.log.as_deref(), display) {
        Ok(log) => log,
        Err(_) => {
            let path = options
                .log
                .as_ref()
                .map(|path| path.to_string_lossy().to_string())
                .unwrap_or_default();
            eprintln!(
                "{}",
                catalog.error_prefix(&catalog.message("demo.log_open", &[("path", &path)]))
            );
            return EXIT_USAGE;
        }
    };
    match event_loop(connection, screen_index, options, log) {
        Ok(code) => code,
        Err(_) => EXIT_CONNECTION,
    }
}

fn event_loop(
    connection: Arc<RustConnection>,
    screen_index: usize,
    options: &Options,
    mut log: EventLog,
) -> Result<i32, Box<dyn std::error::Error>> {
    let root = connection.setup().roots[screen_index].root;
    let background = options.background().pixel();
    let atoms = intern_atoms(&connection)?;
    let window_id = connection.generate_id()?;
    let width = options.width.min(u16::MAX as u32) as u16;
    let height = options.height.min(u16::MAX as u32) as u16;
    let event_mask = EventMask::KEY_PRESS
        | EventMask::KEY_RELEASE
        | EventMask::BUTTON_PRESS
        | EventMask::EXPOSURE
        | EventMask::STRUCTURE_NOTIFY;
    connection.create_window(
        0u8,
        window_id,
        root,
        0,
        0,
        width,
        height,
        0,
        WindowClass::INPUT_OUTPUT,
        connection.setup().roots[screen_index].root_visual,
        &CreateWindowAux::new()
            .background_pixel(background)
            .event_mask(event_mask),
    )?;
    set_window_properties(&connection, window_id, root, options, &atoms)?;
    let graphics = connection.generate_id()?;
    connection.create_gc(
        graphics,
        window_id,
        &CreateGCAux::new().foreground(background),
    )?;
    paint(
        &connection,
        window_id,
        graphics,
        width as u32,
        height as u32,
    )?;
    connection.map_window(window_id)?;
    connection.flush()?;
    log.map(window_id as u64).ok();

    let mapping = read_keyboard_mapping(&connection)?;
    let timer = options
        .seconds
        .map(|seconds| spawn_timer(Arc::clone(&connection), window_id, atoms.quit, seconds));
    let mut window = WindowGeometry {
        width: width as u32,
        height: height as u32,
    };
    let close_reason: Option<&'static str>;
    loop {
        let event = connection
            .wait_for_event()
            .map_err(Box::<dyn std::error::Error>::from)?;
        match event {
            Event::KeyPress(event) => {
                let name = keysym_name_for(&mapping, &event);
                let state = u16::from(event.state);
                log.key(PRESS, &name, &keys::modifier_names(state)).ok();
                if state == 0 && name == "Escape" {
                    close_reason = Some("escape");
                    break;
                }
            }
            Event::KeyRelease(event) => {
                let name = keysym_name_for(&mapping, &event);
                let state = u16::from(event.state);
                log.key(RELEASE, &name, &keys::modifier_names(state)).ok();
            }
            Event::ButtonPress(event) => {
                log.pointer(&button_name(event.detail), PRESS).ok();
            }
            Event::Expose(_) => {
                paint(
                    &connection,
                    window_id,
                    graphics,
                    window.width,
                    window.height,
                )?;
                connection.flush()?;
            }
            Event::ConfigureNotify(event) => {
                if event.window == window_id
                    && (event.width as u32 != window.width || event.height as u32 != window.height)
                {
                    window.width = event.width as u32;
                    window.height = event.height as u32;
                    log.resize(window.width, window.height).ok();
                    paint(
                        &connection,
                        window_id,
                        graphics,
                        window.width,
                        window.height,
                    )?;
                    connection.flush()?;
                }
            }
            Event::DestroyNotify(_) => {
                close_reason = Some(DESTROYED);
                break;
            }
            Event::ClientMessage(event) if event.type_ == atoms.wm_protocols => {
                if event.format == 32 && event.data.as_data32()[0] == atoms.delete_window {
                    close_reason = Some("delete-window");
                    break;
                }
            }
            Event::ClientMessage(event) if event.type_ == atoms.quit => {
                close_reason = Some("timeout");
                break;
            }
            Event::ClientMessage(_) => {}
            _ => {}
        }
    }
    log.close(close_reason.unwrap_or(DESTROYED)).ok();
    log.exit(0).ok();
    let _ = connection.destroy_window(window_id);
    connection.flush().ok();
    if let Some(timer) = timer {
        let _ = timer.join();
    }
    Ok(0)
}

fn intern_atoms(connection: &RustConnection) -> Result<AtomSet, Box<dyn std::error::Error>> {
    let wm_protocols = intern(connection, "WM_PROTOCOLS")?;
    let delete_window = intern(connection, "WM_DELETE_WINDOW")?;
    let net_wm_name = intern(connection, "_NET_WM_NAME")?;
    let utf8_string = intern(connection, "UTF8_STRING")?;
    let window_type = intern(connection, "_NET_WM_WINDOW_TYPE")?;
    let type_normal = intern(connection, "_NET_WM_WINDOW_TYPE_NORMAL")?;
    let type_dialog = intern(connection, "_NET_WM_WINDOW_TYPE_DIALOG")?;
    let transient_for = intern(connection, "WM_TRANSIENT_FOR")?;
    let quit = intern(connection, "SATUK_DEMO_QUIT")?;
    Ok(AtomSet {
        wm_protocols,
        delete_window,
        net_wm_name,
        utf8_string,
        window_type,
        type_normal,
        type_dialog,
        transient_for,
        quit,
    })
}

fn intern(connection: &RustConnection, name: &str) -> Result<u32, Box<dyn std::error::Error>> {
    let cookie = connection.intern_atom(false, name.as_bytes())?;
    Ok(cookie.reply()?.atom)
}

fn change_property8<A: Into<u32>, B: Into<u32>>(
    connection: &RustConnection,
    window_id: u32,
    property: A,
    property_type: B,
    data: &[u8],
) -> Result<(), ReplyError> {
    let cookie = connection.change_property(
        PropMode::REPLACE,
        window_id,
        property,
        property_type,
        8,
        data.len() as u32,
        data,
    )?;
    cookie.check()
}

fn change_property32<A: Into<u32>, B: Into<u32>>(
    connection: &RustConnection,
    window_id: u32,
    property: A,
    property_type: B,
    data: &[u32],
) -> Result<(), ReplyError> {
    let mut bytes = Vec::with_capacity(data.len() * 4);
    for value in data {
        bytes.extend_from_slice(&value.to_ne_bytes());
    }
    let cookie = connection.change_property(
        PropMode::REPLACE,
        window_id,
        property,
        property_type,
        32,
        data.len() as u32,
        &bytes,
    )?;
    cookie.check()
}

fn set_window_properties(
    connection: &RustConnection,
    window_id: u32,
    root: u32,
    options: &Options,
    atoms: &AtomSet,
) -> Result<(), Box<dyn std::error::Error>> {
    let (class_name, class_title) = options.window_class();
    let mut class_bytes = Vec::new();
    class_bytes.extend_from_slice(class_name.as_bytes());
    class_bytes.push(0);
    class_bytes.extend_from_slice(class_title.as_bytes());
    class_bytes.push(0);
    change_property8(
        connection,
        window_id,
        AtomEnum::WM_NAME,
        AtomEnum::STRING,
        options.title.as_bytes(),
    )?;
    change_property8(
        connection,
        window_id,
        AtomEnum::WM_CLASS,
        AtomEnum::STRING,
        &class_bytes,
    )?;
    change_property8(
        connection,
        window_id,
        atoms.net_wm_name,
        atoms.utf8_string,
        options.title.as_bytes(),
    )?;
    let window_type = if options.dialog {
        atoms.type_dialog
    } else {
        atoms.type_normal
    };
    change_property32(
        connection,
        window_id,
        atoms.window_type,
        AtomEnum::ATOM,
        &[window_type],
    )?;
    if options.dialog {
        let parent = options.parent.unwrap_or(root);
        change_property32(
            connection,
            window_id,
            atoms.transient_for,
            AtomEnum::WINDOW,
            &[parent],
        )?;
    }
    let mut hints = vec![0u32; SIZE_HINT_FIELDS];
    hints[0] = PMIN_SIZE;
    hints[6] = crate::demo::options::MIN_WIDTH;
    hints[7] = crate::demo::options::MIN_HEIGHT;
    change_property32(
        connection,
        window_id,
        AtomEnum::WM_SIZE_HINTS,
        AtomEnum::WM_SIZE_HINTS,
        &hints,
    )?;
    Ok(())
}

fn read_keyboard_mapping(connection: &RustConnection) -> Result<KeyboardMapping, ReplyError> {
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

fn keysym_name_for(mapping: &KeyboardMapping, event: &KeyPressEvent) -> String {
    let shifted = u16::from(event.state) & SHIFT_MASK != 0;
    match mapping.keysym_for_keycode(event.detail as u32, shifted) {
        Some(keysym) => keys::name_for_keysym(keysym),
        None => format!("keycode-{}", event.detail),
    }
}

fn button_name(detail: u8) -> String {
    match detail {
        1 => "left".to_string(),
        2 => "middle".to_string(),
        3 => "right".to_string(),
        other => format!("button-{other}"),
    }
}

fn paint(
    connection: &RustConnection,
    window_id: u32,
    graphics: u32,
    width: u32,
    height: u32,
) -> Result<(), ReplyError> {
    let rectangle = Rectangle {
        x: 0,
        y: 0,
        width: width.min(u16::MAX as u32) as u16,
        height: height.min(u16::MAX as u32) as u16,
    };
    connection
        .poly_fill_rectangle(window_id, graphics, &[rectangle])?
        .check()
}

fn spawn_timer(
    connection: Arc<RustConnection>,
    window_id: u32,
    quit_atom: u32,
    seconds: u64,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        thread::sleep(Duration::from_secs(seconds));
        let event =
            ClientMessageEvent::new(32, window_id, quit_atom, ClientMessageData::from([0u32; 5]));
        let sent = x11rb::protocol::xproto::send_event(
            &*connection,
            false,
            window_id,
            EventMask::NO_EVENT,
            event,
        );
        if let Ok(cookie) = sent {
            let _ = cookie.check();
        }
        let _ = connection.flush();
    })
}
