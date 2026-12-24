//! `settings.json` in `%LOCALAPPDATA%\Zshot`. The API key is deliberately absent: it lives in
//! the Windows credential vault, see `translate::load_api_key`.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

pub const DEFAULT_STROKE_ARGB: u32 = 0xFFFA_3C3C;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub ocr: OcrConfig,
    pub translation: TranslationConfig,
    pub screenshot: ScreenshotConfig,
    pub hotkeys: HotkeysConfig,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct OcrConfig {
    /// Overrides the default `<exe dir>\models\v6`.
    pub models_dir: Option<PathBuf>,
    /// Use the tiny model: about three times faster, no Japanese.
    pub fast: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TranslationConfig {
    pub base_url: String,
    pub model: String,
    pub target_language: String,
    pub prompt: String,
    pub timeout_seconds: u32,
}

impl Default for TranslationConfig {
    fn default() -> Self {
        Self {
            base_url: String::new(),
            model: "gpt-4o-mini".into(),
            target_language: "zh-CN".into(),
            prompt: String::new(),
            timeout_seconds: 30,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ScreenshotConfig {
    /// Toolbar ids the user turned off.
    pub hidden_toolbar_items: Vec<String>,
    /// Where screenshots are saved; `None` means `<Pictures>\Zshot`.
    pub save_dir: Option<PathBuf>,
    pub annotation: AnnotationConfig,
}

/// Defaults for new annotations. The colour stays a hex string so the file is hand-editable.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AnnotationConfig {
    pub stroke_width: f32,
    pub stroke_color: String,
    pub mosaic_block: u32,
}

impl Default for AnnotationConfig {
    fn default() -> Self {
        Self {
            stroke_width: 4.0,
            stroke_color: format_hex_color(DEFAULT_STROKE_ARGB),
            mosaic_block: 16,
        }
    }
}

impl AnnotationConfig {
    pub fn stroke_argb(&self) -> u32 {
        parse_hex_color(&self.stroke_color).unwrap_or(DEFAULT_STROKE_ARGB)
    }

    pub fn clamped_stroke_width(&self) -> f32 {
        self.stroke_width.clamp(1.0, 20.0)
    }

    pub fn clamped_mosaic_block(&self) -> u32 {
        self.mosaic_block.clamp(4, 64)
    }
}

/// Stored the way the settings window shows them, for example `"Ctrl+Alt+A"`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct HotkeysConfig {
    pub region: String,
    pub copy_only: String,
    pub fullscreen: String,
}

impl Default for HotkeysConfig {
    fn default() -> Self {
        Self {
            region: "Ctrl+Alt+A".into(),
            copy_only: "Ctrl+Alt+W".into(),
            fullscreen: "PrtSc".into(),
        }
    }
}

impl Settings {
    /// Missing or broken settings fall back to the defaults: the hotkeys must keep working.
    pub fn load() -> Self {
        data_dir()
            .and_then(|dir| Ok(fs::read_to_string(dir.join("settings.json"))?))
            .map(|text| Self::parse(&text))
            .unwrap_or_default()
    }

    /// Creates `%LOCALAPPDATA%\Zshot` on demand and replaces the file atomically.
    pub fn save(&self) -> Result<()> {
        self.save_in(&data_dir()?)
    }

    fn save_in(&self, dir: &Path) -> Result<()> {
        let write = || -> std::io::Result<()> {
            let json = serde_json::to_string_pretty(self)?;
            write_atomic(&dir.join("settings.json"), json.as_bytes())
        };
        write().map_err(|e| Error::new(format!("failed to write settings.json: {e}")))
    }

    fn parse(text: &str) -> Self {
        serde_json::from_str(text).unwrap_or_default()
    }

    /// The configured save folder, or `<pictures>\Zshot`.
    pub fn save_dir(&self, pictures: &Path) -> PathBuf {
        match &self.screenshot.save_dir {
            Some(dir) if !dir.as_os_str().is_empty() => dir.clone(),
            _ => pictures.join("Zshot"),
        }
    }
}

/// Parses `#RRGGBB` (opaque) or `#AARRGGBB`; the `#` is optional.
pub fn parse_hex_color(text: &str) -> Option<u32> {
    let text = text.trim();
    let hex = text.strip_prefix('#').unwrap_or(text);
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(hex, 16).ok()?;
    match hex.len() {
        6 => Some(0xFF00_0000 | value),
        8 => Some(value),
        _ => None,
    }
}

/// The inverse of [`parse_hex_color`]; alpha is only written when it is not opaque.
pub fn format_hex_color(argb: u32) -> String {
    if argb >> 24 == 0xFF {
        format!("#{:06X}", argb & 0xFF_FFFF)
    } else {
        format!("#{argb:08X}")
    }
}

/// `%LOCALAPPDATA%\Zshot`.
pub fn data_dir() -> Result<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(|base| Path::new(&base).join("Zshot"))
        .ok_or_else(|| Error::new("LOCALAPPDATA is not set"))
}

/// Writes through a temporary sibling so that a crash cannot leave half a file behind.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, bytes)?;
    fs::rename(&tmp, path)
}

/// `<dir>\<stem>.png`, or the first free `<stem>_2.png`, `<stem>_3.png`, ...
pub fn unique_png_path(dir: &Path, stem: &str) -> PathBuf {
    let first = dir.join(format!("{stem}.png"));
    if !first.exists() {
        return first;
    }
    (2..100_000)
        .map(|n| dir.join(format!("{stem}_{n}.png")))
        .find(|path| !path.exists())
        .unwrap_or(first)
}

/// A fresh directory for one test, removed when the guard is dropped.
#[cfg(test)]
pub struct TestDir(pub PathBuf);

#[cfg(test)]
impl TestDir {
    pub fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("zshot-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

#[cfg(test)]
impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_or_broken_files_fall_back_to_defaults() {
        for text in ["", "not json", "{", "[]"] {
            assert_eq!(Settings::parse(text), Settings::default(), "{text:?}");
        }
        let defaults = Settings::default();
        assert_eq!(defaults.translation.model, "gpt-4o-mini");
        assert_eq!(defaults.translation.target_language, "zh-CN");
        assert_eq!(defaults.translation.timeout_seconds, 30);
        assert_eq!(defaults.hotkeys.region, "Ctrl+Alt+A");
        assert_eq!(defaults.screenshot.annotation.stroke_color, "#FA3C3C");
    }

    #[test]
    fn absent_fields_keep_defaults_and_keys_are_camel_case() {
        let partial =
            Settings::parse(r#"{"translation":{"baseUrl":"https://api.example.com/v1"}}"#);
        assert_eq!(partial.translation.base_url, "https://api.example.com/v1");
        assert_eq!(partial.translation.model, "gpt-4o-mini");

        let full = Settings::parse(
            r#"{
                "ocr": {"modelsDir": "D:/models/v6", "fast": true},
                "screenshot": {"hiddenToolbarItems": ["text", "redo"], "saveDir": "D:/Shots"},
                "translation": {
                    "baseUrl": "https://x/v1", "model": "qwen-plus", "targetLanguage": "en",
                    "prompt": "be terse", "timeoutSeconds": 5
                },
                "hotkeys": {"region": "Ctrl+Shift+A", "copyOnly": "Ctrl+Shift+W", "fullscreen": "F12"}
            }"#,
        );
        assert_eq!(
            full.ocr.models_dir.as_deref(),
            Some(Path::new("D:/models/v6"))
        );
        assert!(full.ocr.fast);
        assert_eq!(full.screenshot.hidden_toolbar_items, ["text", "redo"]);
        assert_eq!(
            full.screenshot.save_dir.as_deref(),
            Some(Path::new("D:/Shots"))
        );
        assert_eq!(full.translation.model, "qwen-plus");
        assert_eq!(full.translation.target_language, "en");
        assert_eq!(full.translation.prompt, "be terse");
        assert_eq!(full.translation.timeout_seconds, 5);
        assert_eq!(full.hotkeys.region, "Ctrl+Shift+A");
        assert_eq!(full.hotkeys.copy_only, "Ctrl+Shift+W");
        assert_eq!(full.hotkeys.fullscreen, "F12");
    }

    #[test]
    fn what_is_saved_is_what_is_read_back() {
        let mut before = Settings::default();
        before.translation.base_url = "https://x/v1".into();
        before.screenshot.hidden_toolbar_items = vec!["text".into()];
        before.ocr.models_dir = Some("D:/models/v6".into());
        before.ocr.fast = true;
        before.hotkeys.region = "Alt+Q".into();

        let dir = TestDir::new("settings");
        before.save_in(&dir.0).unwrap();
        let json = fs::read_to_string(dir.0.join("settings.json")).unwrap();
        assert_eq!(Settings::parse(&json), before);
        assert_eq!(
            fs::read_dir(&dir.0).unwrap().count(),
            1,
            "no temporary file is left"
        );
    }

    #[test]
    fn hex_colors_and_clamping() {
        assert_eq!(parse_hex_color("#FA3C3C"), Some(0xFFFA_3C3C));
        assert_eq!(parse_hex_color("fa3c3c"), Some(0xFFFA_3C3C));
        assert_eq!(parse_hex_color("#80FA3C3C"), Some(0x80FA_3C3C));
        for bad in ["red", "#12345", "+12345", ""] {
            assert_eq!(parse_hex_color(bad), None, "{bad:?}");
        }
        assert_eq!(format_hex_color(0xFFFA_3C3C), "#FA3C3C");
        assert_eq!(format_hex_color(0x80FA_3C3C), "#80FA3C3C");

        let extreme = AnnotationConfig {
            stroke_width: 999.0,
            stroke_color: String::new(),
            mosaic_block: 0,
        };
        assert_eq!(extreme.clamped_stroke_width(), 20.0);
        assert_eq!(extreme.clamped_mosaic_block(), 4);
        assert_eq!(extreme.stroke_argb(), DEFAULT_STROKE_ARGB);
    }

    #[test]
    fn png_names_do_not_collide() {
        let dir = TestDir::new("names");
        for name in ["shot.png", "shot_2.png", "shot_3.png"] {
            let path = unique_png_path(&dir.0, "shot");
            assert_eq!(path, dir.0.join(name));
            fs::write(path, "").unwrap();
        }
    }
}
