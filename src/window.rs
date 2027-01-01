//! The window: events in, frames out.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use fancy_terminal::buffer::Pos;
use fancy_terminal::render::font::Fonts;
use fancy_terminal::render::ui::{Edge, Hit, Ui};
use fancy_terminal::render::Clip;
use fancy_terminal::sys;
use fancy_terminal::terminal::{Clipboard, Key, LocalClipboard, Mods, Options, Terminal};

use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, Ime, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key as WKey, KeyCode, ModifiersState, NamedKey, PhysicalKey};
use winit::window::{CursorIcon, Icon, ResizeDirection, Window, WindowAttributes, WindowId};

use crate::present::Presenter;

const TITLE: &str = "Fancy Terminal";
const SIZE: (f64, f64) = (1000.0, 700.0);
const MIN_SIZE: (f64, f64) = (520.0, 380.0);
/// The pulsing input border and the spinner.
const PULSE: Duration = Duration::from_millis(40);
const MULTI_CLICK: Duration = Duration::from_millis(450);
const ICON: &[u8] = include_bytes!("../assets/fancy_icon.png");

#[derive(Debug)]
pub enum Wake {
    Output,
}

pub fn run() -> Result<(), String> {
    #[cfg(windows)]
    set_app_id();
    let event_loop = EventLoop::<Wake>::with_user_event()
        .build()
        .map_err(|e| e.to_string())?;
    let proxy = event_loop.create_proxy();
    let mut app = App::new(Arc::new(move || {
        let _ = proxy.send_event(Wake::Output);
    }));
    let result = event_loop.run_app(&mut app).map_err(|e| e.to_string());
    app.term.shutdown();
    match app.error.take() {
        Some(e) => Err(e),
        None => result,
    }
}

/// The window could not be opened; there may be no console to print to.
pub fn report_fatal(message: &str) {
    eprintln!("Fancy Terminal: {message}");
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR};
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        // SAFETY: both strings are NUL terminated and outlive the call.
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                wide(message).as_ptr(),
                wide(TITLE).as_ptr(),
                MB_ICONERROR,
            );
        }
    }
}

#[cfg(windows)]
fn set_app_id() {
    use windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
    let id: Vec<u16> = "baeumann.FancyTerminal".encode_utf16().chain([0]).collect();
    // SAFETY: NUL terminated string.
    unsafe {
        SetCurrentProcessExplicitAppUserModelID(id.as_ptr());
    }
}

/// The system clipboard, with a private one if the system has none.
struct SystemClipboard {
    system: Rc<RefCell<Option<arboard::Clipboard>>>,
    local: LocalClipboard,
}

impl Clipboard for SystemClipboard {
    fn get(&mut self) -> Option<String> {
        match self.system.borrow_mut().as_mut() {
            Some(c) => c.get_text().ok(),
            None => self.local.get(),
        }
    }
    fn set(&mut self, text: &str) {
        if let Some(c) = self.system.borrow_mut().as_mut() {
            let _ = c.set_text(text);
        }
        self.local.set(text);
    }
}

fn icon() -> Option<Icon> {
    let mut decoder = png::Decoder::new(ICON);
    decoder.set_transformations(png::Transformations::normalize_to_color8() | png::Transformations::ALPHA);
    let mut reader = decoder.read_info().ok()?;
    let mut data = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut data).ok()?;
    data.truncate(info.buffer_size());
    let rgba = match info.color_type {
        png::ColorType::Rgba => data,
        png::ColorType::GrayscaleAlpha => data.chunks_exact(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
        _ => return None,
    };
    Icon::from_rgba(rgba, info.width, info.height).ok()
}

/// Without a compositing manager, transparent X11 windows show garbage.
#[cfg(all(unix, not(target_os = "macos")))]
fn x11_has_compositor() -> bool {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::ConnectionExt;
    let check = || -> Option<bool> {
        let (conn, screen) = x11rb::connect(None).ok()?;
        let _ = conn.setup();
        let name = format!("_NET_WM_CM_S{screen}");
        let atom = conn.intern_atom(false, name.as_bytes()).ok()?.reply().ok()?.atom;
        let owner = conn.get_selection_owner(atom).ok()?.reply().ok()?.owner;
        Some(owner != 0)
    };
    check().unwrap_or(false)
}

#[derive(Clone, Copy)]
enum Drag {
    None,
    /// pressed on the title bar; the window moves once the mouse does
    Title(PhysicalPosition<f64>),
    Output(Pos),
    Input,
    Scrollbar(f32),
}

struct View {
    window: Rc<Window>,
    presenter: Presenter,
    pixels: Vec<u32>,
    size: PhysicalSize<u32>,
    /// whether `pixels` holds a complete earlier frame
    complete: bool,
    shown: bool,
}

struct App {
    term: Terminal,
    ui: Ui,
    view: Option<View>,
    clipboard: Rc<RefCell<Option<arboard::Clipboard>>>,

    mods: ModifiersState,
    mouse: PhysicalPosition<f64>,
    drag: Drag,
    last_click: Option<(Instant, PhysicalPosition<f64>, Hit)>,
    clicks: u32,
    wheel: f64,
    preedit: bool,
    ime_at: (i32, i32),

    dirty: bool,
    last_frame: Instant,
    frame_time: Duration,
    next_pulse: Instant,
    error: Option<String>,
}

impl App {
    fn new(waker: Arc<dyn Fn() + Send + Sync>) -> App {
        let clipboard = Rc::new(RefCell::new(None));
        // started from the Finder or a launcher, the working folder can be "/"
        let cwd = std::env::current_dir().unwrap_or_else(|_| sys::home_dir());
        let cwd = match cfg!(target_os = "macos") && cwd.parent().is_none() {
            true => sys::home_dir(),
            false => cwd,
        };
        let term = Terminal::new(Options {
            cwd,
            history: Some(sys::home_dir().join(".fancy_terminal_history")),
            python: true,
            stats: true,
            waker,
            clipboard: Box::new(SystemClipboard {
                system: clipboard.clone(),
                local: LocalClipboard::default(),
            }),
        });
        let now = Instant::now();
        App {
            term,
            ui: Ui::new(Fonts::load()),
            view: None,
            clipboard,
            mods: ModifiersState::empty(),
            mouse: PhysicalPosition::new(-1.0, -1.0),
            drag: Drag::None,
            last_click: None,
            clicks: 0,
            wheel: 0.0,
            preedit: false,
            ime_at: (-1, -1),
            dirty: true,
            last_frame: now,
            frame_time: Duration::from_millis(8),
            next_pulse: now,
            error: None,
        }
    }

    fn open(&mut self, event_loop: &ActiveEventLoop) -> Result<View, String> {
        #[allow(unused_mut)]
        let mut attrs: WindowAttributes = Window::default_attributes()
            .with_title(TITLE)
            .with_inner_size(LogicalSize::new(SIZE.0, SIZE.1))
            .with_min_inner_size(LogicalSize::new(MIN_SIZE.0, MIN_SIZE.1))
            .with_window_icon(icon())
            .with_visible(false);

        #[cfg(windows)]
        {
            use winit::platform::windows::WindowAttributesExtWindows;
            // transparency comes from the layered window in `present`
            attrs = attrs.with_decorations(false).with_undecorated_shadow(false);
        }
        #[cfg(target_os = "macos")]
        {
            use winit::platform::macos::WindowAttributesExtMacOS;
            attrs = attrs
                .with_titlebar_transparent(true)
                .with_fullsize_content_view(true)
                .with_title_hidden(true)
                .with_titlebar_buttons_hidden(false);
            self.ui.native_frame = true;
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            use winit::platform::x11::{ActiveEventLoopExtX11, WindowAttributesExtX11};
            let transparent = event_loop.is_x11() && x11_has_compositor();
            self.ui.flush = !transparent;
            attrs = attrs
                .with_decorations(false)
                .with_transparent(transparent)
                .with_name("fancy_terminal", "fancy_terminal");
        }

        let window = Rc::new(
            event_loop
                .create_window(attrs)
                .map_err(|e| format!("can't open a window: {e}"))?,
        );
        window.set_ime_allowed(true);
        if let Some(monitor) = window.current_monitor() {
            if let Some(mhz) = monitor.refresh_rate_millihertz().filter(|&r| r > 0) {
                let micros = 1_000_000_000 / u64::from(mhz);
                self.frame_time = Duration::from_micros(micros.clamp(6_000, 16_700));
            }
            let (screen, size) = (monitor.size(), window.outer_size());
            if screen.width > size.width && screen.height > size.height {
                let at = monitor.position();
                window.set_outer_position(PhysicalPosition::new(
                    at.x + (screen.width - size.width) as i32 / 2,
                    at.y + (screen.height - size.height) as i32 / 2,
                ));
            }
        }
        self.ui.scale = window.scale_factor() as f32;
        if let Ok(c) = arboard::Clipboard::new() {
            *self.clipboard.borrow_mut() = Some(c);
        }
        let presenter = Presenter::new(window.clone(), event_loop.owned_display_handle())?;
        let size = window.inner_size();
        Ok(View {
            window,
            presenter,
            pixels: Vec::new(),
            size,
            complete: false,
            shown: false,
        })
    }

    /// Paint and show a frame; `partial` repaints only the input row.
    fn draw(&mut self, partial: bool) {
        let Some(view) = &mut self.view else { return };
        let size = view.window.inner_size();
        let (w, h) = (size.width as usize, size.height as usize);
        if w == 0 || h == 0 {
            return;
        }
        let resized = size != view.size || view.pixels.len() != w * h;
        if resized {
            view.size = size;
            view.pixels.clear();
            view.pixels.resize(w * h, 0);
            view.complete = false;
        }
        self.ui.maximized = view.window.is_maximized() || view.window.fullscreen().is_some();
        let now = Instant::now();
        let damage: Option<Clip> = (partial && view.complete).then(|| self.ui.input_area());
        self.ui.render(&mut view.pixels, w, h, &mut self.term, damage, now);
        match view.presenter.present(&view.pixels, w, h, damage) {
            Ok(()) => view.complete = true,
            Err(e) => {
                view.complete = false;
                eprintln!("fancy: {e}");
            }
        }
        if !view.shown {
            view.shown = true;
            view.window.set_visible(true);
        }
        if !partial {
            self.dirty = false;
        }
        self.last_frame = now;

        // the input method's candidate list follows the cursor
        let r = self.ui.cursor_rect(&self.term);
        let at = (r.x as i32, r.y as i32);
        if at != self.ime_at {
            self.ime_at = at;
            view.window.set_ime_cursor_area(
                PhysicalPosition::new(at.0, at.1),
                PhysicalSize::new(r.w as u32, r.h as u32),
            );
        }
    }

    /// Something visible changed because of the user.
    fn touched(&mut self) {
        self.dirty = true;
        self.ui.blink_reset = Instant::now();
    }

    fn hit(&self) -> Hit {
        self.ui.hit(self.mouse.x as f32, self.mouse.y as f32, &self.term)
    }

    fn toggle_maximize(&mut self) {
        if let Some(v) = &self.view {
            v.window.set_maximized(!v.window.is_maximized());
            self.dirty = true;
        }
    }

    fn hover(&mut self) {
        let hit = self.hit();
        let Some(view) = &self.view else { return };
        view.window.set_cursor(match hit {
            Hit::Resize(Edge::Left | Edge::Right) => CursorIcon::EwResize,
            Hit::Resize(Edge::Top | Edge::Bottom) => CursorIcon::NsResize,
            Hit::Resize(Edge::TopLeft | Edge::BottomRight) => CursorIcon::NwseResize,
            Hit::Resize(Edge::TopRight | Edge::BottomLeft) => CursorIcon::NeswResize,
            Hit::Minimize | Hit::Maximize | Hit::Close => CursorIcon::Pointer,
            Hit::Input | Hit::Output => CursorIcon::Text,
            _ => CursorIcon::Default,
        });
        if hit != self.ui.hover {
            self.ui.hover = hit;
            self.dirty = true;
        }
    }

    fn mouse_moved(&mut self) {
        let (x, y) = (self.mouse.x as f32, self.mouse.y as f32);
        match self.drag {
            Drag::None => self.hover(),
            Drag::Title(from) => {
                let far = 3.0 * f64::from(self.ui.scale);
                if (self.mouse.x - from.x).abs() > far || (self.mouse.y - from.y).abs() > far {
                    self.drag = Drag::None;
                    if let Some(v) = &self.view {
                        let _ = v.window.drag_window();
                    }
                }
            }
            Drag::Output(anchor) => {
                self.auto_scroll();
                let at = self.ui.output_pos(x, y, &self.term);
                self.term.selection = (at != anchor).then_some((anchor, at));
                self.dirty = true;
            }
            Drag::Input => {
                let i = self.ui.input_index(x, &self.term);
                self.term.input.move_to(i, true);
                self.touched();
            }
            Drag::Scrollbar(grab) => {
                self.ui.drag_scrollbar(y, grab, &mut self.term);
                self.dirty = true;
            }
        }
    }

    /// Selecting past the top or bottom edge scrolls.
    fn auto_scroll(&mut self) -> bool {
        let text = self.ui.layout.text;
        let y = self.mouse.y as f32;
        let step = if y < text.y {
            -1
        } else if y > text.bottom() {
            1
        } else {
            return false;
        };
        self.term.scroll_by(step);
        true
    }

    fn press(&mut self) {
        let hit = self.hit();
        let now = Instant::now();
        let near = 5.0 * f64::from(self.ui.scale);
        self.clicks = match self.last_click {
            Some((t, p, h))
                if h == hit
                    && now - t < MULTI_CLICK
                    && (p.x - self.mouse.x).abs() < near
                    && (p.y - self.mouse.y).abs() < near =>
            {
                self.clicks % 3 + 1
            }
            _ => 1,
        };
        self.last_click = Some((now, self.mouse, hit));
        let (x, y) = (self.mouse.x as f32, self.mouse.y as f32);
        match hit {
            Hit::Resize(edge) => {
                let direction = match edge {
                    Edge::Top => ResizeDirection::North,
                    Edge::Bottom => ResizeDirection::South,
                    Edge::Left => ResizeDirection::West,
                    Edge::Right => ResizeDirection::East,
                    Edge::TopLeft => ResizeDirection::NorthWest,
                    Edge::TopRight => ResizeDirection::NorthEast,
                    Edge::BottomLeft => ResizeDirection::SouthWest,
                    Edge::BottomRight => ResizeDirection::SouthEast,
                };
                if let Some(v) = &self.view {
                    let _ = v.window.drag_resize_window(direction);
                }
            }
            Hit::Title if self.clicks == 2 => {
                self.clicks = 0;
                self.toggle_maximize();
            }
            Hit::Title => self.drag = Drag::Title(self.mouse),
            Hit::Scrollbar => {
                let thumb = self.ui.thumb(&self.term);
                // on the thumb: keep the grip; on the track: jump there
                let grab = if y >= thumb.y && y < thumb.bottom() {
                    y - thumb.y
                } else {
                    thumb.h / 2.0
                };
                self.drag = Drag::Scrollbar(grab);
                self.ui.drag_scrollbar(y, grab, &mut self.term);
            }
            Hit::Output => {
                let at = self.ui.output_pos(x, y, &self.term);
                self.term.input.move_to(self.term.input.cursor(), false);
                if self.clicks == 1 {
                    self.term.selection = None;
                    self.drag = Drag::Output(at);
                } else {
                    self.term.selection = self.ui.expand_selection(at, self.clicks == 3, &self.term);
                }
            }
            Hit::Input => {
                self.term.selection = None;
                if self.clicks > 1 {
                    self.term.input.select_all();
                } else {
                    let i = self.ui.input_index(x, &self.term);
                    self.term.input.move_to(i, self.mods.shift_key());
                    self.drag = Drag::Input;
                }
            }
            _ => {}
        }
        self.touched();
    }

    fn release(&mut self, event_loop: &ActiveEventLoop) {
        let dragging = !matches!(self.drag, Drag::None | Drag::Title(_));
        self.drag = Drag::None;
        if dragging {
            return self.hover();
        }
        // buttons act on release, so a press can still be dragged away
        let hit = self.hit();
        if self.last_click.is_some_and(|(_, _, pressed)| pressed != hit) {
            return;
        }
        match hit {
            Hit::Close => event_loop.exit(),
            Hit::Maximize => self.toggle_maximize(),
            Hit::Minimize => {
                if let Some(v) = &self.view {
                    v.window.set_minimized(true);
                }
                self.ui.hover = Hit::Nothing;
            }
            _ => {}
        }
    }

    fn keyboard(&mut self, event: KeyEvent) {
        if event.state != ElementState::Pressed || self.preedit {
            return;
        }
        let ctrl = self.mods.control_key();
        let alt = self.mods.alt_key();
        let mac_command = cfg!(target_os = "macos") && self.mods.super_key();
        let mods = Mods {
            ctrl: ctrl || mac_command,
            shift: self.mods.shift_key(),
            alt,
        };

        let named = match &event.logical_key {
            WKey::Named(n) => match n {
                NamedKey::Enter => Some(Key::Enter),
                NamedKey::Tab => Some(Key::Tab),
                NamedKey::Backspace => Some(Key::Backspace),
                NamedKey::Delete => Some(Key::Delete),
                NamedKey::Insert => Some(Key::Insert),
                NamedKey::ArrowLeft => Some(Key::Left),
                NamedKey::ArrowRight => Some(Key::Right),
                NamedKey::ArrowUp => Some(Key::Up),
                NamedKey::ArrowDown => Some(Key::Down),
                NamedKey::Home => Some(Key::Home),
                NamedKey::End => Some(Key::End),
                NamedKey::PageUp => Some(Key::PageUp),
                NamedKey::PageDown => Some(Key::PageDown),
                NamedKey::Escape => Some(Key::Escape),
                _ => None,
            },
            _ => None,
        };
        if let Some(key) = named {
            self.term.key(key, mods);
            return self.touched();
        }

        // Ctrl+Alt is AltGr on Windows: @ { [ ] } \ on many keyboards
        let alt_gr = ctrl && alt;
        if mods.ctrl && !alt_gr {
            if let Some(c) = shortcut_char(&event) {
                self.term.key(Key::Char(c), mods);
                self.touched();
            }
            return;
        }
        if self.mods.super_key() {
            return;
        }
        if let Some(text) = &event.text {
            if !text.is_empty() && !text.chars().any(char::is_control) {
                self.term.text_input(text);
                self.touched();
            }
        }
    }
}

/// The letter a Ctrl shortcut means, also on keyboards without Latin letters.
fn shortcut_char(event: &KeyEvent) -> Option<char> {
    if let WKey::Character(s) = &event.logical_key {
        if let Some(c) = s.chars().next().filter(char::is_ascii) {
            return Some(c.to_ascii_lowercase());
        }
    }
    let PhysicalKey::Code(code) = event.physical_key else {
        return None;
    };
    use KeyCode::*;
    const KEYS: [(KeyCode, char); 17] = [
        (KeyA, 'a'),
        (KeyC, 'c'),
        (KeyD, 'd'),
        (KeyK, 'k'),
        (KeyL, 'l'),
        (KeyR, 'r'),
        (KeyU, 'u'),
        (KeyV, 'v'),
        (KeyW, 'w'),
        (KeyX, 'x'),
        (KeyY, 'y'),
        (KeyZ, 'z'),
        (Equal, '='),
        (Minus, '-'),
        (Digit0, '0'),
        (NumpadAdd, '+'),
        (NumpadSubtract, '-'),
    ];
    KEYS.iter().find(|(k, _)| *k == code).map(|&(_, c)| c)
}

impl ApplicationHandler<Wake> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.view.is_some() {
            return;
        }
        match self.open(event_loop) {
            Ok(view) => {
                self.view = Some(view);
                self.draw(false);
            }
            Err(e) => {
                self.error = Some(e);
                event_loop.exit();
            }
        }
    }

    fn user_event(&mut self, _: &ActiveEventLoop, _: Wake) {
        // `about_to_wait` follows and collects whatever arrived
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested | WindowEvent::Destroyed => event_loop.exit(),
            WindowEvent::RedrawRequested => self.draw(false),
            // drawn at once, so the content keeps up while the window is being resized
            WindowEvent::Resized(_) => self.draw(false),
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.ui.scale = scale_factor as f32;
                self.dirty = true;
            }
            WindowEvent::Focused(focused) => {
                self.ui.focused = focused;
                if !focused {
                    self.drag = Drag::None;
                    self.mods = ModifiersState::empty();
                }
                self.touched();
            }
            WindowEvent::ModifiersChanged(m) => self.mods = m.state(),
            WindowEvent::KeyboardInput {
                event, is_synthetic, ..
            } => {
                if !is_synthetic {
                    self.keyboard(event);
                }
            }
            WindowEvent::Ime(ime) => match ime {
                Ime::Preedit(text, _) => self.preedit = !text.is_empty(),
                Ime::Commit(text) => {
                    self.preedit = false;
                    self.term.text_input(&text);
                    self.touched();
                }
                Ime::Enabled => {}
                Ime::Disabled => self.preedit = false,
            },
            WindowEvent::CursorMoved { position, .. } => {
                self.mouse = position;
                self.mouse_moved();
            }
            WindowEvent::CursorLeft { .. } => {
                if matches!(self.drag, Drag::None) && self.ui.hover != Hit::Nothing {
                    self.ui.hover = Hit::Nothing;
                    self.dirty = true;
                }
            }
            WindowEvent::MouseInput { state, button, .. } => match (button, state) {
                (MouseButton::Left, ElementState::Pressed) => self.press(),
                (MouseButton::Left, ElementState::Released) => self.release(event_loop),
                (MouseButton::Right, ElementState::Pressed) => {
                    // copy the selection, otherwise paste
                    if !self.term.copy() {
                        self.term.paste();
                    }
                    self.touched();
                }
                (MouseButton::Middle, ElementState::Pressed) => {
                    self.term.paste();
                    self.touched();
                }
                _ => {}
            },
            WindowEvent::MouseWheel { delta, .. } => {
                let rows = match delta {
                    MouseScrollDelta::LineDelta(_, y) => f64::from(y) * 3.0,
                    MouseScrollDelta::PixelDelta(p) => p.y / f64::from(self.ui.layout.line_height.max(1.0)),
                };
                self.wheel += rows;
                let whole = self.wheel.trunc();
                self.wheel -= whole;
                if whole != 0.0 {
                    self.term.scroll_by(-whole as i64);
                    self.dirty = true;
                }
            }
            WindowEvent::DroppedFile(path) => {
                let path = path.display().to_string();
                let quoted = if path.contains([' ', '&', '(', ')']) {
                    format!("\"{path}\" ")
                } else {
                    path + " "
                };
                self.term.text_input(&quoted);
                self.touched();
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        self.dirty |= self.term.tick(now);
        if !self.term.ripples.is_empty() {
            self.ui.take_ripples(&mut self.term, now);
            self.dirty = true;
        }
        // one more frame after the last wave has faded
        let was_rippling = self.ui.ripples.active();
        let rippling = self.ui.ripples.update(now);
        self.dirty |= was_rippling;
        if self.term.quit {
            return event_loop.exit();
        }
        let Some(view) = &self.view else { return };
        let visible = view.window.is_minimized() != Some(true) && view.size.width > 0;

        let animating = visible && (self.ui.focused || self.term.busy());
        let mut pulse = false;
        if animating && now >= self.next_pulse {
            self.next_pulse = now + PULSE;
            pulse = true;
            if matches!(self.drag, Drag::Output(_)) && self.auto_scroll() {
                self.mouse_moved();
            }
        }
        let due = self.last_frame + self.frame_time;
        if visible && (self.dirty || pulse) && now >= due {
            self.draw(!self.dirty);
        }

        let mut wake = self.term.next_wake(now);
        let mut at = |t: Instant| wake = Some(wake.map_or(t, |w| w.min(t)));
        if visible && (self.dirty || rippling) {
            at((self.last_frame + self.frame_time).max(now + Duration::from_millis(1)));
        }
        if animating {
            at(self.next_pulse);
        }
        event_loop.set_control_flow(match wake {
            Some(t) => ControlFlow::WaitUntil(t),
            None => ControlFlow::Wait,
        });
    }
}
