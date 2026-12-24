//! HTTP requests and the Windows credential vault, both blocking.

use std::ffi::c_void;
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
    fn zshot_net_http_download(
        url: *const u8,
        url_len: usize,
        timeout_ms: u32,
        sink: extern "C" fn(*mut c_void, *const u8, usize) -> i32,
        context: *mut c_void,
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

struct Download<'a> {
    body: Vec<u8>,
    max: usize,
    progress: &'a mut dyn FnMut(usize),
}

extern "C" fn receive(context: *mut c_void, data: *const u8, len: usize) -> i32 {
    // The native side passes the context of `download` back while that is still running.
    let (download, data) = unsafe {
        (
            &mut *context.cast::<Download>(),
            std::slice::from_raw_parts(data, len),
        )
    };
    let fits = download.body.len() + len <= download.max;
    if fits {
        download.body.extend_from_slice(data);
        (download.progress)(download.body.len());
    }
    fits.into()
}

/// A `GET` for a body of up to `max` bytes. `progress` is told how many have arrived. The timeout
/// is for the server to answer or to send more, not for the whole transfer.
pub fn download(
    url: &str,
    max: usize,
    timeout: Duration,
    progress: &mut dyn FnMut(usize),
) -> Result<Response, TransportError> {
    let mut download = Download {
        body: Vec::with_capacity(max),
        max,
        progress,
    };
    let mut result = HttpResult::default();
    let received = unsafe {
        zshot_net_http_download(
            url.as_ptr(),
            url.len(),
            timeout.as_millis() as u32,
            receive,
            (&raw mut download).cast(),
            &mut result,
        )
    };
    if received == 0 {
        return Err(TransportError(result.win32_error));
    }
    Ok(Response {
        status: result.status,
        body: download.body,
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
    use std::io::{Read, Write};
    use std::net::TcpListener;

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

    /// A server on this machine that answers one request.
    fn serve(response: Vec<u8>) -> String {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", server.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut client, _) = server.accept().unwrap();
            let _ = client.read(&mut [0; 4096]);
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                response.len()
            );
            let _ = client.write_all(head.as_bytes());
            let _ = client.write_all(&response);
        });
        url
    }

    #[test]
    fn bodies_arrive_up_to_the_limit() {
        let timeout = Duration::from_secs(10);
        let body: Vec<u8> = (0..300_000).map(|i| (i % 251) as u8).collect();
        let mut seen = Vec::new();
        let mut progress = |len| seen.push(len);
        let response = download(&serve(body.clone()), body.len(), timeout, &mut progress).unwrap();
        assert!(response.is_success() && !response.truncated);
        assert!(response.body == body);
        assert_eq!(seen.last(), Some(&body.len()));
        let response = download(&serve(body.clone()), 1000, timeout, &mut |_| {}).unwrap();
        assert!(response.truncated);

        let response = request(&serve(body.clone()), "", None, timeout).unwrap();
        assert!(response.truncated && response.body == body[..MAX_RESPONSE]);
        let response = request(&serve(b"short".to_vec()), "", None, timeout).unwrap();
        assert!(!response.truncated && response.body == b"short");
    }

    #[test]
    fn invalid_urls_are_transport_errors() {
        let error = request("not-a-valid-url", "", None, Duration::from_secs(2)).unwrap_err();
        assert_ne!(error, TransportError(0));
    }
}
