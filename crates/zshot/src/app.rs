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
    downloading_model: bool,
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
        let hook = host.install_hotkeys(&bindings);
        match &hook {
            HookMode::LowLevelHook => {}
            mode => log(format!("keyboard hook not installed: {mode:?}")),
        }
        if !host.create_tray(&bindings) {
            return Err(failed("tray icon"));
        }
        let overlay = Overlay::new(capturer.clone(), renderer.clone());
        let this = Self {
            overlay: overlay.ok_or_else(|| failed("overlay"))?,
            pins: Pins::new(renderer.clone()),
            settings_window: None,
            worker: Worker::new(host.waker()),
            renderer,
            capturer,
            settings,
            shot_perf: None,
            downloading_model: false,
            running: true,
            host,
        };
        this.report_missing_hotkeys(&hook);
        Ok(this)
    }

    /// Tells the user about a problem that is not visible anywhere else.
    fn report(&self, title: &str, detail: &str) {
        log(format!("{title}: {detail}"));
        if !self.host.notify(title, detail) {
            log("notification cannot be shown");
        }
    }

    fn report_missing_hotkeys(&self, hook: &HookMode) {
        let missing: Vec<String> = hook.missing().iter().map(ToString::to_string).collect();
        if !missing.is_empty() {
            let detail = format!(
                "{} 已被其他程序占用，请在设置里换一个。托盘图标仍可截图。",
                missing.join("、")
            );
            self.report("快捷键不可用", &detail);
        }
    }

    /// A driver that is updated or crashes takes everything on the graphics device with it.
    /// Moves to a new device if that happened, and returns whether it did.
    fn replace_lost_device(&mut self) -> bool {
        if !self.capturer.is_lost() {
            return false;
        }
        log("graphics device lost");
        let Some(capturer) = Capturer::new() else {
            log("cannot create capturer");
            return false;
        };
        let Some(renderer) = Renderer::new(capturer.device()) else {
            log("cannot create renderer");
            return false;
        };
        if !self
            .overlay
            .replace_device(capturer.clone(), renderer.clone())
        {
            log("cannot create overlay");
            return false;
        }
        self.pins.replace_device(renderer.clone());
        if let Some(window) = &mut self.settings_window
            && !window.replace_device(renderer.clone())
        {
            self.host.stop_recording();
            self.settings_window = None;
        }
        self.renderer = renderer;
        // This drops the old capturer. Only then can the new one duplicate the monitors.
        self.capturer = capturer;
        self.capturer.warm_up();
        true
    }

    fn run(&mut self) {
        while self.running {
            let was_open = self.overlay.is_open();
            if self.replace_lost_device() && was_open {
                self.report("截图已取消", "显卡驱动刚刚重置，请重新截图。");
            }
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
            platform::Event::Shot(shot) => self.take(shot),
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
            Done::ModelProgress(percent) => {
                if let Some(window) = &mut self.settings_window {
                    window.model_progress(percent);
                }
            }
            Done::ModelDownloaded(result) => {
                self.downloading_model = false;
                match (&mut self.settings_window, result) {
                    (Some(window), result) => window.model_downloaded(result),
                    (None, Err(e)) => self.report("文字识别", &e.to_string()),
                    (None, Ok(())) => {}
                }
            }
        }
    }

    fn take(&mut self, shot: Shot) {
        if self.overlay.is_open() {
            return;
        }
        self.cancel_recording();
        let attempt = |app: &mut Self| match shot {
            Shot::Region => app.take_region(false),
            Shot::CopyOnly => app.take_region(true),
            Shot::Fullscreen => app.take_fullscreen(),
        };
        let mut result = attempt(self);
        if result.is_err() && self.replace_lost_device() {
            result = attempt(self);
        }
        if let Err(e) = result {
            self.report("截图失败", &e.to_string());
        }
    }

    fn take_region(&mut self, copy_only: bool) -> Result<()> {
        let mut perf = PerfSession::start("T2");
        let frame = self.capturer.capture();
        let frame = frame.ok_or_else(|| Error::new("无法读取屏幕内容。"))?;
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
            return Err(Error::new("无法显示截图界面。"));
        }
        if self.capturer.is_lost() {
            self.overlay.close();
            return Err(Error::new("显卡驱动刚刚重置。"));
        }
        perf.mark("T6");
        self.shot_perf = Some(perf);
        log(format!(
            "overlay open: {}x{} hdr={hdr} duplication={duplication}",
            rect.w, rect.h
        ));
        Ok(())
    }

    fn take_fullscreen(&mut self) -> Result<()> {
        let mut perf = PerfSession::start("T2");
        let frame = self.capturer.capture_foreground();
        let image = frame
            .and_then(|frame| frame.read_all())
            .ok_or_else(|| Error::new("无法读取屏幕内容。"))?;
        perf.mark("T3");
        self.export(&Export {
            image,
            destination: Destination::ClipboardAndFile,
        });
        perf.mark("T7");
        perf.write_log();
        Ok(())
    }

    fn overlay_action(&mut self, action: overlay::Action) {
        match action {
            overlay::Action::Close => self.shot_perf = None,
            overlay::Action::Export(export) => self.export(&export),
            overlay::Action::Pin { image, x, y } => {
                if !self.pins.add(image, x, y) {
                    self.report("贴图失败", "无法创建贴图窗口。");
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
                let bindings = HotkeyBindings::from(&self.settings.hotkeys);
                let hook = self.host.update_hotkeys(&bindings);
                self.report_missing_hotkeys(&hook);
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
            settings::Action::DownloadModel => {
                // The window may have been closed and opened again since the download started.
                if !self.downloading_model {
                    self.downloading_model = true;
                    let dir = ocr::models_dir(self.settings.ocr.models_dir.as_deref());
                    self.worker.download_model(dir);
                }
            }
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
            if platform::copy_image(image) {
                log(format!("clipboard: {size} copied"));
            } else {
                self.report("复制失败", "剪贴板可能正被其他程序占用，请重试。");
            }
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
            Err(e) => self.report("保存失败", &format!("{e}\n{}", path.display())),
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
