//! The settings window. Sizes and positions in this module are logical pixels.

use std::path::{Path, PathBuf};

use crate::config::{self, HotkeysConfig, Settings, TranslationConfig};
use crate::editor::theme;
use crate::editor::toolbar::Item;
use crate::error::Result;
use crate::geom::{self, IRect, Point, Rect};
use crate::hotkey::Hotkey;
use crate::ocr::{self, Model};
use crate::perf;
use crate::platform::{self, Autostart, Shot};
use crate::render::{
    Button, Cursor, DrawList, Event, Icon, Input, Modifiers, Renderer, Window, key, text,
};
use crate::text_field::TextField;
use crate::translate;
use crate::update::{self, Release};

const WINDOW_SIZE: (f32, f32) = (920.0, 660.0);
const WINDOW_MIN_SIZE: (f32, f32) = (720.0, 480.0);
const NAV_WIDTH: f32 = 168.0;
const HEADER_HEIGHT: f32 = 60.0;
const PAGE_PADDING: f32 = 24.0;
const CONTENT_MAX_WIDTH: f32 = 700.0;
const CARD_GAP: f32 = 6.0;
const CARD_PADDING: f32 = 16.0;
/// A card with a title, a description and one row of controls beside them.
const CARD_HEIGHT: f32 = 68.0;
const CONTROL_HEIGHT: f32 = 30.0;
const FONT: f32 = 13.0;

const PAGE_BG: u32 = 0xFFF3_F3F3;
const NAV_BG: u32 = 0xFFEB_EBEB;
const NAV_ACTIVE: u32 = 0xFFE0_E5EE;
const NAV_HOVERED: u32 = 0xFFE3_E3E3;
const CARD_BG: u32 = 0xFFFB_FBFB;
const CONTROL_HOVERED: u32 = 0xFFF0_F2F5;
const TOGGLE_OFF: u32 = 0xFFD1_D5DB;
const CHECK_LOCKED: u32 = 0xFF94_B8FF;
const CARD_BORDER: u32 = 0x1400_0000;
const CONTROL_BORDER: u32 = 0x2600_0000;
const ACCENT_WASH: u32 = 0x1F54_8CFF;
const DANGER_WASH: u32 = 0x1FFF_5A52;
const SELECTED_TEXT: u32 = 0x4054_8CFF;
const SCROLLBAR: u32 = 0x4400_0000;

const LANGUAGES: [(&str, &str); 3] = [
    ("zh-CN", "简体中文 (zh-CN)"),
    ("en", "English (en)"),
    ("ja", "日本語 (ja)"),
];
const STROKE_PRESETS: [u32; 4] = [2, 4, 6, 8];
const MOSAIC_PRESETS: [u32; 4] = [8, 16, 24, 32];
const HOTKEYS: [Shot; 3] = [Shot::Region, Shot::CopyOnly, Shot::Fullscreen];

/// What the application has to do after an input.
#[derive(Debug, PartialEq)]
pub enum Action {
    /// [`SettingsWindow::settings`] are different now.
    Changed,
    HotkeysChanged,
    /// Send the next key combination to [`SettingsWindow::hotkey_recorded`].
    StartRecording,
    StopRecording,
    /// Translate a word and report it with [`SettingsWindow::translation_tested`].
    TestTranslation {
        config: TranslationConfig,
        api_key: String,
    },
    /// Report the latest release with [`SettingsWindow::update_checked`].
    CheckForUpdate,
    /// Get the small model and report it with [`SettingsWindow::model_progress`] and
    /// [`SettingsWindow::model_downloaded`].
    DownloadModel,
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Screenshot,
    Recognition,
    Hotkeys,
    General,
}

impl Page {
    const ALL: [Self; 4] = [
        Self::Screenshot,
        Self::Recognition,
        Self::Hotkeys,
        Self::General,
    ];

    fn title(self) -> &'static str {
        match self {
            Self::Screenshot => "截图",
            Self::Recognition => "文字识别与翻译",
            Self::Hotkeys => "快捷键",
            Self::General => "通用",
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::Screenshot => Icon::Screenshot,
            Self::Recognition => Icon::SettingsOcr,
            Self::Hotkeys => Icon::Hotkey,
            Self::General => Icon::General,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Color,
    BaseUrl,
    ApiKey,
    Model,
    Timeout,
    Prompt,
}

/// Everything that reacts to a click.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Target {
    Page(Page),
    PickSaveDir,
    OpenSaveDir,
    ToolbarItem(Item),
    Swatch(u32),
    StrokeWidth(f32),
    MosaicBlock(u32),
    FastMode,
    DownloadModel,
    PickModelsDir,
    ResetModelsDir,
    Field(Field),
    LanguageList,
    Language(&'static str),
    PromptCard,
    TestTranslation,
    Hotkey(Shot),
    CancelRecording,
    ResetHotkeys,
    Autostart,
    OpenDataDir,
    OpenLogDir,
    CheckForUpdate,
    OpenRelease,
}

struct Clickable {
    target: Target,
    rect: Rect,
}

struct Fields {
    color: TextField,
    base_url: TextField,
    api_key: TextField,
    model: TextField,
    timeout: TextField,
    prompt: TextField,
}

impl Fields {
    fn new(settings: &Settings, api_key: &str) -> Self {
        let translation = &settings.translation;
        Self {
            color: TextField::new(&settings.screenshot.annotation.stroke_color, "#FA3C3C"),
            base_url: TextField::new(&translation.base_url, "https://api.openai.com/v1"),
            api_key: TextField::masked(api_key, "sk-..."),
            model: TextField::new(&translation.model, "gpt-4o-mini"),
            timeout: TextField::new(&translation.timeout_seconds.to_string(), "30"),
            prompt: TextField::new(&translation.prompt, "使用内置提示词"),
        }
    }

    fn get(&self, field: Field) -> &TextField {
        match field {
            Field::Color => &self.color,
            Field::BaseUrl => &self.base_url,
            Field::ApiKey => &self.api_key,
            Field::Model => &self.model,
            Field::Timeout => &self.timeout,
            Field::Prompt => &self.prompt,
        }
    }

    fn get_mut(&mut self, field: Field) -> &mut TextField {
        match field {
            Field::Color => &mut self.color,
            Field::BaseUrl => &mut self.base_url,
            Field::ApiKey => &mut self.api_key,
            Field::Model => &mut self.model,
            Field::Timeout => &mut self.timeout,
            Field::Prompt => &mut self.prompt,
        }
    }
}

#[derive(Default)]
struct Status {
    message: String,
    is_error: bool,
}

pub struct SettingsWindow {
    window: Window,
    renderer: Renderer,
    settings: Settings,
    fields: Fields,
    /// The key as it is in the credential vault.
    stored_api_key: String,

    page: Page,
    status: Status,
    focused: Option<Field>,
    recording: Option<Shot>,
    language_list_open: bool,
    prompt_open: bool,
    testing: bool,
    checking: bool,
    /// A newer release, once one was found.
    release: Option<Release>,
    autostart: Autostart,
    model: Option<Model>,
    has_small_model: bool,
    /// How many percent of the small model have been downloaded.
    download: Option<u8>,
    save_dir: PathBuf,

    /// Physical size of the content.
    size: (i32, i32),
    scale: f32,
    scroll: f32,
    max_scroll: f32,
    mouse: Point,
    hovered: Option<Target>,
    clickables: Vec<Clickable>,
}

/// The size of the window for a display scale, no larger than the screen.
fn window_size(size: (f32, f32), scale: f32, screen: (i32, i32)) -> (i32, i32) {
    let limit =
        |len: f32, screen: i32, margin: i32| ((len * scale).round() as i32).min(screen - margin);
    (limit(size.0, screen.0, 40), limit(size.1, screen.1, 80))
}

/// The main monitor without the taskbar.
fn screen_size() -> (i32, i32) {
    let screen = platform::work_area(IRect::new(0, 0, 1, 1));
    (screen.w, screen.h)
}

impl SettingsWindow {
    pub fn open(renderer: Renderer, settings: Settings) -> Option<Self> {
        let scale = platform::system_scale();
        let screen = screen_size();
        let size = window_size(WINDOW_SIZE, scale, screen);
        let min_size = window_size(WINDOW_MIN_SIZE, scale, screen);
        let window = renderer.create_settings(size, min_size)?;
        let api_key = translate::load_api_key();
        let mut this = Self {
            fields: Fields::new(&settings, &api_key),
            stored_api_key: api_key,
            page: Page::Screenshot,
            status: Status::default(),
            focused: None,
            recording: None,
            language_list_open: false,
            prompt_open: false,
            testing: false,
            checking: false,
            release: None,
            autostart: platform::autostart(),
            model: None,
            has_small_model: false,
            download: None,
            save_dir: settings.save_dir(&platform::pictures_dir()),
            size,
            scale: window.scale(),
            scroll: 0.0,
            max_scroll: 0.0,
            mouse: Point::new(-1.0, -1.0),
            hovered: None,
            clickables: Vec::new(),
            window,
            renderer,
            settings,
        };
        this.find_model();
        this.redraw();
        Some(this)
    }

    /// Moves to another graphics device without losing any input. Returns whether it worked.
    pub fn replace_device(&mut self, renderer: Renderer) -> bool {
        let min_size = window_size(WINDOW_MIN_SIZE, self.scale, screen_size());
        // A minimised window has no size.
        let (w, h) = self.size;
        let size = (w.max(min_size.0), h.max(min_size.1));
        let Some(window) = renderer.create_settings(size, min_size) else {
            return false;
        };
        self.window = window;
        self.size = size;
        self.renderer = renderer;
        self.redraw();
        true
    }

    pub fn focus(&self) {
        self.window.focus();
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    fn find_model(&mut self) {
        let dir = ocr::models_dir(self.settings.ocr.models_dir.as_deref());
        self.model = Model::available(self.settings.ocr.fast, &dir);
        self.has_small_model = Model::Small.is_in(&dir);
    }

    fn succeed(&mut self, message: impl Into<String>) {
        self.status = Status {
            message: message.into(),
            is_error: false,
        };
    }

    fn fail(&mut self, message: impl Into<String>) {
        self.status = Status {
            message: message.into(),
            is_error: true,
        };
    }

    /// Tells the user that the last change will be lost.
    pub fn save_failed(&mut self, error: &str) {
        self.fail(error);
        self.redraw();
    }

    /// Something else needed the keyboard.
    pub fn recording_cancelled(&mut self) {
        if self.recording.is_some() {
            self.cancel_recording();
            self.redraw();
        }
    }

    /// Answers [`Action::StartRecording`]. `None` if it was cancelled.
    pub fn hotkey_recorded(&mut self, hotkey: Option<Hotkey>) -> Action {
        let action = self.assign_recorded(hotkey);
        self.redraw();
        action
    }

    fn assign_recorded(&mut self, hotkey: Option<Hotkey>) -> Action {
        self.status = Status::default();
        let (Some(shot), Some(hotkey)) = (self.recording.take(), hotkey) else {
            return Action::StopRecording;
        };
        let taken = HOTKEYS
            .into_iter()
            .filter(|other| *other != shot)
            .find(|other| hotkey_text(&self.settings.hotkeys, *other).parse() == Ok(hotkey));
        if let Some(other) = taken {
            self.fail(format!("{hotkey} 已被「{}」占用", hotkey_title(other)));
            return Action::StopRecording;
        }
        let hotkeys = &mut self.settings.hotkeys;
        let slot = match shot {
            Shot::Region => &mut hotkeys.region,
            Shot::CopyOnly => &mut hotkeys.copy_only,
            Shot::Fullscreen => &mut hotkeys.fullscreen,
        };
        *slot = hotkey.to_string();
        self.succeed(format!("已设为 {hotkey}"));
        Action::HotkeysChanged
    }

    /// Answers [`Action::TestTranslation`].
    pub fn translation_tested(&mut self, result: Result<String>) {
        self.testing = false;
        match result {
            Ok(text) => {
                let sample: String = text.chars().take(40).collect();
                let more = if sample.len() < text.len() { "…" } else { "" };
                self.succeed(format!("连接成功：Hello → {sample}{more}"));
            }
            Err(e) => self.fail(format!("测试失败：{e}")),
        }
        self.redraw();
    }

    /// The download that [`Action::DownloadModel`] started has got this far.
    pub fn model_progress(&mut self, percent: u8) {
        self.download = Some(percent);
        self.redraw();
    }

    /// Answers [`Action::DownloadModel`].
    pub fn model_downloaded(&mut self, result: Result<()>) {
        self.download = None;
        self.find_model();
        match result {
            Ok(()) => self.succeed("标准模型已下载"),
            Err(e) => self.fail(e.to_string()),
        }
        self.redraw();
    }

    /// Answers [`Action::CheckForUpdate`].
    pub fn update_checked(&mut self, result: Result<Release>) {
        self.checking = false;
        match result {
            Ok(release) if release.is_newer_than(update::VERSION) => {
                self.succeed(format!("发现新版本 v{}", release.version()));
                self.release = Some(release);
            }
            Ok(_) => self.succeed("当前已是最新版本"),
            Err(e) => self.fail(e.to_string()),
        }
        self.redraw();
    }
}

fn hotkey_text(hotkeys: &HotkeysConfig, shot: Shot) -> &str {
    match shot {
        Shot::Region => &hotkeys.region,
        Shot::CopyOnly => &hotkeys.copy_only,
        Shot::Fullscreen => &hotkeys.fullscreen,
    }
}

fn hotkey_title(shot: Shot) -> &'static str {
    match shot {
        Shot::Region => "区域截图",
        Shot::CopyOnly => "仅复制",
        Shot::Fullscreen => "全屏截图",
    }
}

/// Input
impl SettingsWindow {
    pub fn handle(&mut self, event: Event) -> Option<Action> {
        if event.window != self.window.id() {
            return None;
        }
        match event.input {
            Input::Close => {
                self.store_api_key();
                return Some(Action::Close);
            }
            Input::Resize { width, height } => {
                self.size = (width, height);
                self.scale = self.window.scale();
                self.redraw();
            }
            Input::Focus(false) => {
                self.store_api_key();
                self.redraw();
            }
            Input::Focus(true) => {
                // It can also be changed in Task Manager.
                self.autostart = platform::autostart();
                self.redraw();
            }
            Input::Wheel { notches, .. } => {
                let scroll = geom::clamp(self.scroll - notches * 48.0, 0.0, self.max_scroll);
                if scroll != self.scroll {
                    self.scroll = scroll;
                    self.language_list_open = false;
                    self.redraw();
                }
            }
            Input::MouseMove { at, .. } => {
                self.mouse = self.to_logical(at);
                let target = self.target_at(self.mouse);
                self.window.set_cursor(match target {
                    None => Cursor::Arrow,
                    Some(Target::Field(_)) => Cursor::IBeam,
                    Some(_) => Cursor::Hand,
                });
                if target != self.hovered {
                    self.redraw();
                }
            }
            Input::MouseDown {
                at,
                button: Button::Left,
                ..
            } => {
                let action = self.clicked(self.to_logical(at));
                self.redraw();
                return action;
            }
            Input::DoubleClick {
                at,
                button: Button::Left,
            } => {
                let at = self.to_logical(at);
                let action = self.clicked(at);
                if let Some(Target::Field(field)) = self.target_at(at) {
                    self.fields.get_mut(field).select_all();
                }
                self.redraw();
                return action;
            }
            Input::KeyDown { key, modifiers } => return self.key_pressed(key, modifiers),
            Input::Char { char, modifiers } if !modifiers.ctrl => {
                let allowed = self.focused != Some(Field::Timeout) || char.is_ascii_digit();
                if allowed {
                    return self.type_text(char.encode_utf8(&mut [0; 4]));
                }
            }
            Input::ImeCommit(text) => return self.type_text(&text),
            Input::ImePreedit(text) => {
                if let Some(field) = self.focused {
                    self.fields.get_mut(field).compose(text);
                    self.redraw();
                }
            }
            _ => {}
        }
        None
    }

    fn to_logical(&self, at: Point) -> Point {
        Point::new(at.x / self.scale, at.y / self.scale)
    }

    /// Later clickables lie on top of earlier ones.
    fn target_at(&self, at: Point) -> Option<Target> {
        self.clickables
            .iter()
            .rev()
            .find(|c| c.rect.contains(at))
            .map(|c| c.target)
    }

    fn type_text(&mut self, text: &str) -> Option<Action> {
        let field = self.focused?;
        self.fields.get_mut(field).insert(text);
        let action = self.apply(field);
        self.redraw();
        action
    }

    fn key_pressed(&mut self, key: u32, modifiers: Modifiers) -> Option<Action> {
        if key == key::ESCAPE {
            let action = self.recording.take().map(|_| Action::StopRecording);
            if action.is_some() {
                self.status = Status::default();
            } else if !std::mem::take(&mut self.language_list_open) {
                self.blur();
            }
            self.redraw();
            return action;
        }
        let field = self.focused?;
        let input = self.fields.get_mut(field);
        let select = modifiers.shift;
        let changed = match key {
            key::ENTER | key::TAB => {
                self.blur();
                false
            }
            key::A if modifiers.ctrl => {
                input.select_all();
                false
            }
            key::C | key::X if modifiers.ctrl => {
                let copied = input.selected().is_some_and(platform::copy_text);
                copied && key == key::X && input.delete_selection()
            }
            key::V if modifiers.ctrl => {
                let clipboard = platform::clipboard_text();
                input.insert(&clipboard);
                !clipboard.is_empty()
            }
            key::BACKSPACE => input.backspace(),
            key::DELETE => input.delete(),
            key::LEFT => {
                input.move_left(select);
                false
            }
            key::RIGHT => {
                input.move_right(select);
                false
            }
            key::HOME => {
                input.move_home(select);
                false
            }
            key::END => {
                input.move_end(select);
                false
            }
            _ => return None,
        };
        let action = if changed { self.apply(field) } else { None };
        self.redraw();
        action
    }

    /// Takes the content of a field over into the settings if it is valid.
    fn apply(&mut self, field: Field) -> Option<Action> {
        let text = self.fields.get(field).text();
        let translation = &mut self.settings.translation;
        let changed = match field {
            Field::Color => match config::parse_hex_color(text) {
                Some(color) => replace(
                    &mut self.settings.screenshot.annotation.stroke_color,
                    config::format_hex_color(color),
                ),
                None => false,
            },
            Field::BaseUrl => replace(&mut translation.base_url, text.into()),
            Field::Model => replace(&mut translation.model, text.into()),
            Field::Prompt => replace(&mut translation.prompt, text.into()),
            Field::Timeout => match text.trim().parse::<u32>() {
                Ok(seconds) => replace(&mut translation.timeout_seconds, seconds.clamp(5, 300)),
                Err(_) => false,
            },
            // Stored when the field loses the focus, not with every character.
            Field::ApiKey => false,
        };
        changed.then(|| {
            self.succeed("已自动保存");
            Action::Changed
        })
    }

    fn blur(&mut self) {
        self.store_api_key();
        self.focused = None;
    }

    fn store_api_key(&mut self) {
        let api_key = self.fields.api_key.text().trim();
        if self.focused != Some(Field::ApiKey) || api_key == self.stored_api_key {
            return;
        }
        if translate::save_api_key(api_key) {
            self.stored_api_key = api_key.into();
            self.succeed("API Key 已保存到 Windows 凭据管理器");
        } else {
            self.fail("API Key 保存失败");
        }
    }

    fn clicked(&mut self, at: Point) -> Option<Action> {
        let target = self.target_at(at);
        if !matches!(target, Some(Target::Field(field)) if self.focused == Some(field)) {
            self.blur();
        }
        let list_was_open = std::mem::take(&mut self.language_list_open);
        match target? {
            Target::Page(page) => {
                self.page = page;
                self.scroll = 0.0;
                self.status = Status::default();
                self.recording.take().map(|_| Action::StopRecording)
            }
            Target::Field(field) => {
                self.focused = Some(field);
                if let Some(input) = self
                    .clickables
                    .iter()
                    .find(|c| c.target == Target::Field(field))
                {
                    let below = Point::new(input.rect.x + 8.0, input.rect.bottom());
                    let at = Point::new(below.x * self.scale, below.y * self.scale);
                    self.window.set_ime_position(at);
                }
                None
            }
            Target::PickSaveDir => {
                let dir = platform::pick_folder(self.window.hwnd(), &self.save_dir)?;
                self.save_dir = dir.clone();
                self.settings.screenshot.save_dir = Some(dir);
                self.succeed("保存位置已更新");
                Some(Action::Changed)
            }
            Target::OpenSaveDir => {
                // It is only created with the first screenshot.
                let _ = std::fs::create_dir_all(&self.save_dir);
                self.open_dir(&self.save_dir.clone());
                None
            }
            Target::ToolbarItem(item) => {
                let hidden = &mut self.settings.screenshot.hidden_toolbar_items;
                let count = hidden.len();
                hidden.retain(|id| id != item.id());
                if hidden.len() == count {
                    hidden.push(item.id().into());
                }
                Some(Action::Changed)
            }
            Target::Swatch(color) => {
                self.fields.color.set_text(&config::format_hex_color(color));
                self.apply(Field::Color)
            }
            Target::StrokeWidth(width) => {
                let annotation = &mut self.settings.screenshot.annotation;
                replace(&mut annotation.stroke_width, width.clamp(1.0, 20.0))
                    .then_some(Action::Changed)
            }
            Target::MosaicBlock(block) => {
                let annotation = &mut self.settings.screenshot.annotation;
                replace(&mut annotation.mosaic_block, block.clamp(4, 64)).then_some(Action::Changed)
            }
            Target::FastMode => {
                self.settings.ocr.fast ^= true;
                self.find_model();
                Some(Action::Changed)
            }
            Target::DownloadModel => {
                if self.download.is_some() {
                    return None;
                }
                self.download = Some(0);
                self.succeed("正在下载标准模型…");
                Some(Action::DownloadModel)
            }
            Target::PickModelsDir => {
                let current = ocr::models_dir(self.settings.ocr.models_dir.as_deref());
                let dir = platform::pick_folder(self.window.hwnd(), &current)?;
                self.settings.ocr.models_dir = Some(dir);
                self.find_model();
                Some(Action::Changed)
            }
            Target::ResetModelsDir => {
                let changed = self.settings.ocr.models_dir.take().is_some();
                self.find_model();
                changed.then_some(Action::Changed)
            }
            Target::LanguageList => {
                self.language_list_open = !list_was_open;
                None
            }
            Target::Language(code) => {
                replace(&mut self.settings.translation.target_language, code.into())
                    .then_some(Action::Changed)
            }
            Target::PromptCard => {
                self.prompt_open ^= true;
                None
            }
            Target::TestTranslation => {
                if self.testing {
                    return None;
                }
                self.testing = true;
                self.succeed("正在测试连接…");
                Some(Action::TestTranslation {
                    config: self.settings.translation.clone(),
                    api_key: self.fields.api_key.text().into(),
                })
            }
            Target::Hotkey(shot) => {
                if self.recording == Some(shot) {
                    return Some(self.cancel_recording());
                }
                self.recording = Some(shot);
                self.succeed("请按下新的组合键 (Esc 取消)");
                Some(Action::StartRecording)
            }
            Target::CancelRecording => Some(self.cancel_recording()),
            Target::ResetHotkeys => {
                self.recording = None;
                self.settings.hotkeys = HotkeysConfig::default();
                self.succeed("已恢复默认快捷键");
                Some(Action::HotkeysChanged)
            }
            Target::Autostart => {
                let done = platform::set_autostart(self.autostart != Autostart::On);
                self.autostart = platform::autostart();
                match (done, self.autostart) {
                    (true, Autostart::On) => self.succeed("已开启开机自启动"),
                    (true, Autostart::Off) => self.succeed("已关闭开机自启动"),
                    _ => self.fail("开机启动设置失败"),
                }
                None
            }
            Target::OpenDataDir => {
                self.open_dir(&config::data_dir().unwrap_or_default());
                None
            }
            Target::OpenLogDir => {
                self.open_dir(&perf::log_dir().unwrap_or_default());
                None
            }
            Target::CheckForUpdate => {
                if self.checking {
                    return None;
                }
                self.checking = true;
                self.succeed("正在检查更新…");
                Some(Action::CheckForUpdate)
            }
            Target::OpenRelease => {
                let url = &self.release.as_ref()?.url;
                // The address comes from the network; do not start programs with it.
                if !url.starts_with("https://") || !platform::shell_open(url) {
                    self.fail("无法打开发布页面");
                }
                None
            }
        }
    }

    fn cancel_recording(&mut self) -> Action {
        self.recording = None;
        self.status = Status::default();
        Action::StopRecording
    }

    fn open_dir(&mut self, dir: &Path) {
        if !platform::shell_open(&dir.to_string_lossy()) {
            self.fail(format!("无法打开 {}", dir.display()));
        }
    }
}

/// Returns whether the value is a different one now.
fn replace<T: PartialEq>(slot: &mut T, value: T) -> bool {
    let changed = *slot != value;
    *slot = value;
    changed
}

/// Draws in logical pixels and collects what can be clicked.
struct Painter<'a> {
    list: DrawList,
    renderer: &'a Renderer,
    scale: f32,
    mouse: Point,
    clickables: Vec<Clickable>,
    /// Nothing outside of this reacts to the mouse.
    active: Rect,
    /// Where the next card goes.
    x: f32,
    y: f32,
    w: f32,
}

impl Painter<'_> {
    fn physical(&self, r: Rect) -> Rect {
        let s = self.scale;
        Rect::new(r.x * s, r.y * s, r.w * s, r.h * s)
    }

    fn fill(&mut self, rect: Rect, radius: f32, color: u32) {
        self.list
            .fill_rect(self.physical(rect), radius * self.scale, color);
    }

    fn stroke(&mut self, rect: Rect, radius: f32, width: f32, color: u32) {
        let s = self.scale;
        self.list
            .stroke_rect(self.physical(rect), radius * s, width * s, color);
    }

    fn text(&mut self, rect: Rect, text: &str, size: f32, color: u32, flags: u32) {
        self.list
            .text(self.physical(rect), text, size * self.scale, color, flags);
    }

    fn icon(&mut self, x: f32, y: f32, size: f32, icon: Icon, color: u32) {
        self.list
            .icon(self.physical(Rect::new(x, y, size, size)), icon, color);
    }

    fn is_hovered(&self, rect: Rect) -> bool {
        self.active.contains(self.mouse) && rect.contains(self.mouse)
    }

    fn clickable(&mut self, rect: Rect, target: Target) {
        let top = rect.y.max(self.active.y);
        let bottom = rect.bottom().min(self.active.bottom());
        if bottom > top {
            let rect = Rect::new(rect.x, top, rect.w, bottom - top);
            self.clickables.push(Clickable { target, rect });
        }
    }

    fn heading(&mut self, title: &str) {
        let rect = Rect::new(self.x, self.y, self.w, 24.0);
        self.text(
            rect,
            title,
            14.0,
            theme::PRIMARY_FG,
            text::BOLD | text::MIDDLE,
        );
        self.y += 30.0;
    }

    /// Draws the background and the texts of a card and moves on below it.
    fn card(&mut self, height: f32, title: &str, description: &str) -> Rect {
        let card = Rect::new(self.x, self.y, self.w, height);
        self.fill(card, 6.0, CARD_BG);
        self.stroke(card, 6.0, 1.0, CARD_BORDER);
        self.card_text(card, CARD_PADDING, title, description);
        self.y += height + CARD_GAP;
        card
    }

    fn card_text(&mut self, card: Rect, indent: f32, title: &str, description: &str) {
        let line = |y: f32, h: f32| {
            Rect::new(
                card.x + indent,
                card.y + y,
                card.w - indent - CARD_PADDING,
                h,
            )
        };
        self.text(
            line(12.0, 20.0),
            title,
            14.0,
            theme::PRIMARY_FG,
            text::MIDDLE,
        );
        let flags = text::MIDDLE | text::ELLIPSIS;
        self.text(
            line(34.0, 18.0),
            description,
            12.0,
            theme::SECONDARY_FG,
            flags,
        );
    }

    /// The outline of buttons and lists.
    fn control(&mut self, rect: Rect, background: u32, border: u32) {
        self.fill(rect, 5.0, background);
        self.stroke(rect, 5.0, 1.0, border);
    }

    fn button(&mut self, rect: Rect, label: &str, primary: bool, target: Target) {
        let hovered = self.is_hovered(rect);
        let color = if primary {
            self.fill(
                rect,
                5.0,
                if hovered {
                    theme::ACCENT_HOVER
                } else {
                    theme::ACCENT
                },
            );
            theme::WHITE
        } else {
            let background = if hovered {
                CONTROL_HOVERED
            } else {
                theme::WHITE
            };
            self.control(rect, background, CONTROL_BORDER);
            theme::PRIMARY_FG
        };
        self.text(rect, label, FONT, color, text::CENTER | text::MIDDLE);
        self.clickable(rect, target);
    }

    fn folder_button(&mut self, x: f32, y: f32, target: Target) {
        let rect = Rect::new(x, y, 34.0, CONTROL_HEIGHT);
        self.button(rect, "", false, target);
        self.icon(
            rect.x + 8.0,
            rect.y + 6.0,
            18.0,
            Icon::Folder,
            theme::PRIMARY_FG,
        );
    }

    fn toggle(&mut self, card: Rect, on: bool, target: Target) {
        let rect = Rect::new(card.right() - 58.0, card.y + 23.0, 42.0, 22.0);
        self.fill(rect, 11.0, if on { theme::ACCENT } else { TOGGLE_OFF });
        let x = if on {
            rect.right() - 19.0
        } else {
            rect.x + 3.0
        };
        let knob = self.physical(Rect::new(x, rect.y + 3.0, 16.0, 16.0));
        self.list.fill_ellipse(knob, theme::WHITE);
        self.clickable(rect, target);
    }

    /// A path that can be read but not edited.
    fn path(&mut self, rect: Rect, path: &str) {
        self.fill(rect, 4.0, PAGE_BG);
        let inner = Rect::new(rect.x + 8.0, rect.y, rect.w - 16.0, rect.h);
        let flags = text::MIDDLE | text::ELLIPSIS | text::MONO;
        self.text(inner, path, 12.0, theme::SECONDARY_FG, flags);
    }

    /// A value with buttons to change it by one step, and some common values.
    fn stepper(
        &mut self,
        card: Rect,
        value: u32,
        step: u32,
        presets: [u32; 4],
        target: impl Fn(u32) -> Target,
    ) {
        let (y, right) = (card.y + 19.0, card.right() - CARD_PADDING);
        let square = |from_right: f32, w: f32| Rect::new(right - from_right, y, w, CONTROL_HEIGHT);
        for (i, preset) in presets.into_iter().enumerate() {
            let rect = square(286.0 - i as f32 * 38.0, 34.0);
            self.button(rect, &preset.to_string(), value == preset, target(preset));
        }
        self.button(
            square(120.0, 30.0),
            "-",
            false,
            target(value.saturating_sub(step)),
        );
        let label = format!("{value} px");
        let flags = text::CENTER | text::MIDDLE;
        self.text(square(86.0, 52.0), &label, FONT, theme::PRIMARY_FG, flags);
        self.button(square(30.0, 30.0), "+", false, target(value + step));
    }

    fn field(&mut self, rect: Rect, field: Field, input: &TextField, focused: bool) {
        let s = self.scale;
        self.fill(rect, 5.0, theme::WHITE);
        if focused {
            self.stroke(rect, 5.0, 1.5, theme::ACCENT);
        } else {
            self.stroke(rect, 5.0, 1.0, CONTROL_BORDER);
        }
        self.list.push_clip(self.physical(rect.inset(2.0)), 3.0 * s);
        let left = rect.x + 10.0;
        let inner = Rect::new(left, rect.y, rect.w - 20.0, rect.h);
        let flags = text::MIDDLE | text::ELLIPSIS;
        let shown = input.display();
        let renderer = self.renderer;
        let width = |text: &str| renderer.text_width(text, FONT * s) / s;
        if focused && let Some((before, selected)) = input.display_selection() {
            let (from, to) = (width(&before), width(&selected));
            let mark = Rect::new(left + from, rect.y + 5.0, to - from, rect.h - 10.0);
            self.fill(mark, 2.0, SELECTED_TEXT);
        }
        if shown.is_empty() {
            self.text(inner, input.placeholder(), FONT, theme::DISABLED_FG, flags);
        } else {
            self.text(inner, &shown, FONT, theme::PRIMARY_FG, flags);
        }
        if focused {
            let x = (left + width(&input.display_before_cursor())).min(rect.right() - 6.0);
            let (top, bottom) = (rect.y + 6.0, rect.bottom() - 6.0);
            let (from, to) = (Point::new(x * s, top * s), Point::new(x * s, bottom * s));
            self.list.line(from, to, 1.5 * s, theme::PRIMARY_FG);
        }
        self.list.pop_clip();
        self.clickable(rect, Target::Field(field));
    }
}

/// Drawing
impl SettingsWindow {
    fn redraw(&mut self) {
        let (list, clickables, height) = self.draw();
        self.clickables = clickables;
        self.max_scroll = (height - self.body().h + 12.0).max(0.0);
        self.hovered = self.target_at(self.mouse);
        self.window.present(&list, false);
        if self.scroll > self.max_scroll {
            self.scroll = self.max_scroll;
            self.redraw();
        }
    }

    /// The logical size of the window.
    fn bounds(&self) -> Rect {
        let (w, h) = self.size;
        Rect::new(0.0, 0.0, w as f32 / self.scale, h as f32 / self.scale)
    }

    /// The part that scrolls.
    fn body(&self) -> Rect {
        let bounds = self.bounds();
        Rect::new(
            NAV_WIDTH,
            HEADER_HEIGHT,
            bounds.w - NAV_WIDTH,
            bounds.h - HEADER_HEIGHT,
        )
    }

    /// Returns the frame, what can be clicked in it, and the height of the page.
    fn draw(&self) -> (DrawList, Vec<Clickable>, f32) {
        let bounds = self.bounds();
        let body = self.body();
        let content_width = body.w - 2.0 * PAGE_PADDING;
        let mut p = Painter {
            list: DrawList::default(),
            renderer: &self.renderer,
            scale: self.scale,
            mouse: self.mouse,
            clickables: Vec::new(),
            active: bounds,
            x: body.x + PAGE_PADDING,
            y: 0.0,
            w: content_width.clamp(300.0, CONTENT_MAX_WIDTH),
        };
        p.fill(bounds, 0.0, PAGE_BG);
        self.draw_navigation(&mut p);
        self.draw_header(&mut p);

        p.active = body;
        p.list.push_clip(p.physical(body), 0.0);
        let top = body.y + 4.0 - self.scroll;
        p.y = top;
        match self.page {
            Page::Screenshot => self.draw_screenshot(&mut p),
            Page::Recognition => self.draw_recognition(&mut p),
            Page::Hotkeys => self.draw_hotkeys(&mut p),
            Page::General => self.draw_general(&mut p),
        }
        let height = p.y - top;
        if self.max_scroll > 1.0 {
            let track = body.h - 20.0;
            let thumb = (track * body.h / height).clamp(28.0, track);
            let y = body.y + 4.0 + self.scroll / self.max_scroll * (track - thumb);
            p.fill(Rect::new(bounds.w - 8.0, y, 4.0, thumb), 2.0, SCROLLBAR);
        }
        p.list.pop_clip();
        (p.list, p.clickables, height)
    }

    fn draw_navigation(&self, p: &mut Painter) {
        let height = self.bounds().h;
        p.fill(Rect::new(0.0, 0.0, NAV_WIDTH, height), 0.0, NAV_BG);
        p.fill(Rect::new(NAV_WIDTH, 0.0, 1.0, height), 0.0, CARD_BORDER);
        let title = Rect::new(20.0, 12.0, 130.0, 32.0);
        p.text(
            title,
            "Zshot",
            16.0,
            theme::PRIMARY_FG,
            text::BOLD | text::MIDDLE,
        );
        for (i, page) in Page::ALL.into_iter().enumerate() {
            let row = Rect::new(8.0, 56.0 + i as f32 * 40.0, NAV_WIDTH - 16.0, 34.0);
            let active = page == self.page;
            if active {
                p.fill(row, 6.0, NAV_ACTIVE);
                p.fill(Rect::new(row.x, row.y + 7.0, 3.0, 20.0), 1.5, theme::ACCENT);
            } else if p.is_hovered(row) {
                p.fill(row, 6.0, NAV_HOVERED);
            }
            let color = if active {
                theme::PRIMARY_FG
            } else {
                theme::SECONDARY_FG
            };
            p.icon(row.x + 12.0, row.y + 8.0, 18.0, page.icon(), color);
            let label = Rect::new(row.x + 38.0, row.y, row.w - 44.0, row.h);
            p.text(label, page.title(), FONT, color, text::MIDDLE);
            p.clickable(row, Target::Page(page));
        }
    }

    fn draw_header(&self, p: &mut Painter) {
        let title = Rect::new(p.x, 16.0, 260.0, 32.0);
        p.text(
            title,
            self.page.title(),
            20.0,
            theme::PRIMARY_FG,
            text::BOLD | text::MIDDLE,
        );
        if self.status.message.is_empty() {
            return;
        }
        let (icon, color, background) = if self.status.is_error {
            (Icon::Close, theme::DANGER, DANGER_WASH)
        } else {
            (Icon::Check, theme::ACCENT, ACCENT_WASH)
        };
        let width = (p.w - 240.0).clamp(140.0, 340.0);
        let pill = Rect::new(p.x + p.w - width, 20.0, width, 24.0);
        p.fill(pill, 12.0, background);
        p.icon(pill.x + 8.0, pill.y + 5.0, 14.0, icon, color);
        let label = Rect::new(pill.x + 26.0, pill.y, pill.w - 34.0, pill.h);
        p.text(
            label,
            &self.status.message,
            12.0,
            color,
            text::MIDDLE | text::ELLIPSIS,
        );
    }

    fn field(&self, p: &mut Painter, rect: Rect, field: Field) {
        p.field(
            rect,
            field,
            self.fields.get(field),
            self.focused == Some(field),
        );
    }

    fn draw_screenshot(&self, p: &mut Painter) {
        p.heading("保存");
        let card = p.card(98.0, "保存位置", "工具栏的保存按钮把 PNG 写到这里。");
        let row = Rect::new(
            card.x + CARD_PADDING,
            card.y + 58.0,
            card.w - 32.0,
            CONTROL_HEIGHT,
        );
        let path = Rect {
            w: row.w - 114.0,
            ..row
        };
        p.path(path, &self.save_dir.to_string_lossy());
        let change = Rect::new(path.right() + 8.0, row.y, 64.0, row.h);
        p.button(change, "更改", false, Target::PickSaveDir);
        p.folder_button(row.right() - 34.0, row.y, Target::OpenSaveDir);

        p.y += 8.0;
        p.heading("工具栏");
        const COLUMNS: usize = 4;
        let rows = Item::OVERLAY.len().div_ceil(COLUMNS) as f32;
        let description = "取消勾选的按钮不会出现在截图工具栏上。完成和取消始终显示。";
        let card = p.card(72.0 + rows * 32.0, "工具栏按钮", description);
        let column_width = (card.w - 32.0) / COLUMNS as f32;
        for (i, item) in Item::OVERLAY.into_iter().enumerate() {
            let x = card.x + CARD_PADDING + (i % COLUMNS) as f32 * column_width;
            let y = card.y + 60.0 + (i / COLUMNS) as f32 * 32.0;
            self.draw_toolbar_checkbox(p, Rect::new(x, y, column_width - 8.0, 26.0), item);
        }

        p.y += 8.0;
        p.heading("注释工具");
        let annotation = &self.settings.screenshot.annotation;
        let description = "新画笔、形状和文字标注的颜色，支持 8 色板或自定义 #RRGGBB。";
        let card = p.card(104.0, "默认颜色", description);
        for (i, color) in theme::SWATCHES.into_iter().enumerate() {
            let x = card.x + CARD_PADDING + i as f32 * 32.0;
            let circle = Rect::new(x, card.y + 60.0, 24.0, 24.0);
            p.list.fill_ellipse(p.physical(circle), color);
            let (width, ring) = if annotation.stroke_argb() == color {
                (2.5, theme::ACCENT)
            } else {
                (1.0, CONTROL_BORDER)
            };
            p.list
                .stroke_ellipse(p.physical(circle), width * p.scale, ring);
            p.clickable(circle.inset(-2.0), Target::Swatch(color));
        }
        let hex = Rect::new(card.right() - 136.0, card.y + 57.0, 120.0, CONTROL_HEIGHT);
        self.field(p, hex, Field::Color);

        let card = p.card(
            CARD_HEIGHT,
            "线条粗细",
            "画笔、形状和箭头的描边宽度 (1..20 px)。",
        );
        let width = annotation.clamped_stroke_width() as u32;
        p.stepper(card, width, 1, STROKE_PRESETS, |width| {
            Target::StrokeWidth(width as f32)
        });
        let card = p.card(
            CARD_HEIGHT,
            "马赛克大小",
            "马赛克涂抹的格子边长 (4..64 px)。",
        );
        let block = annotation.clamped_mosaic_block();
        p.stepper(card, block, 4, MOSAIC_PRESETS, Target::MosaicBlock);
    }

    fn draw_toolbar_checkbox(&self, p: &mut Painter, rect: Rect, item: Item) {
        let locked = item.always_visible();
        let square = Rect::new(rect.x, rect.y + 4.0, 18.0, 18.0);
        if item.is_visible(&self.settings.screenshot.hidden_toolbar_items) {
            p.fill(
                square,
                4.0,
                if locked { CHECK_LOCKED } else { theme::ACCENT },
            );
            p.icon(
                square.x + 2.0,
                square.y + 2.0,
                14.0,
                Icon::Check,
                theme::WHITE,
            );
        } else {
            p.fill(square, 4.0, theme::WHITE);
            p.stroke(square, 4.0, 1.0, CONTROL_BORDER);
        }
        let color = if locked {
            theme::DISABLED_FG
        } else {
            theme::PRIMARY_FG
        };
        let label = Rect::new(rect.x + 26.0, rect.y, rect.w - 26.0, rect.h);
        p.text(label, item.label(), FONT, color, text::MIDDLE);
        if !locked {
            p.clickable(rect, Target::ToolbarItem(item));
        }
    }

    fn draw_recognition(&self, p: &mut Painter) {
        p.heading("本地文字识别");
        let card = p.card(
            CARD_HEIGHT,
            "识别引擎",
            "本地 PP-OCRv6 离线识别，截图永不离开本机。",
        );
        let (color, label) = match self.model {
            Some(model) => (theme::SUCCESS, model.label()),
            None => (theme::DANGER, "模型缺失，识别不可用"),
        };
        let dot = Rect::new(card.right() - 178.0, card.y + 30.0, 8.0, 8.0);
        p.list.fill_ellipse(p.physical(dot), color);
        let label_rect = Rect::new(card.right() - 164.0, card.y + 22.0, 148.0, 24.0);
        p.text(
            label_rect,
            label,
            FONT,
            theme::SECONDARY_FG,
            text::RIGHT | text::MIDDLE,
        );

        if self.has_small_model {
            let description = "改用更小的模型，识别快约 3 倍。不支持日文，部分繁体字认不出。";
            let card = p.card(CARD_HEIGHT, "快速模式 (PP-OCRv6 Tiny)", description);
            p.toggle(card, self.settings.ocr.fast, Target::FastMode);
        } else {
            let description = "识别更准，支持日文和完整的繁体字。下载后离线使用。";
            let card = p.card(CARD_HEIGHT, "标准模型 (PP-OCRv6 Small)", description);
            let button = Rect::new(card.right() - 138.0, card.y + 19.0, 122.0, CONTROL_HEIGHT);
            let label = match self.download {
                Some(percent) => format!("下载中 {percent}%"),
                None => "下载 (31 MB)".into(),
            };
            p.button(button, &label, true, Target::DownloadModel);
        }

        let card = p.card(96.0, "OCR 模型目录", "留空则使用安装目录里的 models\\v6。");
        let row = Rect::new(
            card.x + CARD_PADDING,
            card.y + 56.0,
            card.w - 32.0,
            CONTROL_HEIGHT,
        );
        let path = match &self.settings.ocr.models_dir {
            Some(dir) => dir.to_string_lossy(),
            None => "自动 (models\\v6)".into(),
        };
        let path_rect = Rect {
            w: row.w - 144.0,
            ..row
        };
        p.path(path_rect, &path);
        let pick = Rect::new(path_rect.right() + 8.0, row.y, 76.0, row.h);
        p.button(pick, "选择目录", false, Target::PickModelsDir);
        let reset = Rect::new(row.right() - 52.0, row.y, 52.0, row.h);
        p.button(reset, "重置", false, Target::ResetModelsDir);

        p.y += 8.0;
        p.heading("翻译 (OpenAI 兼容接口)");
        let below = |card: Rect| {
            let (x, w) = (card.x + CARD_PADDING, card.w - 32.0);
            Rect::new(x, card.y + 58.0, w, CONTROL_HEIGHT)
        };
        let description = "支持裸域名、/v1 或完整 /chat/completions 地址，留空则翻译不可用。";
        let card = p.card(98.0, "Base URL", description);
        self.field(p, below(card), Field::BaseUrl);
        let description = "仅保存在 Windows 凭据管理器，不写入 settings.json。";
        let card = p.card(98.0, "API Key", description);
        self.field(p, below(card), Field::ApiKey);
        let card = p.card(98.0, "模型", "服务商提供的模型名称。");
        self.field(p, below(card), Field::Model);

        let card = p.card(CARD_HEIGHT, "目标语言", "翻译输出语言。");
        let language = Rect::new(card.right() - 226.0, card.y + 19.0, 210.0, CONTROL_HEIGHT);
        let code = self.settings.translation.target_language.trim();
        let label = LANGUAGES.iter().find(|l| l.0 == code).map_or(code, |l| l.1);
        let background = if p.is_hovered(language) {
            CONTROL_HOVERED
        } else {
            theme::WHITE
        };
        let border = if self.language_list_open {
            theme::ACCENT
        } else {
            CONTROL_BORDER
        };
        p.control(language, background, border);
        let inner = Rect::new(language.x + 10.0, language.y, language.w - 34.0, language.h);
        p.text(
            inner,
            label,
            FONT,
            theme::PRIMARY_FG,
            text::MIDDLE | text::ELLIPSIS,
        );
        let chevron = theme::SECONDARY_FG;
        p.icon(
            language.right() - 22.0,
            language.y + 8.0,
            14.0,
            Icon::Chevron,
            chevron,
        );
        p.clickable(language, Target::LanguageList);

        let card = p.card(CARD_HEIGHT, "超时", "秒，范围 5 到 300。");
        let timeout = Rect::new(card.right() - 136.0, card.y + 19.0, 120.0, CONTROL_HEIGHT);
        self.field(p, timeout, Field::Timeout);

        let height = if self.prompt_open { 108.0 } else { CARD_HEIGHT };
        let card = p.card(height, "System Prompt", "留空则使用内置的翻译提示词。");
        let custom = !self.settings.translation.prompt.trim().is_empty();
        let summary = Rect::new(card.right() - 110.0, card.y + 20.0, 72.0, 24.0);
        let label = if custom { "自定义" } else { "使用内置" };
        p.text(
            summary,
            label,
            FONT,
            theme::SECONDARY_FG,
            text::RIGHT | text::MIDDLE,
        );
        p.icon(
            card.right() - 30.0,
            card.y + 25.0,
            14.0,
            Icon::Chevron,
            chevron,
        );
        p.clickable(Rect { h: 64.0, ..card }, Target::PromptCard);
        if self.prompt_open {
            self.field(p, below(card).offset(0.0, 8.0), Field::Prompt);
        }

        let description = "用当前填写的配置翻译一句 Hello，验证地址、密钥与模型。";
        let card = p.card(CARD_HEIGHT, "测试连接", description);
        let test = Rect::new(card.right() - 108.0, card.y + 19.0, 92.0, CONTROL_HEIGHT);
        let label = if self.testing {
            "测试中…"
        } else {
            "测试连接"
        };
        p.button(test, label, true, Target::TestTranslation);
        // The pill in the header is too short for error messages.
        if self.status.is_error {
            let rect = Rect::new(p.x + 4.0, p.y + 4.0, p.w - 8.0, 36.0);
            p.text(rect, &self.status.message, 12.0, theme::DANGER, text::WRAP);
            p.y += 40.0;
        }

        if self.language_list_open {
            self.draw_language_list(p, language);
        }
    }

    fn draw_language_list(&self, p: &mut Painter, anchor: Rect) {
        let height = LANGUAGES.len() as f32 * 32.0 + 8.0;
        let below = anchor.bottom() + 4.0;
        let above = anchor.y - 4.0 - height;
        let body = self.body();
        let y = if below + height > body.bottom() && above >= body.y {
            above
        } else {
            below
        };
        let list = Rect::new(anchor.x, y, anchor.w, height);
        let s = p.scale;
        p.list
            .shadow(p.physical(list), 6.0 * s, 10.0 * s, 4.0 * s, 0x2400_0000);
        p.fill(list, 6.0, theme::WHITE);
        p.stroke(list, 6.0, 1.0, CONTROL_BORDER);
        for (i, (code, label)) in LANGUAGES.into_iter().enumerate() {
            let row = Rect::new(
                list.x + 4.0,
                list.y + 4.0 + i as f32 * 32.0,
                list.w - 8.0,
                32.0,
            );
            let selected = self.settings.translation.target_language == code;
            if selected {
                p.fill(row, 4.0, ACCENT_WASH);
            } else if p.is_hovered(row) {
                p.fill(row, 4.0, CONTROL_HOVERED);
            }
            let color = if selected {
                theme::ACCENT
            } else {
                theme::PRIMARY_FG
            };
            let inner = Rect::new(row.x + 8.0, row.y, row.w - 16.0, row.h);
            p.text(inner, label, FONT, color, text::MIDDLE);
            p.clickable(row, Target::Language(code));
        }
    }

    fn draw_hotkeys(&self, p: &mut Painter) {
        for shot in HOTKEYS {
            let (icon, description) = match shot {
                Shot::Region => (Icon::Screenshot, "冻结屏幕后框选区域，进入标注工具栏。"),
                Shot::CopyOnly => (Icon::Copy, "框选后直接复制到剪贴板，不写文件。"),
                Shot::Fullscreen => (Icon::Monitor, "抓取当前显示器并保存 PNG。"),
            };
            let card = p.card(CARD_HEIGHT, "", "");
            p.icon(
                card.x + CARD_PADDING,
                card.y + 24.0,
                20.0,
                icon,
                theme::SECONDARY_FG,
            );
            let text_area = Rect {
                w: card.w - 226.0,
                ..card
            };
            p.card_text(text_area, 48.0, hotkey_title(shot), description);

            let recording = self.recording == Some(shot);
            let cancel = Rect::new(card.right() - 72.0, card.y + 19.0, 56.0, CONTROL_HEIGHT);
            let right = if recording {
                cancel.x - 8.0
            } else {
                card.right() - CARD_PADDING
            };
            let field = Rect::new(right - 176.0, cancel.y, 176.0, CONTROL_HEIGHT);
            let stored = hotkey_text(&self.settings.hotkeys, shot).parse::<Hotkey>();
            if recording {
                p.button(cancel, "取消", false, Target::CancelRecording);
                p.fill(field, 5.0, ACCENT_WASH);
                p.stroke(field, 5.0, 1.5, theme::ACCENT);
                let flags = text::CENTER | text::MIDDLE;
                p.text(field, "请按键… (Esc 取消)", FONT, theme::ACCENT, flags);
                p.clickable(field, Target::Hotkey(shot));
            } else {
                let label = stored.map_or("未设置".into(), |hotkey| hotkey.to_string());
                p.button(field, &label, false, Target::Hotkey(shot));
            }
        }

        p.y += 8.0;
        let card = p.card(
            64.0,
            "恢复默认快捷键",
            "重置为 Ctrl+Alt+A / Ctrl+Alt+W / PrtSc。",
        );
        let reset = Rect::new(card.right() - 108.0, card.y + 17.0, 92.0, CONTROL_HEIGHT);
        p.button(reset, "恢复默认", false, Target::ResetHotkeys);

        p.y += 8.0;
        p.icon(p.x, p.y + 2.0, 14.0, Icon::Info, theme::SECONDARY_FG);
        let hint =
            "点击右侧方框后按下组合键；按 Esc 或再次点击取消。托盘图标左键可直接触发区域截图。";
        let rect = Rect::new(p.x + 20.0, p.y, p.w - 20.0, 36.0);
        p.text(rect, hint, 12.0, theme::SECONDARY_FG, text::WRAP);
        p.y += 44.0;
    }

    fn draw_general(&self, p: &mut Painter) {
        p.heading("启动");
        let description = match self.autostart {
            Autostart::Blocked => "已在任务管理器或系统设置里被禁用，打开开关即可恢复。",
            _ => "写入当前用户的 Run 注册表项，不需要管理员权限。",
        };
        let card = p.card(CARD_HEIGHT, "开机时启动", description);
        p.toggle(card, self.autostart == Autostart::On, Target::Autostart);

        p.y += 8.0;
        p.heading("维护");
        for (title, dir, target) in [
            ("数据目录", config::data_dir(), Target::OpenDataDir),
            ("日志目录", perf::log_dir(), Target::OpenLogDir),
        ] {
            let path = dir.unwrap_or_default();
            let card = p.card(CARD_HEIGHT, title, &path.to_string_lossy());
            p.folder_button(card.right() - 50.0, card.y + 19.0, target);
        }

        p.y += 8.0;
        p.heading("关于");
        let description = "轻量截图、贴图、本地文字识别与 AI 翻译工具。";
        let card = p.card(72.0, "Zshot", description);
        let version = Rect::new(card.right() - 246.0, card.y + 21.0, 100.0, CONTROL_HEIGHT);
        let label = format!("v{}", update::VERSION);
        p.text(
            version,
            &label,
            FONT,
            theme::SECONDARY_FG,
            text::RIGHT | text::MIDDLE,
        );
        let button = Rect::new(card.right() - 138.0, version.y, 122.0, CONTROL_HEIGHT);
        match &self.release {
            Some(release) => {
                let label = format!("下载 v{}", release.version());
                p.button(button, &label, true, Target::OpenRelease);
            }
            None => {
                let label = if self.checking {
                    "检查中…"
                } else {
                    "检查更新"
                };
                p.button(button, label, false, Target::CheckForUpdate);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Error;
    use crate::hotkey::{MOD_ALT, MOD_CTRL, MOD_SHIFT};
    use crate::render::WindowKind;

    fn open() -> SettingsWindow {
        SettingsWindow::open(Renderer::new(0).unwrap(), Settings::default()).unwrap()
    }

    impl SettingsWindow {
        fn send(&mut self, input: Input) -> Option<Action> {
            self.handle(Event {
                window: self.window.id(),
                kind: WindowKind::Settings,
                input,
            })
        }

        #[track_caller]
        fn click(&mut self, target: Target) -> Option<Action> {
            // Scroll until the target can be clicked.
            for _ in 0..50 {
                if self.clickables.iter().any(|c| c.target == target) {
                    break;
                }
                let at = Point::default();
                self.send(Input::Wheel { at, notches: -1.0 });
            }
            let hit = self
                .clickables
                .iter()
                .find(|c| c.target == target)
                .expect("target is shown");
            let at = hit.rect.center();
            self.send(Input::MouseDown {
                at: Point::new(at.x * self.scale, at.y * self.scale),
                button: Button::Left,
                modifiers: Modifiers::default(),
            })
        }

        fn key(&mut self, key: u32) -> Option<Action> {
            let modifiers = Modifiers::default();
            self.send(Input::KeyDown { key, modifiers })
        }

        fn type_keys(&mut self, text: &str) {
            for char in text.chars() {
                let modifiers = Modifiers::default();
                self.send(Input::Char { char, modifiers });
            }
        }
    }

    #[test]
    fn window_fits_on_the_screen() {
        assert_eq!(window_size(WINDOW_SIZE, 1.0, (1920, 1080)), (920, 660));
        assert_eq!(window_size(WINDOW_SIZE, 1.5, (3840, 2160)), (1380, 990));
        assert_eq!(window_size(WINDOW_SIZE, 2.0, (1280, 720)), (1240, 640));
    }

    #[test]
    fn clicks_change_the_settings() {
        let mut w = open();
        assert_eq!(
            w.click(Target::Swatch(theme::SWATCHES[4])),
            Some(Action::Changed)
        );
        assert_eq!(w.settings.screenshot.annotation.stroke_color, "#3B82F6");
        assert_eq!(
            w.click(Target::ToolbarItem(Item::Ocr)),
            Some(Action::Changed)
        );
        assert_eq!(w.settings.screenshot.hidden_toolbar_items, ["ocr"]);
        w.click(Target::ToolbarItem(Item::Ocr));
        assert!(w.settings.screenshot.hidden_toolbar_items.is_empty());
        assert!(
            w.clickables
                .iter()
                .all(|c| c.target != Target::ToolbarItem(Item::Complete))
        );
        w.click(Target::StrokeWidth(8.0));
        assert_eq!(w.click(Target::StrokeWidth(9.0)), Some(Action::Changed));
        assert_eq!(w.settings.screenshot.annotation.stroke_width, 9.0);
        assert_eq!(w.click(Target::MosaicBlock(20)), Some(Action::Changed));
        assert_eq!(w.settings.screenshot.annotation.mosaic_block, 20);
    }

    #[test]
    fn typing_changes_the_translation_settings() {
        let mut w = open();
        w.settings.ocr.models_dir =
            Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../models/v6"));
        w.find_model();
        w.click(Target::Page(Page::Recognition));
        assert_eq!(w.click(Target::FastMode), Some(Action::Changed));
        assert!(w.settings.ocr.fast);
        w.click(Target::Field(Field::BaseUrl));
        w.type_keys("https://x");
        assert_eq!(w.settings.translation.base_url, "https://x");
        assert_eq!(w.send(Input::ImeCommit("中".into())), Some(Action::Changed));
        assert_eq!(w.key(key::BACKSPACE), Some(Action::Changed));
        assert_eq!(w.settings.translation.base_url, "https://x");

        w.click(Target::Field(Field::Timeout));
        w.key(key::BACKSPACE);
        w.type_keys("x5");
        assert_eq!(w.fields.timeout.text(), "35");
        assert_eq!(w.settings.translation.timeout_seconds, 35);

        w.click(Target::LanguageList);
        assert_eq!(w.click(Target::Language("en")), Some(Action::Changed));
        assert_eq!(w.settings.translation.target_language, "en");
        assert!(!w.language_list_open);
        w.click(Target::PromptCard);
        w.click(Target::Field(Field::Prompt));
        w.type_keys("terse");
        assert_eq!(w.settings.translation.prompt, "terse");
        w.key(key::ESCAPE);
        assert_eq!(w.focused, None);
    }

    #[test]
    fn hotkeys_are_recorded_and_checked() {
        let mut w = open();
        w.click(Target::Page(Page::Hotkeys));
        assert_eq!(
            w.click(Target::Hotkey(Shot::Region)),
            Some(Action::StartRecording)
        );
        let taken = Hotkey::new(MOD_CTRL | MOD_ALT, b'W'.into());
        assert_eq!(w.hotkey_recorded(Some(taken)), Action::StopRecording);
        assert!(w.status.is_error && w.status.message.contains("仅复制"));

        w.click(Target::Hotkey(Shot::Region));
        let free = Hotkey::new(MOD_CTRL | MOD_SHIFT, b'S'.into());
        assert_eq!(w.hotkey_recorded(Some(free)), Action::HotkeysChanged);
        assert_eq!(w.settings.hotkeys.region, "Ctrl+Shift+S");

        w.click(Target::Hotkey(Shot::Fullscreen));
        assert_eq!(w.key(key::ESCAPE), Some(Action::StopRecording));
        w.click(Target::Hotkey(Shot::Fullscreen));
        assert_eq!(w.hotkey_recorded(None), Action::StopRecording);
        assert_eq!(w.settings.hotkeys.fullscreen, "PrtSc");
        assert_eq!(w.click(Target::ResetHotkeys), Some(Action::HotkeysChanged));
        assert_eq!(w.settings, Settings::default());
    }

    #[test]
    fn missing_model_can_be_downloaded() {
        let mut w = open();
        w.click(Target::Page(Page::Recognition));
        assert_eq!(w.click(Target::DownloadModel), Some(Action::DownloadModel));
        w.model_progress(43);
        assert_eq!(w.click(Target::DownloadModel), None);
        w.model_downloaded(Err(Error::new("no network")));
        assert!(w.status.is_error);
        assert_eq!(w.click(Target::DownloadModel), Some(Action::DownloadModel));

        w.settings.ocr.models_dir =
            Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../models/v6"));
        w.model_downloaded(Ok(()));
        assert_eq!(w.model, Some(Model::Small));
        assert!(w.clickables.iter().any(|c| c.target == Target::FastMode));
    }

    #[test]
    fn another_device_can_take_over() {
        let mut w = open();
        w.click(Target::Page(Page::Recognition));
        w.click(Target::Field(Field::Model));
        let old = w.window.id();
        assert!(w.replace_device(Renderer::new(0).unwrap()));
        assert_ne!(w.window.id(), old);
        w.type_keys("x");
        assert!(w.settings.translation.model.ends_with('x'));
    }

    #[test]
    fn background_work_is_requested_once_and_reported() {
        let mut w = open();
        w.click(Target::Page(Page::General));
        assert_eq!(
            w.click(Target::CheckForUpdate),
            Some(Action::CheckForUpdate)
        );
        assert_eq!(w.click(Target::CheckForUpdate), None);
        let release = Release {
            tag: "v99.0.0".into(),
            url: "file:///C:/Windows/System32/calc.exe".into(),
        };
        w.update_checked(Ok(release));
        assert!(w.status.message.contains("v99.0.0"));
        w.click(Target::OpenRelease);
        assert!(w.status.is_error, "only web pages are opened");

        w.click(Target::Page(Page::Recognition));
        assert!(matches!(
            w.click(Target::TestTranslation),
            Some(Action::TestTranslation { .. })
        ));
        assert_eq!(w.click(Target::TestTranslation), None);
        w.translation_tested(Err(Error::new("no network")));
        assert!(w.status.message.contains("no network"));
        assert_eq!(w.send(Input::Close), Some(Action::Close));
    }

    #[test]
    fn scrolled_cards_cannot_be_clicked_through_the_header() {
        let mut w = open();
        w.click(Target::Page(Page::Recognition));
        let at = Point::default();
        w.send(Input::Wheel { at, notches: -3.0 });
        assert!(w.scroll > 0.0);
        let body = w.body();
        for clickable in &w.clickables {
            if !matches!(clickable.target, Target::Page(_)) {
                assert!(
                    clickable.rect.y >= body.y && clickable.rect.bottom() <= body.bottom() + 0.01
                );
            }
        }
    }
}
