//! Translation through any service with an OpenAI compatible API.

use std::time::Duration;

use serde_json::{Value, json};

use crate::config::TranslationConfig;
use crate::error::{Error, Result};
use crate::net::{self, Credential, TransportError};

/// Shared with the earlier versions of Zshot, so that the key survives an update.
const API_KEY: Credential = Credential {
    resource: "Zshot.Translation",
    account: "apiKey",
};

const DEFAULT_PROMPT: &str = "You are a translator. Output only the translation. \
    Keep paragraph structure. Do not explain. Do not translate URLs, file paths, or code. \
    Keep numbers and units.";

const MAX_ERROR_CHARS: usize = 160;

pub fn load_api_key() -> String {
    API_KEY.load().unwrap_or_default()
}

/// An empty key deletes the stored one.
pub fn save_api_key(key: &str) -> bool {
    API_KEY.store(key.trim())
}

/// Accepts a bare host, a `/v1` root or the full address.
fn endpoint(base_url: &str) -> String {
    let base = base_url.trim().trim_end_matches('/');
    if base.ends_with("/chat/completions") {
        base.into()
    } else if base.ends_with("/v1") {
        format!("{base}/chat/completions")
    } else {
        format!("{base}/v1/chat/completions")
    }
}

fn system_prompt(custom: &str, target_language: &str) -> String {
    let prompt = match custom.trim() {
        "" => DEFAULT_PROMPT,
        custom => custom,
    };
    format!("{prompt}\nTarget language: {target_language}")
}

fn request_body(config: &TranslationConfig, text: &str) -> String {
    json!({
        "model": config.model.trim(),
        "messages": [
            { "role": "system", "content": system_prompt(&config.prompt, &config.target_language) },
            { "role": "user", "content": text },
        ],
        "temperature": 0.2,
    })
    .to_string()
}

fn status_hint(status: u32) -> String {
    match status {
        400 => "请求被拒绝，检查模型名 (400)".into(),
        401 | 403 => format!("API Key 无效或无权限 ({status})"),
        404 => "地址或模型不存在，检查 Base URL 和模型名 (404)".into(),
        429 => "请求过多或额度用尽 (429)".into(),
        500..600 => format!("服务端出错 ({status})"),
        _ => format!("请求失败 (HTTP {status})"),
    }
}

fn transport_hint(TransportError(code): TransportError) -> String {
    let hint = match code {
        12002 => "连接超时",
        12005 => "请求地址无效",
        12007 => "无法解析域名",
        12029 | 12030 => "无法连接到服务器",
        12044 | 12045 | 12157 | 12175 => "TLS/证书错误",
        12152 => "服务器响应无效",
        _ => "网络错误",
    };
    format!("{hint}（WinHTTP {code}）")
}

/// The text of a complete response, of one chunk of a stream, or of the newer Responses API.
fn content(value: &Value) -> Option<&str> {
    let choice = &value["choices"][0];
    [
        &choice["message"]["content"],
        &choice["delta"]["content"],
        &value["output_text"],
    ]
    .into_iter()
    .find_map(Value::as_str)
}

/// Finds the answer in a response, even if the service streams although it was not asked to.
fn answer(response: &str) -> Option<String> {
    let chunks: Vec<&str> = response
        .lines()
        .filter_map(|line| line.trim().strip_prefix("data:"))
        .collect();
    let text = if chunks.is_empty() {
        content(&serde_json::from_str(response).ok()?)?.to_string()
    } else {
        let values = chunks
            .into_iter()
            .filter_map(|chunk| serde_json::from_str::<Value>(chunk).ok());
        values
            .filter_map(|value| content(&value).map(str::to_string))
            .collect()
    };
    let text = text.trim();
    (!text.is_empty()).then(|| text.into())
}

/// The message of an error response, in one of the formats seen in the wild.
fn error_message(response: &str) -> Option<String> {
    let value: Value = serde_json::from_str(response).ok()?;
    let message = [
        &value["error"]["message"],
        &value["error"],
        &value["message"],
        &value["detail"],
    ]
    .into_iter()
    .find_map(Value::as_str)?
    .trim();
    match message.char_indices().nth(MAX_ERROR_CHARS) {
        _ if message.is_empty() => None,
        Some((end, _)) => Some(format!("{}…", &message[..end])),
        None => Some(message.into()),
    }
}

/// Translates `text`. Blocks until the service answers or the configured timeout is over.
pub fn translate(config: &TranslationConfig, api_key: &str, text: &str) -> Result<String> {
    if config.base_url.trim().is_empty() {
        return Err(Error::new(
            "翻译未配置：在 设置 → 文字识别 → 翻译 里填写 Base URL",
        ));
    }
    if config.model.trim().is_empty() {
        return Err(Error::new("翻译未配置：模型名为空"));
    }
    let mut headers = String::from("Content-Type: application/json\r\n");
    if !api_key.trim().is_empty() {
        headers += &format!("Authorization: Bearer {}\r\n", api_key.trim());
    }
    let body = request_body(config, text);
    let timeout = Duration::from_secs(config.timeout_seconds.clamp(5, 300).into());
    let response = net::request(&endpoint(&config.base_url), &headers, Some(&body), timeout)
        .map_err(|e| Error::new(transport_hint(e)))?;

    let text = String::from_utf8_lossy(&response.body);
    if !response.is_success() {
        let hint = status_hint(response.status);
        return Err(Error::new(match error_message(&text) {
            Some(message) => format!("{hint}：{message}"),
            None => hint,
        }));
    }
    if response.truncated {
        return Err(Error::new("翻译接口的响应过大"));
    }
    answer(&text).ok_or_else(|| {
        Error::new(match error_message(&text) {
            Some(message) => format!("翻译接口返回错误：{message}"),
            None => "翻译接口返回了空结果，或不是 OpenAI 兼容格式".into(),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_accepts_every_shape_of_url() {
        let full = "https://api.openai.com/v1/chat/completions";
        for url in [
            "https://api.openai.com",
            "https://api.openai.com/",
            "https://api.openai.com/v1",
            "https://api.openai.com/v1/",
            "  https://api.openai.com/v1/chat/completions  ",
        ] {
            assert_eq!(endpoint(url), full, "{url:?}");
        }
    }

    #[test]
    fn request_contains_prompt_and_text() {
        let config = TranslationConfig {
            model: " gpt-4o-mini ".into(),
            prompt: "  只译不解释  ".into(),
            target_language: "en".into(),
            ..Default::default()
        };
        let body: Value =
            serde_json::from_str(&request_body(&config, "Line1\n\"Quoted\"")).unwrap();
        assert_eq!(body["model"], "gpt-4o-mini");
        assert_eq!(
            body["messages"][0]["content"],
            "只译不解释\nTarget language: en"
        );
        assert_eq!(body["messages"][1]["content"], "Line1\n\"Quoted\"");
        assert!(system_prompt("", "zh-CN").starts_with("You are a translator."));
    }

    #[test]
    fn answers_are_found_in_every_format() {
        let found = |response: &str| answer(response);
        let expect = |text: &str| Some(text.to_string());
        assert_eq!(
            found(r#"{"choices":[{"message":{"content":"  你好世界  "}}]}"#),
            expect("你好世界")
        );
        assert_eq!(
            found(r#"{"output_text":"responses api"}"#),
            expect("responses api")
        );
        let stream = "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}\n\n\
            data: {\"choices\":[{\"delta\":{\"content\":\"Hello \"}}]}\n\n\
            data: {\"choices\":[{\"delta\":{\"content\":\"world!\"}}]}\n\ndata: [DONE]\n";
        assert_eq!(found(stream), expect("Hello world!"));
        for bad in [
            "",
            "<html>502 Bad Gateway</html>",
            "{",
            r#"{"choices":[]}"#,
            r#"{"choices":[{"message":{}}]}"#,
            r#"{"choices":[{"message":{"content":"   "}}]}"#,
            "data: [DONE]",
        ] {
            assert_eq!(found(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn error_messages_are_found_and_shortened() {
        let expect = |text: &str| Some(text.to_string());
        assert_eq!(
            error_message(r#"{"error":{"message":"Bad key"}}"#),
            expect("Bad key")
        );
        assert_eq!(
            error_message(r#"{"error":"model not found"}"#),
            expect("model not found")
        );
        assert_eq!(error_message(r#"{"detail":"nope"}"#), expect("nope"));
        assert_eq!(error_message(r#"{"message":" "}"#), None);
        assert_eq!(error_message("<html>"), None);
        let long = json!({ "message": "错".repeat(500) }).to_string();
        assert_eq!(
            error_message(&long).unwrap(),
            format!("{}…", "错".repeat(160))
        );
    }

    #[test]
    fn missing_configuration_is_reported_before_any_request() {
        let error = |base_url: &str, model: &str| {
            let config = TranslationConfig {
                base_url: base_url.into(),
                model: model.into(),
                ..Default::default()
            };
            translate(&config, "", "hi").unwrap_err().to_string()
        };
        assert!(error("   ", "gpt-4o-mini").contains("Base URL"));
        assert!(error("https://api.openai.com", " ").contains("模型名"));
    }

    #[test]
    fn hints_name_the_cause() {
        assert!(status_hint(401).contains("API Key"));
        assert!(status_hint(503).contains("服务端"));
        assert_eq!(status_hint(302), "请求失败 (HTTP 302)");
        assert_eq!(
            transport_hint(TransportError(12007)),
            "无法解析域名（WinHTTP 12007）"
        );
        assert_eq!(transport_hint(TransportError(1)), "网络错误（WinHTTP 1）");
    }
}
