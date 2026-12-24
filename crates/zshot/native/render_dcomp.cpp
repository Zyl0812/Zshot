// Native Win32 + DirectComposition + Direct2D 1.1 + DirectWrite renderer.
// Pure C++20 with ZERO STL / ZERO exceptions / ZERO RTTI -> zero msvcp140.dll dependency.
#include "zshot_render.h"

#include <windows.h>
#include <windowsx.h>
#include <dwmapi.h>
#include <imm.h>
#include <d3d11.h>
#include <dxgi1_2.h>
#include <d2d1_1.h>
#include <dwrite.h>
#include <dcomp.h>
#include <wincodec.h>
#include <math.h>
#include <stdlib.h>
#include <string.h>

namespace {

static constexpr DWORD ZSHOT_WDA_EXCLUDEFROMCAPTURE = 0x00000011u;
static constexpr DWORD ZSHOT_DWMWA_USE_IMMERSIVE_DARK_MODE = 20u;
static constexpr UINT ZSHOT_WM_DPICHANGED = 0x02E0u;
static constexpr size_t ZSHOT_EV_RING_CAP = 512u;
static constexpr size_t ZSHOT_TEXT_FMT_CACHE_CAP = 32u;
static constexpr size_t ZSHOT_IME_BUF_CAP = 1024u;
static constexpr size_t ZSHOT_CLIP_STACK_CAP = 16u;

template <typename T>
static inline void safe_release(T *&p) {
    if (p) {
        p->Release();
        p = nullptr;
    }
}

static inline void *zalloc(size_t bytes) {
    return HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, bytes);
}

static inline void zfree(void *p) {
    if (p) HeapFree(GetProcessHeap(), 0, p);
}

static inline D2D1_COLOR_F argb_to_d2d(uint32_t argb) {
    D2D1_COLOR_F c;
    c.a = static_cast<float>((argb >> 24) & 0xFFu) / 255.0f;
    c.r = static_cast<float>((argb >> 16) & 0xFFu) / 255.0f;
    c.g = static_cast<float>((argb >> 8) & 0xFFu) / 255.0f;
    c.b = static_cast<float>(argb & 0xFFu) / 255.0f;
    return c;
}

static inline D2D1_MATRIX_3X2_F mat_identity() {
    D2D1_MATRIX_3X2_F m = {};
    m._11 = 1.0f;
    m._22 = 1.0f;
    return m;
}

static inline D2D1_MATRIX_3X2_F mat_scale_translate(float sx, float sy, float tx, float ty) {
    D2D1_MATRIX_3X2_F m = {};
    m._11 = sx;
    m._22 = sy;
    m._31 = tx;
    m._32 = ty;
    return m;
}

static inline uint32_t current_mods() {
    uint32_t m = 0u;
    if (GetKeyState(VK_MENU) < 0) m |= ZSHOT_UI_MOD_ALT;
    if (GetKeyState(VK_CONTROL) < 0) m |= ZSHOT_UI_MOD_CTRL;
    if (GetKeyState(VK_SHIFT) < 0) m |= ZSHOT_UI_MOD_SHIFT;
    if (GetKeyState(VK_LWIN) < 0 || GetKeyState(VK_RWIN) < 0) m |= ZSHOT_UI_MOD_WIN;
    return m;
}

static uint32_t get_dpi_for_hwnd(HWND hwnd) {
    using GetDpiForWindowFn = UINT(WINAPI *)(HWND);
    static GetDpiForWindowFn fn = nullptr;
    static bool resolved = false;
    if (!resolved) {
        resolved = true;
        HMODULE u32 = GetModuleHandleW(L"user32.dll");
        if (u32) {
            fn = reinterpret_cast<GetDpiForWindowFn>(GetProcAddress(u32, "GetDpiForWindow"));
        }
    }
    if (fn && hwnd) {
        UINT dpi = fn(hwnd);
        if (dpi >= 48u && dpi <= 960u) return dpi;
    }
    return 96u;
}

static int get_system_metric_for_hwnd(HWND hwnd, int metric) {
    using GetSystemMetricsForDpiFn = int(WINAPI *)(int, UINT);
    static GetSystemMetricsForDpiFn fn = nullptr;
    static bool resolved = false;
    if (!resolved) {
        resolved = true;
        HMODULE u32 = GetModuleHandleW(L"user32.dll");
        if (u32) {
            fn = reinterpret_cast<GetSystemMetricsForDpiFn>(GetProcAddress(u32, "GetSystemMetricsForDpi"));
        }
    }
    if (fn && hwnd) {
        UINT dpi = get_dpi_for_hwnd(hwnd);
        int v = fn(metric, dpi);
        if (v > 0) return v;
    }
    return GetSystemMetrics(metric);
}

static void load_app_icons(HWND hwnd, HICON *out_big, HICON *out_sm) {
    HINSTANCE hinst = GetModuleHandleW(nullptr);
    int cx_big = get_system_metric_for_hwnd(hwnd, SM_CXICON);
    int cy_big = get_system_metric_for_hwnd(hwnd, SM_CYICON);
    int cx_sm = get_system_metric_for_hwnd(hwnd, SM_CXSMICON);
    int cy_sm = get_system_metric_for_hwnd(hwnd, SM_CYSMICON);
    HICON big = reinterpret_cast<HICON>(LoadImageW(
        hinst, MAKEINTRESOURCEW(1), IMAGE_ICON, cx_big, cy_big, LR_DEFAULTCOLOR | LR_SHARED
    ));
    HICON sm = reinterpret_cast<HICON>(LoadImageW(
        hinst, MAKEINTRESOURCEW(1), IMAGE_ICON, cx_sm, cy_sm, LR_DEFAULTCOLOR | LR_SHARED
    ));
    if (out_big) *out_big = big;
    if (out_sm) *out_sm = sm;
}

static size_t utf8_to_wide(const uint8_t *utf8, size_t len, wchar_t *out, size_t out_cap) {
    if (!utf8 || len == 0 || !out || out_cap == 0) {
        if (out && out_cap > 0) out[0] = L'\0';
        return 0;
    }
    int n = MultiByteToWideChar(
        CP_UTF8, 0,
        reinterpret_cast<const char *>(utf8), static_cast<int>(len),
        out, static_cast<int>(out_cap - 1)
    );
    if (n < 0) n = 0;
    out[n] = L'\0';
    return static_cast<size_t>(n);
}

static size_t wide_to_utf8(const wchar_t *w, size_t wlen, char *out, size_t out_cap) {
    if (!w || wlen == 0 || !out || out_cap == 0) {
        if (out && out_cap > 0) out[0] = '\0';
        return 0;
    }
    if (out_cap == 1) {
        out[0] = '\0';
        return 0;
    }
    int max_bytes = static_cast<int>(out_cap - 1);
    int n = WideCharToMultiByte(
        CP_UTF8, 0, w, static_cast<int>(wlen),
        out, max_bytes, nullptr, nullptr
    );
    if (n == 0 && GetLastError() == ERROR_INSUFFICIENT_BUFFER) {
        size_t used_bytes = 0;
        size_t fit_wlen = 0;
        while (fit_wlen < wlen) {
            uint32_t c = static_cast<uint32_t>(w[fit_wlen]);
            size_t step_w = 1;
            size_t step_b = 0;
            if (c >= 0xD800u && c <= 0xDBFFu && fit_wlen + 1 < wlen &&
                w[fit_wlen + 1] >= 0xDC00u && w[fit_wlen + 1] <= 0xDFFFu) {
                step_w = 2;
                step_b = 4;
            } else if (c < 0x80u) {
                step_b = 1;
            } else if (c < 0x800u) {
                step_b = 2;
            } else {
                step_b = 3;
            }
            if (used_bytes + step_b > out_cap - 1) {
                break;
            }
            used_bytes += step_b;
            fit_wlen += step_w;
        }
        if (fit_wlen > 0) {
            n = WideCharToMultiByte(
                CP_UTF8, 0, w, static_cast<int>(fit_wlen),
                out, max_bytes, nullptr, nullptr
            );
        }
    }
    if (n < 0) n = 0;
    out[n] = '\0';
    return static_cast<size_t>(n);
}

// Fast zero-CRT-formatting helper for magnifier RGB/HEX readout
static size_t format_mag_pill(int32_t x, int32_t y, uint32_t argb, wchar_t *out, size_t cap) {
    if (!out || cap < 36) return 0;
    size_t pos = 0;
    auto push_ch = [&](wchar_t ch) {
        if (pos + 1 < cap) out[pos++] = ch;
    };
    auto push_i32 = [&](int32_t v) {
        if (v < 0) {
            push_ch(L'-');
            v = -v;
        }
        wchar_t tmp[12];
        size_t n = 0;
        uint32_t uv = static_cast<uint32_t>(v);
        do {
            tmp[n++] = static_cast<wchar_t>(L'0' + (uv % 10u));
            uv /= 10u;
        } while (uv > 0u && n < 12);
        while (n > 0) push_ch(tmp[--n]);
    };
    static const wchar_t HEX[16] = {
        L'0', L'1', L'2', L'3', L'4', L'5', L'6', L'7',
        L'8', L'9', L'A', L'B', L'C', L'D', L'E', L'F'
    };
    auto push_hex2 = [&](uint32_t byte_val) {
        push_ch(HEX[(byte_val >> 4) & 0xFu]);
        push_ch(HEX[byte_val & 0xFu]);
    };
    push_ch(L'(');
    push_i32(x);
    push_ch(L',');
    push_i32(y);
    push_ch(L')');
    push_ch(L' ');
    push_ch(L'#');
    push_hex2((argb >> 16) & 0xFFu);
    push_hex2((argb >> 8) & 0xFFu);
    push_hex2(argb & 0xFFu);
    out[pos] = L'\0';
    return pos;
}

struct TextFmtSlot {
    uint32_t font_px_10 = 0;
    uint32_t flags = 0;
    uint64_t lru_tick = 0;
    IDWriteTextFormat *fmt = nullptr;
};

struct ImageSlot {
    uint32_t id = 0;
    uint32_t w = 0;
    uint32_t h = 0;
    ID2D1Bitmap1 *bmp = nullptr;
};

struct IconGeom {
    ID2D1PathGeometry *stroke_geom = nullptr;
    ID2D1PathGeometry *fill_geom = nullptr;
    ID2D1PathGeometry *dashed_geom = nullptr;
    bool built = false;
};

struct ZshotWindow;

struct ZshotRenderer {
    bool com_owned = false;
    bool device_owned = false;

    ID3D11Device *d3d_device = nullptr;
    ID3D11DeviceContext *d3d_ctx = nullptr;
    IDXGIDevice *dxgi_device = nullptr;
    IDXGIFactory2 *dxgi_factory = nullptr;
    ID2D1Factory1 *d2d_factory = nullptr;
    ID2D1Device *d2d_device = nullptr;
    ID2D1DeviceContext *d2d_ctx = nullptr;
    IDCompositionDevice *dcomp_device = nullptr;
    IDWriteFactory *dwrite_factory = nullptr;

    ID2D1SolidColorBrush *brush = nullptr;
    ID2D1StrokeStyle *stroke_round = nullptr;
    ID2D1StrokeStyle *stroke_flat = nullptr;
    ID2D1StrokeStyle *stroke_icon_dashed = nullptr;
    ID2D1StrokeStyle *stroke_ui_dashed = nullptr;
    float ui_dashed_phase = -9999.0f;

    TextFmtSlot fmt_cache[ZSHOT_TEXT_FMT_CACHE_CAP];
    uint64_t fmt_tick = 0;

    IconGeom icons[ZSHOT_ICON_COUNT];

    ImageSlot *images = nullptr;
    size_t image_count = 0;
    size_t image_cap = 0;
    uint32_t next_img_id = 1u;

    HCURSOR cursors[9] = {};

    // Zero-alloc event ring + optional direct @c_fn callback
    ZshotUiEvent ev_ring[ZSHOT_EV_RING_CAP];
    size_t ev_head = 0;
    size_t ev_count = 0;
    uint64_t ev_seq = 0;
    bool ime_commit_queued = false;

    char ime_preedit[ZSHOT_IME_BUF_CAP];
    size_t ime_preedit_len = 0;
    char ime_commit[ZSHOT_IME_BUF_CAP];
    size_t ime_commit_len = 0;

    ZshotWindow *windows_head = nullptr;
};

struct ZshotWindow {
    ZshotRenderer *ren = nullptr;
    ZshotWindow *next = nullptr;

    uint32_t kind = 0;
    HWND hwnd = nullptr;
    bool no_activate = false;
    bool visible = false;
    bool hidden = true;
    bool sentinel_armed = false;
    bool has_two_visuals = false;
    bool has_cutout_rgn = false;
    bool placed_once = false;
    bool pending_commit = false;
    bool destroying = false;

    int32_t vx = 0;
    int32_t vy = 0;
    int32_t width = 1;
    int32_t height = 1;
    int32_t min_w = 0;
    int32_t min_h = 0;

    uint32_t cursor_id = ZSHOT_CURSOR_ARROW;
    int32_t ime_x = -1;
    int32_t ime_y = -1;
    wchar_t high_surrogate = 0;

    // DirectComposition tree
    IDCompositionTarget *comp_target = nullptr;
    IDCompositionVisual *root_visual = nullptr;
    IDCompositionVisual *freeze_visual = nullptr; // overlay only (visual 0)
    IDCompositionVisual *ui_visual = nullptr;     // overlay visual 1 / single visual on pin & settings

    // Overlay freeze swapchain + GPU magnifier/pixel sampler
    IDXGISwapChain1 *freeze_swap = nullptr;
    uint32_t freeze_w = 0;
    uint32_t freeze_h = 0;
    ID3D11Texture2D *freeze_src_tex = nullptr;
    uint32_t freeze_src_w = 0;
    uint32_t freeze_src_h = 0;
    ID2D1Bitmap1 *freeze_d2d_bmp = nullptr;
    ID3D11Texture2D *mag_srv_tex = nullptr;
    ID2D1Bitmap1 *mag_d2d_bmp = nullptr;
    ID3D11Texture2D *pixel_staging_1x1 = nullptr;
    int32_t cached_px_x = -1;
    int32_t cached_px_y = -1;
    uint32_t cached_px_argb = 0xFF000000u;

    // UI D2D1 swapchain
    IDXGISwapChain1 *ui_swap = nullptr;
    uint32_t ui_w = 0;
    uint32_t ui_h = 0;
    ID2D1Bitmap1 *ui_target_bmp = nullptr;
};

static inline ZshotRenderer *as_ren(uint64_t h) {
    return reinterpret_cast<ZshotRenderer *>(static_cast<uintptr_t>(h));
}

static inline ZshotWindow *as_win(uint64_t h) {
    return reinterpret_cast<ZshotWindow *>(static_cast<uintptr_t>(h));
}

static inline uint64_t to_handle(void *p) {
    return static_cast<uint64_t>(reinterpret_cast<uintptr_t>(p));
}

static void push_event(ZshotRenderer *ren, const ZshotUiEvent &ev) {
    if (!ren) return;
    ren->ev_seq++;
    if (ren->ev_count == ZSHOT_EV_RING_CAP) {
        // Drop oldest on overflow so recent input is never lost
        ren->ev_head = (ren->ev_head + 1u) % ZSHOT_EV_RING_CAP;
        ren->ev_count--;
    }
    size_t tail = (ren->ev_head + ren->ev_count) % ZSHOT_EV_RING_CAP;
    ren->ev_ring[tail] = ev;
    ren->ev_count++;
    if (ev.kind == ZSHOT_UI_EV_IME_COMMIT) {
        ren->ime_commit_queued = true;
    }
}

static void set_excluded_from_capture(HWND hwnd, bool excluded) {
    if (!hwnd) return;
    const DWORD wanted = excluded ? ZSHOT_WDA_EXCLUDEFROMCAPTURE : WDA_NONE;
    DWORD aff = 0;
    if (GetWindowDisplayAffinity(hwnd, &aff) && aff == wanted) {
        return;
    }
    SetWindowDisplayAffinity(hwnd, wanted);
}

static void apply_ime_position(ZshotWindow *win) {
    if (!win || !win->hwnd || win->ime_x < 0 || win->ime_y < 0) return;
    HIMC himc = ImmGetContext(win->hwnd);
    if (!himc) return;
    COMPOSITIONFORM cf = {};
    cf.dwStyle = CFS_POINT;
    cf.ptCurrentPos.x = win->ime_x;
    cf.ptCurrentPos.y = win->ime_y;
    ImmSetCompositionWindow(himc, &cf);

    CANDIDATEFORM cand = {};
    cand.dwIndex = 0;
    cand.dwStyle = CFS_CANDIDATEPOS;
    cand.ptCurrentPos.x = win->ime_x;
    cand.ptCurrentPos.y = win->ime_y + 24;
    ImmSetCandidateWindow(himc, &cand);

    ImmReleaseContext(win->hwnd, himc);
}

static HCURSOR cursor_for_id(ZshotRenderer *ren, uint32_t id) {
    if (!ren) return LoadCursorW(nullptr, IDC_ARROW);
    if (id < 9u && ren->cursors[id]) return ren->cursors[id];
    return ren->cursors[0] ? ren->cursors[0] : LoadCursorW(nullptr, IDC_ARROW);
}

static void set_window_cursor(ZshotWindow *win, uint32_t cursor_id) {
    if (!win) return;
    bool changed = (win->cursor_id != cursor_id);
    win->cursor_id = cursor_id;
    if (changed && win->hwnd && IsWindowVisible(win->hwnd)) {
        if (GetCapture() == win->hwnd) {
            SetCursor(cursor_for_id(win->ren, cursor_id));
            return;
        }
        POINT pt = {};
        if (GetCursorPos(&pt) && WindowFromPoint(pt) == win->hwnd) {
            POINT cpt = pt;
            RECT cr = {};
            if (ScreenToClient(win->hwnd, &cpt) && GetClientRect(win->hwnd, &cr) && PtInRect(&cr, cpt)) {
                SetCursor(cursor_for_id(win->ren, cursor_id));
            }
        }
    }
}

static LRESULT CALLBACK zshot_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_NCCREATE) {
        auto *cs = reinterpret_cast<CREATESTRUCTW *>(lp);
        if (cs && cs->lpCreateParams) {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(cs->lpCreateParams));
        }
        return DefWindowProcW(hwnd, msg, wp, lp);
    }

    auto *win = reinterpret_cast<ZshotWindow *>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
    if (!win || !win->ren) {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    ZshotRenderer *ren = win->ren;

    // Hidden cached overlay guard: NEVER allow WM_DISPLAYCHANGE or unexpected ShowWindow
    // to unhide the cached overlay window while hidden!
    if (win->kind == ZSHOT_WIN_OVERLAY && win->hidden) {
        switch (msg) {
            case WM_DISPLAYCHANGE:
                if (IsWindowVisible(hwnd)) {
                    ShowWindow(hwnd, SW_HIDE);
                }
                return 0;
            case WM_WINDOWPOSCHANGING: {
                auto *wp_pos = reinterpret_cast<WINDOWPOS *>(lp);
                if (wp_pos) {
                    wp_pos->flags &= ~static_cast<UINT>(SWP_SHOWWINDOW);
                }
                return 0;
            }
            case WM_SHOWWINDOW:
                if (wp == TRUE) {
                    ShowWindow(hwnd, SW_HIDE);
                }
                return 0;
            case WM_SIZE:
                return 0;
            case WM_MOUSEMOVE:
            case WM_LBUTTONDOWN:
            case WM_RBUTTONDOWN:
            case WM_MBUTTONDOWN:
            case WM_LBUTTONUP:
            case WM_RBUTTONUP:
            case WM_MBUTTONUP:
            case WM_MOUSEWHEEL:
            case WM_KEYDOWN:
            case WM_KEYUP:
            case WM_CHAR:
                if (IsWindowVisible(hwnd)) {
                    ShowWindow(hwnd, SW_HIDE);
                }
                return 0;
            default:
                break;
        }
    }

    ZshotUiEvent ev = {};
    ev.win_kind = win->kind;
    ev.win_handle = to_handle(win);

    switch (msg) {
        case WM_ERASEBKGND:
            return 1;

        case WM_PAINT: {
            PAINTSTRUCT ps;
            BeginPaint(hwnd, &ps);
            EndPaint(hwnd, &ps);
            return 0;
        }

        case WM_MOUSEACTIVATE:
            if (win->no_activate) {
                return MA_NOACTIVATE;
            }
            return DefWindowProcW(hwnd, msg, wp, lp);

        case WM_SETCURSOR:
            if (LOWORD(lp) == HTCLIENT) {
                SetCursor(cursor_for_id(ren, win->cursor_id));
                return TRUE;
            }
            return DefWindowProcW(hwnd, msg, wp, lp);

        case ZSHOT_WM_DPICHANGED:
            if (win->kind == ZSHOT_WIN_OVERLAY || win->kind == ZSHOT_WIN_PIN || win->kind == ZSHOT_WIN_PIN_TOOLBAR) {
                // Physical-pixel windows managed directly in virtual-desktop coordinates;
                // never allow Win32 DPI auto-rescaling across mixed-DPI multi-monitor spans.
                return 0;
            }
            if (win->kind == ZSHOT_WIN_SETTINGS) {
                HICON hicon_big = nullptr;
                HICON hicon_sm = nullptr;
                load_app_icons(hwnd, &hicon_big, &hicon_sm);
                if (hicon_big) {
                    SendMessageW(hwnd, WM_SETICON, ICON_BIG, reinterpret_cast<LPARAM>(hicon_big));
                }
                if (hicon_sm) {
                    SendMessageW(hwnd, WM_SETICON, ICON_SMALL, reinterpret_cast<LPARAM>(hicon_sm));
                }
            }
            return DefWindowProcW(hwnd, msg, wp, lp);

        case WM_GETMINMAXINFO:
            if (win->kind == ZSHOT_WIN_SETTINGS && (win->min_w > 0 || win->min_h > 0)) {
                auto *mmi = reinterpret_cast<MINMAXINFO *>(lp);
                if (mmi) {
                    if (win->min_w > 0) mmi->ptMinTrackSize.x = win->min_w;
                    if (win->min_h > 0) mmi->ptMinTrackSize.y = win->min_h;
                    return 0;
                }
            }
            return DefWindowProcW(hwnd, msg, wp, lp);

        case WM_SIZE: {
            if (wp != SIZE_MINIMIZED) {
                int32_t nw = static_cast<int32_t>(LOWORD(lp));
                int32_t nh = static_cast<int32_t>(HIWORD(lp));
                if (nw > 0 && nh > 0) {
                    win->width = nw;
                    win->height = nh;
                    ev.kind = ZSHOT_UI_EV_RESIZE;
                    ev.data1 = nw;
                    ev.data2 = nh;
                    push_event(ren, ev);
                }
            }
            return 0;
        }

        case WM_CLOSE:
            // Never post WM_QUIT! Let the application hide/close only this window cleanly.
            ev.kind = ZSHOT_UI_EV_CLOSE;
            push_event(ren, ev);
            return 0;

        case WM_SETFOCUS:
            ev.kind = ZSHOT_UI_EV_FOCUS;
            ev.data1 = 1;
            push_event(ren, ev);
            return 0;

        case WM_KILLFOCUS:
            ev.kind = ZSHOT_UI_EV_FOCUS;
            ev.data1 = 0;
            push_event(ren, ev);
            return 0;

        case WM_TIMER:
            ev.kind = ZSHOT_UI_EV_TIMER;
            ev.data1 = static_cast<int64_t>(wp);
            push_event(ren, ev);
            return 0;

        case ZSHOT_REN_WM_READY_SENTINEL:
            ev.kind = ZSHOT_UI_EV_READY_SENTINEL;
            push_event(ren, ev);
            return 0;

        case WM_MOUSEMOVE:
            ev.kind = ZSHOT_UI_EV_MOUSE_MOVE;
            ev.x = static_cast<float>(GET_X_LPARAM(lp));
            ev.y = static_cast<float>(GET_Y_LPARAM(lp));
            ev.mods = current_mods();
            push_event(ren, ev);
            return 0;

        case WM_LBUTTONDOWN:
        case WM_RBUTTONDOWN:
        case WM_MBUTTONDOWN: {
            uint32_t btn = (msg == WM_LBUTTONDOWN) ? 0u : ((msg == WM_RBUTTONDOWN) ? 1u : 2u);
            if (msg == WM_LBUTTONDOWN && !win->no_activate) {
                SetCapture(hwnd);
            }
            ev.kind = ZSHOT_UI_EV_MOUSE_DOWN;
            ev.x = static_cast<float>(GET_X_LPARAM(lp));
            ev.y = static_cast<float>(GET_Y_LPARAM(lp));
            ev.button = btn;
            ev.mods = current_mods();
            push_event(ren, ev);
            return 0;
        }

        case WM_LBUTTONUP:
        case WM_RBUTTONUP:
        case WM_MBUTTONUP: {
            uint32_t btn = (msg == WM_LBUTTONUP) ? 0u : ((msg == WM_RBUTTONUP) ? 1u : 2u);
            if (msg == WM_LBUTTONUP && GetCapture() == hwnd) {
                ReleaseCapture();
            }
            ev.kind = ZSHOT_UI_EV_MOUSE_UP;
            ev.x = static_cast<float>(GET_X_LPARAM(lp));
            ev.y = static_cast<float>(GET_Y_LPARAM(lp));
            ev.button = btn;
            ev.mods = current_mods();
            push_event(ren, ev);
            return 0;
        }

        case WM_LBUTTONDBLCLK:
        case WM_RBUTTONDBLCLK:
        case WM_MBUTTONDBLCLK: {
            uint32_t btn = (msg == WM_LBUTTONDBLCLK) ? 0u : ((msg == WM_RBUTTONDBLCLK) ? 1u : 2u);
            ev.kind = ZSHOT_UI_EV_MOUSE_DBLCLK;
            ev.x = static_cast<float>(GET_X_LPARAM(lp));
            ev.y = static_cast<float>(GET_Y_LPARAM(lp));
            ev.button = btn;
            ev.mods = current_mods();
            push_event(ren, ev);
            return 0;
        }

        case WM_MOUSEWHEEL: {
            POINT pt = {GET_X_LPARAM(lp), GET_Y_LPARAM(lp)};
            ScreenToClient(hwnd, &pt);
            ev.kind = ZSHOT_UI_EV_WHEEL;
            ev.x = static_cast<float>(pt.x);
            ev.y = static_cast<float>(pt.y);
            ev.mods = current_mods();
            ev.data1 = static_cast<int64_t>(GET_WHEEL_DELTA_WPARAM(wp));
            push_event(ren, ev);
            return 0;
        }

        case WM_KEYDOWN:
        case WM_SYSKEYDOWN: {
            ev.kind = ZSHOT_UI_EV_KEY_DOWN;
            ev.mods = current_mods();
            ev.data1 = static_cast<int64_t>(wp);
            ev.data2 = static_cast<int64_t>(lp);
            push_event(ren, ev);
            if (msg == WM_SYSKEYDOWN && wp == VK_F4 && win->kind == ZSHOT_WIN_SETTINGS) {
                return DefWindowProcW(hwnd, msg, wp, lp);
            }
            return 0;
        }

        case WM_KEYUP:
        case WM_SYSKEYUP: {
            ev.kind = ZSHOT_UI_EV_KEY_UP;
            ev.mods = current_mods();
            ev.data1 = static_cast<int64_t>(wp);
            ev.data2 = static_cast<int64_t>(lp);
            push_event(ren, ev);
            return 0;
        }

        case WM_CHAR: {
            uint32_t ch = static_cast<uint32_t>(wp);
            if (ch >= 0xD800u && ch <= 0xDBFFu) {
                win->high_surrogate = static_cast<wchar_t>(ch);
                return 0;
            }
            uint32_t scalar = ch;
            if (ch >= 0xDC00u && ch <= 0xDFFFu) {
                if (win->high_surrogate != 0) {
                    scalar = 0x10000u +
                             ((static_cast<uint32_t>(win->high_surrogate) - 0xD800u) << 10) +
                             (ch - 0xDC00u);
                    win->high_surrogate = 0;
                } else {
                    return 0;
                }
            } else {
                win->high_surrogate = 0;
            }
            // Skip ASCII control chars (handled via WM_KEYDOWN)
            if (scalar < 0x20u || scalar == 0x7Fu) {
                return 0;
            }
            ev.kind = ZSHOT_UI_EV_CHAR;
            ev.mods = current_mods();
            ev.data1 = static_cast<int64_t>(scalar);
            push_event(ren, ev);
            return 0;
        }

        case WM_IME_STARTCOMPOSITION:
            apply_ime_position(win);
            return 0;

        case WM_IME_COMPOSITION: {
            if (lp == 0) {
                ren->ime_preedit_len = 0;
                ren->ime_preedit[0] = '\0';
                ev.kind = ZSHOT_UI_EV_IME_PREEDIT;
                ev.data1 = 0;
                push_event(ren, ev);
                apply_ime_position(win);
                return DefWindowProcW(hwnd, msg, wp, lp);
            }
            HIMC himc = ImmGetContext(hwnd);
            if (!himc) return DefWindowProcW(hwnd, msg, wp, lp);
            bool committed = false;
            // Handle GCS_RESULTSTR before GCS_COMPSTR so compound Pinyin updates
            // commit the confirmed prefix first, then keep any remaining preedit suffix.
            if (lp & GCS_RESULTSTR) {
                LONG bytes = ImmGetCompositionStringW(himc, GCS_RESULTSTR, nullptr, 0);
                if (bytes > 0) {
                    size_t wlen = static_cast<size_t>(bytes) / sizeof(wchar_t);
                    wchar_t wstack[256];
                    wchar_t *wbuf = wstack;
                    if (wlen >= 256) {
                        wbuf = static_cast<wchar_t *>(zalloc((wlen + 1) * sizeof(wchar_t)));
                    }
                    if (wbuf) {
                        ImmGetCompositionStringW(himc, GCS_RESULTSTR, wbuf, static_cast<DWORD>(bytes));
                        wbuf[wlen] = L'\0';
                        ren->ime_commit_len = wide_to_utf8(wbuf, wlen, ren->ime_commit, ZSHOT_IME_BUF_CAP);
                        ren->ime_preedit_len = 0;
                        ren->ime_preedit[0] = '\0';
                        if (wbuf != wstack) zfree(wbuf);
                        ev.kind = ZSHOT_UI_EV_IME_COMMIT;
                        ev.data1 = static_cast<int64_t>(ren->ime_commit_len);
                        push_event(ren, ev);
                        committed = true;
                    }
                }
            }
            if (lp & GCS_COMPSTR) {
                LONG bytes = ImmGetCompositionStringW(himc, GCS_COMPSTR, nullptr, 0);
                if (bytes >= 0) {
                    size_t wlen = static_cast<size_t>(bytes) / sizeof(wchar_t);
                    wchar_t wstack[256];
                    wchar_t *wbuf = wstack;
                    if (wlen >= 256) {
                        wbuf = static_cast<wchar_t *>(zalloc((wlen + 1) * sizeof(wchar_t)));
                    }
                    if (wbuf) {
                        if (bytes > 0) {
                            ImmGetCompositionStringW(himc, GCS_COMPSTR, wbuf, static_cast<DWORD>(bytes));
                        }
                        wbuf[wlen] = L'\0';
                        ren->ime_preedit_len = wide_to_utf8(wbuf, wlen, ren->ime_preedit, ZSHOT_IME_BUF_CAP);
                        if (wbuf != wstack) zfree(wbuf);
                        ev.kind = ZSHOT_UI_EV_IME_PREEDIT;
                        ev.data1 = static_cast<int64_t>(ren->ime_preedit_len);
                        push_event(ren, ev);
                    }
                }
            }
            ImmReleaseContext(hwnd, himc);
            apply_ime_position(win);
            if (committed) {
                LPARAM remaining = lp & ~static_cast<LPARAM>(GCS_RESULTSTR);
                return remaining ? DefWindowProcW(hwnd, msg, wp, remaining) : 0;
            }
            return DefWindowProcW(hwnd, msg, wp, lp);
        }

        case WM_IME_ENDCOMPOSITION:
            if (ren->ime_preedit_len > 0) {
                ren->ime_preedit_len = 0;
                ren->ime_preedit[0] = '\0';
                ev.kind = ZSHOT_UI_EV_IME_PREEDIT;
                ev.data1 = 0;
                push_event(ren, ev);
            }
            return 0;

        default:
            break;
    }

    return DefWindowProcW(hwnd, msg, wp, lp);
}

static bool register_window_classes() {
    static bool registered = false;
    if (registered) return true;
    HINSTANCE hinst = GetModuleHandleW(nullptr);
    HICON hicon_big = nullptr;
    HICON hicon_sm = nullptr;
    load_app_icons(nullptr, &hicon_big, &hicon_sm);
    const wchar_t *names[3] = {
        L"ZshotOverlayWindow",
        L"ZshotPinWindow",
        L"ZshotSettingsWindow",
    };
    for (int i = 0; i < 3; ++i) {
        WNDCLASSEXW wc = {};
        wc.cbSize = sizeof(wc);
        wc.style = CS_DBLCLKS;
        wc.lpfnWndProc = zshot_wndproc;
        wc.hInstance = hinst;
        wc.hIcon = hicon_big;
        wc.hIconSm = hicon_sm;
        wc.hCursor = LoadCursorW(nullptr, IDC_ARROW);
        wc.lpszClassName = names[i];
        ATOM atom = RegisterClassExW(&wc);
        if (atom == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS) {
            return false;
        }
    }
    registered = true;
    return true;
}

static HRESULT create_comp_swapchain(
    ZshotRenderer *ren, uint32_t w, uint32_t h, DXGI_ALPHA_MODE alpha_mode, IDXGISwapChain1 **out_swap
) {
    if (!ren || !ren->dxgi_factory || !ren->d3d_device || !out_swap) return E_INVALIDARG;
    DXGI_SWAP_CHAIN_DESC1 desc = {};
    desc.Width = (w > 0) ? w : 1u;
    desc.Height = (h > 0) ? h : 1u;
    desc.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
    desc.Stereo = FALSE;
    desc.SampleDesc.Count = 1;
    desc.SampleDesc.Quality = 0;
    desc.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
    desc.BufferCount = 2;
    desc.Scaling = DXGI_SCALING_STRETCH;
    desc.SwapEffect = DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL;
    desc.AlphaMode = alpha_mode;
    desc.Flags = 0;
    HRESULT hr = ren->dxgi_factory->CreateSwapChainForComposition(
        ren->d3d_device, &desc, nullptr, out_swap
    );
    if (FAILED(hr) && alpha_mode == DXGI_ALPHA_MODE_IGNORE) {
        desc.AlphaMode = DXGI_ALPHA_MODE_PREMULTIPLIED;
        hr = ren->dxgi_factory->CreateSwapChainForComposition(
            ren->d3d_device, &desc, nullptr, out_swap
        );
    }
    return hr;
}

static HRESULT ensure_ui_swapchain(ZshotRenderer *ren, ZshotWindow *win, uint32_t w, uint32_t h) {
    w = (w > 0) ? w : 1u;
    h = (h > 0) ? h : 1u;
    if (win->ui_swap && win->ui_target_bmp && win->ui_w == w && win->ui_h == h) {
        return S_OK;
    }

    ren->d2d_ctx->SetTarget(nullptr);
    safe_release(win->ui_target_bmp);

    HRESULT hr = S_OK;
    if (win->ui_swap) {
        hr = win->ui_swap->ResizeBuffers(2, w, h, DXGI_FORMAT_B8G8R8A8_UNORM, 0);
        if (FAILED(hr)) {
            if (win->ui_visual) win->ui_visual->SetContent(nullptr);
            safe_release(win->ui_swap);
        }
    }
    if (!win->ui_swap) {
        hr = create_comp_swapchain(ren, w, h, DXGI_ALPHA_MODE_PREMULTIPLIED, &win->ui_swap);
        if (FAILED(hr)) return hr;
        if (win->ui_visual) {
            win->ui_visual->SetContent(win->ui_swap);
        }
    }

    IDXGISurface *surf = nullptr;
    hr = win->ui_swap->GetBuffer(0, __uuidof(IDXGISurface), reinterpret_cast<void **>(&surf));
    if (FAILED(hr)) return hr;

    D2D1_BITMAP_PROPERTIES1 props = {};
    props.pixelFormat.format = DXGI_FORMAT_B8G8R8A8_UNORM;
    props.pixelFormat.alphaMode = D2D1_ALPHA_MODE_PREMULTIPLIED;
    props.dpiX = 96.0f;
    props.dpiY = 96.0f;
    props.bitmapOptions = D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW;

    hr = ren->d2d_ctx->CreateBitmapFromDxgiSurface(surf, &props, &win->ui_target_bmp);
    safe_release(surf);
    if (FAILED(hr)) return hr;

    win->ui_w = w;
    win->ui_h = h;
    return S_OK;
}

static HRESULT ensure_freeze_swapchain(ZshotRenderer *ren, ZshotWindow *win, uint32_t w, uint32_t h) {
    w = (w > 0) ? w : 1u;
    h = (h > 0) ? h : 1u;
    if (win->freeze_swap && win->freeze_w == w && win->freeze_h == h) {
        return S_OK;
    }
    HRESULT hr = S_OK;
    if (win->freeze_swap) {
        hr = win->freeze_swap->ResizeBuffers(2, w, h, DXGI_FORMAT_B8G8R8A8_UNORM, 0);
        if (FAILED(hr)) {
            if (win->freeze_visual) win->freeze_visual->SetContent(nullptr);
            safe_release(win->freeze_swap);
        }
    }
    if (!win->freeze_swap) {
        hr = create_comp_swapchain(ren, w, h, DXGI_ALPHA_MODE_IGNORE, &win->freeze_swap);
        if (FAILED(hr)) return hr;
    }
    win->freeze_w = w;
    win->freeze_h = h;
    return S_OK;
}

static HRESULT init_window_dcomp(ZshotRenderer *ren, ZshotWindow *win, bool two_visuals) {
    if (!ren || !ren->dcomp_device || !win || !win->hwnd) return E_INVALIDARG;
    HRESULT hr = ren->dcomp_device->CreateTargetForHwnd(win->hwnd, TRUE, &win->comp_target);
    if (FAILED(hr)) return hr;

    hr = ren->dcomp_device->CreateVisual(&win->root_visual);
    if (FAILED(hr)) return hr;

    hr = ren->dcomp_device->CreateVisual(&win->ui_visual);
    if (FAILED(hr)) return hr;

    if (two_visuals) {
        hr = ren->dcomp_device->CreateVisual(&win->freeze_visual);
        if (FAILED(hr)) return hr;
        // CRITICAL DirectComposition Z-order:
        // AddVisual(ui, TRUE, freeze) explicitly places UI strictly ABOVE freeze!
        hr = win->root_visual->AddVisual(win->freeze_visual, FALSE, nullptr);
        if (FAILED(hr)) return hr;
        hr = win->root_visual->AddVisual(win->ui_visual, TRUE, win->freeze_visual);
        if (FAILED(hr)) return hr;
        win->has_two_visuals = true;
    } else {
        hr = win->root_visual->AddVisual(win->ui_visual, FALSE, nullptr);
        if (FAILED(hr)) return hr;
        win->has_two_visuals = false;
    }

    hr = win->comp_target->SetRoot(win->root_visual);
    if (FAILED(hr)) return hr;
    return ren->dcomp_device->Commit();
}

static void unlink_and_destroy_window(ZshotRenderer *ren, ZshotWindow *win) {
    if (!win) return;
    win->destroying = true;
    if (ren) {
        ZshotWindow **pp = &ren->windows_head;
        while (*pp) {
            if (*pp == win) {
                *pp = win->next;
                break;
            }
            pp = &((*pp)->next);
        }
        if (ren->d2d_ctx) ren->d2d_ctx->SetTarget(nullptr);
    }
    if (win->freeze_visual) win->freeze_visual->SetContent(nullptr);
    if (win->ui_visual) win->ui_visual->SetContent(nullptr);
    if (ren && ren->dcomp_device) ren->dcomp_device->Commit();

    safe_release(win->ui_target_bmp);
    safe_release(win->ui_swap);
    safe_release(win->freeze_d2d_bmp);
    safe_release(win->freeze_src_tex);
    safe_release(win->mag_d2d_bmp);
    safe_release(win->mag_srv_tex);
    safe_release(win->pixel_staging_1x1);
    safe_release(win->freeze_swap);
    safe_release(win->ui_visual);
    safe_release(win->freeze_visual);
    safe_release(win->root_visual);
    safe_release(win->comp_target);

    if (win->hwnd) {
        SetWindowLongPtrW(win->hwnd, GWLP_USERDATA, 0);
        DestroyWindow(win->hwnd);
        win->hwnd = nullptr;
    }
    zfree(win);
}

// ---- DirectWrite TextFormat LRU cache ---------------------------------------

static IDWriteTextFormat *get_text_format(ZshotRenderer *ren, float font_px, uint32_t flags) {
    if (!ren || !ren->dwrite_factory) return nullptr;
    if (font_px < 4.0f) font_px = 4.0f;
    if (font_px > 256.0f) font_px = 256.0f;
    uint32_t px10 = static_cast<uint32_t>(font_px * 10.0f + 0.5f);
    uint32_t key_flags = flags & 0x7Fu;
    ren->fmt_tick++;

    size_t empty_idx = ZSHOT_TEXT_FMT_CACHE_CAP;
    size_t lru_idx = 0;
    uint64_t lru_min = UINT64_MAX;

    for (size_t i = 0; i < ZSHOT_TEXT_FMT_CACHE_CAP; ++i) {
        TextFmtSlot &s = ren->fmt_cache[i];
        if (s.fmt && s.font_px_10 == px10 && s.flags == key_flags) {
            s.lru_tick = ren->fmt_tick;
            return s.fmt;
        }
        if (!s.fmt && empty_idx == ZSHOT_TEXT_FMT_CACHE_CAP) {
            empty_idx = i;
        } else if (s.fmt && s.lru_tick < lru_min) {
            lru_min = s.lru_tick;
            lru_idx = i;
        }
    }

    size_t slot_idx = (empty_idx < ZSHOT_TEXT_FMT_CACHE_CAP) ? empty_idx : lru_idx;
    safe_release(ren->fmt_cache[slot_idx].fmt);

    const wchar_t *family = (key_flags & ZSHOT_TEXT_MONO) ? L"Consolas" : L"Microsoft YaHei UI";
    DWRITE_FONT_WEIGHT weight =
        (key_flags & ZSHOT_TEXT_BOLD) ? DWRITE_FONT_WEIGHT_SEMI_BOLD : DWRITE_FONT_WEIGHT_NORMAL;

    IDWriteTextFormat *fmt = nullptr;
    HRESULT hr = ren->dwrite_factory->CreateTextFormat(
        family, nullptr, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL,
        static_cast<float>(px10) * 0.1f, L"", &fmt
    );
    if (FAILED(hr) || !fmt) return nullptr;

    uint32_t halign = key_flags & 3u;
    if (halign == ZSHOT_TEXT_ALIGN_CENTER) {
        fmt->SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
    } else if (halign == ZSHOT_TEXT_ALIGN_RIGHT) {
        fmt->SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING);
    } else {
        fmt->SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
    }

    fmt->SetParagraphAlignment(
        (key_flags & ZSHOT_TEXT_VALIGN_CENTER)
            ? DWRITE_PARAGRAPH_ALIGNMENT_CENTER
            : DWRITE_PARAGRAPH_ALIGNMENT_NEAR
    );

    fmt->SetWordWrapping(
        (key_flags & ZSHOT_TEXT_WRAP) ? DWRITE_WORD_WRAPPING_WRAP : DWRITE_WORD_WRAPPING_NO_WRAP
    );

    if (key_flags & ZSHOT_TEXT_ELLIPSIS) {
        IDWriteInlineObject *ellipsis = nullptr;
        if (SUCCEEDED(ren->dwrite_factory->CreateEllipsisTrimmingSign(fmt, &ellipsis))) {
            DWRITE_TRIMMING trim = {};
            trim.granularity = DWRITE_TRIMMING_GRANULARITY_CHARACTER;
            fmt->SetTrimming(&trim, ellipsis);
            safe_release(ellipsis);
        }
    }

    ren->fmt_cache[slot_idx].font_px_10 = px10;
    ren->fmt_cache[slot_idx].flags = key_flags;
    ren->fmt_cache[slot_idx].lru_tick = ren->fmt_tick;
    ren->fmt_cache[slot_idx].fmt = fmt;
    return fmt;
}

// ---- Exact 27 Vector Icon Path Builders (24x24 canonical space, stroke 1.75) -

static inline D2D1_POINT_2F pt2(float x, float y) {
    D2D1_POINT_2F p = {x, y};
    return p;
}

static inline D2D1_ARC_SEGMENT arc_seg(float ex, float ey, float rx, float ry, bool large_arc, bool cw) {
    D2D1_ARC_SEGMENT a = {};
    a.point = pt2(ex, ey);
    a.size = {rx, ry};
    a.rotationAngle = 0.0f;
    a.sweepDirection = cw ? D2D1_SWEEP_DIRECTION_CLOCKWISE : D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE;
    a.arcSize = large_arc ? D2D1_ARC_SIZE_LARGE : D2D1_ARC_SIZE_SMALL;
    return a;
}

static void sink_line(ID2D1GeometrySink *s, float x0, float y0, float x1, float y1) {
    s->BeginFigure(pt2(x0, y0), D2D1_FIGURE_BEGIN_HOLLOW);
    s->AddLine(pt2(x1, y1));
    s->EndFigure(D2D1_FIGURE_END_OPEN);
}

static void sink_round_rect(ID2D1GeometrySink *s, float x, float y, float w, float h, float r, bool filled) {
    if (r > w * 0.5f) r = w * 0.5f;
    if (r > h * 0.5f) r = h * 0.5f;
    float x1 = x + w;
    float y1 = y + h;
    s->BeginFigure(pt2(x + r, y), filled ? D2D1_FIGURE_BEGIN_FILLED : D2D1_FIGURE_BEGIN_HOLLOW);
    s->AddLine(pt2(x1 - r, y));
    if (r > 0.0f) s->AddArc(arc_seg(x1, y + r, r, r, false, true));
    s->AddLine(pt2(x1, y1 - r));
    if (r > 0.0f) s->AddArc(arc_seg(x1 - r, y1, r, r, false, true));
    s->AddLine(pt2(x + r, y1));
    if (r > 0.0f) s->AddArc(arc_seg(x, y1 - r, r, r, false, true));
    s->AddLine(pt2(x, y + r));
    if (r > 0.0f) s->AddArc(arc_seg(x + r, y, r, r, false, true));
    s->EndFigure(D2D1_FIGURE_END_CLOSED);
}

static void sink_circle(ID2D1GeometrySink *s, float cx, float cy, float r) {
    s->BeginFigure(pt2(cx + r, cy), D2D1_FIGURE_BEGIN_HOLLOW);
    s->AddArc(arc_seg(cx - r, cy, r, r, false, true));
    s->AddArc(arc_seg(cx + r, cy, r, r, false, true));
    s->EndFigure(D2D1_FIGURE_END_CLOSED);
}

static void build_icon_geom(ZshotRenderer *ren, uint32_t id) {
    if (!ren || !ren->d2d_factory || id >= ZSHOT_ICON_COUNT) return;
    IconGeom &ic = ren->icons[id];
    if (ic.built) return;
    ic.built = true;

    ID2D1PathGeometry *pg = nullptr;
    ID2D1GeometrySink *s = nullptr;
    if (FAILED(ren->d2d_factory->CreatePathGeometry(&pg)) || FAILED(pg->Open(&s))) {
        safe_release(pg);
        return;
    }

    switch (id) {
        case ZSHOT_ICON_ARROW: // toolbar/arrow.svg
            sink_line(s, 7.0f, 17.0f, 16.5f, 7.5f);
            s->BeginFigure(pt2(10.0f, 7.5f), D2D1_FIGURE_BEGIN_HOLLOW);
            s->AddLine(pt2(16.5f, 7.5f));
            s->AddLine(pt2(16.5f, 14.0f));
            s->EndFigure(D2D1_FIGURE_END_OPEN);
            break;

        case ZSHOT_ICON_CANCEL: // toolbar/cancel.svg
            sink_line(s, 7.0f, 7.0f, 17.0f, 17.0f);
            sink_line(s, 17.0f, 7.0f, 7.0f, 17.0f);
            break;

        case ZSHOT_ICON_CLEAR: // toolbar/clear.svg
            s->BeginFigure(pt2(7.5f, 8.5f), D2D1_FIGURE_BEGIN_HOLLOW);
            s->AddLine(pt2(16.5f, 8.5f));
            s->AddLine(pt2(15.8f, 17.9f));
            s->AddArc(arc_seg(14.2f, 19.3f, 1.6f, 1.6f, false, true));
            s->AddLine(pt2(9.8f, 19.3f));
            s->AddArc(arc_seg(8.2f, 17.9f, 1.6f, 1.6f, false, true));
            s->EndFigure(D2D1_FIGURE_END_CLOSED);
            sink_line(s, 6.5f, 8.5f, 17.5f, 8.5f);
            s->BeginFigure(pt2(10.0f, 8.5f), D2D1_FIGURE_BEGIN_HOLLOW);
            s->AddLine(pt2(10.0f, 7.2f));
            s->AddArc(arc_seg(11.2f, 6.0f, 1.2f, 1.2f, false, true));
            s->AddLine(pt2(12.8f, 6.0f));
            s->AddArc(arc_seg(14.0f, 7.2f, 1.2f, 1.2f, false, true));
            s->AddLine(pt2(14.0f, 8.5f));
            s->EndFigure(D2D1_FIGURE_END_OPEN);
            break;

        case ZSHOT_ICON_COMPLETE: // toolbar/complete.svg
            s->BeginFigure(pt2(6.5f, 12.2f), D2D1_FIGURE_BEGIN_HOLLOW);
            s->AddLine(pt2(10.3f, 16.0f));
            s->AddLine(pt2(17.5f, 8.0f));
            s->EndFigure(D2D1_FIGURE_END_OPEN);
            break;

        case ZSHOT_ICON_LONG_CAPTURE: { // toolbar/longCapture.svg
            sink_line(s, 12.0f, 17.5f, 12.0f, 21.5f);
            s->BeginFigure(pt2(9.5f, 19.5f), D2D1_FIGURE_BEGIN_HOLLOW);
            s->AddLine(pt2(12.0f, 22.0f));
            s->AddLine(pt2(14.5f, 19.5f));
            s->EndFigure(D2D1_FIGURE_END_OPEN);

            ID2D1PathGeometry *dg = nullptr;
            ID2D1GeometrySink *ds = nullptr;
            if (SUCCEEDED(ren->d2d_factory->CreatePathGeometry(&dg)) && SUCCEEDED(dg->Open(&ds))) {
                sink_round_rect(ds, 6.0f, 2.5f, 12.0f, 13.5f, 1.5f, false);
                ds->Close();
                safe_release(ds);
                ic.dashed_geom = dg;
            } else {
                safe_release(dg);
            }
            break;
        }

        case ZSHOT_ICON_MOSAIC: { // toolbar/mosaic.svg
            sink_round_rect(s, 5.0f, 5.0f, 14.0f, 14.0f, 2.25f, false);
            sink_line(s, 12.0f, 5.0f, 12.0f, 19.0f);
            sink_line(s, 5.0f, 12.0f, 19.0f, 12.0f);

            ID2D1PathGeometry *fg = nullptr;
            ID2D1GeometrySink *fs = nullptr;
            if (SUCCEEDED(ren->d2d_factory->CreatePathGeometry(&fg)) && SUCCEEDED(fg->Open(&fs))) {
                sink_round_rect(fs, 5.9f, 5.9f, 5.5f, 5.5f, 0.8f, true);
                sink_round_rect(fs, 12.6f, 12.6f, 5.5f, 5.5f, 0.8f, true);
                fs->Close();
                safe_release(fs);
                ic.fill_geom = fg;
            } else {
                safe_release(fg);
            }
            break;
        }

        case ZSHOT_ICON_OCR: // toolbar/ocr.svg
            s->BeginFigure(pt2(4.0f, 8.0f), D2D1_FIGURE_BEGIN_HOLLOW);
            s->AddLine(pt2(4.0f, 5.5f));
            s->AddArc(arc_seg(5.5f, 4.0f, 1.5f, 1.5f, false, true));
            s->AddLine(pt2(8.0f, 4.0f));
            s->EndFigure(D2D1_FIGURE_END_OPEN);

            s->BeginFigure(pt2(16.0f, 4.0f), D2D1_FIGURE_BEGIN_HOLLOW);
            s->AddLine(pt2(18.5f, 4.0f));
            s->AddArc(arc_seg(20.0f, 5.5f, 1.5f, 1.5f, false, true));
            s->AddLine(pt2(20.0f, 8.0f));
            s->EndFigure(D2D1_FIGURE_END_OPEN);

            s->BeginFigure(pt2(20.0f, 16.0f), D2D1_FIGURE_BEGIN_HOLLOW);
            s->AddLine(pt2(20.0f, 18.5f));
            s->AddArc(arc_seg(18.5f, 20.0f, 1.5f, 1.5f, false, true));
            s->AddLine(pt2(16.0f, 20.0f));
            s->EndFigure(D2D1_FIGURE_END_OPEN);

            s->BeginFigure(pt2(8.0f, 20.0f), D2D1_FIGURE_BEGIN_HOLLOW);
            s->AddLine(pt2(5.5f, 20.0f));
            s->AddArc(arc_seg(4.0f, 18.5f, 1.5f, 1.5f, false, true));
            s->AddLine(pt2(4.0f, 16.0f));
            s->EndFigure(D2D1_FIGURE_END_OPEN);

            sink_line(s, 8.5f, 9.0f, 15.5f, 9.0f);
            sink_line(s, 12.0f, 9.0f, 12.0f, 15.0f);
            break;

        case ZSHOT_ICON_PEN: // toolbar/pen.svg
            s->BeginFigure(pt2(15.6f, 5.4f), D2D1_FIGURE_BEGIN_HOLLOW);
            s->AddLine(pt2(18.6f, 8.4f));
            s->AddLine(pt2(9.4f, 17.6f));
            s->AddLine(pt2(6.4f, 17.6f));
            s->AddLine(pt2(6.4f, 14.6f));
            s->EndFigure(D2D1_FIGURE_END_CLOSED);
            sink_line(s, 14.2f, 6.8f, 17.2f, 9.8f);
            break;

        case ZSHOT_ICON_PIN: // toolbar/pin.svg
            sink_circle(s, 14.5f, 7.0f, 3.5f);
            sink_line(s, 12.0f, 9.5f, 4.5f, 20.5f);
            break;

        case ZSHOT_ICON_RECT: // toolbar/rect.svg
            sink_round_rect(s, 5.0f, 6.5f, 14.0f, 11.0f, 2.25f, false);
            break;

        case ZSHOT_ICON_REDO: // toolbar/redo.svg
            s->BeginFigure(pt2(16.0f, 12.0f), D2D1_FIGURE_BEGIN_HOLLOW);
            s->AddLine(pt2(19.0f, 12.0f));
            s->AddLine(pt2(16.6f, 9.4f));
            s->EndFigure(D2D1_FIGURE_END_OPEN);
            s->BeginFigure(pt2(18.8f, 12.0f), D2D1_FIGURE_BEGIN_HOLLOW);
            s->AddArc(arc_seg(15.5f, 6.0f, 7.0f, 7.0f, true, true));
            s->EndFigure(D2D1_FIGURE_END_OPEN);
            break;

        case ZSHOT_ICON_SAVE: // toolbar/save.svg
            sink_line(s, 12.0f, 5.5f, 12.0f, 14.5f);
            s->BeginFigure(pt2(8.5f, 11.0f), D2D1_FIGURE_BEGIN_HOLLOW);
            s->AddLine(pt2(12.0f, 14.5f));
            s->AddLine(pt2(15.5f, 11.0f));
            s->EndFigure(D2D1_FIGURE_END_OPEN);
            sink_line(s, 6.5f, 18.5f, 17.5f, 18.5f);
            break;

        case ZSHOT_ICON_SELECT: // toolbar/select.svg
            s->BeginFigure(pt2(7.0f, 5.2f), D2D1_FIGURE_BEGIN_HOLLOW);
            s->AddLine(pt2(17.4f, 13.4f));
            s->AddLine(pt2(12.8f, 13.8f));
            s->AddLine(pt2(15.5f, 20.0f));
            s->AddLine(pt2(13.4f, 20.9f));
            s->AddLine(pt2(10.7f, 14.7f));
            s->AddLine(pt2(7.0f, 17.8f));
            s->EndFigure(D2D1_FIGURE_END_CLOSED);
            break;

        case ZSHOT_ICON_TEXT: // toolbar/text.svg
            sink_line(s, 8.0f, 6.5f, 16.0f, 6.5f);
            sink_line(s, 12.0f, 6.5f, 12.0f, 17.5f);
            sink_line(s, 8.0f, 17.5f, 16.0f, 17.5f);
            break;

        case ZSHOT_ICON_TRANSLATE: { // toolbar/translate.svg
            sink_line(s, 3.5f, 5.5f, 11.5f, 5.5f);
            sink_line(s, 7.5f, 4.0f, 7.5f, 5.5f);
            s->BeginFigure(pt2(9.5f, 5.5f), D2D1_FIGURE_BEGIN_HOLLOW);
            D2D1_BEZIER_SEGMENT b1 = {pt2(9.5f, 9.0f), pt2(7.0f, 12.0f), pt2(3.5f, 13.5f)};
            s->AddBezier(b1);
            s->EndFigure(D2D1_FIGURE_END_OPEN);
            s->BeginFigure(pt2(5.5f, 9.0f), D2D1_FIGURE_BEGIN_HOLLOW);
            D2D1_BEZIER_SEGMENT b2 = {pt2(6.5f, 11.0f), pt2(8.1f, 12.4f), pt2(10.0f, 13.0f)};
            s->AddBezier(b2);
            s->EndFigure(D2D1_FIGURE_END_OPEN);
            s->BeginFigure(pt2(12.5f, 20.0f), D2D1_FIGURE_BEGIN_HOLLOW);
            s->AddLine(pt2(16.5f, 11.0f));
            s->AddLine(pt2(20.5f, 20.0f));
            s->EndFigure(D2D1_FIGURE_END_OPEN);
            sink_line(s, 13.9f, 17.0f, 19.1f, 17.0f);
            break;
        }

        case ZSHOT_ICON_UNDO: // toolbar/undo.svg
            s->BeginFigure(pt2(8.0f, 12.0f), D2D1_FIGURE_BEGIN_HOLLOW);
            s->AddLine(pt2(5.0f, 12.0f));
            s->AddLine(pt2(7.4f, 9.4f));
            s->EndFigure(D2D1_FIGURE_END_OPEN);
            s->BeginFigure(pt2(5.2f, 12.0f), D2D1_FIGURE_BEGIN_HOLLOW);
            s->AddArc(arc_seg(8.5f, 6.0f, 7.0f, 7.0f, true, false));
            s->EndFigure(D2D1_FIGURE_END_OPEN);
            break;

        case ZSHOT_ICON_CHECK: // settings/check.svg
            s->BeginFigure(pt2(4.0f, 12.5f), D2D1_FIGURE_BEGIN_HOLLOW);
            s->AddLine(pt2(9.5f, 18.0f));
            s->AddLine(pt2(20.0f, 6.5f));
            s->EndFigure(D2D1_FIGURE_END_OPEN);
            break;

        case ZSHOT_ICON_CHEVRON: // settings/chevron.svg
            s->BeginFigure(pt2(5.0f, 9.0f), D2D1_FIGURE_BEGIN_HOLLOW);
            s->AddLine(pt2(12.0f, 16.0f));
            s->AddLine(pt2(19.0f, 9.0f));
            s->EndFigure(D2D1_FIGURE_END_OPEN);
            break;

        case ZSHOT_ICON_CLOSE: // settings/close.svg
            sink_line(s, 6.0f, 6.0f, 18.0f, 18.0f);
            sink_line(s, 18.0f, 6.0f, 6.0f, 18.0f);
            break;

        case ZSHOT_ICON_COPY: // settings/copy.svg
            sink_round_rect(s, 9.0f, 9.0f, 12.0f, 12.0f, 2.0f, false);
            s->BeginFigure(pt2(15.0f, 5.0f), D2D1_FIGURE_BEGIN_HOLLOW);
            s->AddLine(pt2(5.0f, 5.0f));
            s->AddArc(arc_seg(3.0f, 7.0f, 2.0f, 2.0f, false, false));
            s->AddLine(pt2(3.0f, 17.0f));
            s->EndFigure(D2D1_FIGURE_END_OPEN);
            break;

        case ZSHOT_ICON_FOLDER: // settings/folder.svg
            s->BeginFigure(pt2(3.0f, 7.5f), D2D1_FIGURE_BEGIN_HOLLOW);
            s->AddArc(arc_seg(5.0f, 5.5f, 2.0f, 2.0f, false, true));
            s->AddLine(pt2(8.6f, 5.5f));
            s->AddLine(pt2(10.6f, 7.9f));
            s->AddLine(pt2(19.0f, 7.9f));
            s->AddArc(arc_seg(21.0f, 9.9f, 2.0f, 2.0f, false, true));
            s->AddLine(pt2(21.0f, 17.5f));
            s->AddArc(arc_seg(19.0f, 19.5f, 2.0f, 2.0f, false, true));
            s->AddLine(pt2(5.0f, 19.5f));
            s->AddArc(arc_seg(3.0f, 17.5f, 2.0f, 2.0f, false, true));
            s->EndFigure(D2D1_FIGURE_END_CLOSED);
            break;

        case ZSHOT_ICON_GENERAL: // settings/general.svg
            sink_circle(s, 12.0f, 12.0f, 3.0f);
            sink_line(s, 12.0f, 2.5f, 12.0f, 4.5f);
            sink_line(s, 12.0f, 19.5f, 12.0f, 21.5f);
            sink_line(s, 4.9f, 4.9f, 6.3f, 6.3f);
            sink_line(s, 17.7f, 17.7f, 19.1f, 19.1f);
            sink_line(s, 2.5f, 12.0f, 4.5f, 12.0f);
            sink_line(s, 19.5f, 12.0f, 21.5f, 12.0f);
            sink_line(s, 4.9f, 19.1f, 6.3f, 17.7f);
            sink_line(s, 17.7f, 6.3f, 19.1f, 4.9f);
            break;

        case ZSHOT_ICON_HOTKEY: // settings/hotkey.svg
            sink_round_rect(s, 2.0f, 6.0f, 20.0f, 12.0f, 2.0f, false);
            sink_line(s, 6.5f, 10.0f, 6.51f, 10.0f);
            sink_line(s, 10.0f, 10.0f, 10.01f, 10.0f);
            sink_line(s, 13.5f, 10.0f, 13.51f, 10.0f);
            sink_line(s, 17.5f, 10.0f, 17.51f, 10.0f);
            sink_line(s, 8.0f, 14.0f, 16.0f, 14.0f);
            break;

        case ZSHOT_ICON_INFO: // settings/info.svg
            sink_circle(s, 12.0f, 12.0f, 9.0f);
            sink_line(s, 12.0f, 11.0f, 12.0f, 16.5f);
            sink_line(s, 12.0f, 7.8f, 12.0f, 7.81f);
            break;

        case ZSHOT_ICON_MONITOR: // settings/monitor.svg
            sink_round_rect(s, 2.5f, 4.5f, 19.0f, 15.0f, 2.0f, false);
            break;

        case ZSHOT_ICON_SETTINGS_OCR: // settings/ocr.svg
            s->BeginFigure(pt2(3.0f, 7.0f), D2D1_FIGURE_BEGIN_HOLLOW);
            s->AddLine(pt2(3.0f, 5.0f));
            s->AddArc(arc_seg(5.0f, 3.0f, 2.0f, 2.0f, false, true));
            s->AddLine(pt2(7.0f, 3.0f));
            s->EndFigure(D2D1_FIGURE_END_OPEN);

            s->BeginFigure(pt2(17.0f, 3.0f), D2D1_FIGURE_BEGIN_HOLLOW);
            s->AddLine(pt2(19.0f, 3.0f));
            s->AddArc(arc_seg(21.0f, 5.0f, 2.0f, 2.0f, false, true));
            s->AddLine(pt2(21.0f, 7.0f));
            s->EndFigure(D2D1_FIGURE_END_OPEN);

            s->BeginFigure(pt2(21.0f, 17.0f), D2D1_FIGURE_BEGIN_HOLLOW);
            s->AddLine(pt2(21.0f, 19.0f));
            s->AddArc(arc_seg(19.0f, 21.0f, 2.0f, 2.0f, false, true));
            s->AddLine(pt2(17.0f, 21.0f));
            s->EndFigure(D2D1_FIGURE_END_OPEN);

            s->BeginFigure(pt2(7.0f, 21.0f), D2D1_FIGURE_BEGIN_HOLLOW);
            s->AddLine(pt2(5.0f, 21.0f));
            s->AddArc(arc_seg(3.0f, 19.0f, 2.0f, 2.0f, false, true));
            s->AddLine(pt2(3.0f, 17.0f));
            s->EndFigure(D2D1_FIGURE_END_OPEN);

            sink_line(s, 7.5f, 9.0f, 16.5f, 9.0f);
            sink_line(s, 7.5f, 12.5f, 16.5f, 12.5f);
            sink_line(s, 7.5f, 16.0f, 13.0f, 16.0f);
            break;

        case ZSHOT_ICON_SCREENSHOT: // settings/screenshot.svg
            s->BeginFigure(pt2(6.0f, 2.0f), D2D1_FIGURE_BEGIN_HOLLOW);
            s->AddLine(pt2(6.0f, 14.0f));
            s->AddArc(arc_seg(8.0f, 16.0f, 2.0f, 2.0f, false, false));
            s->AddLine(pt2(20.0f, 16.0f));
            s->EndFigure(D2D1_FIGURE_END_OPEN);

            s->BeginFigure(pt2(2.0f, 6.0f), D2D1_FIGURE_BEGIN_HOLLOW);
            s->AddLine(pt2(14.0f, 6.0f));
            s->AddArc(arc_seg(16.0f, 8.0f, 2.0f, 2.0f, false, true));
            s->AddLine(pt2(16.0f, 20.0f));
            s->EndFigure(D2D1_FIGURE_END_OPEN);
            break;

        default:
            break;
    }

    s->Close();
    safe_release(s);
    ic.stroke_geom = pg;
}

static void draw_icon(ZshotRenderer *ren, uint32_t id, float x, float y, float w, float h, uint32_t argb) {
    if (!ren || id >= ZSHOT_ICON_COUNT || w <= 0.0f || h <= 0.0f) return;
    if (!ren->icons[id].built) build_icon_geom(ren, id);
    const IconGeom &ic = ren->icons[id];

    ren->brush->SetColor(argb_to_d2d(argb));
    ren->d2d_ctx->SetTransform(mat_scale_translate(w / 24.0f, h / 24.0f, x, y));

    if (ic.fill_geom) {
        ren->d2d_ctx->FillGeometry(ic.fill_geom, ren->brush);
    }
    if (ic.dashed_geom) {
        ren->d2d_ctx->DrawGeometry(ic.dashed_geom, ren->brush, 1.75f, ren->stroke_icon_dashed);
    }
    if (ic.stroke_geom) {
        ren->d2d_ctx->DrawGeometry(ic.stroke_geom, ren->brush, 1.75f, ren->stroke_round);
    }

    ren->d2d_ctx->SetTransform(mat_identity());
}

// ---- GPU 1x1 pixel readback helper (cached per (x,y)) -----------------------

static int32_t sample_overlay_pixel_internal(
    ZshotWindow *ov, int32_t x, int32_t y, uint32_t *out_argb
) {
    if (!ov || !ov->ren || !ov->ren->d3d_device || !ov->ren->d3d_ctx || !ov->freeze_src_tex || !out_argb) {
        return 0;
    }
    if (ov->freeze_src_w == 0 || ov->freeze_src_h == 0) return 0;
    if (x < 0) x = 0;
    if (y < 0) y = 0;
    if (x >= static_cast<int32_t>(ov->freeze_src_w)) x = static_cast<int32_t>(ov->freeze_src_w) - 1;
    if (y >= static_cast<int32_t>(ov->freeze_src_h)) y = static_cast<int32_t>(ov->freeze_src_h) - 1;

    if (ov->cached_px_x == x && ov->cached_px_y == y) {
        *out_argb = ov->cached_px_argb;
        return 1;
    }

    if (!ov->pixel_staging_1x1) {
        D3D11_TEXTURE2D_DESC td = {};
        td.Width = 1;
        td.Height = 1;
        td.MipLevels = 1;
        td.ArraySize = 1;
        td.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
        td.SampleDesc.Count = 1;
        td.Usage = D3D11_USAGE_STAGING;
        td.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
        if (FAILED(ov->ren->d3d_device->CreateTexture2D(&td, nullptr, &ov->pixel_staging_1x1))) {
            return 0;
        }
    }

    // Waits for the GPU, but only for one pixel; anything asynchronous would show the colour of
    // an earlier position until the mouse moves again.
    D3D11_BOX box = {};
    box.left = static_cast<UINT>(x);
    box.top = static_cast<UINT>(y);
    box.right = static_cast<UINT>(x + 1);
    box.bottom = static_cast<UINT>(y + 1);
    box.back = 1;
    ov->ren->d3d_ctx->CopySubresourceRegion(ov->pixel_staging_1x1, 0, 0, 0, 0, ov->freeze_src_tex, 0, &box);

    D3D11_MAPPED_SUBRESOURCE mapped = {};
    if (FAILED(ov->ren->d3d_ctx->Map(ov->pixel_staging_1x1, 0, D3D11_MAP_READ, 0, &mapped))) {
        *out_argb = ov->cached_px_argb;
        return 0;
    }
    const auto *px = static_cast<const uint8_t *>(mapped.pData);
    uint32_t b = px[0];
    uint32_t g = px[1];
    uint32_t r = px[2];
    uint32_t a = px[3];
    ov->ren->d3d_ctx->Unmap(ov->pixel_staging_1x1, 0);

    uint32_t argb = (a << 24) | (r << 16) | (g << 8) | b;
    ov->cached_px_x = x;
    ov->cached_px_y = y;
    ov->cached_px_argb = argb;
    *out_argb = argb;
    return 1;
}

// ---- GPU 15x15 Pixel Magnifier Renderer -------------------------------------

static void prepare_magnifier_pre_draw(ZshotRenderer *ren, ZshotWindow *win, const ZshotDrawCmd &cmd) {
    if (!ren || !win || cmd.w <= 1.0f || cmd.h <= 1.0f) return;

    int32_t ix = static_cast<int32_t>(floorf(cmd.p0));
    int32_t iy = static_cast<int32_t>(floorf(cmd.p1));

    // Pre-sample center pixel BEFORE BeginDraw() (zero D3D11 calls inside BeginDraw..EndDraw!)
    if (cmd.flags & 1u) {
        uint32_t dummy = 0;
        sample_overlay_pixel_internal(win, ix, iy, &dummy);
    }

    // Fallback when freeze source texture lacks BIND_SHADER_RESOURCE: copy into 32x32 SRV BEFORE BeginDraw()
    if (!win->freeze_d2d_bmp && win->freeze_src_tex && win->freeze_src_w > 0 && win->freeze_src_h > 0) {
        int32_t grid_w = 15;
        int32_t grid_h = 15;
        if (cmd.p2 >= 1.0f) {
            int32_t gw = static_cast<int32_t>(cmd.w / cmd.p2 + 0.5f);
            int32_t gh = static_cast<int32_t>(cmd.h / cmd.p2 + 0.5f);
            if (gw >= 3 && gw <= 31) grid_w = gw;
            if (gh >= 3 && gh <= 31) grid_h = gh;
        }
        int32_t tex_w = static_cast<int32_t>(win->freeze_src_w);
        int32_t tex_h = static_cast<int32_t>(win->freeze_src_h);
        int32_t sw = (grid_w > tex_w) ? tex_w : grid_w;
        int32_t sh = (grid_h > tex_h) ? tex_h : grid_h;
        int32_t sx = ix - sw / 2;
        int32_t sy = iy - sh / 2;
        if (sx < 0) sx = 0;
        if (sy < 0) sy = 0;
        if (sx > tex_w - sw) sx = tex_w - sw;
        if (sy > tex_h - sh) sy = tex_h - sh;

        if (!win->mag_srv_tex) {
            D3D11_TEXTURE2D_DESC td = {};
            td.Width = 32;
            td.Height = 32;
            td.MipLevels = 1;
            td.ArraySize = 1;
            td.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
            td.SampleDesc.Count = 1;
            td.Usage = D3D11_USAGE_DEFAULT;
            td.BindFlags = D3D11_BIND_SHADER_RESOURCE;
            if (SUCCEEDED(ren->d3d_device->CreateTexture2D(&td, nullptr, &win->mag_srv_tex))) {
                IDXGISurface *surf = nullptr;
                if (SUCCEEDED(win->mag_srv_tex->QueryInterface(__uuidof(IDXGISurface), reinterpret_cast<void **>(&surf)))) {
                    D2D1_BITMAP_PROPERTIES1 bp = {};
                    bp.pixelFormat.format = DXGI_FORMAT_B8G8R8A8_UNORM;
                    bp.pixelFormat.alphaMode = D2D1_ALPHA_MODE_IGNORE;
                    bp.dpiX = 96.0f;
                    bp.dpiY = 96.0f;
                    ren->d2d_ctx->CreateBitmapFromDxgiSurface(surf, &bp, &win->mag_d2d_bmp);
                    safe_release(surf);
                }
            }
        }
        if (win->mag_srv_tex && win->mag_d2d_bmp) {
            int32_t cw = (sw <= 32) ? sw : 32;
            int32_t ch = (sh <= 32) ? sh : 32;
            D3D11_BOX box = {
                static_cast<UINT>(sx), static_cast<UINT>(sy), 0u,
                static_cast<UINT>(sx + cw), static_cast<UINT>(sy + ch), 1u
            };
            ren->d3d_ctx->CopySubresourceRegion(win->mag_srv_tex, 0, 0, 0, 0, win->freeze_src_tex, 0, &box);
        }
    }
}

static void draw_magnifier(ZshotRenderer *ren, ZshotWindow *win, const ZshotDrawCmd &cmd) {
    if (!ren || !win || cmd.w <= 1.0f || cmd.h <= 1.0f) return;

    D2D1_RECT_F dest = {cmd.x, cmd.y, cmd.x + cmd.w, cmd.y + cmd.h};
    int32_t grid_w = 15;
    int32_t grid_h = 15;
    if (cmd.p2 >= 1.0f) {
        int32_t gw = static_cast<int32_t>(cmd.w / cmd.p2 + 0.5f);
        int32_t gh = static_cast<int32_t>(cmd.h / cmd.p2 + 0.5f);
        if (gw >= 3 && gw <= 31) grid_w = gw;
        if (gh >= 3 && gh <= 31) grid_h = gh;
    }

    int32_t ix = static_cast<int32_t>(floorf(cmd.p0));
    int32_t iy = static_cast<int32_t>(floorf(cmd.p1));
    int32_t tex_w = static_cast<int32_t>(win->freeze_src_w);
    int32_t tex_h = static_cast<int32_t>(win->freeze_src_h);

    int32_t sx = 0, sy = 0, sw = grid_w, sh = grid_h;
    if (tex_w > 0 && tex_h > 0) {
        if (sw > tex_w) sw = tex_w;
        if (sh > tex_h) sh = tex_h;
        sx = ix - sw / 2;
        sy = iy - sh / 2;
        if (sx < 0) sx = 0;
        if (sy < 0) sy = 0;
        if (sx > tex_w - sw) sx = tex_w - sw;
        if (sy > tex_h - sh) sy = tex_h - sh;

        if (win->freeze_d2d_bmp) {
            D2D1_RECT_F src_r = {
                static_cast<float>(sx),
                static_cast<float>(sy),
                static_cast<float>(sx + sw),
                static_cast<float>(sy + sh),
            };
            ren->d2d_ctx->DrawBitmap(
                win->freeze_d2d_bmp, &dest, 1.0f, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, &src_r
            );
        } else if (win->mag_d2d_bmp) {
            int32_t cw = (sw <= 32) ? sw : 32;
            int32_t ch = (sh <= 32) ? sh : 32;
            D2D1_RECT_F src_r = {0.0f, 0.0f, static_cast<float>(cw), static_cast<float>(ch)};
            ren->d2d_ctx->DrawBitmap(
                win->mag_d2d_bmp, &dest, 1.0f, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, &src_r
            );
        }
    } else {
        ren->brush->SetColor(argb_to_d2d(0xFF191A1Du));
        ren->d2d_ctx->FillRectangle(dest, ren->brush);
    }

    // Center pixel crosshair + crisp cell outline
    if (sw > 0 && sh > 0) {
        int32_t rel_x = ix - sx;
        int32_t rel_y = iy - sy;
        if (rel_x < 0) rel_x = 0;
        if (rel_x >= sw) rel_x = sw - 1;
        if (rel_y < 0) rel_y = 0;
        if (rel_y >= sh) rel_y = sh - 1;

        float cell_w = cmd.w / static_cast<float>(sw);
        float cell_h = cmd.h / static_cast<float>(sh);
        float cx0 = cmd.x + static_cast<float>(rel_x) * cell_w;
        float cy0 = cmd.y + static_cast<float>(rel_y) * cell_h;
        float cx1 = cx0 + cell_w;
        float cy1 = cy0 + cell_h;

        ren->d2d_ctx->SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
        // Translucent accent crosshair bars (excluding center cell)
        ren->brush->SetColor(argb_to_d2d(0x66548CFFu));
        if (cx0 > cmd.x) ren->d2d_ctx->FillRectangle({cmd.x, cy0, cx0, cy1}, ren->brush);
        if (cx1 < cmd.x + cmd.w) ren->d2d_ctx->FillRectangle({cx1, cy0, cmd.x + cmd.w, cy1}, ren->brush);
        if (cy0 > cmd.y) ren->d2d_ctx->FillRectangle({cx0, cmd.y, cx1, cy0}, ren->brush);
        if (cy1 < cmd.y + cmd.h) ren->d2d_ctx->FillRectangle({cx0, cy1, cx1, cmd.y + cmd.h}, ren->brush);

        // Crisp double border on center pixel cell
        ren->brush->SetColor(argb_to_d2d(0xFF000000u));
        ren->d2d_ctx->DrawRectangle({cx0 - 0.5f, cy0 - 0.5f, cx1 + 0.5f, cy1 + 0.5f}, ren->brush, 1.0f);
        ren->brush->SetColor(argb_to_d2d(0xFFFFFFFFu));
        ren->d2d_ctx->DrawRectangle({cx0 + 0.5f, cy0 + 0.5f, cx1 - 0.5f, cy1 - 0.5f}, ren->brush, 1.0f);

        // Outer border (white + outer 1px black shadow frame)
        ren->brush->SetColor(argb_to_d2d(0xCC000000u));
        ren->d2d_ctx->DrawRectangle({cmd.x - 1.0f, cmd.y - 1.0f, cmd.x + cmd.w + 1.0f, cmd.y + cmd.h + 1.0f}, ren->brush, 1.0f);
        ren->brush->SetColor(argb_to_d2d(0xFFFFFFFFu));
        ren->d2d_ctx->DrawRectangle(dest, ren->brush, 1.0f);
        ren->d2d_ctx->SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
    }

    // Optional coordinate + RGB/HEX readout pill below magnifier (uses pre-sampled cache; zero D3D11 inside BeginDraw)
    if (cmd.flags & 1u) {
        uint32_t px_argb = win->cached_px_argb;
        float k = cmd.w / 150.0f;
        float pill_h = 24.0f * k;
        float pill_y = cmd.y + cmd.h + 4.0f * k;
        if (pill_y + pill_h > static_cast<float>(win->ui_h)) {
            pill_y = cmd.y - pill_h - 4.0f * k;
        }
        D2D1_ROUNDED_RECT pr = {{cmd.x, pill_y, cmd.x + cmd.w, pill_y + pill_h}, 4.0f * k, 4.0f * k};
        ren->brush->SetColor(argb_to_d2d(0xDE191A1Du));
        ren->d2d_ctx->FillRoundedRectangle(pr, ren->brush);

        // Swatch preview
        D2D1_RECT_F sw_r = {cmd.x + 6.0f * k, pill_y + 6.0f * k, cmd.x + 18.0f * k, pill_y + 18.0f * k};
        ren->brush->SetColor(argb_to_d2d(0xFF000000u | (px_argb & 0x00FFFFFFu)));
        ren->d2d_ctx->FillRectangle(sw_r, ren->brush);
        ren->brush->SetColor(argb_to_d2d(0xAAFFFFFFu));
        ren->d2d_ctx->DrawRectangle(sw_r, ren->brush, 1.0f);

        wchar_t label[48];
        size_t llen = format_mag_pill(ix, iy, px_argb, label, 48);
        IDWriteTextFormat *fmt = get_text_format(ren, 11.0f * k, ZSHOT_TEXT_MONO | ZSHOT_TEXT_VALIGN_CENTER);
        if (fmt && llen > 0) {
            ren->brush->SetColor(argb_to_d2d(0xFFFFFFFFu));
            D2D1_RECT_F tr = {cmd.x + 22.0f * k, pill_y, cmd.x + cmd.w - 4.0f * k, pill_y + pill_h};
            ren->d2d_ctx->DrawText(label, static_cast<UINT32>(llen), fmt, tr, ren->brush, D2D1_DRAW_TEXT_OPTIONS_CLIP);
        }
    }
}

// ---- Clockwise Marching Ants matching overlay/mod.rs ------------------------

static void draw_marching_ants(ZshotRenderer *ren, const ZshotDrawCmd &cmd) {
    if (!ren || cmd.w <= 0.0f || cmd.h <= 0.0f) return;
    float elapsed = cmd.p0;
    float scale = (cmd.p1 > 0.0f) ? cmd.p1 : 1.0f;
    float dash_unit = (cmd.p2 > 0.0f) ? cmd.p2 : 5.0f;
    uint32_t dash_col = (cmd.color != 0u) ? cmd.color : 0xFFFFFFFFu;

    ren->d2d_ctx->SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);

    // Solid dark outline underneath unless suppressed by flags bit0
    if ((cmd.flags & 1u) == 0u) {
        ren->brush->SetColor(argb_to_d2d(0xFF000000u));
        ren->d2d_ctx->DrawRectangle({cmd.x, cmd.y, cmd.x + cmd.w, cmd.y + cmd.h}, ren->brush, 1.0f);
    }

    float half = floorf(scale * 0.5f + 0.5f);
    if (half < 1.0f) half = 1.0f;
    float dash = dash_unit * scale;
    float period = dash * 2.0f;
    // ANTS_SPEED = -15.0 px/s -> dashes march clockwise
    float raw_phase = elapsed * 15.0f * scale;
    float phase = fmodf(raw_phase, period);
    if (phase < 0.0f) phase += period;

    ren->brush->SetColor(argb_to_d2d(dash_col));
    const float lens[4] = {cmd.w, cmd.h, cmd.w, cmd.h};
    float edge_start = 0.0f;
    for (int side = 0; side < 4; ++side) {
        float len = lens[side];
        float s = phase + floorf((edge_start - phase) / period) * period - edge_start;
        while (s < len) {
            float a = floorf(((s > 0.0f) ? s : 0.0f) + 0.5f);
            float end_s = s + dash;
            float b = floorf(((end_s < len) ? end_s : len) + 0.5f);
            if (b > a) {
                D2D1_RECT_F r;
                if (side == 0) {
                    r = {cmd.x + a, cmd.y - half, cmd.x + b, cmd.y + half};
                } else if (side == 1) {
                    r = {cmd.x + cmd.w - half, cmd.y + a, cmd.x + cmd.w + half, cmd.y + b};
                } else if (side == 2) {
                    r = {cmd.x + cmd.w - b, cmd.y + cmd.h - half, cmd.x + cmd.w - a, cmd.y + cmd.h + half};
                } else {
                    r = {cmd.x - half, cmd.y + cmd.h - b, cmd.x + half, cmd.y + cmd.h - a};
                }
                ren->d2d_ctx->FillRectangle(r, ren->brush);
            }
            s += period;
        }
        edge_start += len;
    }

    ren->d2d_ctx->SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
}

// ---- QQ-style Tapered FilledArrow matching editor.rs ------------------------

static void draw_tapered_arrow(ZshotRenderer *ren, const ZshotDrawCmd &cmd) {
    if (!ren || !ren->d2d_factory) return;
    float dx = cmd.w - cmd.x;
    float dy = cmd.h - cmd.y;
    float len = sqrtf(dx * dx + dy * dy);
    if (len < 4.0f) return;

    float ux = dx / len;
    float uy = dy / len;
    float px = -uy;
    float py = ux;
    float sw = (cmd.p0 > 0.0f) ? ((cmd.p0 < 1.0f) ? 1.0f : cmd.p0) : 4.0f;

    float neck_half = sw * 1.6f + 1.5f;
    if (neck_half < 4.0f) neck_half = 4.0f;
    if (neck_half > len * 0.12f) neck_half = len * 0.12f;

    float head_half = neck_half * 1.85f;
    float head_len = neck_half * 2.4f;
    if (head_len > len * 0.28f) head_len = len * 0.28f;
    float min_hl = (10.0f < len * 0.45f) ? 10.0f : (len * 0.45f);
    if (head_len < min_hl) head_len = min_hl;
    float neck_at = (len > head_len) ? (len - head_len) : 0.0f;

    auto at = [&](float along, float across) -> D2D1_POINT_2F {
        return pt2(cmd.x + ux * along + px * across, cmd.y + uy * along + py * across);
    };

    ID2D1PathGeometry *pg = nullptr;
    ID2D1GeometrySink *sink = nullptr;
    if (FAILED(ren->d2d_factory->CreatePathGeometry(&pg))) return;
    if (SUCCEEDED(pg->Open(&sink))) {
        sink->BeginFigure(pt2(cmd.x, cmd.y), D2D1_FIGURE_BEGIN_FILLED);
        sink->AddLine(at(neck_at, neck_half));
        sink->AddLine(at(neck_at, head_half));
        sink->AddLine(pt2(cmd.w, cmd.h));
        sink->AddLine(at(neck_at, -head_half));
        sink->AddLine(at(neck_at, -neck_half));
        sink->EndFigure(D2D1_FIGURE_END_CLOSED);
        sink->Close();
        safe_release(sink);

        ren->brush->SetColor(argb_to_d2d(cmd.color));
        ren->d2d_ctx->FillGeometry(pg, ren->brush);
    }
    safe_release(pg);
}

static ID2D1StrokeStyle *get_ui_dashed_style(ZshotRenderer *ren, float phase) {
    if (!ren || !ren->d2d_factory) return nullptr;
    if (ren->stroke_ui_dashed && fabsf(ren->ui_dashed_phase - phase) < 0.05f) {
        return ren->stroke_ui_dashed;
    }
    safe_release(ren->stroke_ui_dashed);
    D2D1_STROKE_STYLE_PROPERTIES props = {};
    props.startCap = D2D1_CAP_STYLE_FLAT;
    props.endCap = D2D1_CAP_STYLE_FLAT;
    props.dashCap = D2D1_CAP_STYLE_FLAT;
    props.lineJoin = D2D1_LINE_JOIN_MITER;
    props.miterLimit = 10.0f;
    props.dashStyle = D2D1_DASH_STYLE_CUSTOM;
    props.dashOffset = phase;
    const float dashes[2] = {5.0f, 5.0f};
    if (SUCCEEDED(ren->d2d_factory->CreateStrokeStyle(&props, dashes, 2, &ren->stroke_ui_dashed))) {
        ren->ui_dashed_phase = phase;
    }
    return ren->stroke_ui_dashed;
}

static ImageSlot *find_image_slot(ZshotRenderer *ren, uint32_t img_id) {
    if (!ren || img_id == 0u) return nullptr;
    for (size_t i = 0; i < ren->image_count; ++i) {
        if (ren->images[i].id == img_id) return &ren->images[i];
    }
    return nullptr;
}

} // namespace

extern "C" {

uint64_t zshot_ren_init(uint64_t d3d11_device) {
    if (!register_window_classes()) return 0;

    auto *ren = static_cast<ZshotRenderer *>(zalloc(sizeof(ZshotRenderer)));
    if (!ren) return 0;
    ren->next_img_id = 1u;
    ren->ui_dashed_phase = -9999.0f;

    HRESULT hr_com = CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED);
    if (hr_com == S_OK || hr_com == S_FALSE) {
        ren->com_owned = true;
    }

    // Create D2D1 factory first so we can verify any passed D3D11 device supports BGRA/D2D1
    D2D1_FACTORY_OPTIONS fopts = {};
    fopts.debugLevel = D2D1_DEBUG_LEVEL_NONE;
    if (FAILED(D2D1CreateFactory(
            D2D1_FACTORY_TYPE_SINGLE_THREADED,
            __uuidof(ID2D1Factory1),
            &fopts,
            reinterpret_cast<void **>(&ren->d2d_factory)))) {
        zshot_ren_shutdown(to_handle(ren));
        return 0;
    }

    auto bind_device = [&](ID3D11Device *dev, bool owned) -> bool {
        if (!dev) return false;
        IDXGIDevice *dxgi_dev = nullptr;
        if (FAILED(dev->QueryInterface(__uuidof(IDXGIDevice), reinterpret_cast<void **>(&dxgi_dev)))) {
            return false;
        }
        ID2D1Device *d2d_dev = nullptr;
        if (FAILED(ren->d2d_factory->CreateDevice(dxgi_dev, &d2d_dev))) {
            safe_release(dxgi_dev);
            return false;
        }
        IDXGIAdapter *adapter = nullptr;
        IDXGIFactory2 *factory = nullptr;
        if (FAILED(dxgi_dev->GetAdapter(&adapter)) ||
            FAILED(adapter->GetParent(__uuidof(IDXGIFactory2), reinterpret_cast<void **>(&factory)))) {
            safe_release(adapter);
            safe_release(d2d_dev);
            safe_release(dxgi_dev);
            return false;
        }
        safe_release(adapter);

        ren->d3d_device = dev;
        if (!owned) ren->d3d_device->AddRef();
        ren->device_owned = owned;
        ren->d3d_device->GetImmediateContext(&ren->d3d_ctx);
        ren->dxgi_device = dxgi_dev;
        ren->dxgi_factory = factory;
        ren->d2d_device = d2d_dev;
        return true;
    };

    bool bound = false;
    if (d3d11_device != 0u) {
        bound = bind_device(reinterpret_cast<ID3D11Device *>(static_cast<uintptr_t>(d3d11_device)), false);
    }
    if (!bound) {
        const D3D_DRIVER_TYPE drivers[2] = {D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
        const D3D_FEATURE_LEVEL levels[3] = {
            D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1
        };
        for (int i = 0; i < 2 && !bound; ++i) {
            ID3D11Device *dev = nullptr;
            ID3D11DeviceContext *ctx = nullptr;
            HRESULT hr = D3D11CreateDevice(
                nullptr, drivers[i], nullptr,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                levels, 3, D3D11_SDK_VERSION,
                &dev, nullptr, &ctx
            );
            safe_release(ctx);
            if (SUCCEEDED(hr) && dev) {
                bound = bind_device(dev, true);
                if (!bound) safe_release(dev);
            }
        }
    }
    if (!bound) {
        zshot_ren_shutdown(to_handle(ren));
        return 0;
    }

    if (FAILED(ren->d2d_device->CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE, &ren->d2d_ctx))) {
        zshot_ren_shutdown(to_handle(ren));
        return 0;
    }
    ren->d2d_ctx->SetDpi(96.0f, 96.0f);
    ren->d2d_ctx->SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);

    D2D1_COLOR_F black = {0.0f, 0.0f, 0.0f, 1.0f};
    if (FAILED(ren->d2d_ctx->CreateSolidColorBrush(black, &ren->brush))) {
        zshot_ren_shutdown(to_handle(ren));
        return 0;
    }

    if (FAILED(DCompositionCreateDevice(
            ren->dxgi_device,
            __uuidof(IDCompositionDevice),
            reinterpret_cast<void **>(&ren->dcomp_device)))) {
        zshot_ren_shutdown(to_handle(ren));
        return 0;
    }

    if (FAILED(DWriteCreateFactory(
            DWRITE_FACTORY_TYPE_SHARED,
            __uuidof(IDWriteFactory),
            reinterpret_cast<IUnknown **>(&ren->dwrite_factory)))) {
        zshot_ren_shutdown(to_handle(ren));
        return 0;
    }

    // Stroke styles
    D2D1_STROKE_STYLE_PROPERTIES sp_round = {};
    sp_round.startCap = D2D1_CAP_STYLE_ROUND;
    sp_round.endCap = D2D1_CAP_STYLE_ROUND;
    sp_round.dashCap = D2D1_CAP_STYLE_ROUND;
    sp_round.lineJoin = D2D1_LINE_JOIN_ROUND;
    sp_round.miterLimit = 10.0f;
    ren->d2d_factory->CreateStrokeStyle(&sp_round, nullptr, 0, &ren->stroke_round);

    D2D1_STROKE_STYLE_PROPERTIES sp_flat = {};
    sp_flat.startCap = D2D1_CAP_STYLE_FLAT;
    sp_flat.endCap = D2D1_CAP_STYLE_FLAT;
    sp_flat.dashCap = D2D1_CAP_STYLE_FLAT;
    sp_flat.lineJoin = D2D1_LINE_JOIN_MITER;
    sp_flat.miterLimit = 10.0f;
    ren->d2d_factory->CreateStrokeStyle(&sp_flat, nullptr, 0, &ren->stroke_flat);

    D2D1_STROKE_STYLE_PROPERTIES sp_icon_dash = sp_round;
    sp_icon_dash.dashStyle = D2D1_DASH_STYLE_CUSTOM;
    const float icon_dashes[2] = {3.0f / 1.75f, 2.5f / 1.75f};
    ren->d2d_factory->CreateStrokeStyle(&sp_icon_dash, icon_dashes, 2, &ren->stroke_icon_dashed);

    // Preload system cursors
    ren->cursors[ZSHOT_CURSOR_ARROW] = LoadCursorW(nullptr, IDC_ARROW);
    ren->cursors[ZSHOT_CURSOR_CROSS] = LoadCursorW(nullptr, IDC_CROSS);
    ren->cursors[ZSHOT_CURSOR_HAND] = LoadCursorW(nullptr, IDC_HAND);
    ren->cursors[ZSHOT_CURSOR_IBEAM] = LoadCursorW(nullptr, IDC_IBEAM);
    ren->cursors[ZSHOT_CURSOR_SIZE_ALL] = LoadCursorW(nullptr, IDC_SIZEALL);
    ren->cursors[ZSHOT_CURSOR_SIZE_NS] = LoadCursorW(nullptr, IDC_SIZENS);
    ren->cursors[ZSHOT_CURSOR_SIZE_WE] = LoadCursorW(nullptr, IDC_SIZEWE);
    ren->cursors[ZSHOT_CURSOR_SIZE_NWSE] = LoadCursorW(nullptr, IDC_SIZENWSE);
    ren->cursors[ZSHOT_CURSOR_SIZE_NESW] = LoadCursorW(nullptr, IDC_SIZENESW);

    // Pre-build all 27 vector icon geometries & warm DirectWrite/D2D1 shaders off the T2->T7 path!
    for (uint32_t i = 0; i < ZSHOT_ICON_COUNT; ++i) {
        build_icon_geom(ren, i);
    }
    (void)get_text_format(ren, 12.0f, ZSHOT_TEXT_VALIGN_CENTER | ZSHOT_TEXT_MONO);
    (void)get_text_format(ren, 14.0f, 0u);
    (void)get_text_format(ren, 20.0f, 0u);

    // Pre-warm D2D1 geometry/rounded-rect/bitmap/CJK/Consolas shaders & DirectWrite glyph caches
    // on a tiny 64x64 offscreen render target so the first frame of any window (overlay, pin, settings)
    // pays near-zero cold D2D1/DWrite shader compilation cost!
    D2D1_BITMAP_PROPERTIES1 warm_bp = {};
    warm_bp.pixelFormat.format = DXGI_FORMAT_B8G8R8A8_UNORM;
    warm_bp.pixelFormat.alphaMode = D2D1_ALPHA_MODE_PREMULTIPLIED;
    warm_bp.dpiX = 96.0f;
    warm_bp.dpiY = 96.0f;
    warm_bp.bitmapOptions = D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW;
    ID2D1Bitmap1 *warm_rt = nullptr;
    if (SUCCEEDED(ren->d2d_ctx->CreateBitmap({64u, 64u}, nullptr, 0u, &warm_bp, &warm_rt))) {
        ren->d2d_ctx->SetTarget(warm_rt);
        ren->d2d_ctx->BeginDraw();
        D2D1_COLOR_F zero = {0.0f, 0.0f, 0.0f, 0.0f};
        ren->d2d_ctx->Clear(&zero);
        ren->brush->SetColor(zero);
        D2D1_ROUNDED_RECT wrr = {{0.0f, 0.0f, 32.0f, 32.0f}, 6.0f, 6.0f};
        ren->d2d_ctx->FillRoundedRectangle(wrr, ren->brush);
        ren->d2d_ctx->DrawRoundedRectangle(wrr, ren->brush, 1.0f, ren->stroke_flat);
        draw_icon(ren, ZSHOT_ICON_SELECT, 0.0f, 0.0f, 20.0f, 20.0f, 0x00000000u);
        draw_icon(ren, ZSHOT_ICON_MOSAIC, 24.0f, 0.0f, 20.0f, 20.0f, 0x00000000u);
        draw_icon(ren, ZSHOT_ICON_LONG_CAPTURE, 44.0f, 0.0f, 20.0f, 20.0f, 0x00000000u);
        ZshotDrawCmd warm_arrow = {};
        warm_arrow.x = 0.0f; warm_arrow.y = 0.0f; warm_arrow.w = 20.0f; warm_arrow.h = 20.0f; warm_arrow.p0 = 4.0f;
        draw_tapered_arrow(ren, warm_arrow);
        uint32_t warm_px[4] = {0u, 0u, 0u, 0u};
        D2D1_BITMAP_PROPERTIES1 src_bp = {};
        src_bp.pixelFormat.format = DXGI_FORMAT_B8G8R8A8_UNORM;
        src_bp.pixelFormat.alphaMode = D2D1_ALPHA_MODE_PREMULTIPLIED;
        src_bp.dpiX = 96.0f;
        src_bp.dpiY = 96.0f;
        ID2D1Bitmap1 *warm_src = nullptr;
        if (SUCCEEDED(ren->d2d_ctx->CreateBitmap({2u, 2u}, warm_px, 8u, &src_bp, &warm_src))) {
            D2D1_RECT_F dst_r = {0.0f, 0.0f, 8.0f, 8.0f};
            ren->d2d_ctx->DrawBitmap(warm_src, &dst_r, 1.0f, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, nullptr);
            safe_release(warm_src);
        }
        IDWriteTextFormat *warm_cjk = get_text_format(ren, 20.0f, 0u);
        if (warm_cjk) {
            D2D1_RECT_F wr = {0.0f, 0.0f, 64.0f, 32.0f};
            ren->d2d_ctx->DrawText(L"\x622A\x56FE\x6807\x6CE8" L"A0", 6, warm_cjk, wr, ren->brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
        }
        IDWriteTextFormat *warm_mono = get_text_format(ren, 12.0f, ZSHOT_TEXT_VALIGN_CENTER | ZSHOT_TEXT_MONO);
        if (warm_mono) {
            D2D1_RECT_F wr = {0.0f, 0.0f, 64.0f, 24.0f};
            ren->d2d_ctx->DrawText(L"0123456789 \x00D7 #ABCDEF", 20, warm_mono, wr, ren->brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
        }
        IDWriteTextFormat *warm_mono11 = get_text_format(ren, 11.0f, ZSHOT_TEXT_VALIGN_CENTER | ZSHOT_TEXT_MONO);
        if (warm_mono11) {
            D2D1_RECT_F wr = {0.0f, 0.0f, 64.0f, 24.0f};
            ren->d2d_ctx->DrawText(L"(0,0) #000000", 13, warm_mono11, wr, ren->brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
        }
        ren->d2d_ctx->EndDraw();
        ren->d2d_ctx->SetTarget(nullptr);
        safe_release(warm_rt);
        ren->d3d_ctx->Flush();
    }

    return to_handle(ren);
}

void zshot_ren_shutdown(uint64_t ren_h) {
    ZshotRenderer *ren = as_ren(ren_h);
    if (!ren) return;

    while (ren->windows_head) {
        unlink_and_destroy_window(ren, ren->windows_head);
    }

    for (size_t i = 0; i < ren->image_count; ++i) {
        safe_release(ren->images[i].bmp);
    }
    zfree(ren->images);
    ren->images = nullptr;
    ren->image_count = 0;
    ren->image_cap = 0;

    for (uint32_t i = 0; i < ZSHOT_ICON_COUNT; ++i) {
        safe_release(ren->icons[i].stroke_geom);
        safe_release(ren->icons[i].fill_geom);
        safe_release(ren->icons[i].dashed_geom);
    }

    for (size_t i = 0; i < ZSHOT_TEXT_FMT_CACHE_CAP; ++i) {
        safe_release(ren->fmt_cache[i].fmt);
    }

    safe_release(ren->stroke_ui_dashed);
    safe_release(ren->stroke_icon_dashed);
    safe_release(ren->stroke_flat);
    safe_release(ren->stroke_round);
    safe_release(ren->brush);
    safe_release(ren->dwrite_factory);
    safe_release(ren->dcomp_device);
    safe_release(ren->d2d_ctx);
    safe_release(ren->d2d_device);
    safe_release(ren->d2d_factory);
    safe_release(ren->dxgi_factory);
    safe_release(ren->dxgi_device);
    safe_release(ren->d3d_ctx);
    safe_release(ren->d3d_device);

    bool com_owned = ren->com_owned;
    zfree(ren);
    if (com_owned) {
        CoUninitialize();
    }
}

// ---- Cached Single-HWND Overlay (2-visual DComp) ----------------------------

uint64_t zshot_ren_overlay_create(uint64_t ren_h) {
    ZshotRenderer *ren = as_ren(ren_h);
    if (!ren) return 0;

    auto *win = static_cast<ZshotWindow *>(zalloc(sizeof(ZshotWindow)));
    if (!win) return 0;
    win->ren = ren;
    win->kind = ZSHOT_WIN_OVERLAY;
    win->visible = false;
    win->hidden = true;
    win->ime_x = -1;
    win->ime_y = -1;
    win->cached_px_x = -1;
    win->cached_px_y = -1;
    win->cached_px_argb = 0xFF000000u;

    int32_t vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
    int32_t vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
    int32_t vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
    int32_t vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
    if (vw < 1) vw = 1920;
    if (vh < 1) vh = 1080;
    win->vx = vx;
    win->vy = vy;
    win->width = vw;
    win->height = vh;
    win->placed_once = false;
    win->cursor_id = ZSHOT_CURSOR_CROSS;

    DWORD ex_style = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP;
    DWORD style = WS_POPUP;
    win->hwnd = CreateWindowExW(
        ex_style, L"ZshotOverlayWindow", L"ZshotOverlay",
        style, vx, vy, vw, vh,
        nullptr, nullptr, GetModuleHandleW(nullptr), win
    );
    if (!win->hwnd) {
        zfree(win);
        return 0;
    }

    RECT actual = {};
    if (GetWindowRect(win->hwnd, &actual) &&
        actual.left == vx && actual.top == vy &&
        (actual.right - actual.left) == vw &&
        (actual.bottom - actual.top) == vh) {
        win->placed_once = true;
    }

    if (FAILED(init_window_dcomp(ren, win, true))) {
        unlink_and_destroy_window(ren, win);
        return 0;
    }

    // Pre-create both DComp swapchains while hidden (shader/font warmup already ran in zshot_ren_init;
    // skip redundant Present/Commit here so cold show_freeze+present commits once cleanly!)
    (void)ensure_freeze_swapchain(ren, win, static_cast<uint32_t>(vw), static_cast<uint32_t>(vh));
    (void)ensure_ui_swapchain(ren, win, static_cast<uint32_t>(vw), static_cast<uint32_t>(vh));

    win->next = ren->windows_head;
    ren->windows_head = win;
    return to_handle(win);
}

int32_t zshot_ren_overlay_show_freeze(
    uint64_t ren_h, uint64_t overlay_h, uint64_t sdr_texture,
    int32_t vx, int32_t vy, int32_t vw, int32_t vh
) {
    ZshotRenderer *ren = as_ren(ren_h);
    ZshotWindow *ov = as_win(overlay_h);
    if (!ren || !ov || !ov->hwnd || ov->kind != ZSHOT_WIN_OVERLAY) return 0;

    if (vw < 1) vw = 1;
    if (vh < 1) vh = 1;

    // Reset any long-capture region cutout only if one was actually installed
    if (ov->has_cutout_rgn) {
        SetWindowRgn(ov->hwnd, nullptr, FALSE);
        ov->has_cutout_rgn = false;
    }
    safe_release(ov->freeze_d2d_bmp);
    safe_release(ov->freeze_src_tex);
    ov->freeze_src_w = 0;
    ov->freeze_src_h = 0;
    ov->cached_px_x = -1;
    ov->cached_px_y = -1;
    ov->cached_px_argb = 0xFF000000u;

    RECT cur_rc = {};
    bool same_rect = ov->placed_once &&
        ov->vx == vx && ov->vy == vy && ov->width == vw && ov->height == vh &&
        GetWindowRect(ov->hwnd, &cur_rc) &&
        cur_rc.left == vx && cur_rc.top == vy &&
        (cur_rc.right - cur_rc.left) == vw && (cur_rc.bottom - cur_rc.top) == vh;
    ov->vx = vx;
    ov->vy = vy;
    ov->width = vw;
    ov->height = vh;
    ov->hidden = false;
    ov->visible = true;
    ov->sentinel_armed = true;

    // 1. Copy sdr_texture GPU-to-GPU into freeze composition swapchain (visual 0)
    if (sdr_texture != 0u) {
        auto *src = reinterpret_cast<ID3D11Texture2D *>(static_cast<uintptr_t>(sdr_texture));
        D3D11_TEXTURE2D_DESC sd = {};
        src->GetDesc(&sd);

        uint32_t fw = static_cast<uint32_t>(vw);
        uint32_t fh = static_cast<uint32_t>(vh);
        if (SUCCEEDED(ensure_freeze_swapchain(ren, ov, fw, fh))) {
            ID3D11Texture2D *backbuf = nullptr;
            if (SUCCEEDED(ov->freeze_swap->GetBuffer(0, __uuidof(ID3D11Texture2D), reinterpret_cast<void **>(&backbuf)))) {
                if (sd.Width == fw && sd.Height == fh && sd.Format == DXGI_FORMAT_B8G8R8A8_UNORM) {
                    ren->d3d_ctx->CopyResource(backbuf, src);
                } else {
                    if (sd.Width < fw || sd.Height < fh) {
                        ID3D11RenderTargetView *rtv = nullptr;
                        if (SUCCEEDED(ren->d3d_device->CreateRenderTargetView(backbuf, nullptr, &rtv)) && rtv) {
                            const float clear_black[4] = {0.0f, 0.0f, 0.0f, 1.0f};
                            ren->d3d_ctx->ClearRenderTargetView(rtv, clear_black);
                            safe_release(rtv);
                        }
                    }
                    UINT cw = (sd.Width < fw) ? sd.Width : fw;
                    UINT ch = (sd.Height < fh) ? sd.Height : fh;
                    D3D11_BOX box = {0, 0, 0, cw, ch, 1};
                    ren->d3d_ctx->CopySubresourceRegion(backbuf, 0, 0, 0, 0, src, 0, &box);
                }
                safe_release(backbuf);
                ov->freeze_swap->Present(0, 0);
                ov->freeze_visual->SetContent(ov->freeze_swap);
            }
        }

        // Retain src texture for zero-readback GPU magnifier & 1x1 pixel sampling
        ov->freeze_src_tex = src;
        ov->freeze_src_tex->AddRef();
        ov->freeze_src_w = sd.Width;
        ov->freeze_src_h = sd.Height;
        if (sd.BindFlags & D3D11_BIND_SHADER_RESOURCE) {
            IDXGISurface *surf = nullptr;
            if (SUCCEEDED(src->QueryInterface(__uuidof(IDXGISurface), reinterpret_cast<void **>(&surf)))) {
                D2D1_BITMAP_PROPERTIES1 bp = {};
                bp.pixelFormat.format = DXGI_FORMAT_B8G8R8A8_UNORM;
                bp.pixelFormat.alphaMode = D2D1_ALPHA_MODE_IGNORE;
                bp.dpiX = 96.0f;
                bp.dpiY = 96.0f;
                ren->d2d_ctx->CreateBitmapFromDxgiSurface(surf, &bp, &ov->freeze_d2d_bmp);
                safe_release(surf);
            }
        }
    } else {
        ov->freeze_visual->SetContent(nullptr);
    }

    // 2. Ensure UI swapchain (visual 1) matches virtual desktop size
    if (FAILED(ensure_ui_swapchain(ren, ov, static_cast<uint32_t>(vw), static_cast<uint32_t>(vh)))) {
        return 0;
    }

    // 3. Position/show window topmost across virtual screen WITHOUT blocking on synchronous
    // cross-process foreground activation before the first frame commits (activation happens
    // right after WaitForCommitCompletion, matching Rust overlay/mod.rs T6->T7!).
    // Defer DComp Commit to zshot_ren_present so freeze + UI commit atomically in ONE transaction!
    UINT swp_flags = SWP_SHOWWINDOW | SWP_NOACTIVATE | SWP_NOOWNERZORDER;
    if (same_rect) {
        swp_flags |= SWP_NOMOVE | SWP_NOSIZE;
    }
    SetWindowPos(ov->hwnd, HWND_TOPMOST, vx, vy, vw, vh, swp_flags);
    if (!same_rect) {
        // Guard against Win11 mixed-DPI single-SetWindowPos clamping when moving across monitors
        // (e.g. primary 150% -> portrait secondary 100% at negative virtual-screen origin).
        RECT after_rc = {};
        if (GetWindowRect(ov->hwnd, &after_rc) &&
            (after_rc.left != vx || after_rc.top != vy ||
             (after_rc.right - after_rc.left) != vw ||
             (after_rc.bottom - after_rc.top) != vh)) {
            SetWindowPos(ov->hwnd, HWND_TOPMOST, vx, vy, vw, vh, SWP_NOACTIVATE | SWP_NOOWNERZORDER);
        }
    }
    ov->placed_once = true;
    set_excluded_from_capture(ov->hwnd, false);
    ov->pending_commit = true;
    return 1;
}

void zshot_ren_overlay_hide(uint64_t ren_h, uint64_t overlay_h) {
    ZshotRenderer *ren = as_ren(ren_h);
    ZshotWindow *ov = as_win(overlay_h);
    if (!ov || !ov->hwnd) return;

    ov->visible = false;
    ov->hidden = true;
    ov->sentinel_armed = false;
    ov->pending_commit = false;

    // Hide HWND first for instant visual dismissal
    ShowWindow(ov->hwnd, SW_HIDE);
    if (GetCapture() == ov->hwnd) {
        ReleaseCapture();
    }
    if (ov->has_cutout_rgn) {
        SetWindowRgn(ov->hwnd, nullptr, FALSE);
        ov->has_cutout_rgn = false;
    }
    set_excluded_from_capture(ov->hwnd, false);

    // Clear UI swapchain to transparent & detach freeze visual so next shot never flashes stale content
    if (ren && ren->d2d_ctx && ov->ui_swap && ov->ui_target_bmp) {
        ren->d2d_ctx->SetTarget(ov->ui_target_bmp);
        ren->d2d_ctx->BeginDraw();
        D2D1_COLOR_F zero = {0.0f, 0.0f, 0.0f, 0.0f};
        ren->d2d_ctx->Clear(&zero);
        ren->d2d_ctx->EndDraw();
        ren->d2d_ctx->SetTarget(nullptr);
        ov->ui_swap->Present(0, 0);
    }
    if (ov->freeze_visual) {
        ov->freeze_visual->SetContent(nullptr);
    }
    if (ren && ren->dcomp_device) {
        ren->dcomp_device->Commit();
        ren->dcomp_device->WaitForCommitCompletion();
    }
    safe_release(ov->freeze_d2d_bmp);
    safe_release(ov->freeze_src_tex);
    ov->freeze_src_w = 0;
    ov->freeze_src_h = 0;
    ov->cached_px_x = -1;
    ov->cached_px_y = -1;
    ov->cached_px_argb = 0xFF000000u;
}

int32_t zshot_ren_overlay_is_visible(uint64_t overlay_h) {
    ZshotWindow *ov = as_win(overlay_h);
    if (!ov || !ov->hwnd) return 0;
    return (ov->visible && !ov->hidden && IsWindowVisible(ov->hwnd)) ? 1 : 0;
}

void zshot_ren_overlay_exclude_from_capture(uint64_t overlay_h) {
    ZshotWindow *ov = as_win(overlay_h);
    if (!ov || !ov->hwnd) return;
    set_excluded_from_capture(ov->hwnd, true);
    // Takes effect with the next frame that DWM composes; the first flush may end with one already under way.
    DwmFlush();
    DwmFlush();
}

void zshot_ren_overlay_set_cutout(
    uint64_t overlay_h,
    int32_t hole_x, int32_t hole_y, int32_t hole_w, int32_t hole_h,
    int32_t keep_x, int32_t keep_y, int32_t keep_w, int32_t keep_h
) {
    ZshotWindow *ov = as_win(overlay_h);
    if (!ov || !ov->hwnd) return;
    if (hole_w <= 0 || hole_h <= 0) {
        if (ov->has_cutout_rgn) {
            SetWindowRgn(ov->hwnd, nullptr, TRUE);
            ov->has_cutout_rgn = false;
        }
        set_excluded_from_capture(ov->hwnd, false);
        return;
    }
    HRGN full = CreateRectRgn(0, 0, ov->width, ov->height);
    if (!full) return;
    HRGN hole = CreateRectRgn(hole_x, hole_y, hole_x + hole_w, hole_y + hole_h);
    if (hole) {
        CombineRgn(full, full, hole, RGN_DIFF);
        DeleteObject(hole);
    }
    if (keep_w > 0 && keep_h > 0) {
        HRGN keep = CreateRectRgn(keep_x, keep_y, keep_x + keep_w, keep_y + keep_h);
        if (keep) {
            CombineRgn(full, full, keep, RGN_OR);
            DeleteObject(keep);
        }
    }
    if (SetWindowRgn(ov->hwnd, full, TRUE) == 0) {
        DeleteObject(full);
    } else {
        ov->has_cutout_rgn = true;
    }
    set_excluded_from_capture(ov->hwnd, true);
}

int32_t zshot_ren_overlay_cached_pixel(
    uint64_t overlay_h, int32_t *out_x, int32_t *out_y, uint32_t *out_argb
) {
    ZshotWindow *ov = as_win(overlay_h);
    if (!ov || ov->cached_px_x < 0 || ov->cached_px_y < 0) return 0;
    if (out_x) *out_x = ov->cached_px_x;
    if (out_y) *out_y = ov->cached_px_y;
    if (out_argb) *out_argb = ov->cached_px_argb;
    return 1;
}

// ---- High-Speed Direct2D 1.1 Frame Presentation -----------------------------

int32_t zshot_ren_present(
    uint64_t ren_h,
    uint64_t win_handle,
    const ZshotDrawCmd *cmds, size_t cmd_count,
    const uint8_t *text_blob, size_t text_len,
    const ZshotRunC *runs, size_t run_count,
    int32_t wait_for_commit_and_signal
) {
    ZshotRenderer *ren = as_ren(ren_h);
    ZshotWindow *win = as_win(win_handle);
    if (!ren || !win || !ren->d2d_ctx || !ren->dcomp_device) return 0;

    uint32_t w = (win->width > 0) ? static_cast<uint32_t>(win->width) : 1u;
    uint32_t h = (win->height > 0) ? static_cast<uint32_t>(win->height) : 1u;
    if (FAILED(ensure_ui_swapchain(ren, win, w, h))) {
        return 0;
    }

    // Pre-draw GPU work (magnifier pixel sampler & SRV fallback) strictly BEFORE BeginDraw()!
    for (size_t i = 0; i < cmd_count; ++i) {
        if (cmds[i].op == ZSHOT_CMD_MAGNIFIER) {
            prepare_magnifier_pre_draw(ren, win, cmds[i]);
        }
    }

    ID2D1DeviceContext *dc = ren->d2d_ctx;
    dc->SetTarget(win->ui_target_bmp);
    dc->BeginDraw();
    dc->SetTransform(mat_identity());
    dc->SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);

    D2D1_COLOR_F transparent = {0.0f, 0.0f, 0.0f, 0.0f};
    dc->Clear(&transparent);

    uint8_t clip_stack[ZSHOT_CLIP_STACK_CAP]; // 1 = axis clip, 2 = layer clip
    size_t clip_depth = 0;

    const float fw = static_cast<float>(w);
    const float fh = static_cast<float>(h);

    for (size_t i = 0; i < cmd_count; ++i) {
        const ZshotDrawCmd &c = cmds[i];
        switch (c.op) {
            case ZSHOT_CMD_FILL_RECT: {
                if (c.w <= 0.0f || c.h <= 0.0f) break;
                ren->brush->SetColor(argb_to_d2d(c.color));
                D2D1_RECT_F r = {c.x, c.y, c.x + c.w, c.y + c.h};
                if (c.p0 > 0.0f) {
                    D2D1_ROUNDED_RECT rr = {r, c.p0, c.p0};
                    dc->FillRoundedRectangle(rr, ren->brush);
                } else {
                    dc->FillRectangle(r, ren->brush);
                }
                break;
            }

            case ZSHOT_CMD_STROKE_RECT: {
                if (c.w <= 0.0f || c.h <= 0.0f) break;
                float sw = (c.p1 > 0.0f) ? c.p1 : 1.0f;
                float inset = (c.flags & 2u) ? (sw * 0.5f) : 0.0f;
                D2D1_RECT_F r = {c.x + inset, c.y + inset, c.x + c.w - inset, c.y + c.h - inset};
                ren->brush->SetColor(argb_to_d2d(c.color));
                ID2D1StrokeStyle *style = (c.flags & 1u) ? get_ui_dashed_style(ren, c.p2) : ren->stroke_flat;
                if (c.p0 > 0.0f) {
                    float rad = (c.p0 > inset) ? (c.p0 - inset) : 0.0f;
                    D2D1_ROUNDED_RECT rr = {r, rad, rad};
                    dc->DrawRoundedRectangle(rr, ren->brush, sw, style);
                } else {
                    dc->DrawRectangle(r, ren->brush, sw, style);
                }
                break;
            }

            case ZSHOT_CMD_LINE: {
                float sw = (c.p0 > 0.0f) ? c.p0 : 1.0f;
                ren->brush->SetColor(argb_to_d2d(c.color));
                ID2D1StrokeStyle *style = (c.flags & 1u) ? ren->stroke_flat : ren->stroke_round;
                dc->DrawLine(pt2(c.x, c.y), pt2(c.w, c.h), ren->brush, sw, style);
                break;
            }

            case ZSHOT_CMD_DIM_EXCEPT: {
                ren->brush->SetColor(argb_to_d2d(c.color));
                dc->SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
                if (c.w <= 0.0f || c.h <= 0.0f) {
                    dc->FillRectangle({0.0f, 0.0f, fw, fh}, ren->brush);
                } else {
                    float hx0 = (c.x < 0.0f) ? 0.0f : ((c.x > fw) ? fw : c.x);
                    float hy0 = (c.y < 0.0f) ? 0.0f : ((c.y > fh) ? fh : c.y);
                    float hx1 = (c.x + c.w < 0.0f) ? 0.0f : ((c.x + c.w > fw) ? fw : c.x + c.w);
                    float hy1 = (c.y + c.h < 0.0f) ? 0.0f : ((c.y + c.h > fh) ? fh : c.y + c.h);
                    if (hy0 > 0.0f) dc->FillRectangle({0.0f, 0.0f, fw, hy0}, ren->brush);
                    if (hy1 < fh) dc->FillRectangle({0.0f, hy1, fw, fh}, ren->brush);
                    if (hx0 > 0.0f && hy1 > hy0) dc->FillRectangle({0.0f, hy0, hx0, hy1}, ren->brush);
                    if (hx1 < fw && hy1 > hy0) dc->FillRectangle({hx1, hy0, fw, hy1}, ren->brush);
                }
                dc->SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                break;
            }

            case ZSHOT_CMD_ICON:
                draw_icon(ren, c.aux0, c.x, c.y, c.w, c.h, c.color);
                break;

            case ZSHOT_CMD_TEXT: {
                if (!text_blob || c.aux1 == 0u) break;
                size_t off = c.aux0;
                size_t len = c.aux1;
                if (off > text_len || len > text_len - off) break;
                float font_px = (c.p0 > 0.0f) ? c.p0 : 14.0f;
                IDWriteTextFormat *fmt = get_text_format(ren, font_px, c.flags);
                if (!fmt) break;

                wchar_t wstack[512];
                wchar_t *wbuf = wstack;
                size_t wcap = 512;
                if (len + 1 > wcap) {
                    wcap = len + 1;
                    wbuf = static_cast<wchar_t *>(zalloc(wcap * sizeof(wchar_t)));
                    if (!wbuf) break;
                }
                size_t wlen = utf8_to_wide(text_blob + off, len, wbuf, wcap);
                if (wlen > 0) {
                    ren->brush->SetColor(argb_to_d2d(c.color));
                    bool bounded = (c.w > 0.0f && c.h > 0.0f);
                    D2D1_RECT_F tr = {
                        c.x, c.y,
                        (c.w > 0.0f) ? (c.x + c.w) : (c.x + 32768.0f),
                        (c.h > 0.0f) ? (c.y + c.h) : (c.y + 32768.0f),
                    };
                    D2D1_DRAW_TEXT_OPTIONS opts = bounded
                        ? (D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT)
                        : D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT;
                    dc->DrawText(wbuf, static_cast<UINT32>(wlen), fmt, tr, ren->brush, opts);
                }
                if (wbuf != wstack) zfree(wbuf);
                break;
            }

            case ZSHOT_CMD_MAGNIFIER:
                draw_magnifier(ren, win, c);
                break;

            case ZSHOT_CMD_COVERAGE_RUNS: {
                if (!runs || c.aux1 == 0u) break;
                size_t off = c.aux0;
                size_t cnt = c.aux1;
                if (off > run_count || cnt > run_count - off) break;

                D2D1_COLOR_F base = argb_to_d2d(c.color);
                float scale = (c.p0 > 0.0f) ? c.p0 : 1.0f;
                uint32_t last_alpha = 0xFFFFFFFFu;
                dc->SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
                for (size_t k = 0; k < cnt; ++k) {
                    const ZshotRunC &r = runs[off + k];
                    if (r.x1 <= r.x0 || r.alpha == 0u) continue;
                    uint32_t a8 = (r.alpha > 255u) ? 255u : r.alpha;
                    if (a8 != last_alpha) {
                        D2D1_COLOR_F col = base;
                        col.a = base.a * (static_cast<float>(a8) / 255.0f);
                        ren->brush->SetColor(col);
                        last_alpha = a8;
                    }
                    D2D1_RECT_F rr = {
                        c.x + static_cast<float>(r.x0) * scale,
                        c.y + static_cast<float>(r.y) * scale,
                        c.x + static_cast<float>(r.x1) * scale,
                        c.y + static_cast<float>(r.y + 1) * scale,
                    };
                    dc->FillRectangle(rr, ren->brush);
                }
                dc->SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                break;
            }

            case ZSHOT_CMD_IMAGE_BGRA: {
                if (c.w <= 0.0f || c.h <= 0.0f) break;
                ImageSlot *slot = find_image_slot(ren, c.aux0);
                if (!slot || !slot->bmp) break;
                float alpha = (c.p0 > 0.0f) ? c.p0 : ((c.flags & 1u) ? 0.0f : 1.0f);
                if (alpha <= 0.0f) break;
                D2D1_RECT_F dest = {c.x, c.y, c.x + c.w, c.y + c.h};
                D2D1_INTERPOLATION_MODE interp = (c.flags & 2u)
                    ? D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR
                    : D2D1_INTERPOLATION_MODE_LINEAR;
                dc->DrawBitmap(slot->bmp, &dest, alpha, interp, nullptr);
                break;
            }

            case ZSHOT_CMD_CLIP_PUSH: {
                if (clip_depth >= ZSHOT_CLIP_STACK_CAP) break;
                D2D1_RECT_F r = {c.x, c.y, c.x + c.w, c.y + c.h};
                if (c.p0 > 0.0f) {
                    ID2D1RoundedRectangleGeometry *rg = nullptr;
                    D2D1_ROUNDED_RECT rr = {r, c.p0, c.p0};
                    if (SUCCEEDED(ren->d2d_factory->CreateRoundedRectangleGeometry(rr, &rg))) {
                        D2D1_LAYER_PARAMETERS1 lp = {};
                        lp.contentBounds = r;
                        lp.geometricMask = rg;
                        lp.maskAntialiasMode = D2D1_ANTIALIAS_MODE_PER_PRIMITIVE;
                        lp.maskTransform = mat_identity();
                        lp.opacity = 1.0f;
                        dc->PushLayer(lp, nullptr);
                        safe_release(rg);
                        clip_stack[clip_depth++] = 2u;
                    }
                } else {
                    dc->PushAxisAlignedClip(r, D2D1_ANTIALIAS_MODE_ALIASED);
                    clip_stack[clip_depth++] = 1u;
                }
                break;
            }

            case ZSHOT_CMD_CLIP_POP: {
                if (clip_depth > 0) {
                    uint8_t kind = clip_stack[--clip_depth];
                    if (kind == 2u) {
                        dc->PopLayer();
                    } else {
                        dc->PopAxisAlignedClip();
                    }
                }
                break;
            }

            case ZSHOT_CMD_FILL_ELLIPSE: {
                if (c.w <= 0.0f || c.h <= 0.0f) break;
                ren->brush->SetColor(argb_to_d2d(c.color));
                D2D1_ELLIPSE el = {pt2(c.x + c.w * 0.5f, c.y + c.h * 0.5f), c.w * 0.5f, c.h * 0.5f};
                dc->FillEllipse(el, ren->brush);
                break;
            }

            case ZSHOT_CMD_STROKE_ELLIPSE: {
                if (c.w <= 0.0f || c.h <= 0.0f) break;
                float sw = (c.p1 > 0.0f) ? c.p1 : 1.0f;
                ren->brush->SetColor(argb_to_d2d(c.color));
                D2D1_ELLIPSE el = {pt2(c.x + c.w * 0.5f, c.y + c.h * 0.5f), c.w * 0.5f, c.h * 0.5f};
                dc->DrawEllipse(el, ren->brush, sw, ren->stroke_round);
                break;
            }

            case ZSHOT_CMD_MARCHING_ANTS:
                draw_marching_ants(ren, c);
                break;

            case ZSHOT_CMD_SHADOW_RECT: {
                if (c.w <= 0.0f || c.h <= 0.0f) break;
                float rad = (c.p0 > 0.0f) ? c.p0 : 8.0f;
                float blur = (c.p1 > 0.0f) ? c.p1 : 10.0f;
                float oy = c.p2;
                D2D1_COLOR_F base = argb_to_d2d(c.color != 0u ? c.color : 0x22000000u);
                const float scales[3] = {1.0f, 0.6f, 0.28f};
                const float alphas[3] = {0.22f, 0.36f, 0.52f};
                for (int layer = 0; layer < 3; ++layer) {
                    float pad = blur * scales[layer];
                    D2D1_COLOR_F col = base;
                    col.a = base.a * alphas[layer];
                    ren->brush->SetColor(col);
                    D2D1_ROUNDED_RECT rr = {
                        {c.x - pad, c.y + oy - pad * 0.5f, c.x + c.w + pad, c.y + c.h + oy + pad},
                        rad + pad * 0.6f,
                        rad + pad * 0.6f,
                    };
                    dc->FillRoundedRectangle(rr, ren->brush);
                }
                break;
            }

            case ZSHOT_CMD_ARROW:
                draw_tapered_arrow(ren, c);
                break;

            default:
                break;
        }
    }

    // Safety unwind any unpopped clips
    while (clip_depth > 0) {
        uint8_t kind = clip_stack[--clip_depth];
        if (kind == 2u) {
            dc->PopLayer();
        } else {
            dc->PopAxisAlignedClip();
        }
    }

    HRESULT hr = dc->EndDraw();
    dc->SetTarget(nullptr);
    if (FAILED(hr)) return 0;

    // Immediate flip (sync interval 0 -> zero VSync stall)
    hr = win->ui_swap->Present(0, 0);
    if (FAILED(hr)) return 0;

    hr = ren->dcomp_device->Commit();
    if (FAILED(hr)) return 0;
    win->pending_commit = false;

    if (wait_for_commit_and_signal != 0 || win->sentinel_armed) {
        // Overlap Win32 foreground activation with DWM composing our just-committed frame!
        if (win->hwnd && win->kind == ZSHOT_WIN_OVERLAY && !win->no_activate) {
            if (GetForegroundWindow() != win->hwnd) {
                SetForegroundWindow(win->hwnd);
            }
        }
        ren->dcomp_device->WaitForCommitCompletion();
        if (win->hwnd) {
            PostMessageW(win->hwnd, ZSHOT_REN_WM_READY_SENTINEL, 0, 0);
        }
        win->sentinel_armed = false;
    }
    return 1;
}

// ---- Dynamic BGRA Image Upload Table ----------------------------------------

uint32_t zshot_ren_upload_image(
    uint64_t ren_h, uint32_t img_id, const uint8_t *bgra, size_t len, uint32_t w, uint32_t h
) {
    ZshotRenderer *ren = as_ren(ren_h);
    if (!ren || !ren->d2d_ctx || !bgra || w == 0u || h == 0u) return 0u;
    size_t need = static_cast<size_t>(w) * static_cast<size_t>(h) * 4u;
    if (len < need) return 0u;

    ImageSlot *slot = nullptr;
    bool is_new = false;
    if (img_id != 0u) {
        slot = find_image_slot(ren, img_id);
    }
    if (!slot) {
        if (ren->image_count == ren->image_cap) {
            size_t new_cap = (ren->image_cap == 0) ? 16u : (ren->image_cap * 2u);
            auto *new_arr = static_cast<ImageSlot *>(zalloc(new_cap * sizeof(ImageSlot)));
            if (!new_arr) return 0u;
            if (ren->images && ren->image_count > 0) {
                memcpy(new_arr, ren->images, ren->image_count * sizeof(ImageSlot));
            }
            zfree(ren->images);
            ren->images = new_arr;
            ren->image_cap = new_cap;
        }
        uint32_t assigned = (img_id != 0u) ? img_id : ren->next_img_id++;
        if (assigned >= ren->next_img_id) ren->next_img_id = assigned + 1u;
        slot = &ren->images[ren->image_count++];
        *slot = {};
        slot->id = assigned;
        is_new = true;
    }

    if (slot->bmp && slot->w == w && slot->h == h) {
        D2D1_RECT_U dst_r = {0, 0, w, h};
        if (SUCCEEDED(slot->bmp->CopyFromMemory(&dst_r, bgra, w * 4u))) {
            return slot->id;
        }
    }

    safe_release(slot->bmp);
    D2D1_BITMAP_PROPERTIES1 bp = {};
    bp.pixelFormat.format = DXGI_FORMAT_B8G8R8A8_UNORM;
    bp.pixelFormat.alphaMode = D2D1_ALPHA_MODE_PREMULTIPLIED;
    bp.dpiX = 96.0f;
    bp.dpiY = 96.0f;

    D2D1_SIZE_U sz = {w, h};
    if (FAILED(ren->d2d_ctx->CreateBitmap(sz, bgra, w * 4u, &bp, &slot->bmp))) {
        slot->w = 0;
        slot->h = 0;
        if (is_new) {
            *slot = {};
            ren->image_count--;
        }
        return 0u;
    }
    slot->w = w;
    slot->h = h;
    return slot->id;
}

void zshot_ren_release_image(uint64_t ren_h, uint32_t img_id) {
    ZshotRenderer *ren = as_ren(ren_h);
    if (!ren || img_id == 0u) return;
    for (size_t i = 0; i < ren->image_count; ++i) {
        if (ren->images[i].id == img_id) {
            safe_release(ren->images[i].bmp);
            if (i + 1 < ren->image_count) {
                ren->images[i] = ren->images[ren->image_count - 1];
            }
            ren->images[ren->image_count - 1] = {};
            ren->image_count--;
            return;
        }
    }
}

// ---- Multi-HWND Pin Windows & Non-Activating PinToolbar ---------------------

uint64_t zshot_ren_pin_create(
    uint64_t ren_h, int32_t x, int32_t y, int32_t w, int32_t h, int32_t no_activate
) {
    ZshotRenderer *ren = as_ren(ren_h);
    if (!ren) return 0;
    if (w < 1) w = 1;
    if (h < 1) h = 1;

    auto *win = static_cast<ZshotWindow *>(zalloc(sizeof(ZshotWindow)));
    if (!win) return 0;
    win->ren = ren;
    win->kind = (no_activate != 0) ? ZSHOT_WIN_PIN_TOOLBAR : ZSHOT_WIN_PIN;
    win->no_activate = (no_activate != 0);
    win->vx = x;
    win->vy = y;
    win->width = w;
    win->height = h;
    win->visible = true;
    win->hidden = false;
    win->cursor_id = ZSHOT_CURSOR_ARROW;
    win->ime_x = -1;
    win->ime_y = -1;
    win->cached_px_x = -1;
    win->cached_px_y = -1;

    DWORD ex_style = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP;
    if (no_activate != 0) {
        ex_style |= WS_EX_NOACTIVATE;
    }
    win->hwnd = CreateWindowExW(
        ex_style, L"ZshotPinWindow",
        (no_activate != 0) ? L"ZshotPinToolbar" : L"ZshotPin",
        WS_POPUP, x, y, w, h,
        nullptr, nullptr, GetModuleHandleW(nullptr), win
    );
    if (!win->hwnd) {
        zfree(win);
        return 0;
    }

    if (FAILED(init_window_dcomp(ren, win, false)) ||
        FAILED(ensure_ui_swapchain(ren, win, static_cast<uint32_t>(w), static_cast<uint32_t>(h)))) {
        unlink_and_destroy_window(ren, win);
        return 0;
    }

    SetWindowPos(
        win->hwnd, HWND_TOPMOST, x, y, w, h,
        SWP_SHOWWINDOW | (win->no_activate ? SWP_NOACTIVATE : 0u)
    );

    win->next = ren->windows_head;
    ren->windows_head = win;
    return to_handle(win);
}

void zshot_ren_win_destroy(uint64_t ren_h, uint64_t pin_handle) {
    unlink_and_destroy_window(as_ren(ren_h), as_win(pin_handle));
}

uint64_t zshot_ren_win_hwnd(uint64_t pin_handle) {
    ZshotWindow *win = as_win(pin_handle);
    return win ? static_cast<uint64_t>(reinterpret_cast<uintptr_t>(win->hwnd)) : 0u;
}

void zshot_ren_win_set_cursor(uint64_t pin_handle, uint32_t cursor_id) {
    set_window_cursor(as_win(pin_handle), cursor_id);
}

void zshot_ren_win_set_ime_pos(uint64_t pin_handle, int32_t x, int32_t y) {
    ZshotWindow *win = as_win(pin_handle);
    if (!win) return;
    win->ime_x = x;
    win->ime_y = y;
    apply_ime_position(win);
}

int32_t zshot_ren_pin_get_rect(
    uint64_t pin_handle, int32_t *out_x, int32_t *out_y, int32_t *out_w, int32_t *out_h
) {
    ZshotWindow *win = as_win(pin_handle);
    if (!win || !win->hwnd) return 0;
    RECT rc = {};
    if (!GetWindowRect(win->hwnd, &rc)) return 0;
    if (out_x) *out_x = rc.left;
    if (out_y) *out_y = rc.top;
    if (out_w) *out_w = rc.right - rc.left;
    if (out_h) *out_h = rc.bottom - rc.top;
    return 1;
}

int32_t zshot_ren_pin_defer_pos(const ZshotDeferPosItem *items, size_t count) {
    if (!items || count == 0) return 1;
    HDWP hdwp = BeginDeferWindowPos(static_cast<int>(count));
    if (!hdwp) return 0;

    for (size_t i = 0; i < count; ++i) {
        ZshotWindow *win = as_win(items[i].pin_handle);
        if (!win || !win->hwnd) continue;
        UINT flags = SWP_NOACTIVATE | SWP_NOZORDER;
        int32_t w = items[i].w;
        int32_t h = items[i].h;
        if (items[i].flags & 1u) {
            flags |= SWP_NOSIZE;
            w = 0;
            h = 0;
        } else {
            if (w < 1) w = 1;
            if (h < 1) h = 1;
            win->width = w;
            win->height = h;
        }
        win->vx = items[i].x;
        win->vy = items[i].y;

        HDWP next = DeferWindowPos(hdwp, win->hwnd, nullptr, items[i].x, items[i].y, w, h, flags);
        if (!next) {
            return 0;
        }
        hdwp = next;
    }

    return EndDeferWindowPos(hdwp) ? 1 : 0;
}

uint32_t zshot_ren_show_popup_menu(
    uint64_t owner_win, int32_t sx, int32_t sy,
    const ZshotMenuItemC *items, size_t item_count,
    const uint8_t *labels_utf8, size_t labels_len
) {
    ZshotWindow *win = as_win(owner_win);
    HWND owner = win ? win->hwnd : nullptr;
    if (!owner || !items || item_count == 0) return 0u;

    HMENU menu = CreatePopupMenu();
    if (!menu) return 0u;

    wchar_t wbuf[256];
    for (size_t i = 0; i < item_count; ++i) {
        const ZshotMenuItemC &it = items[i];
        if (it.id == 0u) {
            InsertMenuW(menu, static_cast<UINT>(i), MF_BYPOSITION | MF_SEPARATOR, 0, nullptr);
            continue;
        }
        if (!labels_utf8 || it.label_off > labels_len || it.label_len > labels_len - it.label_off) {
            continue;
        }
        utf8_to_wide(labels_utf8 + it.label_off, it.label_len, wbuf, 256);
        UINT mf = MF_BYPOSITION | MF_STRING;
        if (it.flags & 1u) mf |= MF_GRAYED;
        if (it.flags & 2u) mf |= MF_CHECKED;
        InsertMenuW(menu, static_cast<UINT>(i), mf, static_cast<UINT_PTR>(it.id), wbuf);
    }

    if (sx == 0 && sy == 0) {
        POINT pt = {};
        if (GetCursorPos(&pt)) {
            sx = pt.x;
            sy = pt.y;
        }
    }

    SetForegroundWindow(owner);
    BOOL chosen = TrackPopupMenuEx(
        menu, TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD,
        sx, sy, owner, nullptr
    );
    PostMessageW(owner, WM_NULL, 0, 0);
    DestroyMenu(menu);
    return static_cast<uint32_t>(chosen);
}

// ---- Native Settings Window -------------------------------------------------

uint64_t zshot_ren_settings_open(uint64_t ren_h, int32_t w, int32_t h, int32_t min_w, int32_t min_h) {
    ZshotRenderer *ren = as_ren(ren_h);
    if (!ren) return 0;
    if (w < 320) w = 920;
    if (h < 240) h = 660;
    if (min_w <= 0) min_w = 720;
    if (min_h <= 0) min_h = 480;

    auto *win = static_cast<ZshotWindow *>(zalloc(sizeof(ZshotWindow)));
    if (!win) return 0;
    win->ren = ren;
    win->kind = ZSHOT_WIN_SETTINGS;
    win->visible = true;
    win->hidden = false;
    win->min_w = min_w;
    win->min_h = min_h;
    win->cursor_id = ZSHOT_CURSOR_ARROW;
    win->ime_x = -1;
    win->ime_y = -1;
    win->cached_px_x = -1;
    win->cached_px_y = -1;

    DWORD style = WS_OVERLAPPEDWINDOW;
    DWORD ex_style = WS_EX_NOREDIRECTIONBITMAP;

    // Adjust outer rect so client area matches requested w x h
    RECT adj = {0, 0, w, h};
    AdjustWindowRectEx(&adj, style, FALSE, ex_style);
    int32_t outer_w = adj.right - adj.left;
    int32_t outer_h = adj.bottom - adj.top;

    // Center on primary monitor work area
    RECT work = {0, 0, 1920, 1080};
    SystemParametersInfoW(SPI_GETWORKAREA, 0, &work, 0);
    int32_t sx = work.left + ((work.right - work.left) - outer_w) / 2;
    int32_t sy = work.top + ((work.bottom - work.top) - outer_h) / 2;
    if (sx < work.left) sx = work.left;
    if (sy < work.top) sy = work.top;

    win->hwnd = CreateWindowExW(
        ex_style, L"ZshotSettingsWindow", L"Zshot",
        style, sx, sy, outer_w, outer_h,
        nullptr, nullptr, GetModuleHandleW(nullptr), win
    );
    if (!win->hwnd) {
        zfree(win);
        return 0;
    }

    // Bind stamped PE icon resource #1 at window DPI for both titlebar (ICON_SMALL) and taskbar (ICON_BIG).
    HICON hicon_big = nullptr;
    HICON hicon_sm = nullptr;
    load_app_icons(win->hwnd, &hicon_big, &hicon_sm);
    if (hicon_big) {
        SendMessageW(win->hwnd, WM_SETICON, ICON_BIG, reinterpret_cast<LPARAM>(hicon_big));
    }
    if (hicon_sm) {
        SendMessageW(win->hwnd, WM_SETICON, ICON_SMALL, reinterpret_cast<LPARAM>(hicon_sm));
    }

    // Light mode native Win11 titlebar
    BOOL dark_mode = FALSE;
    DwmSetWindowAttribute(win->hwnd, ZSHOT_DWMWA_USE_IMMERSIVE_DARK_MODE, &dark_mode, sizeof(dark_mode));

    RECT cr = {};
    GetClientRect(win->hwnd, &cr);
    win->width = (cr.right - cr.left > 0) ? (cr.right - cr.left) : w;
    win->height = (cr.bottom - cr.top > 0) ? (cr.bottom - cr.top) : h;

    if (FAILED(init_window_dcomp(ren, win, false)) ||
        FAILED(ensure_ui_swapchain(ren, win, static_cast<uint32_t>(win->width), static_cast<uint32_t>(win->height)))) {
        unlink_and_destroy_window(ren, win);
        return 0;
    }

    ShowWindow(win->hwnd, SW_SHOW);
    SetForegroundWindow(win->hwnd);

    win->next = ren->windows_head;
    ren->windows_head = win;
    return to_handle(win);
}

void zshot_ren_settings_focus(uint64_t settings_handle) {
    ZshotWindow *win = as_win(settings_handle);
    if (!win || !win->hwnd) return;
    if (IsIconic(win->hwnd)) {
        ShowWindow(win->hwnd, SW_RESTORE);
    } else {
        ShowWindow(win->hwnd, SW_SHOW);
    }
    SetForegroundWindow(win->hwnd);
}

// ---- Common Window Utilities ------------------------------------------------

float zshot_ren_win_dpi_scale(uint64_t win_handle) {
    ZshotWindow *win = as_win(win_handle);
    if (!win || !win->hwnd) return 1.0f;
    return static_cast<float>(get_dpi_for_hwnd(win->hwnd)) / 96.0f;
}

int32_t zshot_ren_win_set_timer(uint64_t win_handle, uint32_t timer_id, uint32_t interval_ms) {
    ZshotWindow *win = as_win(win_handle);
    if (!win || !win->hwnd || timer_id == 0u) return 0;
    return SetTimer(win->hwnd, static_cast<UINT_PTR>(timer_id), interval_ms, nullptr) != 0 ? 1 : 0;
}

void zshot_ren_win_kill_timer(uint64_t win_handle, uint32_t timer_id) {
    ZshotWindow *win = as_win(win_handle);
    if (!win || !win->hwnd || timer_id == 0u) return;
    KillTimer(win->hwnd, static_cast<UINT_PTR>(timer_id));
}

// ---- Event Pump & IME Buffers -----------------------------------------------

uint64_t zshot_ren_poll_events(uint64_t ren_h, uint32_t wait_ms, ZshotUiEvent *out, size_t cap) {
    ZshotRenderer *ren = as_ren(ren_h);
    if (!ren) return 0u;

    // Flush any deferred overlay show_freeze commit if caller didn't call present yet
    for (ZshotWindow *w = ren->windows_head; w != nullptr; w = w->next) {
        if (w->pending_commit && ren->dcomp_device) {
            ren->dcomp_device->Commit();
            if (w->kind == ZSHOT_WIN_OVERLAY && w->hwnd && !w->no_activate) {
                SetForegroundWindow(w->hwnd);
            }
            w->pending_commit = false;
        }
    }

    uint64_t before_seq = ren->ev_seq;
    bool saw_quit = false;
    ren->ime_commit_queued = false;

    MSG msg;
    auto pump_all = [&]() {
        int limit = 256;
        while (limit-- > 0 && PeekMessageW(&msg, nullptr, 0, 0, PM_REMOVE)) {
            if (msg.message == WM_QUIT) {
                PostQuitMessage(static_cast<int>(msg.wParam));
                saw_quit = true;
                break;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
            if (ren->ime_commit_queued) {
                break;
            }
        }
    };

    pump_all();
    if (!saw_quit && ren->ev_count == 0 && ren->ev_seq == before_seq && wait_ms > 0u) {
        MsgWaitForMultipleObjectsEx(0, nullptr, wait_ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        pump_all();
    }

    if (!out || cap == 0) return 0u;
    size_t n = (ren->ev_count < cap) ? ren->ev_count : cap;
    for (size_t i = 0; i < n; ++i) {
        out[i] = ren->ev_ring[(ren->ev_head + i) % ZSHOT_EV_RING_CAP];
    }
    ren->ev_head = (ren->ev_head + n) % ZSHOT_EV_RING_CAP;
    ren->ev_count -= n;
    return static_cast<uint64_t>(n);
}

uint64_t zshot_ren_ime_preedit(uint64_t ren_h, uint8_t *out, size_t cap) {
    ZshotRenderer *ren = as_ren(ren_h);
    if (!ren || !out || cap == 0 || ren->ime_preedit_len == 0) return 0u;
    size_t n = (ren->ime_preedit_len < cap) ? ren->ime_preedit_len : cap;
    memcpy(out, ren->ime_preedit, n);
    return static_cast<uint64_t>(n);
}

uint64_t zshot_ren_ime_commit(uint64_t ren_h, uint8_t *out, size_t cap) {
    ZshotRenderer *ren = as_ren(ren_h);
    if (!ren || !out || cap == 0 || ren->ime_commit_len == 0) return 0u;
    size_t n = (ren->ime_commit_len < cap) ? ren->ime_commit_len : cap;
    memcpy(out, ren->ime_commit, n);
    return static_cast<uint64_t>(n);
}

// ---- DirectWrite + D2D1 + WIC CPU Text Rasterizer (Thread-Safe!) ------------

ZshotTextMetrics zshot_ren_measure_text(
    uint64_t ren_h, const uint8_t *utf8, size_t len, float font_px, float max_w, uint32_t flags
) {
    ZshotTextMetrics out = {};
    if (font_px < 4.0f) font_px = 14.0f;
    out.line_height = font_px * 1.25f;
    if (!utf8 || len == 0) {
        out.height = out.line_height;
        return out;
    }

    ZshotRenderer *ren = as_ren(ren_h);
    IDWriteFactory *dwrite = ren ? ren->dwrite_factory : nullptr;
    bool temp_dwrite = false;
    if (!dwrite) {
        if (FAILED(DWriteCreateFactory(
                DWRITE_FACTORY_TYPE_SHARED, __uuidof(IDWriteFactory),
                reinterpret_cast<IUnknown **>(&dwrite)))) {
            return out;
        }
        temp_dwrite = true;
    }

    const wchar_t *family = (flags & ZSHOT_TEXT_MONO) ? L"Consolas" : L"Microsoft YaHei UI";
    DWRITE_FONT_WEIGHT weight =
        (flags & ZSHOT_TEXT_BOLD) ? DWRITE_FONT_WEIGHT_SEMI_BOLD : DWRITE_FONT_WEIGHT_NORMAL;

    IDWriteTextFormat *fmt = nullptr;
    if (SUCCEEDED(dwrite->CreateTextFormat(
            family, nullptr, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL,
            font_px, L"", &fmt))) {
        fmt->SetWordWrapping(
            (flags & ZSHOT_TEXT_WRAP) ? DWRITE_WORD_WRAPPING_WRAP : DWRITE_WORD_WRAPPING_NO_WRAP
        );

        wchar_t wstack[512];
        wchar_t *wbuf = wstack;
        size_t wcap = 512;
        if (len + 1 > wcap) {
            wcap = len + 1;
            wbuf = static_cast<wchar_t *>(zalloc(wcap * sizeof(wchar_t)));
        }
        if (wbuf) {
            size_t wlen = utf8_to_wide(utf8, len, wbuf, wcap);
            float mw = (max_w > 0.0f) ? max_w : 32768.0f;
            IDWriteTextLayout *layout = nullptr;
            if (SUCCEEDED(dwrite->CreateTextLayout(wbuf, static_cast<UINT32>(wlen), fmt, mw, 32768.0f, &layout))) {
                DWRITE_TEXT_METRICS dm = {};
                if (SUCCEEDED(layout->GetMetrics(&dm))) {
                    out.width = dm.widthIncludingTrailingWhitespace;
                    out.height = dm.height;
                    out.line_height = (dm.lineCount > 0) ? (dm.height / static_cast<float>(dm.lineCount)) : (font_px * 1.25f);
                }
                safe_release(layout);
            }
            if (wbuf != wstack) zfree(wbuf);
        }
        safe_release(fmt);
    }

    if (temp_dwrite) safe_release(dwrite);
    return out;
}

uint64_t zshot_ren_raster_text_bgra(
    uint64_t /*ren_h*/,
    const uint8_t *utf8, size_t len,
    float font_px, uint32_t argb, uint32_t flags,
    uint32_t w, uint32_t h,
    uint8_t *dst, size_t dst_cap
) {
    // Fully self-contained & thread-safe for off-UI export threads!
    if (!utf8 || len == 0 || w == 0u || h == 0u || !dst) return 0u;
    size_t stride = static_cast<size_t>(w) * 4u;
    size_t need = stride * static_cast<size_t>(h);
    if (dst_cap < need) return 0u;
    if (font_px < 4.0f) font_px = 20.0f;

    HRESULT hr_com = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    bool com_owned = (hr_com == S_OK || hr_com == S_FALSE);

    uint64_t written = 0u;
    IDWriteFactory *dwrite = nullptr;
    IDWriteTextFormat *fmt = nullptr;
    IDWriteTextLayout *layout = nullptr;
    IWICImagingFactory *wic = nullptr;
    IWICBitmap *wic_bmp = nullptr;
    ID2D1Factory *d2d = nullptr;
    ID2D1RenderTarget *rt = nullptr;
    ID2D1SolidColorBrush *brush = nullptr;

    wchar_t wstack[512];
    wchar_t *wbuf = wstack;
    size_t wcap = 512;
    if (len + 1 > wcap) {
        wcap = len + 1;
        wbuf = static_cast<wchar_t *>(zalloc(wcap * sizeof(wchar_t)));
    }
    if (wbuf) {
        size_t wlen = utf8_to_wide(utf8, len, wbuf, wcap);
        const wchar_t *family = (flags & ZSHOT_TEXT_MONO) ? L"Consolas" : L"Microsoft YaHei UI";
        DWRITE_FONT_WEIGHT weight =
            (flags & ZSHOT_TEXT_BOLD) ? DWRITE_FONT_WEIGHT_SEMI_BOLD : DWRITE_FONT_WEIGHT_NORMAL;

        if (wlen > 0 &&
            SUCCEEDED(DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED, __uuidof(IDWriteFactory), reinterpret_cast<IUnknown **>(&dwrite))) &&
            SUCCEEDED(dwrite->CreateTextFormat(family, nullptr, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, font_px, L"", &fmt))) {
            fmt->SetWordWrapping((flags & ZSHOT_TEXT_WRAP) ? DWRITE_WORD_WRAPPING_WRAP : DWRITE_WORD_WRAPPING_NO_WRAP);
            float mw = (flags & ZSHOT_TEXT_WRAP) ? static_cast<float>(w) : 32768.0f;
            if (SUCCEEDED(dwrite->CreateTextLayout(wbuf, static_cast<UINT32>(wlen), fmt, mw, 32768.0f, &layout)) &&
                SUCCEEDED(CoCreateInstance(CLSID_WICImagingFactory, nullptr, CLSCTX_INPROC_SERVER, __uuidof(IWICImagingFactory), reinterpret_cast<void **>(&wic))) &&
                SUCCEEDED(wic->CreateBitmap(w, h, GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnDemand, &wic_bmp)) &&
                SUCCEEDED(D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, __uuidof(ID2D1Factory), nullptr, reinterpret_cast<void **>(&d2d)))) {
                D2D1_RENDER_TARGET_PROPERTIES rtp = {};
                rtp.type = D2D1_RENDER_TARGET_TYPE_DEFAULT;
                rtp.pixelFormat.format = DXGI_FORMAT_B8G8R8A8_UNORM;
                rtp.pixelFormat.alphaMode = D2D1_ALPHA_MODE_PREMULTIPLIED;
                rtp.dpiX = 96.0f;
                rtp.dpiY = 96.0f;
                rtp.usage = D2D1_RENDER_TARGET_USAGE_NONE;
                rtp.minLevel = D2D1_FEATURE_LEVEL_DEFAULT;

                if (SUCCEEDED(d2d->CreateWicBitmapRenderTarget(wic_bmp, &rtp, &rt)) &&
                    SUCCEEDED(rt->CreateSolidColorBrush(argb_to_d2d(argb), &brush))) {
                    rt->SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                    rt->BeginDraw();
                    D2D1_COLOR_F clear_col = {0.0f, 0.0f, 0.0f, 0.0f};
                    rt->Clear(&clear_col);
                    rt->DrawTextLayout(pt2(0.0f, 0.0f), layout, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
                    if (SUCCEEDED(rt->EndDraw())) {
                        if (SUCCEEDED(wic_bmp->CopyPixels(nullptr, static_cast<UINT>(stride), static_cast<UINT>(need), dst))) {
                            written = static_cast<uint64_t>(need);
                        }
                    }
                }
            }
        }
        if (wbuf != wstack) zfree(wbuf);
    }

    safe_release(brush);
    safe_release(rt);
    safe_release(d2d);
    safe_release(wic_bmp);
    safe_release(wic);
    safe_release(layout);
    safe_release(fmt);
    safe_release(dwrite);

    if (com_owned) CoUninitialize();
    return written;
}

// ---- Timing & Diagnostic Helpers --------------------------------------------

uint64_t zshot_ren_create_test_texture(uint64_t ren_h, uint32_t w, uint32_t h, uint32_t argb) {
    ZshotRenderer *ren = as_ren(ren_h);
    if (!ren || !ren->d3d_device || w == 0u || h == 0u) return 0u;

    size_t count = static_cast<size_t>(w) * static_cast<size_t>(h);
    auto *pixels = static_cast<uint32_t *>(zalloc(count * sizeof(uint32_t)));
    if (!pixels) return 0u;

    // BGRA8 little-endian memory layout matches 0xAARRGGBB uint32_t!
    for (size_t i = 0; i < count; ++i) {
        pixels[i] = argb;
    }

    D3D11_TEXTURE2D_DESC td = {};
    td.Width = w;
    td.Height = h;
    td.MipLevels = 1;
    td.ArraySize = 1;
    td.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
    td.SampleDesc.Count = 1;
    td.Usage = D3D11_USAGE_DEFAULT;
    td.BindFlags = D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET;

    D3D11_SUBRESOURCE_DATA init = {};
    init.pSysMem = pixels;
    init.SysMemPitch = w * 4u;

    ID3D11Texture2D *tex = nullptr;
    HRESULT hr = ren->d3d_device->CreateTexture2D(&td, &init, &tex);
    zfree(pixels);
    if (FAILED(hr) || !tex) return 0u;
    return to_handle(tex);
}

void zshot_ren_release_test_texture(uint64_t tex_h) {
    auto *tex = reinterpret_cast<ID3D11Texture2D *>(static_cast<uintptr_t>(tex_h));
    if (tex) tex->Release();
}

uint32_t zshot_ren_verify_overlay_invariants(uint64_t overlay_h) {
    ZshotWindow *ov = as_win(overlay_h);
    if (!ov || !ov->hwnd) return 0u;
    uint32_t bits = 0u;
    LONG_PTR ex = GetWindowLongPtrW(ov->hwnd, GWL_EXSTYLE);
    if (ex & WS_EX_TOPMOST) bits |= ZSHOT_OV_INV_TOPMOST;
    if (ex & WS_EX_TOOLWINDOW) bits |= ZSHOT_OV_INV_TOOLWINDOW;
    if (ex & WS_EX_NOREDIRECTIONBITMAP) bits |= ZSHOT_OV_INV_NOREDIR;

    DWORD aff = 0;
    if (GetWindowDisplayAffinity(ov->hwnd, &aff) && aff == ZSHOT_WDA_EXCLUDEFROMCAPTURE) {
        bits |= ZSHOT_OV_INV_EXCLUDE_CAP;
    }
    if (ov->has_two_visuals && ov->comp_target && ov->root_visual && ov->freeze_visual && ov->ui_visual) {
        bits |= ZSHOT_OV_INV_DCOMP_2VIS;
    }
    if (ov->hidden) {
        SendMessageW(ov->hwnd, WM_DISPLAYCHANGE, 32, MAKELPARAM(1920, 1080));
        if (!IsWindowVisible(ov->hwnd)) {
            bits |= ZSHOT_OV_INV_DISPLAY_HIDE;
        }
    } else {
        bits |= ZSHOT_OV_INV_DISPLAY_HIDE;
    }
    return bits;
}

} // extern "C"
