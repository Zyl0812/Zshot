//! The resident application: connects hotkeys, tray, overlay, pins and settings.

use std::path::Path;

use crate::capture::Capturer;
use crate::config::{self, Settings};
use crate::error::{Error, Result};
use crate::geom::IRect;
use crate::hotkey::HotkeyBindings;
use crate::image::Image;
use crate::ocr;
use crate::overlay::{self, Overlay};
use crate::perf::{PerfSession, log};
use crate::pin::Pins;
use crate::platform::{self, HookMode, Host, LocalTime, Shot, SingleInstance};
use crate::png_codec;
use crate::render::{self, Input, Renderer, WindowKind};
use crate::settings::{self, SettingsWindow};
use crate::ui::{Destination, Export};
use crate::worker::{Done, Recognition, Worker};

/// Longest wait for messages. Everything that needs attention ends the wait earlier.
const WAIT_MS: u32 = 60_000;

/// Fields are dropped from top to bottom: windows before what they were created with.
struct App {
    overlay: Overlay,
    pins: Pins,
    settings_window: Option<SettingsWindow>,
    renderer: Renderer,
    capturer: Capturer,
    worker: Worker,
    settings: Settings,
    /// Times the current screenshot until it is on the screen.
    shot_perf: Option<PerfSession>,
    running: bool,
    host: Host,
}

/// Runs until the user quits. Returns the exit code.
pub fn run() -> u8 {
    let Some(_instance) = SingleInstance::acquire() else {
        log("Zshot is already running");
        return 0;
    };
    let mut perf = PerfSession::start("T0");
    match App::new(Settings::load()) {
        Ok(mut app) => {
            perf.mark("T1");
            perf.write_log();
            app.run();
            log(format!("shutting down (pins={})", app.pins.len()));
            0
        }
        Err(e) => {
            log(format!("startup failed: {e}"));
            1
        }
    }
}

impl App {
    fn new(settings: Settings) -> Result<Self> {
        let failed = |what: &str| Error::new(format!("cannot create {what}"));
        let capturer = Capturer::new().ok_or_else(|| failed("capturer"))?;
        capturer.warm_up();
        let renderer = Renderer::new(capturer.device()).ok_or_else(|| failed("renderer"))?;
        let host = Host::new().ok_or_else(|| failed("message window"))?;
        let bindings = HotkeyBindings::from(&settings.hotkeys);
        match host.install_hotkeys(&bindings) {
            HookMode::LowLevelHook => {}
            mode => log(format!("keyboard hook not installed: {mode:?}")),
        }
        if !host.create_tray(&bindings) {
            return Err(failed("tray icon"));
        }
        let overlay = Overlay::new(capturer.clone(), renderer.clone());
        Ok(Self {
            overlay: overlay.ok_or_else(|| failed("overlay"))?,
            pins: Pins::new(renderer.clone()),
            settings_window: None,
            worker: Worker::new(host.waker()),
            renderer,
            capturer,
            settings,
            shot_perf: None,
            running: true,
            host,
        })
    }

    fn run(&mut self) {
        while self.running {
            // Both polls dispatch the messages of all windows. The renderer goes first because
            // it keeps texts of the input method apart that arrive in quick succession.
            let mut idle = self.handle_ui_events(0);
            idle &= self.handle_host_events(0);
            while let Some(done) = self.worker.poll() {
                self.finished(done);
                idle = false;
            }
            if idle && self.running {
                let has_windows = self.overlay.is_open()
                    || !self.pins.is_empty()
                    || self.settings_window.is_some();
                if has_windows {
                    self.handle_ui_events(WAIT_MS);
                } else {
                    self.handle_host_events(WAIT_MS);
                }
            }
        }
    }

    /// Returns whether there were none.
    fn handle_ui_events(&mut self, wait_ms: u32) -> bool {
        let events = self.renderer.poll(wait_ms);
        let idle = events.is_empty();
        events.into_iter().for_each(|event| self.ui_event(event));
        idle
    }

    /// Returns whether there were none.
    fn handle_host_events(&mut self, wait_ms: u32) -> bool {
        let events = self.host.poll(wait_ms);
        let idle = events.is_empty();
        events.into_iter().for_each(|event| self.host_event(event));
        idle
    }

    fn host_event(&mut self, event: platform::Event) {
        match event {
            platform::Event::Shot(Shot::Region) => self.take_region(false),
            platform::Event::Shot(Shot::CopyOnly) => self.take_region(true),
            platform::Event::Shot(Shot::Fullscreen) => self.take_fullscreen(),
            platform::Event::OpenSettings => self.open_settings(),
            platform::Event::HotkeyRecorded(hotkey) => match &mut self.settings_window {
                Some(window) => {
                    let action = window.hotkey_recorded(hotkey);
                    self.settings_action(action);
                }
                None => self.host.stop_recording(),
            },
            platform::Event::Quit => self.running = false,
        }
    }

    fn ui_event(&mut self, event: render::Event) {
        match event.kind {
            WindowKind::Overlay => {
                if event.input == Input::FrameShown
                    && let Some(mut perf) = self.shot_perf.take()
                {
                    perf.mark("T7");
                    perf.write_log();
                }
                if let Some(action) = self.overlay.handle(event) {
                    self.overlay_action(action);
                }
            }
            WindowKind::Pin | WindowKind::PinToolbar => {
                if let Some(export) = self.pins.handle(event, &self.settings.screenshot) {
                    self.export(&export);
                }
            }
            WindowKind::Settings => {
                let window = self.settings_window.as_mut();
                if let Some(action) = window.and_then(|window| window.handle(event)) {
                    self.settings_action(action);
                }
            }
        }
    }

    fn finished(&mut self, done: Done) {
        match done {
            Done::Recognized { request, result } => {
                if let Some(action) = self.overlay.text_recognized(request, result) {
                    self.overlay_action(action);
                }
            }
            Done::Translated { request, result } => {
                if let Err(e) = &result {
                    log(format!("translation failed: {e}"));
                }
                self.overlay.text_translated(request, result);
            }
            Done::TranslationTested(result) => {
                if let Some(window) = &mut self.settings_window {
                    window.translation_tested(result);
                }
            }
            Done::UpdateChecked(result) => {
                if let Some(window) = &mut self.settings_window {
                    window.update_checked(result);
                }
            }
        }
    }

    fn take_region(&mut self, copy_only: bool) {
        if self.overlay.is_open() {
            return;
        }
        self.cancel_recording();
        let mut perf = PerfSession::start("T2");
        let Some(frame) = self.capturer.capture() else {
            log("capture failed");
            return;
        };
        perf.mark("T3");
        let (rect, hdr, duplication) = (frame.rect(), frame.is_hdr(), frame.used_duplication());
        let windows: Vec<IRect> = platform::snap_windows(self.overlay.hwnd())
            .into_iter()
            .filter(|w| w.hwnd != self.host.hwnd() && !self.pins.owns_hwnd(w.hwnd))
            .map(|w| w.rect)
            .collect();
        if !self
            .overlay
            .open(frame, &windows, &self.settings.screenshot, copy_only)
        {
            log("overlay cannot be shown");
            return;
        }
        perf.mark("T6");
        self.shot_perf = Some(perf);
        log(format!(
            "overlay open: {}x{} hdr={hdr} duplication={duplication}",
            rect.w, rect.h
        ));
    }

    fn take_fullscreen(&mut self) {
        if self.overlay.is_open() {
            return;
        }
        self.cancel_recording();
        let mut perf = PerfSession::start("T2");
        let Some(image) = self
            .capturer
            .capture_foreground()
            .and_then(|frame| frame.read_all())
        else {
            log("fullscreen capture failed");
            return;
        };
        perf.mark("T3");
        self.export(&Export {
            image,
            destination: Destination::ClipboardAndFile,
        });
        perf.mark("T7");
        perf.write_log();
    }

    fn overlay_action(&mut self, action: overlay::Action) {
        match action {
            overlay::Action::Close => self.shot_perf = None,
            overlay::Action::Export(export) => self.export(&export),
            overlay::Action::Pin { image, x, y } => {
                if !self.pins.add(image, x, y) {
                    log("pin cannot be shown");
                }
            }
            overlay::Action::Recognize { request, image } => {
                self.worker.recognize(Recognition {
                    request,
                    image,
                    models_dir: ocr::models_dir(self.settings.ocr.models_dir.as_deref()),
                    fast: self.settings.ocr.fast,
                });
            }
            overlay::Action::Translate { request, text } => {
                self.worker
                    .translate(request, self.settings.translation.clone(), text);
            }
        }
    }

    fn open_settings(&mut self) {
        if let Some(window) = &self.settings_window {
            window.focus();
            return;
        }
        self.settings_window = SettingsWindow::open(self.renderer.clone(), self.settings.clone());
        if self.settings_window.is_none() {
            log("settings window cannot be shown");
        }
    }

    fn settings_action(&mut self, action: settings::Action) {
        match action {
            settings::Action::Changed => self.settings_changed(),
            settings::Action::HotkeysChanged => {
                self.host.stop_recording();
                self.settings_changed();
                self.host
                    .update_hotkeys(&HotkeyBindings::from(&self.settings.hotkeys));
            }
            settings::Action::StartRecording => {
                if !self.host.start_recording() {
                    self.cancel_recording();
                }
            }
            settings::Action::StopRecording => self.host.stop_recording(),
            settings::Action::TestTranslation { config, api_key } => {
                self.worker.test_translation(config, api_key);
            }
            settings::Action::CheckForUpdate => self.worker.check_for_update(),
            settings::Action::Close => {
                self.host.stop_recording();
                self.settings_window = None;
            }
        }
    }

    fn settings_changed(&mut self) {
        let Some(window) = &mut self.settings_window else {
            return;
        };
        self.settings = window.settings().clone();
        if let Err(e) = self.settings.save() {
            log(e.to_string());
            window.save_failed(&format!("设置保存失败：{e}"));
        }
    }

    /// A screenshot ends the recording of a hotkey.
    fn cancel_recording(&mut self) {
        self.host.stop_recording();
        if let Some(window) = &mut self.settings_window {
            window.recording_cancelled();
        }
    }

    fn export(&self, export: &Export) {
        let Export { image, destination } = export;
        let size = format!("{}x{}", image.width, image.height);
        if matches!(
            destination,
            Destination::Clipboard | Destination::ClipboardAndFile
        ) {
            let copied = platform::copy_image(image);
            log(format!(
                "clipboard: {size} {}",
                if copied { "copied" } else { "failed" }
            ));
        }
        if *destination == Destination::Clipboard {
            return;
        }
        let dir = self.settings.save_dir(&platform::pictures_dir());
        let name = format!("Zshot_{}", LocalTime::now());
        let path = if *destination == Destination::ChosenFile {
            // The dialog starts in this folder, so it has to exist.
            let _ = std::fs::create_dir_all(&dir);
            match platform::pick_save_png(&dir, &format!("{name}.png")) {
                Some(path) => path,
                None => return,
            }
        } else {
            config::unique_png_path(&dir, &name)
        };
        match save_png(image, &path) {
            Ok(()) => log(format!("saved: {} ({size})", path.display())),
            Err(e) => log(format!("cannot save {}: {e}", path.display())),
        }
    }
}

/// Writes a PNG file, creating its folder if necessary.
pub fn save_png(image: &Image, path: &Path) -> Result<()> {
    let png = png_codec::encode(image)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    Ok(std::fs::write(path, png)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::TestDir;

    #[test]
    fn saved_files_keep_transparency_only_if_there_is_any() {
        let dir = TestDir::new("save");
        let mut image = Image {
            bgra: [10, 20, 200, 255].repeat(16),
            width: 4,
            height: 4,
        };
        for transparent in [false, true] {
            if transparent {
                image.pixels_mut()[0] = [0; 4];
            }
            let path = dir.0.join("new folder").join(format!("{transparent}.png"));
            save_png(&image, &path).unwrap();
            let decoded = png_codec::decode(&std::fs::read(path).unwrap()).unwrap();
            assert_eq!(decoded, image);
        }
    }
}
