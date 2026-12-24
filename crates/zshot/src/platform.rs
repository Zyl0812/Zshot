//! Windows services: hotkeys, tray icon, clipboard, dialogs, folders. Implemented in
//! `native/platform_win32.cpp`.

use std::fmt;
use std::mem::MaybeUninit;
use std::path::{Path, PathBuf};

use crate::geom::{IRect, Point};
use crate::hotkey::{Hotkey, HotkeyBindings};
use crate::image::Image;

#[repr(C)]
#[derive(Clone, Copy)]
struct RawEvent {
    kind: u32,
    flags: u32,
    param1: u64,
    param2: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RawPoint {
    x: i32,
    y: i32,
}

/// Matches `ZshotLocalTime`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct LocalTime {
    year: u16,
    month: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    millis: u16,
    pad: u16,
}

/// A window that a selection can snap to. Matches `ZshotSnapWindow`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SnapWindow {
    pub hwnd: u64,
    pub rect: IRect,
}

unsafe extern "C" {
    fn zshot_plat_set_dpi_aware();
    fn zshot_plat_attach_console() -> i32;
    fn zshot_plat_single_instance_acquire() -> u64;
    fn zshot_plat_single_instance_release(handle: u64);
    fn zshot_plat_working_set_bytes() -> u64;
    fn zshot_plat_private_bytes() -> u64;
    fn zshot_plat_local_time(out: *mut LocalTime);
    fn zshot_plat_host_create() -> u64;
    fn zshot_plat_host_destroy(host: u64);
    fn zshot_plat_host_hwnd(host: u64) -> u64;
    fn zshot_plat_hook_install(host: u64, bindings: *const HotkeyBindings) -> i32;
    fn zshot_plat_hook_uninstall(host: u64);
    fn zshot_plat_hook_update(host: u64, bindings: *const HotkeyBindings) -> i32;
    fn zshot_plat_hook_start_record(host: u64) -> i32;
    fn zshot_plat_hook_stop_record(host: u64);
    fn zshot_plat_tray_create(
        host: u64,
        region: *const u8,
        region_len: usize,
        copy_only: *const u8,
        copy_only_len: usize,
        fullscreen: *const u8,
        fullscreen_len: usize,
    ) -> i32;
    fn zshot_plat_tray_update_hints(
        host: u64,
        region: *const u8,
        region_len: usize,
        copy_only: *const u8,
        copy_only_len: usize,
        fullscreen: *const u8,
        fullscreen_len: usize,
    );
    fn zshot_plat_tray_destroy(host: u64);
    fn zshot_plat_tray_notify(
        host: u64,
        title: *const u8,
        title_len: usize,
        text: *const u8,
        text_len: usize,
    ) -> i32;
    fn zshot_plat_poll_events(host: u64, wait_ms: u32, out: *mut RawEvent, cap: usize) -> u64;
    fn zshot_plat_clipboard_set_dib(
        bgra: *const u8,
        len: usize,
        w: u32,
        h: u32,
        stride: u32,
    ) -> i32;
    #[cfg(test)]
    fn zshot_plat_clipboard_get_dib(w: *mut u32, h: *mut u32, bgra: *mut u8, cap: usize) -> u64;
    fn zshot_plat_clipboard_set_text(text: *const u8, len: usize) -> i32;
    fn zshot_plat_clipboard_get_text(out: *mut u8, cap: usize) -> u64;
    fn zshot_plat_work_area(near: IRect) -> IRect;
    fn zshot_plat_cursor_pos() -> RawPoint;
    fn zshot_plat_enum_snap_windows(exclude: u64, out: *mut SnapWindow, cap: usize) -> u64;
    fn zshot_plat_focus_window_under(x: i32, y: i32, exclude: u64);
    fn zshot_plat_autostart_get() -> i32;
    fn zshot_plat_autostart_set(enabled: i32) -> i32;
    fn zshot_plat_get_known_folder(kind: u32, out: *mut u8, cap: usize) -> u64;
    fn zshot_plat_shell_open(target: *const u8, len: usize) -> i32;
    fn zshot_plat_pick_folder(
        owner: u64,
        initial: *const u8,
        initial_len: usize,
        out: *mut u8,
        cap: usize,
    ) -> u64;
    fn zshot_plat_pick_save_png(
        owner: u64,
        initial_dir: *const u8,
        initial_dir_len: usize,
        name: *const u8,
        name_len: usize,
        out: *mut u8,
        cap: usize,
    ) -> u64;
}

#[link(name = "bcrypt")]
unsafe extern "system" {
    fn BCryptHash(
        algorithm: usize,
        secret: *const u8,
        secret_len: u32,
        input: *const u8,
        input_len: u32,
        output: *mut u8,
        output_len: u32,
    ) -> i32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn GetDpiForSystem() -> u32;
    fn PostMessageW(hwnd: u64, message: u32, wparam: usize, lparam: isize) -> i32;
}

/// The SHA-256 checksum in lower case hex digits.
pub fn sha256(data: &[u8]) -> String {
    const BCRYPT_SHA256_ALG_HANDLE: usize = 0x41;
    let mut hash = [0; 32];
    let status = unsafe {
        BCryptHash(
            BCRYPT_SHA256_ALG_HANDLE,
            std::ptr::null(),
            0,
            data.as_ptr(),
            data.len() as u32,
            hash.as_mut_ptr(),
            hash.len() as u32,
        )
    };
    assert_eq!(status, 0, "SHA-256 is part of Windows");
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Collects text that a native function writes into a buffer, returning its length.
fn read_text(cap: usize, fill: impl FnOnce(*mut u8, usize) -> u64) -> String {
    let mut buf = vec![0; cap];
    let len = fill(buf.as_mut_ptr(), buf.len()) as usize;
    buf.truncate(len);
    String::from_utf8(buf).unwrap_or_default()
}

/// Collects up to `N` structs that a native function writes, returning their number.
pub fn read_list<T: Copy, const N: usize>(fill: impl FnOnce(*mut T, usize) -> u64) -> Vec<T> {
    let mut buf = [const { MaybeUninit::<T>::uninit() }; N];
    let len = fill(buf.as_mut_ptr().cast(), N) as usize;
    // The native side fills the buffer from the start and returns how far it got.
    buf[..len]
        .iter()
        .map(|item| unsafe { item.assume_init() })
        .collect()
}

/// Has to run before the first window is created.
pub fn set_dpi_aware() {
    unsafe { zshot_plat_set_dpi_aware() }
}

/// Lets a program without a console print to the one it was started from.
pub fn attach_console() {
    unsafe { zshot_plat_attach_console() };
}

pub fn working_set_bytes() -> u64 {
    unsafe { zshot_plat_working_set_bytes() }
}

pub fn private_bytes() -> u64 {
    unsafe { zshot_plat_private_bytes() }
}

impl LocalTime {
    pub fn now() -> Self {
        let mut time = Self::default();
        unsafe { zshot_plat_local_time(&mut time) };
        time
    }
}

/// `YYYYMMDD_HHMMSS`, as used in file names.
impl fmt::Display for LocalTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:04}{:02}{:02}_{:02}{:02}{:02}",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        )
    }
}

/// Held by the running instance; a second one cannot acquire it.
pub struct SingleInstance(u64);

impl SingleInstance {
    pub fn acquire() -> Option<Self> {
        match unsafe { zshot_plat_single_instance_acquire() } {
            0 => None,
            handle => Some(Self(handle)),
        }
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        unsafe { zshot_plat_single_instance_release(self.0) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shot {
    Region,
    /// Like `Region`, but finishes as soon as something is selected.
    CopyOnly,
    Fullscreen,
}

/// What the hotkeys and the tray menu ask for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Shot(Shot),
    OpenSettings,
    /// `None` if recording was cancelled.
    HotkeyRecorded(Option<Hotkey>),
    Quit,
}

impl Event {
    fn from_raw(raw: RawEvent) -> Option<Self> {
        Some(match (raw.kind, raw.param1) {
            // Hotkeys and tray commands share the first three numbers.
            (1 | 3, 1) => Self::Shot(Shot::Region),
            (1 | 3, 2) => Self::Shot(Shot::CopyOnly),
            (1 | 3, 3) => Self::Shot(Shot::Fullscreen),
            (2, packed) => Self::HotkeyRecorded((packed != 0).then(|| Hotkey::from_packed(packed))),
            (3, 4) | (5, _) => Self::OpenSettings,
            (3, 5) | (6, _) => Self::Quit,
            _ => return None,
        })
    }
}

/// How hotkeys are received.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HookMode {
    LowLevelHook,
    /// Works without a hook, but not for keys that others registered first.
    RegisterHotKey {
        missing: Vec<Hotkey>,
    },
}

impl HookMode {
    /// `raw` is negative for the hook, or has a bit for each registered hotkey.
    fn from_raw(raw: i32, bindings: &HotkeyBindings) -> Self {
        if raw < 0 {
            return Self::LowLevelHook;
        }
        let hotkeys = [bindings.region, bindings.copy_only, bindings.fullscreen];
        let missing = (0..).zip(hotkeys).filter(|(bit, _)| raw & (1 << bit) == 0);
        Self::RegisterHotKey {
            missing: missing.map(|(_, hotkey)| hotkey).collect(),
        }
    }

    /// The hotkeys that do nothing.
    pub fn missing(&self) -> &[Hotkey] {
        match self {
            Self::LowLevelHook => &[],
            Self::RegisterHotKey { missing } => missing,
        }
    }
}

/// The hidden window that owns the tray icon and the keyboard hook. Both disappear with it.
pub struct Host(u64);

impl Host {
    pub fn new() -> Option<Self> {
        match unsafe { zshot_plat_host_create() } {
            0 => None,
            handle => Some(Self(handle)),
        }
    }

    pub fn hwnd(&self) -> u64 {
        unsafe { zshot_plat_host_hwnd(self.0) }
    }

    pub fn waker(&self) -> Waker {
        Waker(self.hwnd())
    }

    pub fn install_hotkeys(&self, bindings: &HotkeyBindings) -> HookMode {
        let raw = unsafe { zshot_plat_hook_install(self.0, bindings) };
        HookMode::from_raw(raw, bindings)
    }

    pub fn update_hotkeys(&self, bindings: &HotkeyBindings) -> HookMode {
        let raw = unsafe { zshot_plat_hook_update(self.0, bindings) };
        let [region, copy_only, fullscreen] = labels(bindings);
        unsafe {
            zshot_plat_tray_update_hints(
                self.0,
                region.as_ptr(),
                region.len(),
                copy_only.as_ptr(),
                copy_only.len(),
                fullscreen.as_ptr(),
                fullscreen.len(),
            );
        }
        HookMode::from_raw(raw, bindings)
    }

    /// Shows a warning next to the tray icon. Windows may hold it back, for example during a game.
    pub fn notify(&self, title: &str, text: &str) -> bool {
        let shown = unsafe {
            zshot_plat_tray_notify(
                self.0,
                title.as_ptr(),
                title.len(),
                text.as_ptr(),
                text.len(),
            )
        };
        shown != 0
    }

    /// Reports the next key combination as an event instead of acting on it.
    pub fn start_recording(&self) -> bool {
        unsafe { zshot_plat_hook_start_record(self.0) != 0 }
    }

    pub fn stop_recording(&self) {
        unsafe { zshot_plat_hook_stop_record(self.0) }
    }

    /// The menu shows the hotkeys next to the commands.
    pub fn create_tray(&self, bindings: &HotkeyBindings) -> bool {
        let [region, copy_only, fullscreen] = labels(bindings);
        let created = unsafe {
            zshot_plat_tray_create(
                self.0,
                region.as_ptr(),
                region.len(),
                copy_only.as_ptr(),
                copy_only.len(),
                fullscreen.as_ptr(),
                fullscreen.len(),
            )
        };
        created != 0
    }

    /// Dispatches pending messages, waiting up to `wait_ms` if there are none.
    pub fn poll(&self, wait_ms: u32) -> Vec<Event> {
        let raw = read_list::<_, 32>(|out, cap| unsafe {
            zshot_plat_poll_events(self.0, wait_ms, out, cap)
        });
        raw.into_iter().filter_map(Event::from_raw).collect()
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        unsafe {
            zshot_plat_tray_destroy(self.0);
            zshot_plat_hook_uninstall(self.0);
            zshot_plat_host_destroy(self.0);
        }
    }
}

fn labels(bindings: &HotkeyBindings) -> [String; 3] {
    [bindings.region, bindings.copy_only, bindings.fullscreen].map(|hotkey| hotkey.to_string())
}

/// Ends the current wait for messages of the main thread, from any thread.
#[derive(Clone, Copy)]
pub struct Waker(u64);

impl Waker {
    pub fn wake(self) {
        const WM_NULL: u32 = 0;
        // Harmless if the window is gone.
        unsafe { PostMessageW(self.0, WM_NULL, 0, 0) };
    }
}

/// Transparent parts become white.
pub fn copy_image(image: &Image) -> bool {
    let copied = unsafe {
        zshot_plat_clipboard_set_dib(
            image.bgra.as_ptr(),
            image.bgra.len(),
            image.width,
            image.height,
            image.width * 4,
        )
    };
    copied != 0
}

pub fn copy_text(text: &str) -> bool {
    unsafe { zshot_plat_clipboard_set_text(text.as_ptr(), text.len()) != 0 }
}

/// The text on the clipboard; empty if there is none.
pub fn clipboard_text() -> String {
    read_text(64 * 1024, |out, cap| unsafe {
        zshot_plat_clipboard_get_text(out, cap)
    })
}

/// The monitor nearest to a rectangle, without the taskbar.
pub fn work_area(near: IRect) -> IRect {
    unsafe { zshot_plat_work_area(near) }
}

pub fn cursor_position() -> (i32, i32) {
    let p = unsafe { zshot_plat_cursor_pos() };
    (p.x, p.y)
}

/// Physical pixels per logical pixel of the main monitor.
pub fn system_scale() -> f32 {
    unsafe { GetDpiForSystem() as f32 / 96.0 }
}

/// The cursor relative to `(x, y)`.
pub fn cursor_relative_to(x: i32, y: i32) -> Point {
    let (cursor_x, cursor_y) = cursor_position();
    Point::new((cursor_x - x) as f32, (cursor_y - y) as f32)
}

/// Visible top level windows from front to back, without `exclude`.
pub fn snap_windows(exclude: u64) -> Vec<SnapWindow> {
    read_list::<_, 128>(|out, cap| unsafe { zshot_plat_enum_snap_windows(exclude, out, cap) })
}

/// Gives the keyboard and the wheel to the window at a point of the screen, ignoring `exclude`.
pub fn focus_window_under(x: i32, y: i32, exclude: u64) {
    unsafe { zshot_plat_focus_window_under(x, y, exclude) }
}

/// Whether Zshot starts with Windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Autostart {
    On,
    Off,
    /// Set up, but switched off in Task Manager or the Windows settings.
    Blocked,
}

/// The registry is the only place where this is stored.
pub fn autostart() -> Autostart {
    match unsafe { zshot_plat_autostart_get() } {
        0 => Autostart::Off,
        2 => Autostart::Blocked,
        _ => Autostart::On,
    }
}

pub fn set_autostart(enabled: bool) -> bool {
    unsafe { zshot_plat_autostart_set(enabled.into()) != 0 }
}

pub fn pictures_dir() -> PathBuf {
    const PICTURES: u32 = 1;
    let get = |out, cap| unsafe { zshot_plat_get_known_folder(PICTURES, out, cap) };
    read_text(4096, get).into()
}

/// Opens a folder, a file or a URL with the program responsible for it.
pub fn shell_open(target: &str) -> bool {
    unsafe { zshot_plat_shell_open(target.as_ptr(), target.len()) != 0 }
}

fn picked(path: String) -> Option<PathBuf> {
    (!path.trim().is_empty()).then(|| path.into())
}

/// Shows a folder dialog. `None` if it was cancelled.
pub fn pick_folder(owner: u64, initial: &Path) -> Option<PathBuf> {
    let initial = initial.to_string_lossy();
    picked(read_text(4096, |out, cap| unsafe {
        zshot_plat_pick_folder(owner, initial.as_ptr(), initial.len(), out, cap)
    }))
}

/// Shows a save dialog for a PNG file. `None` if it was cancelled.
pub fn pick_save_png(initial_dir: &Path, name: &str) -> Option<PathBuf> {
    let dir = initial_dir.to_string_lossy();
    picked(read_text(4096, |out, cap| unsafe {
        zshot_plat_pick_save_png(
            0,
            dir.as_ptr(),
            dir.len(),
            name.as_ptr(),
            name.len(),
            out,
            cap,
        )
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_information_is_available() {
        set_dpi_aware();
        let primary = work_area(IRect::new(0, 0, 1, 1));
        assert!(primary.x >= 0 && primary.w >= 640);
        assert!(working_set_bytes() > 0 && private_bytes() > 0);
        assert!(pictures_dir().is_absolute());
        assert!(snap_windows(0).len() <= 128);
        let time = LocalTime::now();
        assert!(time.year >= 2026 && (1..=12).contains(&time.month));
    }

    #[test]
    fn checksums_are_known() {
        let expected = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(sha256(b"abc"), expected);
    }

    #[test]
    fn local_time_is_padded() {
        let time = LocalTime {
            year: 2026,
            month: 1,
            day: 2,
            hour: 3,
            minute: 4,
            second: 5,
            ..Default::default()
        };
        assert_eq!(time.to_string(), "20260102_030405");
    }

    #[test]
    fn raw_events_are_decoded() {
        let event = |kind, param1| {
            Event::from_raw(RawEvent {
                kind,
                flags: 0,
                param1,
                param2: 0,
            })
        };
        assert_eq!(event(1, 1), Some(Event::Shot(Shot::Region)));
        assert_eq!(event(3, 3), Some(Event::Shot(Shot::Fullscreen)));
        assert_eq!(event(3, 4), Some(Event::OpenSettings));
        assert_eq!(event(3, 5), Some(Event::Quit));
        assert_eq!(event(2, 0), Some(Event::HotkeyRecorded(None)));
        assert_eq!(
            event(2, 0x2_0053),
            Some(Event::HotkeyRecorded(Some(Hotkey::new(2, 0x53))))
        );
        assert_eq!(event(0, 0), None);
    }

    #[test]
    fn host_installs_and_removes_hook_and_tray() {
        let host = Host::new().unwrap();
        assert_ne!(host.hwnd(), 0);
        let bindings = HotkeyBindings::default();
        assert!(!host.notify("", ""), "there is no icon yet");
        assert!(host.install_hotkeys(&bindings).missing().is_empty());
        assert!(host.create_tray(&bindings));
        assert!(host.update_hotkeys(&bindings).missing().is_empty());
        const WM_APP_HOTKEY: u32 = 0x8000;
        const WM_APP_SETTINGS: u32 = 0x8002;
        unsafe {
            PostMessageW(host.hwnd(), WM_APP_HOTKEY, 2, 0);
            PostMessageW(host.hwnd(), WM_APP_SETTINGS, 0, 0);
        }
        assert_eq!(
            host.poll(10),
            [Event::Shot(Shot::CopyOnly), Event::OpenSettings]
        );
        assert!(host.start_recording());
        host.stop_recording();
    }

    #[test]
    fn hotkeys_taken_by_others_are_known() {
        let bindings = HotkeyBindings::default();
        let missing = |raw| HookMode::from_raw(raw, &bindings).missing().to_vec();
        assert_eq!(missing(-1), []);
        assert_eq!(missing(7), []);
        assert_eq!(missing(5), [bindings.copy_only]);
        assert_eq!(missing(0).len(), 3);
    }

    #[test]
    fn waking_ends_a_wait_from_another_thread() {
        let host = Host::new().unwrap();
        host.poll(0);
        let waker = host.waker();
        let start = std::time::Instant::now();
        let thread = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            waker.wake();
        });
        host.poll(5000);
        assert!(start.elapsed().as_millis() < 2000);
        thread.join().unwrap();
    }

    /// Overwrites the clipboard, so it only runs on request.
    #[test]
    #[ignore = "overwrites the clipboard"]
    fn clipboard_round_trip() {
        let saved = clipboard_text();
        assert!(copy_text("Zshot 截图测试 123"));
        assert_eq!(clipboard_text(), "Zshot 截图测试 123");
        let image = Image {
            bgra: vec![1, 2, 3, 255, 0, 0, 0, 0],
            width: 2,
            height: 1,
        };
        assert!(copy_image(&image));
        let (mut w, mut h, mut back) = (0, 0, [0; 8]);
        let len =
            unsafe { zshot_plat_clipboard_get_dib(&mut w, &mut h, back.as_mut_ptr(), back.len()) };
        assert_eq!((len, w, h), (8, 2, 1));
        assert_eq!(back, [1, 2, 3, 255, 255, 255, 255, 255]);
        copy_text(&saved);
    }
}
