//! Offline text recognition with PP-OCRv6.

mod detect;
mod download;
mod reading_order;
mod recognize;
mod resize;
mod runtime;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::error::{Error, Result};
use crate::image::Image;
use detect::TextMap;
pub use download::download_small;
use reading_order::Block;
use recognize::Dictionary;
use runtime::{Runtime, Session};

/// The models take over 100 MB while loaded and are dropped again after this long.
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);

/// A pair of models and the dictionary they were trained with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Model {
    /// Downloaded on request, see [`download_small`].
    Small,
    /// Part of the packages. About three times faster, but without Japanese.
    Tiny,
}

impl Model {
    pub fn label(self) -> &'static str {
        match self {
            Self::Small => "PP-OCRv6 Small",
            Self::Tiny => "PP-OCRv6 Tiny",
        }
    }

    /// Detection model, recognition model, dictionary.
    fn files(self) -> [&'static str; 3] {
        match self {
            Self::Small => [
                "PP-OCRv6_det_small.onnx",
                "PP-OCRv6_rec_small.onnx",
                "ppocrv6_dict.txt",
            ],
            Self::Tiny => [
                "PP-OCRv6_det_tiny.onnx",
                "PP-OCRv6_rec_tiny.onnx",
                "ppocrv6_tiny_dict.txt",
            ],
        }
    }

    fn missing_file(self, dir: &Path) -> Option<PathBuf> {
        self.files()
            .map(|file| dir.join(file))
            .into_iter()
            .find(|file| !file.exists())
    }

    pub fn is_in(self, dir: &Path) -> bool {
        self.missing_file(dir).is_none()
    }

    /// The model that was asked for, or the other one if only that is there.
    fn pick(fast: bool, dir: &Path) -> Self {
        let (wanted, other) = if fast {
            (Self::Tiny, Self::Small)
        } else {
            (Self::Small, Self::Tiny)
        };
        if !wanted.is_in(dir) && other.is_in(dir) {
            other
        } else {
            wanted
        }
    }

    /// The model that would be used, or `None` if there is none.
    pub fn available(fast: bool, dir: &Path) -> Option<Self> {
        Some(Self::pick(fast, dir)).filter(|model| model.is_in(dir))
    }

    /// The big model gets no faster with larger batches, only hungrier.
    fn batch_size(self) -> usize {
        match self {
            Self::Small => 4,
            Self::Tiny => 16,
        }
    }
}

/// The configured model folder, or `models\v6` next to the program.
pub fn models_dir(configured: Option<&Path>) -> PathBuf {
    match configured {
        Some(dir) if !dir.as_os_str().is_empty() => dir.to_path_buf(),
        _ => exe_dir().join("models").join("v6"),
    }
}

fn exe_dir() -> PathBuf {
    let exe = std::env::current_exe().unwrap_or_default();
    exe.parent().map(Path::to_path_buf).unwrap_or_default()
}

struct Loaded {
    model: Model,
    dir: PathBuf,
    detector: Session,
    recognizer: Session,
    dictionary: Dictionary,
}

impl Loaded {
    fn open(model: Model, dir: &Path, dll: &Path) -> Result<Self> {
        if let Some(file) = model.missing_file(dir) {
            return Err(Error::new(format!("缺少 OCR 模型文件：{}", file.display())));
        }
        let [detector, recognizer, dictionary] = model.files().map(|file| dir.join(file));
        let runtime = Runtime::load(dll)?;
        Ok(Self {
            model,
            dir: dir.to_path_buf(),
            detector: Session::open(&runtime, &detector)?,
            recognizer: Session::open(&runtime, &recognizer)?,
            dictionary: Dictionary::parse(&std::fs::read_to_string(dictionary)?),
        })
    }

    fn recognize(&self, image: &Image) -> Result<String> {
        let mut map = Vec::new();
        let (height, width) = self.detector.run_map(&detect::prepare(image), &mut map)?;
        let map = TextMap {
            data: &map[..height * width],
            width,
            height,
        };
        let mut quads = map.boxes(image.width, image.height);
        quads.sort_by(|a, b| recognize::aspect(a).total_cmp(&recognize::aspect(b)));

        let mut blocks = Vec::with_capacity(quads.len());
        for batch in quads.chunks(self.model.batch_size()) {
            let lines = self
                .recognizer
                .run_argmax(&recognize::prepare(image, batch))?;
            for (quad, classes) in batch.iter().zip(lines) {
                let ys = quad.map(|p| p.y);
                let top = ys.into_iter().fold(f32::INFINITY, f32::min);
                let bottom = ys.into_iter().fold(f32::NEG_INFINITY, f32::max);
                blocks.push(Block {
                    text: self.dictionary.decode(&classes),
                    center_x: quad.iter().map(|p| p.x).sum::<f32>() / 4.0,
                    center_y: ys.iter().sum::<f32>() / 4.0,
                    height: bottom - top,
                });
            }
        }
        blocks.retain(|block| !block.text.trim().is_empty());
        Ok(reading_order::to_plain_text(blocks))
    }
}

/// Loads the models on first use and forgets them when they are idle.
pub struct Engine {
    dll: PathBuf,
    loaded: Option<Loaded>,
    last_used: Instant,
}

impl Default for Engine {
    fn default() -> Self {
        Self::with_dll(exe_dir().join("onnxruntime.dll"))
    }
}

impl Engine {
    pub fn with_dll(dll: PathBuf) -> Self {
        Self {
            dll,
            loaded: None,
            last_used: Instant::now(),
        }
    }

    /// Takes from tens of milliseconds up to a second.
    pub fn recognize(&mut self, image: &Image, dir: &Path, fast: bool) -> Result<String> {
        if image.pixels().len() != image.width as usize * image.height as usize
            || image.bgra.is_empty()
        {
            return Err(Error::new("无效的截图区域"));
        }
        let model = Model::pick(fast, dir);
        // Free the old models before loading others.
        self.loaded
            .take_if(|loaded| loaded.model != model || loaded.dir != dir);
        let loaded = match &mut self.loaded {
            Some(loaded) => loaded,
            none => none.insert(Loaded::open(model, dir, &self.dll)?),
        };
        let text = loaded.recognize(image);
        self.last_used = Instant::now();
        text
    }

    /// How long until the models should be dropped; `None` if none are loaded.
    pub fn idle_time_left(&self) -> Option<Duration> {
        self.loaded
            .as_ref()
            .map(|_| IDLE_TIMEOUT.saturating_sub(self.last_used.elapsed()))
    }

    pub fn unload(&mut self) {
        self.loaded = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::TestDir;

    fn workspace() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    /// 5 x 7 pixel letters, one byte per row.
    const FONT: [(char, [u8; 7]); 13] = [
        ('A', [14, 17, 17, 31, 17, 17, 17]),
        ('E', [31, 16, 16, 30, 16, 16, 31]),
        ('F', [31, 16, 16, 30, 16, 16, 16]),
        ('I', [14, 4, 4, 4, 4, 4, 14]),
        ('S', [15, 16, 16, 14, 1, 1, 30]),
        ('T', [31, 4, 4, 4, 4, 4, 4]),
        ('0', [14, 17, 19, 21, 25, 17, 14]),
        ('1', [4, 12, 4, 4, 4, 4, 14]),
        ('2', [14, 17, 1, 6, 8, 16, 31]),
        ('3', [30, 1, 1, 14, 1, 1, 30]),
        ('4', [2, 6, 10, 18, 31, 2, 2]),
        ('5', [31, 16, 30, 1, 1, 17, 14]),
        ('6', [14, 16, 30, 17, 17, 17, 14]),
    ];

    fn write(image: &mut Image, text: &str, left: usize, top: usize) {
        const SCALE: usize = 5;
        let width = image.width as usize;
        for (i, letter) in text.chars().enumerate() {
            let Some((_, rows)) = FONT.iter().find(|glyph| glyph.0 == letter) else {
                continue;
            };
            for y in 0..7 * SCALE {
                for x in 0..5 * SCALE {
                    if rows[y / SCALE] & (16 >> (x / SCALE)) != 0 {
                        let at = (top + y) * width + left + i * 6 * SCALE + x;
                        image.pixels_mut()[at] = [20, 20, 20, 255];
                    }
                }
            }
        }
    }

    #[test]
    fn missing_models_fall_back_and_are_reported() {
        let dir = workspace().join("models/v6");
        assert_eq!(Model::available(true, &dir), Some(Model::Tiny));
        assert_eq!(Model::available(false, &dir), Some(Model::Small));
        let nowhere = Path::new("no_such_dir");
        assert_eq!(Model::available(true, nowhere), None);
        assert_eq!(models_dir(Some(nowhere)), nowhere);
        for only in [Model::Small, Model::Tiny] {
            let dir = TestDir::new("models");
            for file in only.files() {
                std::fs::write(dir.0.join(file), "").unwrap();
            }
            assert_eq!(Model::available(true, &dir.0), Some(only));
            assert_eq!(Model::available(false, &dir.0), Some(only));
        }

        let image = Image {
            bgra: vec![255; 4],
            width: 1,
            height: 1,
        };
        let error = Engine::default()
            .recognize(&image, nowhere, true)
            .unwrap_err();
        assert!(error.to_string().contains("det_tiny.onnx"), "{error}");
        let empty = Image::default();
        assert!(Engine::default().recognize(&empty, nowhere, true).is_err());
    }

    /// Needs `dist/onnxruntime.dll`, which is not part of the repository.
    #[test]
    fn both_models_read_rendered_text() {
        let dll = workspace().join("dist/onnxruntime.dll");
        if !dll.exists() {
            eprintln!("skipped: {} is missing", dll.display());
            return;
        }
        let mut image = Image {
            bgra: vec![255; 640 * 240 * 4],
            width: 640,
            height: 240,
        };
        write(&mut image, "FAST AI 2026", 40, 40);
        write(&mut image, "TEST 12345", 40, 130);

        let dir = workspace().join("models/v6");
        let mut engine = Engine::with_dll(dll);
        for fast in [true, false] {
            for _ in 0..2 {
                let start = Instant::now();
                let text = engine.recognize(&image, &dir, fast).unwrap();
                eprintln!("fast={fast} {:?}: {text:?}", start.elapsed());
                let lines: Vec<&str> = text.lines().collect();
                assert_eq!(lines.len(), 2, "{text:?}");
                for (line, words) in lines.iter().zip([["FAST", "2026"], ["TEST", "12345"]]) {
                    assert!(words.iter().all(|word| line.contains(word)), "{text:?}");
                }
            }
        }
        assert!(
            engine
                .idle_time_left()
                .is_some_and(|left| left > Duration::from_secs(50))
        );
        engine.unload();
        assert_eq!(engine.idle_time_left(), None);
    }
}
