//! Looks for a newer release on GitHub.

use std::time::Duration;

use serde::Deserialize;

use crate::error::{Error, Result};
use crate::net;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const LATEST: &str = "https://api.github.com/repos/Zyl0812/Zshot/releases/latest";

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Release {
    #[serde(rename = "tag_name")]
    pub tag: String,
    #[serde(rename = "html_url")]
    pub url: String,
}

impl Release {
    pub fn version(&self) -> &str {
        self.tag.trim_start_matches(['v', 'V'])
    }

    pub fn is_newer_than(&self, version: &str) -> bool {
        numbers(self.version()) > numbers(version)
    }
}

/// `1.2.3` as numbers. Missing parts are zero; suffixes like `-beta` are ignored.
fn numbers(version: &str) -> [u32; 3] {
    let release = version.split(['-', '+']).next().unwrap_or_default();
    let mut parts = release.split('.').map(|part| part.parse().unwrap_or(0));
    std::array::from_fn(|_| parts.next().unwrap_or(0))
}

fn parse(body: &[u8]) -> Result<Release> {
    serde_json::from_slice(body).map_err(|_| Error::new("发布信息不是预期的格式"))
}

/// Asks GitHub for the latest release. Blocks for up to 15 seconds.
pub fn latest() -> Result<Release> {
    let headers = "Accept: application/vnd.github+json\r\nUser-Agent: Zshot\r\n";
    let response = net::request(LATEST, headers, None, Duration::from_secs(15))
        .map_err(|e| Error::new(format!("检查更新失败（WinHTTP {}）", e.0)))?;
    if !response.is_success() {
        return Err(Error::new(format!(
            "检查更新失败（HTTP {}）",
            response.status
        )));
    }
    parse(&response.body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_compared_by_number() {
        let newer = |tag: &str, than: &str| {
            let release = Release {
                tag: tag.into(),
                url: String::new(),
            };
            release.is_newer_than(than)
        };
        assert!(newer("v0.2.0", "0.1.0"));
        assert!(newer("0.2", "0.1.9"));
        assert!(newer("v0.10.0", "0.9.0"));
        assert!(newer("1.0.0", VERSION));
        assert!(!newer("v0.1.0", "0.1"));
        assert!(!newer("0.1.0-beta", "0.1.0"));
        assert!(!newer("", VERSION));
        assert!(!newer("nonsense", VERSION));
    }

    #[test]
    fn releases_are_parsed_from_the_github_format() {
        let body = br#"{"tag_name":"v0.4.0","html_url":"https://example.com/v0.4.0","name":"x"}"#;
        let release = parse(body).unwrap();
        assert_eq!(
            (release.version(), &*release.url),
            ("0.4.0", "https://example.com/v0.4.0")
        );
        assert!(parse(br#"{"tag_name":"v0.4.0"}"#).is_err());
        assert!(parse(b"{broken").is_err());
    }
}
