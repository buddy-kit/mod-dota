//! Input adapters are isolated from Vulkan. Passive mode never captures game input.
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::Input;
#[cfg(any(target_os = "linux", test))]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod x11;
#[cfg(target_os = "linux")]
pub use x11::Input;
#[cfg(not(any(windows, target_os = "linux")))]
#[derive(Default)]
pub struct Input;
#[cfg(not(any(windows, target_os = "linux")))]
impl Input {
    pub fn poll(&mut self, _: Option<&dk2b_overlay_wire::Frame>, _: [u32; 2]) -> Vec<egui::Event> {
        vec![]
    }
    pub fn release(&mut self) {}
}

#[cfg(windows)]
pub(super) struct RelativeMouse {
    _library: libloading::Library,
    get: unsafe extern "C" fn() -> i32,
    set: unsafe extern "C" fn(i32) -> i32,
    saved: Option<i32>,
}
#[cfg(windows)]
impl RelativeMouse {
    pub fn open() -> Option<Self> {
        #[cfg(windows)]
        let names = ["SDL2.dll"];
        #[cfg(not(windows))]
        let names = ["libSDL2-2.0.so.0", "libSDL2.so"];
        for name in names {
            unsafe {
                if let Ok(library) = libloading::os::windows::Library::open_already_loaded(name)
                    .map(libloading::Library::from)
                {
                    let get = *library
                        .get::<unsafe extern "C" fn() -> i32>(b"SDL_GetRelativeMouseMode\0")
                        .ok()?;
                    let set = *library
                        .get::<unsafe extern "C" fn(i32) -> i32>(b"SDL_SetRelativeMouseMode\0")
                        .ok()?;
                    return Some(Self {
                        _library: library,
                        get,
                        set,
                        saved: None,
                    });
                }
            }
        }
        None
    }
    pub fn active(&mut self, active: bool) {
        unsafe {
            if active {
                if self.saved.is_none() {
                    self.saved = Some((self.get)());
                }
                (self.set)(0);
            } else if let Some(mode) = self.saved.take() {
                (self.set)(mode);
            }
        }
    }
}
#[cfg(windows)]
impl Drop for RelativeMouse {
    fn drop(&mut self) {
        self.active(false);
    }
}

#[cfg(windows)]
pub(super) fn key(code: u32) -> Option<egui::Key> {
    use egui::Key;
    Some(match code {
        8 => Key::Backspace,
        9 => Key::Tab,
        13 => Key::Enter,
        27 => Key::Escape,
        32 => Key::Space,
        33 => Key::PageUp,
        34 => Key::PageDown,
        35 => Key::End,
        36 => Key::Home,
        37 => Key::ArrowLeft,
        38 => Key::ArrowUp,
        39 => Key::ArrowRight,
        40 => Key::ArrowDown,
        46 => Key::Delete,
        // User-remapped HUD shortcuts can be any physical letter, number or
        // function key. Keep the existing pointer ownership rules unchanged.
        48..=57 | 65..=90 => return Key::from_name(&char::from_u32(code)?.to_string()),
        0x70..=0x87 => return Key::from_name(&format!("F{}", code - 0x70 + 1)),
        _ => return None,
    })
}

#[cfg(all(test, windows))]
#[test]
fn remappable_windows_keys_reach_the_vulkan_bridge() {
    assert_eq!(key(0x4b), Some(egui::Key::K));
    assert_eq!(key(0x37), Some(egui::Key::Num7));
    assert_eq!(key(0x77), Some(egui::Key::F8));
    assert_eq!(key(0x87), Some(egui::Key::F24));
    assert_eq!(key(0x88), None);
}
