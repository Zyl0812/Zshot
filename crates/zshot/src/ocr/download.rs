//! Fetches the small model, which is too big to be part of the packages.

use std::path::Path;
use std::time::Duration;

use super::Model;
use crate::config;
use crate::error::{Error, Result};
use crate::net;
use crate::platform;

/// The repository at a commit that contains the files.
const GITHUB: &str = "https://raw.githubusercontent.com/Zyl0812/Zshot/1a4c81d2da53d03c94ecdc5fcd6163c7393b29d1/models/v6/";
/// The same files where GitHub is slow or blocked.
const MODELSCOPE: &str = "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.9.1/";

const TIMEOUT: Duration = Duration::from_secs(20);

struct Download {
    size: usize,
    sha256: &'static str,
    modelscope: &'static str,
}

/// In the order of [`Model::files`].
const SMALL: [Download; 3] = [
    Download {
        size: 9_929_594,
        sha256: "090f04abcd9d9a7498bc4ebf677e4cb9bdce1fe4197ddb7e529f1ef44e1ff94f",
        modelscope: "onnx/PP-OCRv6/det/PP-OCRv6_det_small.onnx",
    },
    Download {
        size: 21_234_383,
        sha256: "6f327246b50388f3c176ae304bd95767ea6dc0c9ae92153ef8cbe210b3c14884",
        modelscope: "onnx/PP-OCRv6/rec/PP-OCRv6_rec_small.onnx",
    },
    Download {
        size: 74_947,
        sha256: "b5f2bfe2bdd9448429e3e82b51c789775d9b42f2403d082b00662eb77e401c5d",
        modelscope: "paddle/PP-OCRv6/rec/PP-OCRv6_rec_small/ppocrv6_dict.txt",
    },
];

/// Puts the files of [`Model::Small`] that are missing into `dir`. `progress` gets percentages.
/// Takes minutes on a slow connection.
pub fn download_small(dir: &Path, mut progress: impl FnMut(u8)) -> Result<()> {
    let missing: Vec<_> = Model::Small
        .files()
        .into_iter()
        .zip(SMALL)
        .filter(|(name, _)| !dir.join(name).exists())
        .collect();
    let total: usize = missing.iter().map(|(_, file)| file.size).sum();
    let mut done = 0;
    let mut reported = 0;
    for (name, file) in missing {
        let mut received = |len: usize| {
            let percent = ((done + len) * 100 / total) as u8;
            if percent != reported {
                reported = percent;
                progress(percent);
            }
        };
        let urls = [
            format!("{MODELSCOPE}{}", file.modelscope),
            format!("{GITHUB}{name}"),
        ];
        let body = fetch(&urls, file.size, file.sha256, &mut received)?;
        config::write_atomic(&dir.join(name), &body)
            .map_err(|e| Error::new(format!("无法写入 {}：{e}", dir.display())))?;
        done += file.size;
    }
    Ok(())
}

/// The first of `urls` that delivers the right content. Fails with the problem of the last one.
fn fetch(
    urls: &[String],
    size: usize,
    sha256: &str,
    progress: &mut dyn FnMut(usize),
) -> Result<Vec<u8>> {
    let mut problem = String::new();
    for url in urls {
        problem = match net::download(url, size, TIMEOUT, progress) {
            Err(e) => format!("WinHTTP {}", e.0),
            Ok(response) if !response.is_success() => format!("HTTP {}", response.status),
            Ok(response) if response.truncated || platform::sha256(&response.body) != sha256 => {
                "文件校验不通过".into()
            }
            Ok(response) => return Ok(response.body),
        };
    }
    Err(Error::new(format!("模型下载失败（{problem}）")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksums_belong_to_the_files_in_the_repository() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../models/v6");
        for (name, file) in Model::Small.files().into_iter().zip(SMALL) {
            let content = std::fs::read(dir.join(name)).unwrap();
            assert_eq!(content.len(), file.size, "{name}");
            assert_eq!(platform::sha256(&content), file.sha256, "{name}");
        }
        // Nothing is missing, so nothing is downloaded.
        download_small(&dir, |_| panic!("no progress")).unwrap();
    }

    #[test]
    #[ignore = "downloads 31 MB"]
    fn both_sources_deliver() {
        for (name, file) in Model::Small.files().into_iter().zip(SMALL) {
            for url in [
                format!("{MODELSCOPE}{}", file.modelscope),
                format!("{GITHUB}{name}"),
            ] {
                let start = std::time::Instant::now();
                fetch(
                    std::slice::from_ref(&url),
                    file.size,
                    file.sha256,
                    &mut |_| {},
                )
                .unwrap_or_else(|e| panic!("{url}: {e}"));
                eprintln!("{:?} {url}", start.elapsed());
            }
        }
    }
}
