//! HTTP requests and the Windows credential vault, both blocking.

use std::time::Duration;

/// Larger responses are cut off.
const MAX_RESPONSE: usize = 256 * 1024;

/// Matches `ZshotHttpResult`.
#[repr(C)]
#[derive(Default)]
struct HttpResult {
    status: u32,
    win32_error: u32,
    body_len: u64,
    truncated: u32,
    pad: u32,
}

unsafe extern "C" {
    fn zshot_net_http_request(
        method: u32,
        url: *const u8,
        url_len: usize,
        headers: *const u8,
        headers_len: usize,
        body: *const u8,
        body_len: usize,
        timeout_ms: u32,
        response: *mut u8,
        response_cap: usize,
        result: *mut HttpResult,
    ) -> i32;
    fn zshot_net_vault_get(
        resource: *const u8,
        resource_len: usize,
        account: *const u8,
        account_len: usize,
        out: *mut u8,
        out_cap: usize,
    ) -> i64;
    fn zshot_net_vault_set(
        resource: *const u8,
        resource_len: usize,
        account: *const u8,
        account_len: usize,
        secret: *const u8,
        secret_len: usize,
    ) -> i32;
}

#[derive(Debug)]
pub struct Response {
    pub status: u32,
    pub body: Vec<u8>,
    /// The body was larger than the limit and is incomplete.
    pub truncated: bool,
}

impl Response {
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// No response was received. Holds the WinHTTP error code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransportError(pub u32);

/// A `POST` if there is a body, else a `GET`. `headers` are lines that end with `\r\n`.
pub fn request(
    url: &str,
    headers: &str,
    body: Option<&str>,
    timeout: Duration,
) -> Result<Response, TransportError> {
    let mut buf = vec![0; MAX_RESPONSE];
    let mut result = HttpResult::default();
    let payload = body.unwrap_or_default();
    let received = unsafe {
        zshot_net_http_request(
            body.is_some().into(),
            url.as_ptr(),
            url.len(),
            headers.as_ptr(),
            headers.len(),
            payload.as_ptr(),
            payload.len(),
            timeout.as_millis() as u32,
            buf.as_mut_ptr(),
            buf.len(),
            &mut result,
        )
    };
    if received == 0 {
        return Err(TransportError(result.win32_error));
    }
    buf.truncate(result.body_len as usize);
    Ok(Response {
        status: result.status,
        body: buf,
        truncated: result.truncated != 0,
    })
}

/// One entry of the Windows credential vault.
pub struct Credential {
    pub resource: &'static str,
    pub account: &'static str,
}

impl Credential {
    pub fn load(&self) -> Option<String> {
        let mut buf = vec![0; 4096];
        let len = unsafe {
            zshot_net_vault_get(
                self.resource.as_ptr(),
                self.resource.len(),
                self.account.as_ptr(),
                self.account.len(),
                buf.as_mut_ptr(),
                buf.len(),
            )
        };
        buf.truncate(usize::try_from(len).ok()?);
        String::from_utf8(buf).ok()
    }

    /// An empty secret deletes the entry. Returns whether it worked.
    pub fn store(&self, secret: &str) -> bool {
        let done = unsafe {
            zshot_net_vault_set(
                self.resource.as_ptr(),
                self.resource.len(),
                self.account.as_ptr(),
                self.account.len(),
                secret.as_ptr(),
                secret.len(),
            )
        };
        done != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_can_be_replaced_and_deleted() {
        let credential = Credential {
            resource: "Zshot.Test.RoundTrip",
            account: "key",
        };
        credential.store("");
        assert_eq!(credential.load(), None);
        for secret in ["sk-123-中文", "sk-456"] {
            assert!(credential.store(secret));
            assert_eq!(credential.load().as_deref(), Some(secret));
        }
        assert!(credential.store(""));
        assert_eq!(credential.load(), None);
    }

    #[test]
    fn invalid_urls_are_transport_errors() {
        let error = request("not-a-valid-url", "", None, Duration::from_secs(2)).unwrap_err();
        assert_ne!(error, TransportError(0));
    }
}
