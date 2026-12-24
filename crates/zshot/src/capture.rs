//! Screen capture on the GPU, including HDR monitors. Implemented in `native/capture_dx.cpp`.

use std::rc::Rc;

use crate::geom::IRect;
use crate::image::Image;
use crate::platform::read_list;

/// Matches `ZshotMonitorInfo`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Monitor {
    handle: u64,
    /// Position on the virtual screen.
    pub rect: IRect,
    pub sdr_white_nits: f32,
    pub dpi_scale: f32,
    is_hdr: u32,
    is_primary: u32,
    dxgi_allowed: u32,
    is_exclusive: u32,
}

/// Matches `ZshotFrameInfo`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct FrameInfo {
    handle: u64,
    texture: u64,
    origin_x: i32,
    origin_y: i32,
    width: u32,
    height: u32,
    is_hdr: u32,
    used_duplication: u32,
}

unsafe extern "C" {
    fn zshot_cap_init() -> u64;
    fn zshot_cap_shutdown(ctx: u64);
    fn zshot_cap_warm_up(ctx: u64);
    fn zshot_cap_d3d11_device(ctx: u64) -> u64;
    fn zshot_cap_device_lost(ctx: u64) -> i32;
    fn zshot_cap_enum_monitors(ctx: u64, out: *mut Monitor, cap: usize) -> u64;
    fn zshot_cap_monitor_from_foreground(ctx: u64) -> u64;
    fn zshot_cap_capture(ctx: u64, monitor: u64, out: *mut FrameInfo) -> i32;
    fn zshot_cap_release_frame(frame: u64);
    fn zshot_cap_read_bgra_region(
        ctx: u64,
        frame: u64,
        x: u32,
        y: u32,
        w: u32,
        h: u32,
        out: *mut u8,
        cap: usize,
    ) -> u64;
    fn zshot_cap_live_open(ctx: u64, monitor: u64) -> u64;
    fn zshot_cap_live_close(live: u64);
    fn zshot_cap_live_grab_region(
        ctx: u64,
        live: u64,
        x: u32,
        y: u32,
        w: u32,
        h: u32,
        out: *mut u8,
        cap: usize,
    ) -> u64;
    #[cfg(test)]
    fn zshot_cap_warp_shader_test() -> i32;
    #[cfg(test)]
    fn zshot_cap_warp_rotation_test() -> i32;
}

struct Context(u64);

impl Drop for Context {
    fn drop(&mut self) {
        unsafe { zshot_cap_shutdown(self.0) }
    }
}

/// Reads `region` through `read`, which returns the number of bytes it wrote.
fn read_region(region: IRect, read: impl FnOnce([u32; 4], *mut u8, usize) -> u64) -> Option<Image> {
    if region.is_empty() || region.x < 0 || region.y < 0 {
        return None;
    }
    let [x, y, width, height] = [region.x, region.y, region.w, region.h].map(|v| v as u32);
    let mut bgra = vec![0; width as usize * height as usize * 4];
    let read = read([x, y, width, height], bgra.as_mut_ptr(), bgra.len());
    (read == bgra.len() as u64).then_some(Image {
        bgra,
        width,
        height,
    })
}

/// The Direct3D device and everything kept ready for the next screenshot. Clones share it.
#[derive(Clone)]
pub struct Capturer(Rc<Context>);

impl Capturer {
    pub fn new() -> Option<Self> {
        match unsafe { zshot_cap_init() } {
            0 => None,
            handle => Some(Self(Rc::new(Context(handle)))),
        }
    }

    /// Does the slow part of the first screenshot in advance.
    pub fn warm_up(&self) {
        unsafe { zshot_cap_warm_up(self.0.0) }
    }

    /// The `ID3D11Device`, valid as long as the capturer.
    pub fn device(&self) -> u64 {
        unsafe { zshot_cap_d3d11_device(self.0.0) }
    }

    /// Whether the graphics device stopped working, for example because its driver was updated.
    /// It never recovers; a new capturer is needed.
    pub fn is_lost(&self) -> bool {
        unsafe { zshot_cap_device_lost(self.0.0) != 0 }
    }

    pub fn monitors(&self) -> Vec<Monitor> {
        read_list::<_, 16>(|out, cap| unsafe { zshot_cap_enum_monitors(self.0.0, out, cap) })
    }

    /// Captures all monitors, or just the one that a fullscreen game has taken over.
    pub fn capture(&self) -> Option<Frame> {
        self.capture_monitor(0)
    }

    /// Captures the monitor with the active window.
    pub fn capture_foreground(&self) -> Option<Frame> {
        self.capture_monitor(unsafe { zshot_cap_monitor_from_foreground(self.0.0) })
    }

    fn capture_monitor(&self, monitor: u64) -> Option<Frame> {
        let mut info = FrameInfo::default();
        let captured = unsafe { zshot_cap_capture(self.0.0, monitor, &mut info) };
        let frame = (info.handle != 0).then(|| Frame {
            info,
            context: Rc::clone(&self.0),
        });
        frame.filter(|_| captured != 0 && info.width > 0 && info.height > 0)
    }

    /// Opens a stream of frames of one monitor.
    pub fn open_live(&self, monitor: &Monitor) -> Option<LiveCapture> {
        match unsafe { zshot_cap_live_open(self.0.0, monitor.handle) } {
            0 => None,
            handle => Some(LiveCapture {
                handle,
                origin: (monitor.rect.x, monitor.rect.y),
                context: Rc::clone(&self.0),
            }),
        }
    }
}

/// A screenshot in GPU memory.
pub struct Frame {
    info: FrameInfo,
    context: Rc<Context>,
}

impl Frame {
    /// The `ID3D11Texture2D`, valid as long as the frame.
    pub fn texture(&self) -> u64 {
        self.info.texture
    }

    /// Position on the virtual screen.
    pub fn rect(&self) -> IRect {
        let FrameInfo {
            origin_x,
            origin_y,
            width,
            height,
            ..
        } = self.info;
        IRect::new(origin_x, origin_y, width as i32, height as i32)
    }

    pub fn is_hdr(&self) -> bool {
        self.info.is_hdr != 0
    }

    pub fn used_duplication(&self) -> bool {
        self.info.used_duplication != 0
    }

    /// Copies a part of the frame, given in pixels of the frame, to main memory.
    pub fn read(&self, region: IRect) -> Option<Image> {
        read_region(region, |[x, y, w, h], out, cap| unsafe {
            zshot_cap_read_bgra_region(self.context.0, self.info.handle, x, y, w, h, out, cap)
        })
    }

    pub fn read_all(&self) -> Option<Image> {
        self.read(IRect::new(
            0,
            0,
            self.info.width as i32,
            self.info.height as i32,
        ))
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        unsafe { zshot_cap_release_frame(self.info.handle) }
    }
}

/// Repeatedly grabs a part of one monitor.
pub struct LiveCapture {
    handle: u64,
    origin: (i32, i32),
    context: Rc<Context>,
}

impl LiveCapture {
    /// `region` is a part of the monitor in virtual screen coordinates.
    pub fn grab(&self, region: IRect) -> Option<Image> {
        let local = region.offset(-self.origin.0, -self.origin.1);
        read_region(local, |[x, y, w, h], out, cap| unsafe {
            zshot_cap_live_grab_region(self.context.0, self.handle, x, y, w, h, out, cap)
        })
    }
}

impl Drop for LiveCapture {
    fn drop(&mut self) {
        unsafe { zshot_cap_live_close(self.handle) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tone_mapping_shader_is_exact() {
        assert_eq!(unsafe { zshot_cap_warp_shader_test() }, 1);
    }

    #[test]
    fn rotated_monitors_are_turned_upright() {
        assert_eq!(unsafe { zshot_cap_warp_rotation_test() }, 1);
    }

    #[test]
    fn monitors_are_listed() {
        let capturer = Capturer::new().unwrap();
        assert_ne!(capturer.device(), 0);
        assert!(!capturer.is_lost());
        let monitors = capturer.monitors();
        assert!(!monitors.is_empty());
        for monitor in monitors {
            assert!(!monitor.rect.is_empty(), "{monitor:?}");
            assert!(
                monitor.sdr_white_nits >= 80.0 && monitor.dpi_scale >= 0.5,
                "{monitor:?}"
            );
        }
    }

    #[test]
    fn frames_can_be_read_and_do_not_share_memory() {
        let capturer = Capturer::new().unwrap();
        capturer.warm_up();
        let frames = [(); 3].map(|()| capturer.capture().unwrap());
        assert_ne!(frames[0].texture(), frames[1].texture());
        assert_ne!(frames[1].texture(), frames[2].texture());
        assert_ne!(frames[0].texture(), frames[2].texture());
        // Frames keep the device alive.
        drop(capturer);
        let image = frames[2].read(IRect::new(1, 2, 64, 32)).unwrap();
        assert_eq!(
            (image.width, image.height, image.pixels().len()),
            (64, 32, 64 * 32)
        );
        assert!(image.pixels().iter().all(|p| p[3] == 255));
        assert!(frames[0].read(IRect::new(-1, 0, 64, 32)).is_none());
        assert!(frames[0].read(IRect::new(0, 0, 0, 32)).is_none());
    }

    #[test]
    fn live_capture_grabs_regions() {
        let capturer = Capturer::new().unwrap();
        let monitor = capturer.monitors()[0];
        let live = capturer.open_live(&monitor).unwrap();
        let region = IRect::new(monitor.rect.x + 10, monitor.rect.y + 10, 64, 64);
        let image = live.grab(region).unwrap();
        assert!(image.pixels().iter().all(|p| p[3] == 255));
    }
}
