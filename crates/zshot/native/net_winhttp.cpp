// Production WinHTTP client + pure COM/WinRT ABI Windows.Security.Credentials.PasswordVault.
// Zero C++ STL, zero exceptions, zero C++/WinRT -> zero msvcp140.dll dependency.
#include "zshot_net.h"

#include <windows.h>
#include <winhttp.h>
#include <shellapi.h>
#include <inspectable.h>
#include <roapi.h>
#include <winstring.h>
#include <string.h>

namespace {

template <typename T>
struct HeapBuf {
    T *ptr = nullptr;
    size_t len = 0;

    HeapBuf() = default;
    HeapBuf(const HeapBuf &) = delete;
    HeapBuf &operator=(const HeapBuf &) = delete;

    ~HeapBuf() {
        reset();
    }

    void reset() {
        if (ptr) {
            HeapFree(GetProcessHeap(), 0, ptr);
            ptr = nullptr;
            len = 0;
        }
    }

    bool alloc(size_t count) {
        reset();
        if (count == 0) return true;
        ptr = static_cast<T *>(HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, count * sizeof(T)));
        if (!ptr) return false;
        len = count;
        return true;
    }
};

struct WinHttpHandle {
    HINTERNET h = nullptr;
    WinHttpHandle() = default;
    explicit WinHttpHandle(HINTERNET handle) : h(handle) {}
    WinHttpHandle(const WinHttpHandle &) = delete;
    WinHttpHandle &operator=(const WinHttpHandle &) = delete;
    ~WinHttpHandle() {
        if (h) WinHttpCloseHandle(h);
    }
};

template <typename T>
struct ComPtr {
    T *p = nullptr;
    ComPtr() = default;
    ComPtr(const ComPtr &) = delete;
    ComPtr &operator=(const ComPtr &) = delete;
    ~ComPtr() {
        if (p) p->Release();
    }
    void reset() {
        if (p) {
            p->Release();
            p = nullptr;
        }
    }
};

struct HStringHolder {
    HSTRING h = nullptr;
    HStringHolder() = default;
    HStringHolder(const HStringHolder &) = delete;
    HStringHolder &operator=(const HStringHolder &) = delete;
    ~HStringHolder() {
        if (h) WindowsDeleteString(h);
    }
    bool set_wide(const wchar_t *s, uint32_t wlen) {
        if (h) {
            WindowsDeleteString(h);
            h = nullptr;
        }
        return SUCCEEDED(WindowsCreateString(s ? s : L"", wlen, &h));
    }
};

struct RoInitGuard {
    bool initialized = false;
    bool ok = false;

    RoInitGuard() {
        HRESULT hr = RoInitialize(RO_INIT_MULTITHREADED);
        if (hr == S_OK || hr == S_FALSE) {
            initialized = true;
            ok = true;
        } else if (hr == RPC_E_CHANGED_MODE) {
            // Thread already initialized as STA; PasswordVault/PasswordCredential are agile.
            initialized = false;
            ok = true;
        } else {
            initialized = false;
            ok = false;
        }
    }

    ~RoInitGuard() {
        if (initialized) {
            RoUninitialize();
        }
    }
};

static bool utf8_to_wide(const uint8_t *src, size_t len, HeapBuf<wchar_t> &out, uint32_t *out_wlen) {
    if (out_wlen) *out_wlen = 0;
    if (!src || len == 0) {
        if (!out.alloc(1)) return false;
        out.ptr[0] = L'\0';
        return true;
    }
    if (len > 0x7FFFFFFFu) return false;
    int needed = MultiByteToWideChar(CP_UTF8, 0, reinterpret_cast<const char *>(src), static_cast<int>(len), nullptr, 0);
    if (needed <= 0) return false;
    if (!out.alloc(static_cast<size_t>(needed) + 1)) return false;
    int written = MultiByteToWideChar(CP_UTF8, 0, reinterpret_cast<const char *>(src), static_cast<int>(len), out.ptr, needed);
    if (written <= 0) return false;
    out.ptr[written] = L'\0';
    if (out_wlen) *out_wlen = static_cast<uint32_t>(written);
    return true;
}

static bool add_headers_line_by_line(HINTERNET hRequest, const uint8_t *headers_utf8, size_t headers_len) {
    if (!headers_utf8 || headers_len == 0) return true;
    size_t i = 0;
    while (i < headers_len) {
        while (i < headers_len && (headers_utf8[i] == '\r' || headers_utf8[i] == '\n')) {
            ++i;
        }
        if (i >= headers_len) break;
        size_t start = i;
        while (i < headers_len && headers_utf8[i] != '\r' && headers_utf8[i] != '\n') {
            ++i;
        }
        size_t line_len = i - start;
        if (line_len == 0) continue;
        HeapBuf<wchar_t> line_w;
        uint32_t wlen = 0;
        if (!utf8_to_wide(headers_utf8 + start, line_len, line_w, &wlen)) {
            return false;
        }
        if (wlen > 0) {
            if (!WinHttpAddRequestHeaders(
                    hRequest,
                    line_w.ptr,
                    wlen,
                    WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE)) {
                return false;
            }
        }
    }
    return true;
}

// Pure WinRT COM ABI definitions verified against Windows SDK 10.0.26100.0 windows.security.credentials.h.
// IID_IPasswordCredential: {6ab18989-c720-41a7-a6c1-feadb36329a0}
static const GUID kIID_IPasswordCredential = {
    0x6ab18989, 0xc720, 0x41a7, {0xa6, 0xc1, 0xfe, 0xad, 0xb3, 0x63, 0x29, 0xa0}
};
// IID_IPasswordVault: {61fd2c0b-c8d4-48c1-a54f-bc5a64205af2}
static const GUID kIID_IPasswordVault = {
    0x61fd2c0b, 0xc8d4, 0x48c1, {0xa5, 0x4f, 0xbc, 0x5a, 0x64, 0x20, 0x5a, 0xf2}
};
// IID_ICredentialFactory: {54ef13a1-bf26-47b5-97dd-de779b7cad58}
static const GUID kIID_ICredentialFactory = {
    0x54ef13a1, 0xbf26, 0x47b5, {0x97, 0xdd, 0xde, 0x77, 0x9b, 0x7c, 0xad, 0x58}
};

struct IZshotPasswordCredential : public IInspectable {
    virtual HRESULT STDMETHODCALLTYPE get_Resource(HSTRING *resource) = 0;
    virtual HRESULT STDMETHODCALLTYPE put_Resource(HSTRING resource) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_UserName(HSTRING *userName) = 0;
    virtual HRESULT STDMETHODCALLTYPE put_UserName(HSTRING userName) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_Password(HSTRING *password) = 0;
    virtual HRESULT STDMETHODCALLTYPE put_Password(HSTRING password) = 0;
    virtual HRESULT STDMETHODCALLTYPE RetrievePassword(void) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_Properties(void **props) = 0;
};

struct IZshotPasswordVault : public IInspectable {
    virtual HRESULT STDMETHODCALLTYPE Add(IZshotPasswordCredential *credential) = 0;
    virtual HRESULT STDMETHODCALLTYPE Remove(IZshotPasswordCredential *credential) = 0;
    virtual HRESULT STDMETHODCALLTYPE Retrieve(
        HSTRING resource,
        HSTRING userName,
        IZshotPasswordCredential **credential) = 0;
    virtual HRESULT STDMETHODCALLTYPE FindAllByResource(HSTRING resource, void **credentials) = 0;
    virtual HRESULT STDMETHODCALLTYPE FindAllByUserName(HSTRING userName, void **credentials) = 0;
    virtual HRESULT STDMETHODCALLTYPE RetrieveAll(void **credentials) = 0;
};

struct IZshotCredentialFactory : public IInspectable {
    virtual HRESULT STDMETHODCALLTYPE CreatePasswordCredential(
        HSTRING resource,
        HSTRING userName,
        HSTRING password,
        IZshotPasswordCredential **credential) = 0;
};

static bool activate_password_vault(ComPtr<IZshotPasswordVault> &vault_out) {
    static const wchar_t kClassName[] = L"Windows.Security.Credentials.PasswordVault";
    HStringHolder cls;
    if (!cls.set_wide(kClassName, static_cast<uint32_t>((sizeof(kClassName) / sizeof(wchar_t)) - 1))) {
        return false;
    }
    ComPtr<IInspectable> insp;
    HRESULT hr = RoActivateInstance(cls.h, &insp.p);
    if (FAILED(hr) || !insp.p) return false;
    hr = insp.p->QueryInterface(kIID_IPasswordVault, reinterpret_cast<void **>(&vault_out.p));
    return SUCCEEDED(hr) && vault_out.p != nullptr;
}

struct ResponseBuffer {
    uint8_t *data;
    size_t cap;
    size_t len;
};

static int32_t fill_buffer(void *context, const uint8_t *data, size_t len) {
    auto *buffer = static_cast<ResponseBuffer *>(context);
    size_t rem = buffer->cap - buffer->len;
    size_t n = (len < rem) ? len : rem;
    if (n > 0) memcpy(buffer->data + buffer->len, data, n);
    buffer->len += n;
    return n == len;
}

static int32_t perform_request(
    uint32_t method,
    const uint8_t *url_utf8, size_t url_len,
    const uint8_t *headers_utf8, size_t headers_len,
    const uint8_t *body_utf8, size_t body_len,
    uint32_t timeout_ms,
    ZshotHttpSink sink, void *context,
    ZshotHttpResult *out_res
) {
    if (out_res) {
        memset(out_res, 0, sizeof(*out_res));
    }
    if (!url_utf8 || url_len == 0) {
        if (out_res) out_res->win32_error = ERROR_INVALID_PARAMETER;
        return 0;
    }

    HeapBuf<wchar_t> url_w;
    uint32_t url_wlen = 0;
    if (!utf8_to_wide(url_utf8, url_len, url_w, &url_wlen) || url_wlen == 0) {
        if (out_res) out_res->win32_error = ERROR_INVALID_PARAMETER;
        return 0;
    }

    URL_COMPONENTSW parts;
    memset(&parts, 0, sizeof(parts));
    parts.dwStructSize = sizeof(parts);
    parts.dwSchemeLength = static_cast<DWORD>(-1);
    parts.dwHostNameLength = static_cast<DWORD>(-1);
    parts.dwUrlPathLength = static_cast<DWORD>(-1);
    parts.dwExtraInfoLength = static_cast<DWORD>(-1);

    if (!WinHttpCrackUrl(url_w.ptr, url_wlen, 0, &parts)) {
        if (out_res) out_res->win32_error = GetLastError();
        return 0;
    }
    if (!parts.lpszHostName || parts.dwHostNameLength == 0) {
        if (out_res) out_res->win32_error = ERROR_WINHTTP_INVALID_URL;
        return 0;
    }

    HeapBuf<wchar_t> host_w;
    if (!host_w.alloc(static_cast<size_t>(parts.dwHostNameLength) + 1)) {
        if (out_res) out_res->win32_error = ERROR_OUTOFMEMORY;
        return 0;
    }
    memcpy(host_w.ptr, parts.lpszHostName, parts.dwHostNameLength * sizeof(wchar_t));
    host_w.ptr[parts.dwHostNameLength] = L'\0';

    size_t path_len = parts.dwUrlPathLength + parts.dwExtraInfoLength;
    HeapBuf<wchar_t> path_w;
    if (path_len == 0) {
        if (!path_w.alloc(2)) {
            if (out_res) out_res->win32_error = ERROR_OUTOFMEMORY;
            return 0;
        }
        path_w.ptr[0] = L'/';
        path_w.ptr[1] = L'\0';
    } else {
        if (!path_w.alloc(path_len + 1)) {
            if (out_res) out_res->win32_error = ERROR_OUTOFMEMORY;
            return 0;
        }
        if (parts.dwUrlPathLength > 0 && parts.lpszUrlPath) {
            memcpy(path_w.ptr, parts.lpszUrlPath, parts.dwUrlPathLength * sizeof(wchar_t));
        }
        if (parts.dwExtraInfoLength > 0 && parts.lpszExtraInfo) {
            memcpy(
                path_w.ptr + parts.dwUrlPathLength,
                parts.lpszExtraInfo,
                parts.dwExtraInfoLength * sizeof(wchar_t));
        }
        path_w.ptr[path_len] = L'\0';
    }

    const bool secure = (parts.nScheme == INTERNET_SCHEME_HTTPS);

    WinHttpHandle hSession(WinHttpOpen(
        L"Zshot",
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
        WINHTTP_NO_PROXY_NAME,
        WINHTTP_NO_PROXY_BYPASS,
        0));
    if (!hSession.h) {
        if (out_res) out_res->win32_error = GetLastError();
        return 0;
    }

    uint32_t clamped_ms = (timeout_ms == 0u) ? 30000u : timeout_ms;
    if (clamped_ms > 300000u) clamped_ms = 300000u;
    int ms = static_cast<int>(clamped_ms);
    if (!WinHttpSetTimeouts(hSession.h, ms, ms, ms, ms)) {
        if (out_res) out_res->win32_error = GetLastError();
        return 0;
    }

    WinHttpHandle hConnect(WinHttpConnect(hSession.h, host_w.ptr, parts.nPort, 0));
    if (!hConnect.h) {
        if (out_res) out_res->win32_error = GetLastError();
        return 0;
    }

    const wchar_t *verb = (method == ZSHOT_HTTP_POST) ? L"POST" : L"GET";
    WinHttpHandle hRequest(WinHttpOpenRequest(
        hConnect.h,
        verb,
        path_w.ptr,
        nullptr,
        WINHTTP_NO_REFERER,
        WINHTTP_DEFAULT_ACCEPT_TYPES,
        secure ? WINHTTP_FLAG_SECURE : 0));
    if (!hRequest.h) {
        if (out_res) out_res->win32_error = GetLastError();
        return 0;
    }

    if (!add_headers_line_by_line(hRequest.h, headers_utf8, headers_len)) {
        if (out_res) out_res->win32_error = GetLastError();
        return 0;
    }

    LPVOID send_body = (body_utf8 && body_len > 0)
        ? const_cast<void *>(reinterpret_cast<const void *>(body_utf8))
        : WINHTTP_NO_REQUEST_DATA;
    DWORD send_len = static_cast<DWORD>(body_utf8 ? body_len : 0);

    if (!WinHttpSendRequest(
            hRequest.h,
            WINHTTP_NO_ADDITIONAL_HEADERS,
            0,
            send_body,
            send_len,
            send_len,
            0)) {
        if (out_res) out_res->win32_error = GetLastError();
        return 0;
    }

    if (!WinHttpReceiveResponse(hRequest.h, nullptr)) {
        if (out_res) out_res->win32_error = GetLastError();
        return 0;
    }

    DWORD status = 0;
    DWORD status_size = sizeof(status);
    if (!WinHttpQueryHeaders(
            hRequest.h,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            WINHTTP_HEADER_NAME_BY_INDEX,
            &status,
            &status_size,
            WINHTTP_NO_HEADER_INDEX)) {
        if (out_res) out_res->win32_error = GetLastError();
        return 0;
    }

    size_t total = 0;
    bool truncated = false;
    HeapBuf<uint8_t> chunk;
    if (!chunk.alloc(64 * 1024)) {
        if (out_res) out_res->win32_error = ERROR_OUTOFMEMORY;
        return 0;
    }
    for (;;) {
        DWORD got = 0;
        if (!WinHttpReadData(hRequest.h, chunk.ptr, static_cast<DWORD>(chunk.len), &got)) {
            if (out_res) out_res->win32_error = GetLastError();
            return 0;
        }
        if (got == 0) break;
        total += got;
        if (!sink(context, chunk.ptr, got)) {
            truncated = true;
            break;
        }
    }

    if (out_res) {
        out_res->status_code = status;
        out_res->win32_error = 0;
        out_res->body_len = static_cast<uint64_t>(total);
        out_res->truncated = truncated ? 1u : 0u;
    }
    return 1;
}

} // namespace

extern "C" {

int32_t zshot_net_http_request(
    uint32_t method,
    const uint8_t *url_utf8, size_t url_len,
    const uint8_t *headers_utf8, size_t headers_len,
    const uint8_t *body_utf8, size_t body_len,
    uint32_t timeout_ms,
    uint8_t *resp_out, size_t resp_cap,
    ZshotHttpResult *out_res
) {
    ResponseBuffer buffer{ resp_out, resp_out ? resp_cap : 0, 0 };
    int32_t received = perform_request(
        method, url_utf8, url_len, headers_utf8, headers_len, body_utf8, body_len, timeout_ms,
        fill_buffer, &buffer, out_res
    );
    if (received && out_res) out_res->body_len = buffer.len;
    return received;
}

int32_t zshot_net_http_download(
    const uint8_t *url_utf8, size_t url_len,
    uint32_t timeout_ms,
    ZshotHttpSink sink, void *context,
    ZshotHttpResult *out_res
) {
    return perform_request(
        ZSHOT_HTTP_GET, url_utf8, url_len, nullptr, 0, nullptr, 0, timeout_ms, sink, context, out_res
    );
}

int64_t zshot_net_vault_get(
    const uint8_t *resource_utf8, size_t resource_len,
    const uint8_t *account_utf8, size_t account_len,
    uint8_t *out, size_t out_cap
) {
    if (!resource_utf8 || resource_len == 0 || !account_utf8 || account_len == 0) {
        return -1;
    }

    RoInitGuard ro;
    if (!ro.ok) return -1;

    HeapBuf<wchar_t> res_w, acc_w;
    uint32_t res_wlen = 0, acc_wlen = 0;
    if (!utf8_to_wide(resource_utf8, resource_len, res_w, &res_wlen)) return -1;
    if (!utf8_to_wide(account_utf8, account_len, acc_w, &acc_wlen)) return -1;

    HStringHolder hRes, hAcc;
    if (!hRes.set_wide(res_w.ptr, res_wlen) || !hAcc.set_wide(acc_w.ptr, acc_wlen)) {
        return -1;
    }

    ComPtr<IZshotPasswordVault> vault;
    if (!activate_password_vault(vault)) return -1;

    ComPtr<IZshotPasswordCredential> cred;
    HRESULT hr = vault.p->Retrieve(hRes.h, hAcc.h, &cred.p);
    if (FAILED(hr) || !cred.p) {
        return -1;
    }

    hr = cred.p->RetrievePassword();
    if (FAILED(hr)) return -1;

    HStringHolder hPass;
    hr = cred.p->get_Password(&hPass.h);
    if (FAILED(hr)) return -1;

    UINT32 pass_wlen = 0;
    const wchar_t *pass_w = WindowsGetStringRawBuffer(hPass.h, &pass_wlen);
    if (!pass_w || pass_wlen == 0) {
        return 0;
    }

    int needed = WideCharToMultiByte(
        CP_UTF8, 0, pass_w, static_cast<int>(pass_wlen), nullptr, 0, nullptr, nullptr);
    if (needed <= 0) return -1;
    if (!out || static_cast<size_t>(needed) > out_cap) {
        return -1;
    }
    int written = WideCharToMultiByte(
        CP_UTF8, 0, pass_w, static_cast<int>(pass_wlen),
        reinterpret_cast<char *>(out), static_cast<int>(out_cap), nullptr, nullptr);
    if (written <= 0) return -1;
    return static_cast<int64_t>(written);
}

int32_t zshot_net_vault_set(
    const uint8_t *resource_utf8, size_t resource_len,
    const uint8_t *account_utf8, size_t account_len,
    const uint8_t *secret_utf8, size_t secret_len
) {
    if (!resource_utf8 || resource_len == 0 || !account_utf8 || account_len == 0) {
        return 0;
    }

    RoInitGuard ro;
    if (!ro.ok) return 0;

    HeapBuf<wchar_t> res_w, acc_w;
    uint32_t res_wlen = 0, acc_wlen = 0;
    if (!utf8_to_wide(resource_utf8, resource_len, res_w, &res_wlen)) return 0;
    if (!utf8_to_wide(account_utf8, account_len, acc_w, &acc_wlen)) return 0;

    HStringHolder hRes, hAcc;
    if (!hRes.set_wide(res_w.ptr, res_wlen) || !hAcc.set_wide(acc_w.ptr, acc_wlen)) {
        return 0;
    }

    ComPtr<IZshotPasswordVault> vault;
    if (!activate_password_vault(vault)) return 0;

    // Remove any existing credential first (matches Rust/C# Zshot behavior).
    {
        ComPtr<IZshotPasswordCredential> existing;
        if (SUCCEEDED(vault.p->Retrieve(hRes.h, hAcc.h, &existing.p)) && existing.p) {
            HRESULT rm_hr = vault.p->Remove(existing.p);
            if (FAILED(rm_hr)) return 0;
        }
    }

    if (!secret_utf8 || secret_len == 0) {
        return 1;
    }

    HeapBuf<wchar_t> sec_w;
    uint32_t sec_wlen = 0;
    if (!utf8_to_wide(secret_utf8, secret_len, sec_w, &sec_wlen)) return 0;

    HStringHolder hSec;
    if (!hSec.set_wide(sec_w.ptr, sec_wlen)) return 0;

    static const wchar_t kCredClass[] = L"Windows.Security.Credentials.PasswordCredential";
    HStringHolder hCredClass;
    if (!hCredClass.set_wide(kCredClass, static_cast<uint32_t>((sizeof(kCredClass) / sizeof(wchar_t)) - 1))) {
        return 0;
    }

    ComPtr<IZshotCredentialFactory> factory;
    HRESULT hr = RoGetActivationFactory(
        hCredClass.h,
        kIID_ICredentialFactory,
        reinterpret_cast<void **>(&factory.p));
    if (FAILED(hr) || !factory.p) return 0;

    ComPtr<IZshotPasswordCredential> cred;
    hr = factory.p->CreatePasswordCredential(hRes.h, hAcc.h, hSec.h, &cred.p);
    if (FAILED(hr) || !cred.p) return 0;

    hr = vault.p->Add(cred.p);
    return SUCCEEDED(hr) ? 1 : 0;
}

} // extern "C"
