use super::toasts::Toasts;
use eframe::egui;
use global_hotkey::{
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
    hotkey::{Code, HotKey, Modifiers},
};
use std::{
    sync::{Mutex, Once, atomic::{AtomicU64, Ordering}, mpsc::{self, Receiver}},
    time::Duration,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Shortcut {
    Overlay,
    Mouse,
}

impl Shortcut {
    const ALL: [Self; 2] = [Self::Overlay, Self::Mouse];

    #[cfg(test)]
    fn binding(self) -> HotKey {
        Bindings::default().registered()[self as usize]
    }

    pub(super) fn apply(self, overlay: &mut bool, interactive: &mut bool) {
        match self {
            Self::Overlay => *overlay = !*overlay,
            Self::Mouse => {
                *overlay = true;
                *interactive = !*interactive;
            }
        }
    }
}

/// Persisted in the Dota profile's ui.json. One source of truth for native
/// registration, focused fallback, and the Vulkan bridge's captured events.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(super) struct Bindings {
    pub overlay: String,
    pub mouse: String,
}
impl Default for Bindings {
    fn default() -> Self {
        Self { overlay: "Alt+D".into(), mouse: "Alt+I".into() }
    }
}

fn key_name(code: Code) -> String {
    let name = code.to_string();
    name.strip_prefix("Key").or_else(|| name.strip_prefix("Digit")).unwrap_or(&name).to_owned()
}

fn display_binding(binding: HotKey) -> String {
    let mut name = String::new();
    for (flag, label) in [(Modifiers::CONTROL, "Ctrl+"), (Modifiers::ALT, "Alt+"), (Modifiers::SHIFT, "Shift+")] {
        if binding.mods.contains(flag) { name.push_str(label); }
    }
    name.push_str(&key_name(binding.key));
    name
}

fn parse_binding(text: &str) -> Result<HotKey, String> {
    let binding: HotKey = text.trim().parse().map_err(|e: global_hotkey::hotkey::HotKeyParseError| e.to_string())?;
    let key = key_name(binding.key);
    let function = key.strip_prefix('F').and_then(|n| n.parse::<u8>().ok()).is_some_and(|n| (1..=24).contains(&n));
    let supported = function || (key.len() == 1 && key.as_bytes()[0].is_ascii_alphanumeric());
    let allowed_mods = Modifiers::CONTROL | Modifiers::ALT | Modifiers::SHIFT;
    if !supported || !(binding.mods - allowed_mods).is_empty() {
        return Err("Use A–Z, 0–9 or F1–F24 with Ctrl, Alt or Shift.".into());
    }
    if binding.mods.is_empty() && !function {
        return Err("Use at least one modifier for letters and digits so game keys are not intercepted.".into());
    }
    Ok(binding)
}

/// Capture a physical key chord, not its textual representation.
pub(super) fn capture_key(ctx: &egui::Context) -> Option<Result<Option<String>, String>> {
    ctx.input_mut(|input| {
        let mut capture = None;
        input.events.retain(|event| match event {
            egui::Event::Key { key, physical_key, pressed: true, repeat: false, modifiers, .. } => {
                if capture.is_none() {
                    let key = physical_key.unwrap_or(*key);
                    capture = Some(if key == egui::Key::Escape {
                        Ok(None)
                    } else if modifiers.mac_cmd {
                        Err("Use Ctrl, Alt or Shift.".into())
                    } else {
                        let mut name = String::new();
                        for (active, part) in [(modifiers.ctrl, "Ctrl+"), (modifiers.alt, "Alt+"), (modifiers.shift, "Shift+")] {
                            if active { name.push_str(part); }
                        }
                        name.push_str(key.name());
                        parse_binding(&name).map(|key| Some(display_binding(key)))
                    });
                }
                false
            }
            egui::Event::Key { .. } | egui::Event::Text(_) | egui::Event::Paste(_) | egui::Event::Copy | egui::Event::Cut => false,
            _ => true,
        });
        capture
    })
}

impl Bindings {
    fn parsed(&self) -> Result<[HotKey; 2], String> {
        let overlay = parse_binding(&self.overlay)?;
        let mouse = parse_binding(&self.mouse)?;
        if overlay.mods == mouse.mods && overlay.key == mouse.key {
            return Err("Overlay and mouse shortcuts must be different.".into());
        }
        Ok([overlay, mouse])
    }
    pub fn normalized(&self) -> Result<Self, String> {
        let [overlay, mouse] = self.parsed()?;
        Ok(Self { overlay: display_binding(overlay), mouse: display_binding(mouse) })
    }
    fn registered(&self) -> [HotKey; 2] {
        let parsed = self.parsed().unwrap_or_else(|_| Self::default().parsed().expect("valid defaults"));
        // Win32 RegisterHotKey reserves 0x0000..=0xBFFF for application IDs.
        #[cfg(windows)]
        let parsed = std::array::from_fn(|i| HotKey { id: i as u32 + 1, ..parsed[i] });
        parsed
    }
    pub fn names(&self) -> [&str; 2] { [&self.overlay, &self.mouse] }
    pub fn shortcut(&self, key: egui::Key, modifiers: egui::Modifiers) -> Option<Shortcut> {
        self.registered().into_iter().zip(Shortcut::ALL).find_map(|(binding, shortcut)| {
            let matches = binding.mods.contains(Modifiers::CONTROL) == modifiers.ctrl
                && binding.mods.contains(Modifiers::ALT) == modifiers.alt
                && binding.mods.contains(Modifiers::SHIFT) == modifiers.shift
                && !modifiers.mac_cmd
                && egui::Key::from_name(&key_name(binding.key)) == Some(key);
            matches.then_some(shortcut)
        })
    }
}

pub(super) struct Global {
    manager: Option<GlobalHotKeyManager>,
    bindings: [HotKey; 2],
    events: Receiver<Event>,
    registered: [bool; 2],
    stop_retry: Option<mpsc::Sender<()>>,
    target_id: u64,
}

enum Event {
    Pressed(Shortcut),
    Retry,
}

// global-hotkey v0.7's event handler is a OnceCell, not a replaceable callback.
// Install exactly once and replace the active delivery target when bindings or
// Dota focus change. A stale manager's Drop must never clear a newer target.
struct Target {
    id: u64,
    send: mpsc::Sender<Event>,
    bindings: [HotKey; 2],
    ctx: egui::Context,
}
static TARGET: Mutex<Option<Target>> = Mutex::new(None);
static INSTALL: Once = Once::new();
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn route_global_event(event: GlobalHotKeyEvent) {
    if event.state != HotKeyState::Pressed { return; }
    let repaint = {
        let target = TARGET.lock().unwrap_or_else(|e| e.into_inner());
        target.as_ref().and_then(|target| {
            Shortcut::ALL.into_iter().find(|k| target.bindings[*k as usize].id() == event.id)
                .filter(|key| target.send.send(Event::Pressed(*key)).is_ok())
                .map(|_| target.ctx.clone())
        })
    };
    if let Some(ctx) = repaint { wake(&ctx); }
}

fn set_target(send: mpsc::Sender<Event>, bindings: [HotKey; 2], ctx: egui::Context) -> u64 {
    INSTALL.call_once(|| GlobalHotKeyEvent::set_event_handler(Some(route_global_event)));
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    *TARGET.lock().unwrap_or_else(|e| e.into_inner()) = Some(Target { id, send, bindings, ctx });
    id
}

impl Drop for Global {
    fn drop(&mut self) {
        // Synchronously release the registered combination before a replacement
        // tries to register it on another X11 connection or native helper HWND.
        if let Some(manager) = &self.manager {
            for (registered, binding) in self.registered.into_iter().zip(self.bindings) {
                if registered { let _ = manager.unregister(binding); }
            }
        }
        let mut target = TARGET.lock().unwrap_or_else(|e| e.into_inner());
        if target.as_ref().is_some_and(|active| active.id == self.target_id) { *target = None; }
    }
}

fn wake(ctx: &egui::Context) {
    ctx.request_repaint_of(egui::ViewportId::ROOT);
    #[cfg(windows)]
    crate::native_overlay::root_wake::wake();
}

/// The embedded Buddy process owns a hidden global-hotkey HWND but does not
/// run winit. Process only our thread's hotkey messages; never steal another
/// app's input or block waiting for a message.
#[cfg(windows)]
#[allow(unsafe_code)]
pub(super) fn pump_embedded_windows_messages() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, PostQuitMessage, WM_HOTKEY, WM_QUIT,
    };
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    // Bound a busy queue so servicing an embedded frame remains responsive.
    for _ in 0..64 {
        // SAFETY: MSG is valid writable memory; a null HWND limits PeekMessageW
        // to the calling thread, where GlobalHotKeyManager created its HWND.
        if unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), WM_HOTKEY, WM_HOTKEY, PM_REMOVE) } == 0 {
            break;
        }
        // WM_QUIT may be returned irrespective of the message filter.
        if msg.message == WM_QUIT {
            unsafe { PostQuitMessage(msg.wParam as i32) };
            break;
        }
        unsafe { DispatchMessageW(&msg) };
    }
}

impl Global {
    pub(super) fn new(ctx: &egui::Context, toasts: &mut Toasts, bindings: &Bindings) -> Self {
        Self::with_bindings(ctx, toasts, bindings.registered())
    }

    fn with_bindings(ctx: &egui::Context, toasts: &mut Toasts, bindings: [HotKey; 2]) -> Self {
        let (send, events) = mpsc::channel();
        let target_id = set_target(send.clone(), bindings, ctx.clone());
        let mut global = Self {
            manager: None,
            bindings,
            events,
            registered: [false; 2],
            stop_retry: None,
            target_id,
        };
        global.register_missing(Some(toasts));
        if global.registered.contains(&false) {
            // A tray-only root need not paint again on its own. Wake it for retries;
            // the OS manager itself stays on the thread that created its window.
            let (stop, stopped) = mpsc::channel();
            global.stop_retry = Some(stop);
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                while stopped.recv_timeout(Duration::from_secs(2))
                    == Err(mpsc::RecvTimeoutError::Timeout)
                {
                    if send.send(Event::Retry).is_err() {
                        break;
                    }
                    wake(&ctx);
                }
            });
        }
        global
    }

    fn register_missing(&mut self, mut warnings: Option<&mut Toasts>) {
        if self.manager.is_none() {
            match GlobalHotKeyManager::new() {
                Ok(manager) => self.manager = Some(manager),
                Err(error) => {
                    if let Some(toasts) = warnings {
                        toasts.warning(format!("Global hotkeys unavailable: {error}"));
                    }
                    return;
                }
            }
        }
        for (registered, key) in self.registered.iter_mut().zip(Shortcut::ALL) {
            if !*registered {
                match self
                    .manager
                    .as_ref()
                    .unwrap()
                    .register(self.bindings[key as usize])
                {
                    Ok(()) => *registered = true,
                    Err(error) => {
                        if let Some(toasts) = warnings.as_deref_mut() {
                            let name = display_binding(self.bindings[key as usize]);
                            toasts.warning(format!("{name} unavailable: {error}"));
                        }
                    }
                }
            }
        }
        if !self.registered.contains(&false) {
            self.stop_retry = None;
        }
    }

    pub(super) fn dispatch(&mut self, overlay: &mut bool, interactive: &mut bool) {
        while let Ok(event) = self.events.try_recv() {
            match event {
                Event::Pressed(key) => key.apply(overlay, interactive),
                Event::Retry => self.register_missing(None),
            }
        }
    }
}

// Preview windows use focused input; they must not reserve the game's global bindings.
// A failed global registration also leaves the focused shortcut available.
pub(super) fn focused(
    ctx: &egui::Context,
    global: Option<&Global>,
    bindings: &Bindings,
    overlay: &mut bool,
    interactive: &mut bool,
) {
    if global.is_some_and(|g| g.registered == [true; 2]) {
        return;
    }
    ctx.input_mut(|input| {
        if !input.focused {
            return;
        }
        input.events.retain(|event| {
            let egui::Event::Key {
                key,
                physical_key,
                pressed: true,
                repeat,
                modifiers,
                ..
            } = event
            else {
                return true;
            };
            let Some(shortcut) = bindings.shortcut(physical_key.unwrap_or(*key), *modifiers) else { return true; };
            if global.is_some_and(|g| g.registered[shortcut as usize]) {
                return true;
            }
            if !repeat {
                shortcut.apply(overlay, interactive);
            }
            false
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persisted_bindings_parse_normalize_match_and_reject_conflicts() {
        let default: Bindings = serde_json::from_str("{}").unwrap();
        assert_eq!(default, Bindings::default());
        let custom: Bindings = serde_json::from_str(r#"{"overlay":"shift+ctrl+F8","mouse":"alt+K"}"#).unwrap();
        assert_eq!(custom.normalized().unwrap(), Bindings { overlay: "Ctrl+Shift+F8".into(), mouse: "Alt+K".into() });
        assert_eq!(custom.shortcut(egui::Key::F8, egui::Modifiers::CTRL | egui::Modifiers::SHIFT), Some(Shortcut::Overlay));
        assert_eq!(custom.shortcut(egui::Key::K, egui::Modifiers::ALT), Some(Shortcut::Mouse));
        assert_eq!(custom.shortcut(egui::Key::K, egui::Modifiers::ALT | egui::Modifiers::SHIFT), None);
        assert_eq!(custom.shortcut(egui::Key::D, egui::Modifiers::ALT), None);
        let duplicate = Bindings { overlay: "ctrl+Alt+K".into(), mouse: "ALT+CONTROL+keyK".into() };
        assert!(duplicate.normalized().is_err());
        assert_eq!(duplicate.registered(), default.registered());
        for invalid in ["D", "Alt+Escape", "Ctrl+", "Super+F8", "Alt+F25"] {
            assert!(Bindings { overlay: invalid.into(), ..Default::default() }.normalized().is_err(), "{invalid}");
        }
    }

    #[test]
    fn focused_custom_shortcut_is_consumed_only_when_unregistered() {
        let ctx = egui::Context::default();
        let bindings = Bindings { overlay: "Ctrl+F8".into(), mouse: "Alt+K".into() };
        let mut overlay = false;
        let mut mouse = false;
        let event = egui::Event::Key { key: egui::Key::A, physical_key: Some(egui::Key::K), pressed: true, repeat: false, modifiers: egui::Modifiers::ALT };
        let mut input = egui::RawInput { focused: true, events: vec![event], ..Default::default() };
        input.modifiers = egui::Modifiers::ALT;
        let _ = ctx.run(input, |ctx| {
            focused(ctx, None, &bindings, &mut overlay, &mut mouse);
            assert!(ctx.input(|i| i.events.is_empty()));
        });
        assert!(overlay && mouse);
    }

    #[test]
    fn focused_preview_and_native_shortcuts_only_toggle_once() {
        let ctx = egui::Context::default();
        let (send, events) = mpsc::channel();
        let mut global = Global {
            manager: None,
            bindings: Shortcut::ALL.map(Shortcut::binding),
            events,
            registered: [true, false],
            stop_retry: None,
            target_id: 0,
        };
        let mut overlay = false;
        let mut mouse = false;
        let press = |physical, include_repeat| {
            let key = |pressed, repeat| egui::Event::Key {
                key: egui::Key::A,
                physical_key: Some(physical),
                pressed,
                modifiers: egui::Modifiers::ALT,
                repeat,
            };
            let mut events = vec![key(true, false)];
            if include_repeat {
                events.push(key(true, true));
            }
            events.push(key(false, false));
            events
        };
        let mut frame = |global: Option<&mut Global>, focus: bool, events: Vec<egui::Event>| {
            let mut global = global;
            let _ = ctx.run(
                egui::RawInput {
                    focused: focus,
                    events,
                    ..Default::default()
                },
                |ctx| {
                    if let Some(global) = global.as_deref_mut() {
                        global.dispatch(&mut overlay, &mut mouse);
                    }
                    focused(ctx, global.as_deref(), &Bindings::default(), &mut overlay, &mut mouse);
                },
            );
            (overlay, mouse)
        };
        assert_eq!(frame(None, true, press(egui::Key::D, true)), (true, false));
        assert_eq!(
            frame(None, false, press(egui::Key::I, false)),
            (true, false)
        );
        send.send(Event::Pressed(Shortcut::Overlay)).unwrap();
        assert_eq!(
            frame(Some(&mut global), true, press(egui::Key::D, false)),
            (false, false)
        );
        assert_eq!(
            frame(Some(&mut global), true, press(egui::Key::I, false)),
            (true, true)
        );
        send.send(Event::Pressed(Shortcut::Mouse)).unwrap();
        assert_eq!(frame(Some(&mut global), false, vec![]), (true, false));
    }

    #[cfg(windows)]
    #[test]
    #[allow(unsafe_code)] // Post WM_HOTKEY only to the helper window on this test's own thread.
    fn windows_recovers_a_conflicting_binding_and_dispatches_both_native_messages() {
        use windows_sys::Win32::{
            Foundation::{HWND, LPARAM},
            System::Threading::GetCurrentThreadId,
            UI::WindowsAndMessaging::{EnumThreadWindows, GetClassNameW, PostMessageW, WM_HOTKEY},
        };
        unsafe extern "system" fn find_helper(hwnd: HWND, data: LPARAM) -> i32 {
            let mut class = [0; 64];
            let len = unsafe { GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32) };
            if class[..len as usize]
                .iter()
                .copied()
                .eq("global_hotkey_app".encode_utf16())
            {
                unsafe {
                    *(data as *mut HWND) = hwnd;
                }
                return 0;
            }
            1
        }

        // Keep the user's actual Alt+D / Alt+I available while exercising RegisterHotKey.
        let bindings = [Code::F20, Code::F21].map(|key| {
            HotKey::new(
                Some(Modifiers::ALT | Modifiers::CONTROL | Modifiers::SHIFT),
                key,
            )
        });
        let bindings = std::array::from_fn(|i| HotKey {
            id: Shortcut::ALL[i].binding().id(),
            ..bindings[i]
        });
        assert!(bindings.iter().all(|key| key.id() <= 0xbfff));
        let blocker = GlobalHotKeyManager::new().unwrap();
        blocker.register(bindings[1]).unwrap();
        let mut global =
            Global::with_bindings(&egui::Context::default(), &mut Toasts::default(), bindings);
        assert_eq!(global.registered, [true, false]);
        drop(blocker);
        assert!(matches!(
            global.events.recv_timeout(Duration::from_secs(8)),
            Ok(Event::Retry)
        ));
        global.register_missing(None);
        assert_eq!(global.registered, [true, true]);
        assert!(global.stop_retry.is_none());
        let mut hwnd: HWND = std::ptr::null_mut();
        unsafe {
            EnumThreadWindows(
                GetCurrentThreadId(),
                Some(find_helper),
                (&mut hwnd as *mut HWND) as LPARAM,
            );
        }
        assert!(!hwnd.is_null());
        let (mut overlay, mut mouse) = (false, false);
        for (i, state) in [
            (0, (true, false)),
            (1, (true, true)),
            (1, (true, false)),
            (0, (false, false)),
        ] {
            let vk = 0x83 + i; // VK_F20, VK_F21
            unsafe {
                assert_ne!(PostMessageW(
                    hwnd,
                    WM_HOTKEY,
                    bindings[i].id() as usize,
                    ((vk << 16) | 7) as LPARAM,
                ), 0);
            }
            // Posted messages, rather than synchronous SendMessageW, require
            // a real pump in the headless child exactly as OS shortcuts do.
            assert!(global.events.try_recv().is_err());
            pump_embedded_windows_messages();
            global.dispatch(&mut overlay, &mut mouse);
            assert_eq!((overlay, mouse), state);
        }
        // Recreate the manager (as focus loss or Apply does). The crate's OnceCell
        // must continue routing to the new target, not the dropped receiver.
        drop(global);
        let remap = [Code::F22, Code::F23].map(|key| HotKey::new(Some(Modifiers::ALT | Modifiers::CONTROL | Modifiers::SHIFT), key));
        let remap = std::array::from_fn(|i| HotKey { id: Shortcut::ALL[i].binding().id(), ..remap[i] });
        let mut replacement = Global::with_bindings(&egui::Context::default(), &mut Toasts::default(), remap);
        assert_eq!(replacement.registered, [true, true]);
        let mut hwnd: HWND = std::ptr::null_mut();
        unsafe {
            EnumThreadWindows(GetCurrentThreadId(), Some(find_helper), (&mut hwnd as *mut HWND) as LPARAM);
            assert!(!hwnd.is_null());
            assert_ne!(PostMessageW(hwnd, WM_HOTKEY, remap[1].id() as usize, (0x86 << 16) | 7), 0);
        }
        let (mut overlay, mut mouse) = (false, false);
        pump_embedded_windows_messages();
        replacement.dispatch(&mut overlay, &mut mouse);
        assert_eq!((overlay, mouse), (true, true));
    }
}
