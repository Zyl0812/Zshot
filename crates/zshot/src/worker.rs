//! Slow work off the main thread. The main thread also runs the keyboard hook, so blocking it
//! would delay every key press on the system.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;

use crate::config::TranslationConfig;
use crate::error::Result;
use crate::image::Image;
use crate::ocr::{self, Engine};
use crate::perf;
use crate::platform::Waker;
use crate::translate;
use crate::update::{self, Release};

pub struct Recognition {
    pub request: u64,
    pub image: Image,
    pub models_dir: PathBuf,
    pub fast: bool,
}

/// The outcome of a job.
pub enum Done {
    Recognized {
        request: u64,
        result: Result<String>,
    },
    Translated {
        request: u64,
        result: Result<String>,
    },
    TranslationTested(Result<String>),
    UpdateChecked(Result<Release>),
    /// How many percent of the small model have arrived.
    ModelProgress(u8),
    ModelDownloaded(Result<()>),
}

/// Reports outcomes and wakes the main thread for them.
#[derive(Clone)]
struct Reporter {
    done: Sender<Done>,
    waker: Waker,
}

impl Reporter {
    fn report(&self, done: Done) {
        // Fails only when the program is about to end.
        if self.done.send(done).is_ok() {
            self.waker.wake();
        }
    }
}

pub struct Worker {
    recognitions: Sender<Recognition>,
    reporter: Reporter,
    done: Receiver<Done>,
}

impl Worker {
    pub fn new(waker: Waker) -> Self {
        let (done_sender, done) = mpsc::channel();
        let reporter = Reporter {
            done: done_sender,
            waker,
        };
        let (recognitions, jobs) = mpsc::channel();
        let ocr_reporter = reporter.clone();
        thread::spawn(move || recognize_all(&jobs, &ocr_reporter));
        Self {
            recognitions,
            reporter,
            done,
        }
    }

    pub fn recognize(&self, job: Recognition) {
        let _ = self.recognitions.send(job);
    }

    pub fn translate(&self, request: u64, config: TranslationConfig, text: String) {
        self.spawn(move || {
            let result = translate::translate(&config, &translate::load_api_key(), &text);
            Done::Translated { request, result }
        });
    }

    pub fn test_translation(&self, config: TranslationConfig, api_key: String) {
        self.spawn(move || {
            Done::TranslationTested(translate::translate(&config, &api_key, "Hello"))
        });
    }

    pub fn check_for_update(&self) {
        self.spawn(|| Done::UpdateChecked(update::latest()));
    }

    /// Puts the small model into `dir`.
    pub fn download_model(&self, dir: PathBuf) {
        let reporter = self.reporter.clone();
        self.spawn(move || {
            Done::ModelDownloaded(ocr::download_small(&dir, |percent| {
                reporter.report(Done::ModelProgress(percent));
            }))
        });
    }

    /// Network requests may take minutes, so each gets a thread of its own.
    fn spawn(&self, job: impl FnOnce() -> Done + Send + 'static) {
        let reporter = self.reporter.clone();
        thread::spawn(move || reporter.report(job()));
    }

    /// An outcome that has not been looked at yet.
    pub fn poll(&self) -> Option<Done> {
        self.done.try_recv().ok()
    }
}

/// Keeps the models loaded between jobs, but not longer than necessary.
fn recognize_all(jobs: &Receiver<Recognition>, reporter: &Reporter) {
    let mut engine = Engine::default();
    loop {
        let job = match engine.idle_time_left() {
            Some(left) => jobs.recv_timeout(left),
            None => jobs.recv().map_err(RecvTimeoutError::from),
        };
        match job {
            Ok(job) => {
                let result = engine.recognize(&job.image, &job.models_dir, job.fast);
                if let Err(e) = &result {
                    perf::log(format!("ocr failed: {e}"));
                }
                reporter.report(Done::Recognized {
                    request: job.request,
                    result,
                });
            }
            Err(RecvTimeoutError::Timeout) => {
                engine.unload();
                perf::log("ocr models unloaded");
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::Host;

    #[test]
    fn outcomes_arrive_and_wake_the_main_thread() {
        let host = Host::new().unwrap();
        host.poll(0);
        let worker = Worker::new(host.waker());
        worker.recognize(Recognition {
            request: 1,
            image: Image::default(),
            models_dir: PathBuf::new(),
            fast: false,
        });
        worker.translate(2, TranslationConfig::default(), "text".into());
        let start = std::time::Instant::now();
        let mut requests = Vec::new();
        while requests.len() < 2 && start.elapsed().as_secs() < 10 {
            match worker.poll() {
                Some(
                    Done::Recognized { request, result } | Done::Translated { request, result },
                ) => {
                    assert!(result.is_err());
                    requests.push(request);
                }
                Some(_) => unreachable!(),
                None => {
                    host.poll(10_000);
                }
            }
        }
        requests.sort_unstable();
        assert_eq!(requests, [1, 2]);
    }
}
