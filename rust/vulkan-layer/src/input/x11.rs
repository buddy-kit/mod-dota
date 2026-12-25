//! X11 in-game input for the Vulkan HUD. A separate X connection takes a
//! pointer grab on the *already focused game window*, never maps/focuses a HUD window.
use egui::{Event, Key, Modifiers, PointerButton, Pos2, Rect, Vec2, vec2};
use std::time::{Duration, Instant};
use x11rb::{
    CURRENT_TIME, NONE,
    connection::Connection,
    protocol::{
        Event as XEvent,
        xproto::{
            AtomEnum, ConnectionExt, EventMask, GrabMode, GrabStatus, KeyButMask, MapState, Window,
        },
    },
    rust_connection::RustConnection,
};

x11rb::atom_manager! {
    Atoms: AtomsCookie { _NET_ACTIVE_WINDOW, _NET_WM_PID, }
}
struct Display {
    c: RustConnection,
    root: Window,
    atoms: Atoms,
    first_key: u8,
    per_key: usize,
    keysyms: Vec<u32>,
}
impl Display {
    fn open() -> Option<Self> {
        let (c, screen) = x11rb::connect(None).ok()?;
        let root = c.setup().roots.get(screen)?.root;
        let atoms = Atoms::new(&c).ok()?.reply().ok()?;
        let first_key = c.setup().min_keycode;
        let count = c
            .setup()
            .max_keycode
            .checked_sub(first_key)?
            .checked_add(1)?;
        let mapping = c
            .get_keyboard_mapping(first_key, count)
            .ok()?
            .reply()
            .ok()?;
        Some(Self {
            c,
            root,
            atoms,
            first_key,
            per_key: mapping.keysyms_per_keycode as usize,
            keysyms: mapping.keysyms,
        })
    }
    fn pid(&self, win: Window) -> Option<u32> {
        self.c
            .get_property(false, win, self.atoms._NET_WM_PID, AtomEnum::CARDINAL, 0, 1)
            .ok()?
            .reply()
            .ok()?
            .value32()?
            .next()
    }
    fn game_window(&self) -> Option<Window> {
        let focus = self.c.get_input_focus().ok()?.reply().ok()?.focus;
        if focus <= 1 || focus == self.root {
            return None;
        }
        let active = self
            .c
            .get_property(
                false,
                self.root,
                self.atoms._NET_ACTIVE_WINDOW,
                AtomEnum::WINDOW,
                0,
                1,
            )
            .ok()?
            .reply()
            .ok()?
            .value32()?
            .next();
        // Verify that the keyboard focus belongs to our own process. EWMH alone
        // can retain an old active window during Alt+Tab or XWayland transitions.
        let mut current = focus;
        let mut owned = None;
        for _ in 0..12 {
            if current <= 1 || current == self.root {
                break;
            }
            if self.pid(current) == Some(std::process::id()) {
                owned = Some(current);
            }
            if active == Some(current) {
                return (owned == Some(current)).then_some(current);
            }
            current = self.c.query_tree(current).ok()?.reply().ok()?.parent;
        }
        // A bare X server need not have an EWMH WM. Still require the game's PID.
        if active.is_none_or(|a| a <= 1) {
            owned
        } else {
            None
        }
    }
    fn pointer_grab(&self, window: Window) -> Option<GrabStatus> {
        Some(
            self.c
                .grab_pointer(
                    false,
                    window,
                    EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION,
                    GrabMode::ASYNC,
                    GrabMode::ASYNC,
                    NONE,
                    NONE,
                    CURRENT_TIME,
                )
                .ok()?
                .reply()
                .ok()?
                .status,
        )
    }
    fn keyboard_grab(&self, window: Window) -> bool {
        self.c
            .grab_keyboard(
                false,
                window,
                CURRENT_TIME,
                GrabMode::ASYNC,
                GrabMode::ASYNC,
            )
            .ok()
            .and_then(|r| r.reply().ok())
            .is_some_and(|r| r.status == GrabStatus::SUCCESS)
    }
    fn symbol(&self, keycode: u8, shifted: bool) -> u32 {
        let Some(index) = keycode
            .checked_sub(self.first_key)
            .map(|k| k as usize * self.per_key)
        else {
            return 0;
        };
        let plain = self.keysyms.get(index).copied().unwrap_or(0);
        if shifted && self.per_key > 1 {
            self.keysyms
                .get(index + 1)
                .copied()
                .filter(|v| *v != 0)
                .unwrap_or(plain)
        } else {
            plain
        }
    }
}

fn modifiers(state: KeyButMask) -> Modifiers {
    let ctrl = state.contains(KeyButMask::CONTROL);
    Modifiers {
        ctrl,
        command: ctrl,
        alt: state.contains(KeyButMask::MOD1),
        shift: state.contains(KeyButMask::SHIFT),
        mac_cmd: state.contains(KeyButMask::MOD4),
    }
}
fn button(id: u8) -> Option<PointerButton> {
    Some(match id {
        1 => PointerButton::Primary,
        2 => PointerButton::Middle,
        3 => PointerButton::Secondary,
        8 => PointerButton::Extra1,
        9 => PointerButton::Extra2,
        _ => return None,
    })
}
fn pos(x: i16, y: i16, scale: Vec2) -> Pos2 {
    (vec2(x as f32, y as f32) * scale).to_pos2()
}
fn raw_key(symbol: u32) -> Option<Key> {
    let name = match symbol {
        0xff08 => "Backspace",
        0xff09 => "Tab",
        0xff0d | 0xff8d => "Enter",
        0xff1b => "Escape",
        0xff50 => "Home",
        0xff51 => "ArrowLeft",
        0xff52 => "ArrowUp",
        0xff53 => "ArrowRight",
        0xff54 => "ArrowDown",
        0xff55 => "PageUp",
        0xff56 => "PageDown",
        0xff57 => "End",
        0xff63 => "Insert",
        0xffff => "Delete",
        0x20 => "Space",
        0xffbe..=0xffd5 => return Key::from_name(&format!("F{}", symbol - 0xffbe + 1)),
        0x30..=0x39 | 0x41..=0x5a | 0x61..=0x7a => {
            return Key::from_name(&char::from_u32(symbol)?.to_ascii_uppercase().to_string());
        }
        _ => return None,
    };
    Key::from_name(name)
}

#[derive(Default)]
struct Drag {
    pressed: u8,
}
impl Drag {
    fn owns(&self, point: Pos2, frame: &dk2b_overlay_wire::Frame) -> bool {
        self.pressed != 0
            || Rect::from_min_size(frame.origin.into(), frame.size.into()).contains(point)
            || frame.popup_rects.iter().any(|r| r.contains(point))
    }
    fn press(&mut self, button: PointerButton) {
        self.pressed |= 1 << (button as u8);
    }
    fn release(&mut self, button: PointerButton) -> bool {
        let bit = 1 << (button as u8);
        let held = self.pressed & bit != 0;
        self.pressed &= !bit;
        held
    }
}

#[derive(Default)]
pub struct Input {
    display: Option<Display>,
    window: Option<Window>,
    grabbed: bool,
    keyboard: bool,
    keyboard_armed: bool,
    pointer: Option<Pos2>,
    focus: bool,
    drag: Drag,
    key_down: std::collections::HashSet<u8>,
    retry: Option<Instant>,
    grab_retry: Option<Instant>,
    denied_since: Option<Instant>,
    reported: bool,
}
impl Input {
    fn reset_window(&mut self, d: &Display, events: &mut Vec<Event>) {
        if self.grabbed {
            let _ = d.c.ungrab_pointer(CURRENT_TIME);
        }
        if self.keyboard {
            let _ = d.c.ungrab_keyboard(CURRENT_TIME);
        }
        let _ = d.c.flush();
        for b in [
            PointerButton::Primary,
            PointerButton::Secondary,
            PointerButton::Middle,
            PointerButton::Extra1,
            PointerButton::Extra2,
        ] {
            if self.drag.release(b) {
                events.push(Event::PointerButton {
                    pos: self.pointer.unwrap_or(Pos2::ZERO),
                    button: b,
                    pressed: false,
                    modifiers: Modifiers::default(),
                });
            }
        }
        if self.pointer.take().is_some() {
            events.push(Event::PointerGone);
        }
        if self.focus {
            events.push(Event::WindowFocused(false));
            self.focus = false;
        }
        self.grabbed = false;
        self.keyboard = false;
        self.keyboard_armed = false;
        self.window = None;
        self.key_down.clear();
        self.grab_retry = None;
        self.denied_since = None;
        self.reported = false;
        // Do not process queued events from a previous game window or mode.
        while let Ok(Some(_)) = d.c.poll_for_event() {}
    }
    pub fn poll(
        &mut self,
        frame: Option<&dk2b_overlay_wire::Frame>,
        extent: [u32; 2],
    ) -> Vec<Event> {
        let mut events = Vec::new();
        let Some(frame) = frame.filter(|f| f.visible && f.interactive && !extent.contains(&0))
        else {
            if let Some(d) = self.display.take() {
                self.reset_window(&d, &mut events);
            }
            return events;
        };
        if self.display.is_none() {
            if self.retry.is_some_and(|t| t > Instant::now()) {
                return events;
            }
            self.display = Display::open();
            self.retry = Some(Instant::now() + Duration::from_secs(2));
        }
        let Some(d) = self.display.take() else {
            return events;
        };
        self.poll_display(&d, frame, extent, &mut events);
        self.display = Some(d);
        events
    }
    fn poll_display(
        &mut self,
        d: &Display,
        frame: &dk2b_overlay_wire::Frame,
        extent: [u32; 2],
        events: &mut Vec<Event>,
    ) {
        let Some(window) = d.game_window() else {
            self.reset_window(d, events);
            return;
        };
        let Some(geometry) = d.c.get_geometry(window).ok().and_then(|r| r.reply().ok()) else {
            self.reset_window(d, events);
            return;
        };
        let viewable =
            d.c.get_window_attributes(window)
                .ok()
                .and_then(|r| r.reply().ok())
                .is_some_and(|a| a.map_state == MapState::VIEWABLE);
        if !viewable || geometry.width == 0 || geometry.height == 0 {
            self.reset_window(d, events);
            return;
        }
        if self.window != Some(window) {
            self.reset_window(d, events);
            self.window = Some(window);
        }
        if !self.focus {
            self.focus = true;
            events.push(Event::WindowFocused(true));
        }
        let scale = vec2(
            extent[0] as f32 / geometry.width as f32,
            extent[1] as f32 / geometry.height as f32,
        );
        // Only consume events delivered to our own grab, never drain the game's queue.
        // Limit the batch: the paint bridge has a bounded input message.
        for _ in 0..128 {
            let Ok(Some(event)) = d.c.poll_for_event() else {
                break;
            };
            match event {
                XEvent::ButtonPress(e) | XEvent::ButtonRelease(e)
                    if self.grabbed && e.event == window =>
                {
                    let pressed = matches!(event, XEvent::ButtonPress(_));
                    let point = pos(e.event_x, e.event_y, scale);
                    if let Some(b) = button(e.detail) {
                        let owned_press = pressed && self.drag.owns(point, frame);
                        if owned_press {
                            self.drag.press(b);
                            self.keyboard_armed = true;
                        }
                        if owned_press || (!pressed && self.drag.release(b)) {
                            events.push(Event::PointerButton {
                                pos: point,
                                button: b,
                                pressed,
                                modifiers: modifiers(e.state),
                            });
                        }
                    } else if pressed {
                        let delta = match e.detail {
                            4 => vec2(0., 1.),
                            5 => vec2(0., -1.),
                            6 => vec2(1., 0.),
                            7 => vec2(-1., 0.),
                            _ => Vec2::ZERO,
                        };
                        if delta != Vec2::ZERO {
                            events.push(Event::MouseWheel {
                                unit: egui::MouseWheelUnit::Line,
                                delta,
                                modifiers: modifiers(e.state),
                            });
                        }
                    }
                }
                XEvent::MotionNotify(e) if self.grabbed && e.event == window => {
                    let point = pos(e.event_x, e.event_y, scale);
                    if self.pointer != Some(point) {
                        self.pointer = Some(point);
                        events.push(Event::PointerMoved(point));
                    }
                }
                XEvent::KeyPress(e) | XEvent::KeyRelease(e)
                    if self.keyboard && e.event == window =>
                {
                    let pressed = matches!(event, XEvent::KeyPress(_));
                    let mods = modifiers(e.state);
                    let repeat = if pressed {
                        !self.key_down.insert(e.detail)
                    } else {
                        self.key_down.remove(&e.detail);
                        false
                    };
                    if let Some(key) = raw_key(d.symbol(e.detail, false)) {
                        events.push(Event::Key {
                            key,
                            physical_key: None,
                            pressed,
                            repeat,
                            modifiers: mods,
                        });
                    }
                    if pressed && !mods.ctrl && !mods.alt && !mods.mac_cmd {
                        let sym = d.symbol(e.detail, mods.shift);
                        let code = if sym & 0xff00_0000 == 0x0100_0000 {
                            sym & 0x00ff_ffff
                        } else if (0x20..=0xff).contains(&sym) {
                            sym
                        } else {
                            0
                        };
                        if let Some(ch) = char::from_u32(code).filter(|c| !c.is_control()) {
                            events.push(Event::Text(ch.to_string()));
                        }
                    }
                }
                _ => {}
            }
        }
        let Some(pointer) =
            d.c.query_pointer(window)
                .ok()
                .and_then(|r| r.reply().ok())
                .filter(|p| p.same_screen)
        else {
            self.reset_window(d, events);
            return;
        };
        let point = pos(pointer.win_x, pointer.win_y, scale);
        let owned = self.drag.owns(point, frame);
        // Never steal a drag that began in Dota. Once we own a press, retain it
        // until its matching release even when the pointer leaves the HUD.
        let any_down = u16::from(pointer.mask) & (0x1f << 8) != 0;
        if owned
            && !self.grabbed
            && !any_down
            && self.grab_retry.is_none_or(|t| t <= Instant::now())
        {
            match d.pointer_grab(window) {
                Some(GrabStatus::SUCCESS) => {
                    self.grabbed = true;
                    self.denied_since = None;
                    self.reported = false;
                }
                Some(status) => {
                    self.grab_retry = Some(Instant::now() + Duration::from_millis(250));
                    let denied_since = self.denied_since.get_or_insert_with(Instant::now);
                    if !self.reported && denied_since.elapsed() >= Duration::from_secs(1) {
                        self.reported = true;
                        crate::bridge::error(format!(
                            "X11 HUD mouse capture denied ({status:?}); game focus was not changed"
                        ));
                        if std::env::var_os("DK2B_VULKAN_TRACE").is_some() {
                            eprintln!(
                                "dk2b X11 HUD pointer grab denied: {status:?}; no window focus change"
                            );
                        }
                    }
                }
                None => self.grab_retry = Some(Instant::now() + Duration::from_millis(250)),
            }
        } else if !owned && self.grabbed {
            let _ = d.c.ungrab_pointer(CURRENT_TIME);
            let _ = d.c.flush();
            self.grabbed = false;
        }
        // Text input is the sole reason to hold the keyboard. In mouse-only
        // mode the existing OS-level hotkeys continue to toggle the HUD directly.
        if self.keyboard_armed && frame.wants_keyboard && owned && self.grabbed && !self.keyboard {
            self.keyboard = d.keyboard_grab(window);
        } else if self.keyboard && (!frame.wants_keyboard || !owned) {
            let _ = d.c.ungrab_keyboard(CURRENT_TIME);
            let _ = d.c.flush();
            self.keyboard = false;
            self.key_down.clear();
        }
        if !owned {
            self.denied_since = None;
            self.keyboard_armed = false;
        }
        let hover = owned.then_some(point);
        if self.pointer != hover {
            self.pointer = hover;
            events.push(hover.map_or(Event::PointerGone, Event::PointerMoved));
        }
    }
    pub fn release(&mut self) {
        if let Some(d) = self.display.take() {
            self.reset_window(&d, &mut Vec::new());
        }
        *self = Self::default();
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use egui::pos2;
    #[test]
    fn drag_preserves_ownership_outside_the_hud_until_release() {
        let f = dk2b_overlay_wire::Frame {
            origin: [100., 100.],
            size: [200., 200.],
            popup_rects: vec![Rect::from_min_size(pos2(400., 100.), vec2(100., 100.))],
            ..Default::default()
        };
        let mut drag = Drag::default();
        assert!(drag.owns(pos2(150., 150.), &f));
        assert!(drag.owns(pos2(450., 150.), &f));
        assert!(!drag.owns(pos2(80., 500.), &f));
        drag.press(PointerButton::Primary);
        assert!(drag.owns(pos2(80., 500.), &f));
        assert!(!drag.release(PointerButton::Secondary));
        assert!(drag.release(PointerButton::Primary));
        assert!(!drag.owns(pos2(80., 500.), &f));
    }
    #[test]
    fn x11_coordinates_scale_without_changing_focus() {
        assert_eq!(pos(25, 75, vec2(2., 1.5)), pos2(50., 112.5));
        assert_eq!(raw_key(b'i' as u32), Some(Key::I));
        assert_eq!(raw_key(0xff1b), Some(Key::Escape));
    }
}
