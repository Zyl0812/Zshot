// C interface of net_winhttp.cpp, mirrored in src/net.rs: WinHTTP (OS SChannel TLS + system proxy) and
// WinRT Windows.Security.Credentials.PasswordVault.
#pragma once
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

// HTTP method tags
#define ZSHOT_HTTP_GET  0u
#define ZSHOT_HTTP_POST 1u

typedef struct ZshotHttpResult {
    uint32_t status_code;    // HTTP status (e.g. 200, 401, 429) or 0 on transport error
    uint32_t win32_error;    // GetLastError() / WinHTTP error (12002, 12007, 12029, 12152, 12175, ...)
    uint64_t body_len;       // total bytes written into response buffer
    uint32_t truncated;      // 1 if response exceeded caller buffer capacity
    uint32_t pad;
} ZshotHttpResult;

// Performs synchronous WinHTTP GET or POST with WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY.
// `headers_utf8` is optional CRLF-separated headers (e.g. "Authorization: Bearer ...\r\nContent-Type: application/json\r\n").
// Returns 1 if HTTP response received (even non-200), 0 on transport/WinHTTP error (see out->win32_error).
int32_t zshot_net_http_request(
    uint32_t method,
    const uint8_t *url_utf8, size_t url_len,
    const uint8_t *headers_utf8, size_t headers_len,
    const uint8_t *body_utf8, size_t body_len,
    uint32_t timeout_ms,
    uint8_t *resp_out, size_t resp_cap,
    ZshotHttpResult *out_res
);

// Receives the body of a response piece by piece. Returns 0 to stop.
typedef int32_t (*ZshotHttpSink)(void *context, const uint8_t *data, size_t len);

// A GET like zshot_net_http_request, for bodies that are large or whose progress matters. `timeout_ms` limits each
// step, not the whole transfer. out->truncated is 1 if the sink stopped it.
int32_t zshot_net_http_download(
    const uint8_t *url_utf8, size_t url_len,
    uint32_t timeout_ms,
    ZshotHttpSink sink, void *context,
    ZshotHttpResult *out_res
);

// WinRT Windows.Security.Credentials.PasswordVault (shares "Zshot.Translation"/"apiKey" with Rust & C# builds).
// Returns bytes written to out (>=0), or -1 if not found / error.
int64_t zshot_net_vault_get(
    const uint8_t *resource_utf8, size_t resource_len,
    const uint8_t *account_utf8, size_t account_len,
    uint8_t *out, size_t out_cap
);

// Adds or updates credential; if secret_len == 0, removes any existing credential.
// Returns 1 on success, 0 on error.
int32_t zshot_net_vault_set(
    const uint8_t *resource_utf8, size_t resource_len,
    const uint8_t *account_utf8, size_t account_len,
    const uint8_t *secret_utf8, size_t secret_len
);


#ifdef __cplusplus
}
#endif
