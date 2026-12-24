//! Command line modes for testing and measuring. Without arguments the tray application runs.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::app;
use crate::capture::Capturer;
use crate::config::Settings;
use crate::error::{Error, Result};
use crate::geom::IRect;
use crate::hotkey::HotkeyBindings;
use crate::ocr::{self, Engine, Model};
use crate::overlay::Overlay;
use crate::perf::{self, Percentiles};
use crate::platform::{self, HookMode, Host, LocalTime, SingleInstance};
use crate::png_codec;
use crate::render::{Input, Renderer};
use crate::update;

const HELP: &str = "\
Zshot [option]

  (none)                         start the tray application
  --version                      print the version
  --self-test                    check hotkeys, tray, capture and rendering
  --once-capture [file] [--copy] save a screenshot of all monitors
  --bench-once [--n N]           time capture, readback and PNG encoding
  --bench-overlay [--mode first|warm] [--n N]
                                 time from the hotkey to the first frame
  --stress-overlay [N]           open and close the overlay N times
  --ocr-check <png> [--fast]     read the text in a picture";

/// Runs the command line mode that `args` ask for. Returns the exit code.
pub fn run(args: &[String]) -> u8 {
    match dispatch(args) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

fn dispatch(args: &[String]) -> Result<()> {
    let count = |default| number(option(args, "--n").as_deref(), default);
    let first = args.first().map(String::as_str).unwrap_or_default();
    match first {
        "--version" | "-V" => println!("zshot {}", update::VERSION),
        "--help" | "-h" => println!("{HELP}"),
        "--self-test" => self_test()?,
        "--once-capture" => once_capture(args)?,
        "--bench-once" => bench_once(count(5)?)?,
        "--bench-overlay" => match option(args, "--mode").as_deref() {
            Some("first") => bench_first_overlay(count(10)?)?,
            Some("warm") | None => bench_warm_overlay(count(30)?)?,
            Some("child") => println!("{}", time_overlay(&mut Setup::new()?)?),
            Some(mode) => return Err(Error::new(format!("unknown mode: {mode}"))),
        },
        "--stress-overlay" => stress_overlay(number(args.get(1).map(String::as_str), 100)?)?,
        "--ocr-check" => ocr_check(args)?,
        _ => return Err(Error::new(format!("unknown option: {first}\n\n{HELP}"))),
    }
    Ok(())
}

fn has_flag(args: &[String], name: &str) -> bool {
    args.iter().any(|arg| arg == name)
}

/// The argument after `name`.
fn option(args: &[String], name: &str) -> Option<String> {
    let index = args.iter().position(|arg| arg == name)?;
    args.get(index + 1).cloned()
}

fn number(text: Option<&str>, default: usize) -> Result<usize> {
    match text.map(str::parse) {
        None => Ok(default),
        Some(Ok(n)) if n > 0 => Ok(n),
        Some(_) => Err(Error::new("expected a positive number")),
    }
}

/// The first argument after the option that is not an option itself.
fn file_argument(args: &[String]) -> Option<PathBuf> {
    args.iter()
        .skip(1)
        .find(|arg| !arg.starts_with("--"))
        .map(PathBuf::from)
}

fn unavailable(what: &str) -> Error {
    Error::new(format!("{what} not available"))
}

/// Prints percentiles of microseconds as milliseconds.
fn print_times(label: &str, samples: &[u64]) {
    let p = Percentiles::of(samples);
    let ms = |us: u64| us as f64 / 1000.0;
    println!(
        "{label:<12} p50={:.2} p95={:.2} p99={:.2} ms",
        ms(p.p50),
        ms(p.p95),
        ms(p.p99)
    );
}

fn micros(start: Instant) -> u64 {
    start.elapsed().as_micros() as u64
}

fn self_test() -> Result<()> {
    let start = Instant::now();
    let _instance =
        SingleInstance::acquire().ok_or_else(|| Error::new("Zshot is already running"))?;
    let settings = Settings::load();
    let bindings = HotkeyBindings::from(&settings.hotkeys);
    let host = Host::new().ok_or_else(|| unavailable("message window"))?;
    let hook = host.install_hotkeys(&bindings);
    let tray = host.create_tray(&bindings);
    let capturer = Capturer::new().ok_or_else(|| unavailable("capture"))?;
    let renderer = Renderer::new(capturer.device()).ok_or_else(|| unavailable("renderer"))?;
    let frame = capturer
        .capture()
        .ok_or_else(|| unavailable("screenshot"))?;
    let overlay = Overlay::new(capturer, renderer).is_some();
    let model = Model::available(
        settings.ocr.fast,
        &ocr::models_dir(settings.ocr.models_dir.as_deref()),
    );
    println!(
        "hook={hook:?} tray={tray} screen={:?} hdr={} overlay={overlay} ocr={} {} ms",
        frame.rect(),
        frame.is_hdr(),
        model.map_or("missing", Model::label),
        start.elapsed().as_millis(),
    );
    if hook == HookMode::Unavailable || !tray || !overlay {
        return Err(Error::new("self test failed"));
    }
    Ok(())
}

fn once_capture(args: &[String]) -> Result<()> {
    let capturer = Capturer::new().ok_or_else(|| unavailable("capture"))?;
    let frame = capturer
        .capture()
        .ok_or_else(|| unavailable("screenshot"))?;
    let image = frame.read_all().ok_or_else(|| unavailable("readback"))?;
    let path = file_argument(args)
        .unwrap_or_else(|| PathBuf::from(format!("Zshot_{}.png", LocalTime::now())));
    app::save_png(&image, &path)?;
    if has_flag(args, "--copy") && !platform::copy_image(&image) {
        return Err(unavailable("clipboard"));
    }
    println!("{} ({}x{})", path.display(), image.width, image.height);
    Ok(())
}

fn bench_once(n: usize) -> Result<()> {
    let capturer = Capturer::new().ok_or_else(|| unavailable("capture"))?;
    capturer.warm_up();
    let (mut captures, mut reads, mut encodes) = (Vec::new(), Vec::new(), Vec::new());
    let mut size = 0;
    for _ in 0..n {
        let start = Instant::now();
        let frame = capturer
            .capture()
            .ok_or_else(|| unavailable("screenshot"))?;
        captures.push(micros(start));
        let start = Instant::now();
        let image = frame.read_all().ok_or_else(|| unavailable("readback"))?;
        reads.push(micros(start));
        let start = Instant::now();
        size = png_codec::encode(&image)?.len();
        encodes.push(micros(start));
    }
    print_times("capture", &captures);
    print_times("readback", &reads);
    print_times("png", &encodes);
    println!("png size     {size} bytes");
    Ok(())
}

/// What stays ready between two screenshots.
struct Setup {
    settings: Settings,
    capturer: Capturer,
    renderer: Renderer,
    overlay: Overlay,
}

impl Setup {
    fn new() -> Result<Self> {
        let capturer = Capturer::new().ok_or_else(|| unavailable("capture"))?;
        capturer.warm_up();
        let renderer = Renderer::new(capturer.device()).ok_or_else(|| unavailable("renderer"))?;
        let overlay = Overlay::new(capturer.clone(), renderer.clone());
        Ok(Self {
            settings: Settings::load(),
            overlay: overlay.ok_or_else(|| unavailable("overlay"))?,
            capturer,
            renderer,
        })
    }
}

/// Opens the overlay like the hotkey does and returns the microseconds until the first frame
/// was shown.
fn time_overlay(setup: &mut Setup) -> Result<u64> {
    // Like a user, wait until the screen has settled after the previous overlay.
    thread::sleep(Duration::from_millis(100));
    let start = Instant::now();
    let frame = setup
        .capturer
        .capture()
        .ok_or_else(|| unavailable("screenshot"))?;
    let windows: Vec<IRect> = platform::snap_windows(setup.overlay.hwnd())
        .iter()
        .map(|w| w.rect)
        .collect();
    if !setup
        .overlay
        .open(frame, &windows, &setup.settings.screenshot, false)
    {
        return Err(unavailable("overlay"));
    }
    while start.elapsed().as_secs() < 5 {
        if setup
            .renderer
            .poll(100)
            .iter()
            .any(|event| event.input == Input::FrameShown)
        {
            let time = micros(start);
            setup.overlay.close();
            return Ok(time);
        }
    }
    Err(Error::new("the first frame was not shown within 5 seconds"))
}

/// Starts a new process for every measurement.
fn bench_first_overlay(n: usize) -> Result<()> {
    let mut times = Vec::new();
    for _ in 0..n {
        let output = Command::new(std::env::current_exe()?)
            .args(["--bench-overlay", "--mode", "child"])
            .stderr(Stdio::inherit())
            .output()?;
        let time = String::from_utf8_lossy(&output.stdout).trim().parse();
        times.push(time.map_err(|_| Error::new("a measurement failed"))?);
    }
    report_overlay("first", &times)
}

fn bench_warm_overlay(n: usize) -> Result<()> {
    let mut setup = Setup::new()?;
    time_overlay(&mut setup)?;
    let times = (0..n)
        .map(|_| time_overlay(&mut setup))
        .collect::<Result<Vec<_>>>()?;
    report_overlay("warm", &times)
}

fn report_overlay(mode: &str, times: &[u64]) -> Result<()> {
    print_times(mode, times);
    let ms: Vec<u64> = times.iter().map(|us| us / 1000).collect();
    println!("{}", perf::write_summary(mode, &ms)?.display());
    Ok(())
}

/// Reports whether memory grows with the number of screenshots.
fn stress_overlay(n: usize) -> Result<()> {
    let mut setup = Setup::new()?;
    let mib = |bytes: u64| bytes as f64 / f64::from(1 << 20);
    let mut times = Vec::new();
    for i in 1..=n {
        times.push(time_overlay(&mut setup)?);
        if i == 1 || i == 10 || i == n {
            let private = mib(platform::private_bytes());
            let working_set = mib(platform::working_set_bytes());
            println!("{i:>5}: private={private:.1} MiB working set={working_set:.1} MiB");
        }
    }
    print_times("overlay", &times);
    Ok(())
}

fn ocr_check(args: &[String]) -> Result<()> {
    let path = file_argument(args).ok_or_else(|| Error::new("which picture?"))?;
    let image = png_codec::decode(&std::fs::read(&path)?)?;
    let dir = ocr::models_dir(Settings::load().ocr.models_dir.as_deref());
    recognize(&image, &dir, has_flag(args, "--fast"))
}

fn recognize(image: &crate::image::Image, dir: &Path, fast: bool) -> Result<()> {
    let mut engine = Engine::default();
    for run in ["cold", "warm"] {
        let start = Instant::now();
        let text = engine.recognize(image, dir, fast)?;
        println!("{run}: {} ms", start.elapsed().as_millis());
        if run == "warm" {
            println!("{text}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_string).collect()
    }

    #[test]
    fn options_are_parsed() {
        let line = args("--bench-overlay --mode first --n 12 --fast");
        assert_eq!(option(&line, "--mode").as_deref(), Some("first"));
        assert_eq!(option(&line, "--missing"), None);
        assert!(has_flag(&line, "--fast") && !has_flag(&line, "--copy"));
        assert_eq!(number(Some("12"), 5), Ok(12));
        assert_eq!(number(None, 5), Ok(5));
        assert!(number(Some("0"), 5).is_err() && number(Some("x"), 5).is_err());
        assert_eq!(
            file_argument(&args("--once-capture --copy a.png")),
            Some("a.png".into())
        );
        assert_eq!(file_argument(&args("--once-capture --copy")), None);
    }

    #[test]
    fn unknown_options_fail() {
        assert_eq!(run(&args("--nonsense")), 1);
        assert_eq!(run(&args("--bench-overlay --mode nonsense")), 1);
    }
}
