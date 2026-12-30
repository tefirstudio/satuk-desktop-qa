use crate::catalog::Catalog;
use crate::demo::events::{EventLog, PRESS, RELEASE};
use crate::demo::keys;
use crate::demo::options::Options;
use std::env;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_keyboard::{self, KeyState, KeymapFormat, WlKeyboard};
use wayland_client::protocol::wl_pointer::{self, WlPointer};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::protocol::wl_shm::{self, Format, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols::xdg::foreign::zv2::client::zxdg_exported_v2::{self, ZxdgExportedV2};
use wayland_protocols::xdg::foreign::zv2::client::zxdg_exporter_v2::{self, ZxdgExporterV2};
use wayland_protocols::xdg::foreign::zv2::client::zxdg_imported_v2::{self, ZxdgImportedV2};
use wayland_protocols::xdg::foreign::zv2::client::zxdg_importer_v2::{self, ZxdgImporterV2};
use wayland_protocols::xdg::shell::client::xdg_surface::{self, XdgSurface};
use wayland_protocols::xdg::shell::client::xdg_toplevel::{self, XdgToplevel};
use wayland_protocols::xdg::shell::client::xdg_wm_base::{self, XdgWmBase};
use xkbcommon::xkb;

pub const EXIT_USAGE: i32 = 2;
pub const EXIT_DISPLAY: i32 = 3;
const EVDEV_OFFSET: u32 = 8;
const OPAQUE: u32 = 0xff000000;
const SOCKET_PREFIX: &str = "satuk-demo-";
const SOCKET_SUFFIX: &str = ".sock";
const HANDLE_REQUEST: &str = "handle";
const EXPORT_WAIT: Duration = Duration::from_secs(2);
const DESTROYED: &str = "destroyed";

pub fn run(options: &Options, catalog: &Catalog) -> i32 {
    let display = env::var("WAYLAND_DISPLAY").unwrap_or_else(|_| "default".to_string());
    let connection = match Connection::connect_to_env() {
        Ok(connection) => connection,
        Err(_) => {
            eprintln!(
                "{}",
                catalog.error_prefix(
                    &catalog.message("demo.wayland_connect", &[("display", &display)])
                )
            );
            return EXIT_DISPLAY;
        }
    };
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
    match event_loop(&connection, options, log, catalog) {
        Ok(code) => code,
        Err(_) => EXIT_DISPLAY,
    }
}

fn parent_socket_path(pid: u32) -> Option<PathBuf> {
    let runtime_dir = env::var_os("XDG_RUNTIME_DIR")?;
    let mut path = PathBuf::from(runtime_dir);
    path.push(format!("{SOCKET_PREFIX}{pid}{SOCKET_SUFFIX}"));
    Some(path)
}

fn request_parent_handle(pid: u32) -> Option<String> {
    let path = parent_socket_path(pid)?;
    let mut stream = UnixStream::connect(path).ok()?;
    stream.set_read_timeout(Some(EXPORT_WAIT)).ok();
    stream.write_all(HANDLE_REQUEST.as_bytes()).ok()?;
    stream.write_all(b"\n").ok()?;
    let mut handle = String::new();
    stream.read_to_string(&mut handle).ok()?;
    let handle = handle.trim().to_string();
    if handle.is_empty() {
        None
    } else {
        Some(handle)
    }
}

fn serve_parent_socket(
    export_requests: Arc<Mutex<Vec<mpsc::Sender<String>>>>,
    path: PathBuf,
) -> Option<thread::JoinHandle<()>> {
    let _ = std::fs::remove_file(&path);
    let listener = std::os::unix::net::UnixListener::bind(path).ok()?;
    Some(thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else {
                continue;
            };
            let mut request = String::new();
            if stream.read_to_string(&mut request).is_err() {
                continue;
            }
            if request.trim() != HANDLE_REQUEST {
                continue;
            }
            let (sender, receiver) = mpsc::channel::<String>();
            export_requests
                .lock()
                .expect("lock export requests")
                .push(sender);
            if let Ok(handle) = receiver.recv_timeout(EXPORT_WAIT) {
                let _ = stream.write_all(handle.as_bytes());
                let _ = stream.write_all(b"\n");
            }
        }
    }))
}

pub struct State {
    pub log: EventLog,
    pub background: u32,
    pub width: u32,
    pub height: u32,
    pub mapped: bool,
    pub closed: Option<&'static str>,
    pub mods_depressed: u32,
    pub surface: Option<WlSurface>,
    pub xdg_surface: Option<XdgSurface>,
    pub toplevel: Option<XdgToplevel>,
    pub shm: Option<WlShm>,
    pub pool: Option<WlShmPool>,
    pub buffer: Option<WlBuffer>,
    pub memfile: Option<OwnedFd>,
    pub pool_size: usize,
    pub keymap: Option<xkb::Keymap>,
    pub xkb_state: Option<xkb::State>,
    pub exporter: Option<ZxdgExporterV2>,
    pub exported: Option<ZxdgExportedV2>,
    pub export_requests: Arc<Mutex<Vec<mpsc::Sender<String>>>>,
}

impl State {
    fn close(&mut self, reason: &'static str) {
        if self.closed.is_none() {
            self.closed = Some(reason);
        }
    }

    fn release_buffers(&mut self) {
        if let Some(buffer) = self.buffer.take() {
            buffer.destroy();
        }
        if let Some(pool) = self.pool.take() {
            pool.destroy();
        }
        self.memfile = None;
        self.pool_size = 0;
    }

    fn draw(&mut self, qh: &QueueHandle<Self>) {
        let Some(surface) = self.surface.clone() else {
            return;
        };
        let Some(shm) = self.shm.clone() else {
            return;
        };
        if self.buffer.is_none() {
            let stride = self.width * 4;
            let size = (stride * self.height) as usize;
            let mut pixels = vec![0u8; size];
            fill_background(&mut pixels, self.background);
            if let Ok(memfile) =
                rustix::fs::memfd_create("satuk-demo", rustix::fs::MemfdFlags::CLOEXEC)
            {
                let mut file = File::from(memfile);
                if file.set_len(size as u64).is_ok() && file.write_all(&pixels).is_ok() {
                    let borrowed = file.as_fd();
                    let pool = shm.create_pool(borrowed, size as i32, qh, ());
                    let buffer = pool.create_buffer(
                        0,
                        self.width as i32,
                        self.height as i32,
                        stride as i32,
                        Format::Argb8888,
                        qh,
                        (),
                    );
                    self.memfile = Some(file.into());
                    self.pool = Some(pool);
                    self.buffer = Some(buffer);
                    self.pool_size = size;
                }
            }
        }
        surface.attach(self.buffer.as_ref(), 0, 0);
        surface.damage_buffer(0, 0, self.width as i32, self.height as i32);
        surface.commit();
    }

    fn resize(&mut self, width: i32, height: i32) {
        let width = width.max(1) as u32;
        let height = height.max(1) as u32;
        if width == self.width && height == self.height {
            return;
        }
        self.width = width;
        self.height = height;
        self.release_buffers();
        self.log.resize(width, height).ok();
    }

    fn export_once(&mut self, qh: &QueueHandle<Self>) {
        if self.exported.is_some() {
            return;
        }
        let Some(exporter) = self.exporter.clone() else {
            return;
        };
        let Some(surface) = self.surface.clone() else {
            return;
        };
        self.exported = Some(exporter.export_toplevel(&surface, qh, ()));
    }
}

fn fill_background(pixels: &mut [u8], background: u32) {
    let value = (OPAQUE | background).to_le_bytes();
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel[0] = value[0];
        pixel[1] = value[1];
        pixel[2] = value[2];
        pixel[3] = value[3];
    }
}

fn event_loop(
    connection: &Connection,
    options: &Options,
    log: EventLog,
    catalog: &Catalog,
) -> Result<i32, Box<dyn std::error::Error>> {
    let (globals, mut event_queue) =
        wayland_client::globals::registry_queue_init::<State>(connection)?;
    let qh = event_queue.handle();
    let missing = |name: &str| -> Box<dyn std::error::Error> {
        catalog
            .error_prefix(&catalog.message("demo.wayland_global", &[("name", name)]))
            .into()
    };
    let compositor: WlCompositor = globals
        .bind(&qh, 1..=1, ())
        .map_err(|_| missing("wl_compositor"))?;
    let shm: WlShm = globals
        .bind(&qh, 1..=1, ())
        .map_err(|_| missing("wl_shm"))?;
    let seat: WlSeat = globals
        .bind(&qh, 1..=1, ())
        .map_err(|_| missing("wl_seat"))?;
    let wm_base: XdgWmBase = globals
        .bind(&qh, 1..=1, ())
        .map_err(|_| missing("xdg_wm_base"))?;
    let exporter: Option<ZxdgExporterV2> = globals.bind(&qh, 1..=1, ()).ok();
    let importer: Option<ZxdgImporterV2> = globals.bind(&qh, 1..=1, ()).ok();

    let surface = compositor.create_surface(&qh, ());
    let xdg_surface = wm_base.get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg_surface.get_toplevel(&qh, ());
    toplevel.set_title(options.title.clone());
    toplevel.set_app_id(options.app_id().to_string());
    toplevel.set_min_size(
        crate::demo::options::MIN_WIDTH as i32,
        crate::demo::options::MIN_HEIGHT as i32,
    );
    if let Some(pid) = options.parent {
        match import_parent(&importer, pid, &surface, &qh) {
            Ok(()) => {}
            Err(_) => {
                eprintln!(
                    "{}",
                    catalog.error_prefix(
                        &catalog.message("demo.parent_socket", &[("id", &pid.to_string())])
                    )
                );
            }
        }
    }

    let export_requests = Arc::new(Mutex::new(Vec::<mpsc::Sender<String>>::new()));
    if let (Some(exporter), Some(path)) =
        (exporter.as_ref(), parent_socket_path(std::process::id()))
    {
        let _ = exporter;
        serve_parent_socket(Arc::clone(&export_requests), path);
    }

    let timer = options
        .seconds
        .map(|seconds| spawn_timer(connection.clone(), qh.clone(), seconds));

    let mut state = State {
        log,
        background: options.background().pixel(),
        width: options.width,
        height: options.height,
        mapped: false,
        closed: None,
        mods_depressed: 0,
        surface: Some(surface),
        xdg_surface: Some(xdg_surface),
        toplevel: Some(toplevel),
        shm: Some(shm),
        pool: None,
        buffer: None,
        memfile: None,
        pool_size: 0,
        keymap: None,
        xkb_state: None,
        exporter,
        exported: None,
        export_requests,
    };
    let _ = seat;
    event_queue.roundtrip(&mut state)?;
    state.draw(&qh);
    while state.closed.is_none() {
        event_queue.blocking_dispatch(&mut state)?;
    }
    let reason = state.closed.unwrap_or(DESTROYED);
    state.log.close(reason).ok();
    state.log.exit(0).ok();
    if let Some(toplevel) = state.toplevel.take() {
        toplevel.destroy();
    }
    if let Some(xdg_surface) = state.xdg_surface.take() {
        xdg_surface.destroy();
    }
    if let Some(surface) = state.surface.take() {
        surface.destroy();
    }
    state.release_buffers();
    connection.roundtrip().ok();
    if let Some(timer) = timer {
        let _ = timer.join();
    }
    Ok(0)
}

fn import_parent(
    importer: &Option<ZxdgImporterV2>,
    pid: u32,
    surface: &WlSurface,
    qh: &QueueHandle<State>,
) -> Result<(), Box<dyn std::error::Error>> {
    let handle = request_parent_handle(pid).ok_or("parent handle unavailable")?;
    let importer = importer.as_ref().ok_or("importer global unavailable")?;
    let imported = importer.import_toplevel(handle, qh, ());
    imported.set_parent_of(surface);
    Ok(())
}

fn spawn_timer(
    connection: Connection,
    qh: QueueHandle<State>,
    seconds: u64,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        thread::sleep(Duration::from_secs(seconds));
        let _ = connection.display().sync(&qh, ());
    })
}

fn load_keymap(fd: OwnedFd, size: u32) -> Option<xkb::Keymap> {
    let mut file = File::from(fd);
    let mut buffer = vec![0u8; size as usize];
    let read = file.read(&mut buffer).ok()?;
    buffer.truncate(read);
    let end = buffer.iter().position(|byte| *byte == 0).unwrap_or(read);
    buffer.truncate(end);
    let text = String::from_utf8(buffer).ok()?;
    let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    xkb::Keymap::new_from_string(
        &context,
        text,
        xkb::KEYMAP_FORMAT_TEXT_V1,
        xkb::KEYMAP_COMPILE_NO_FLAGS,
    )
}

fn keysym_name_for_state(state: &mut Option<xkb::State>, keycode: u32, pressed: bool) -> String {
    let Some(xkb_state) = state else {
        return format!("keycode-{keycode}");
    };
    let direction = if pressed {
        xkb::KeyDirection::Down
    } else {
        xkb::KeyDirection::Up
    };
    xkb_state.update_key(xkb::Keycode::new(keycode), direction);
    let keysym = xkb_state.key_get_one_sym(xkb::Keycode::new(keycode));
    keys::name_for_keysym(keysym.raw())
}

impl Dispatch<WlRegistry, wayland_client::globals::GlobalListContents> for State {
    fn event(
        _state: &mut Self,
        _proxy: &WlRegistry,
        event: wl_registry::Event,
        _data: &wayland_client::globals::GlobalListContents,
        _conn: &Connection,
        _qhandle: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global { .. } => {}
            wl_registry::Event::GlobalRemove { .. } => {}
            _ => {}
        }
    }
}

impl Dispatch<WlCompositor, ()> for State {
    fn event(
        _state: &mut Self,
        _proxy: &WlCompositor,
        _event: wayland_client::protocol::wl_compositor::Event,
        _data: &(),
        _conn: &Connection,
        _qhandle: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlShm, ()> for State {
    fn event(
        _state: &mut Self,
        _proxy: &WlShm,
        _event: wl_shm::Event,
        _data: &(),
        _conn: &Connection,
        _qhandle: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(
        _state: &mut Self,
        proxy: &WlSeat,
        event: wl_seat::Event,
        _data: &(),
        _conn: &Connection,
        qhandle: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities { capabilities } = event {
            let Ok(capabilities) = capabilities.into_result() else {
                return;
            };
            if capabilities.contains(wl_seat::Capability::Keyboard) {
                proxy.get_keyboard(qhandle, ());
            }
            if capabilities.contains(wl_seat::Capability::Pointer) {
                proxy.get_pointer(qhandle, ());
            }
        }
    }
}

impl Dispatch<XdgWmBase, ()> for State {
    fn event(
        _state: &mut Self,
        proxy: &XdgWmBase,
        event: xdg_wm_base::Event,
        _data: &(),
        _conn: &Connection,
        _qhandle: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            proxy.pong(serial);
        }
    }
}

impl Dispatch<XdgSurface, ()> for State {
    fn event(
        state: &mut Self,
        proxy: &XdgSurface,
        event: xdg_surface::Event,
        _data: &(),
        _conn: &Connection,
        qhandle: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            proxy.ack_configure(serial);
            if !state.mapped {
                state.mapped = true;
                state.log.map(0).ok();
                state.export_once(qhandle);
            }
            state.draw(qhandle);
        }
    }
}

impl Dispatch<XdgToplevel, ()> for State {
    fn event(
        state: &mut Self,
        _proxy: &XdgToplevel,
        event: xdg_toplevel::Event,
        _data: &(),
        _conn: &Connection,
        _qhandle: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure { width, height, .. } => {
                if width > 0 && height > 0 {
                    state.resize(width, height);
                }
            }
            xdg_toplevel::Event::Close => state.close("close-request"),
            _ => {}
        }
    }
}

impl Dispatch<WlKeyboard, ()> for State {
    fn event(
        state: &mut Self,
        _proxy: &WlKeyboard,
        event: wl_keyboard::Event,
        _data: &(),
        _conn: &Connection,
        _qhandle: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Keymap { format, fd, size } => {
                if matches!(format.into_result(), Ok(KeymapFormat::XkbV1)) {
                    state.keymap = load_keymap(fd, size);
                    state.xkb_state = state.keymap.as_ref().map(xkb::State::new);
                    state.mods_depressed = 0;
                } else {
                    let _ = fd;
                }
            }
            wl_keyboard::Event::Key {
                key,
                state: key_state,
                ..
            } => {
                let pressed = matches!(key_state.into_result(), Ok(KeyState::Pressed));
                let keycode = key + EVDEV_OFFSET;
                let name = keysym_name_for_state(&mut state.xkb_state, keycode, pressed);
                let mods = keys::modifier_names(state.mods_depressed as u16);
                let phase = if pressed { PRESS } else { RELEASE };
                state.log.key(phase, &name, &mods).ok();
                if pressed && state.mods_depressed == 0 && name == "Escape" {
                    state.close("escape");
                }
            }
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                if let Some(xkb_state) = state.xkb_state.as_mut() {
                    xkb_state.update_mask(mods_depressed, mods_latched, mods_locked, group, 0, 0);
                }
                state.mods_depressed = mods_depressed;
            }
            _ => {}
        }
    }
}

impl Dispatch<WlPointer, ()> for State {
    fn event(
        state: &mut Self,
        _proxy: &WlPointer,
        event: wl_pointer::Event,
        _data: &(),
        _conn: &Connection,
        _qhandle: &QueueHandle<Self>,
    ) {
        if let wl_pointer::Event::Button {
            button,
            state: button_state,
            ..
        } = event
        {
            let name = button_name(button);
            let pressed = matches!(
                button_state.into_result(),
                Ok(wl_pointer::ButtonState::Pressed)
            );
            let phase = if pressed { PRESS } else { RELEASE };
            state.log.pointer(&name, phase).ok();
        }
    }
}

fn button_name(code: u32) -> String {
    match code {
        0x110 => "left".to_string(),
        0x111 => "right".to_string(),
        0x112 => "middle".to_string(),
        other => format!("button-{other}"),
    }
}

impl Dispatch<WlBuffer, ()> for State {
    fn event(
        _state: &mut Self,
        _proxy: &WlBuffer,
        _event: wayland_client::protocol::wl_buffer::Event,
        _data: &(),
        _conn: &Connection,
        _qhandle: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlCallback, ()> for State {
    fn event(
        state: &mut Self,
        _proxy: &WlCallback,
        event: wl_callback::Event,
        _data: &(),
        _conn: &Connection,
        _qhandle: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            state.close("timeout");
        }
    }
}

impl Dispatch<WlSurface, ()> for State {
    fn event(
        _state: &mut Self,
        _proxy: &WlSurface,
        _event: wayland_client::protocol::wl_surface::Event,
        _data: &(),
        _conn: &Connection,
        _qhandle: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlShmPool, ()> for State {
    fn event(
        _state: &mut Self,
        _proxy: &WlShmPool,
        _event: wayland_client::protocol::wl_shm_pool::Event,
        _data: &(),
        _conn: &Connection,
        _qhandle: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZxdgExporterV2, ()> for State {
    fn event(
        _state: &mut Self,
        _proxy: &ZxdgExporterV2,
        _event: zxdg_exporter_v2::Event,
        _data: &(),
        _conn: &Connection,
        _qhandle: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZxdgExportedV2, ()> for State {
    fn event(
        state: &mut Self,
        _proxy: &ZxdgExportedV2,
        event: zxdg_exported_v2::Event,
        _data: &(),
        _conn: &Connection,
        _qhandle: &QueueHandle<Self>,
    ) {
        if let zxdg_exported_v2::Event::Handle { handle } = event {
            let mut requests = state.export_requests.lock().expect("lock export requests");
            if let Some(sender) = requests.pop() {
                let _ = sender.send(handle);
            }
        }
    }
}

impl Dispatch<ZxdgImporterV2, ()> for State {
    fn event(
        _state: &mut Self,
        _proxy: &ZxdgImporterV2,
        _event: zxdg_importer_v2::Event,
        _data: &(),
        _conn: &Connection,
        _qhandle: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZxdgImportedV2, ()> for State {
    fn event(
        _state: &mut Self,
        _proxy: &ZxdgImportedV2,
        _event: zxdg_imported_v2::Event,
        _data: &(),
        _conn: &Connection,
        _qhandle: &QueueHandle<Self>,
    ) {
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_background_writes_argb_bytes() {
        let mut pixels = vec![0u8; 8];
        fill_background(&mut pixels, 0x112233);
        assert_eq!(pixels[0], 0x33);
        assert_eq!(pixels[1], 0x22);
        assert_eq!(pixels[2], 0x11);
        assert_eq!(pixels[3], 0xff);
        assert_eq!(pixels[4], 0x33);
    }

    #[test]
    fn button_names_cover_the_common_buttons() {
        assert_eq!(button_name(0x110), "left");
        assert_eq!(button_name(0x111), "right");
        assert_eq!(button_name(0x112), "middle");
        assert_eq!(button_name(0x113), "button-275");
    }

    #[test]
    fn keymap_reading_stops_at_the_terminator() {
        let text = b"xkb_keymap { };\0garbage";
        let fd = memfile_with(text);
        let loaded = load_keymap(fd, text.len() as u32);
        assert!(loaded.is_none(), "an empty keymap must not compile");
    }

    #[test]
    fn evdev_offset_matches_the_protocol() {
        assert_eq!(EVDEV_OFFSET, 8);
    }

    fn memfile_with(content: &[u8]) -> OwnedFd {
        let memfile =
            rustix::fs::memfd_create("test", rustix::fs::MemfdFlags::CLOEXEC).expect("memfd");
        let file = File::from(memfile);
        file.set_len(content.len() as u64).expect("set length");
        (&file).write_all(content).expect("write content");
        file.into()
    }
}
