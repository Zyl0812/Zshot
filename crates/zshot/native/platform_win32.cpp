// Tray icon, keyboard hook, clipboard, dialogs and other Win32 services.
// Zero C++ STL / zero exceptions -> zero msvcp140.dll dependency.
#include "zshot_platform.h"
#include "zshot_icon.h"

#include <windows.h>
#include <dwmapi.h>
#include <objbase.h>
#include <psapi.h>
#include <shellapi.h>
#include <shlobj.h>
#include <shobjidl.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifndef MOD_NOREPEAT
#define MOD_NOREPEAT 0x4000u
#endif
#ifndef DWMWA_EXTENDED_FRAME_BOUNDS
#define DWMWA_EXTENDED_FRAME_BOUNDS 9
#endif
#ifndef DWMWA_CLOAKED
#define DWMWA_CLOAKED 14
#endif

namespace {

constexpr uint32_t kEventQueueCap = 256;
constexpr uint32_t kTrayMenuRegion = 1;
constexpr uint32_t kTrayMenuCopyOnly = 2;
constexpr uint32_t kTrayMenuFullscreen = 3;
constexpr uint32_t kTrayMenuSettings = 4;
constexpr uint32_t kTrayMenuExit = 9;
constexpr uint32_t kVkSnapshot = 0x2Cu;
constexpr uint32_t kVkEscape = 0x1Bu;

static uint32_t get_taskbar_created_msg() {
    static uint32_t msg = 0;
    if (msg == 0) {
        msg = RegisterWindowMessageW(L"TaskbarCreated");
    }
    return msg;
}

// Convert UTF-8 bytes into a NUL-terminated UTF-16 buffer. Returns wchar count (excluding NUL).
static int utf8_to_wide(const uint8_t *src, size_t len, wchar_t *dst, int dst_cap) {
    if (!dst || dst_cap <= 0) return 0;
    if (!src || len == 0) {
        dst[0] = L'\0';
        return 0;
    }
    int n = MultiByteToWideChar(
        CP_UTF8, 0,
        reinterpret_cast<const char *>(src), static_cast<int>(len),
        dst, dst_cap - 1
    );
    if (n < 0) n = 0;
    dst[n] = L'\0';
    return n;
}

// Convert NUL-terminated UTF-16 into UTF-8 output buffer. Returns bytes written (no NUL).
static uint64_t wide_to_utf8(const wchar_t *src, int src_wlen, uint8_t *dst, size_t dst_cap) {
    if (!src || !dst || dst_cap == 0) return 0;
    int wlen = src_wlen;
    if (wlen < 0) wlen = static_cast<int>(wcslen(src));
    if (wlen == 0) return 0;
    int need = WideCharToMultiByte(CP_UTF8, 0, src, wlen, nullptr, 0, nullptr, nullptr);
    if (need <= 0) return 0;
    if (static_cast<size_t>(need) > dst_cap) {
        // Best-effort truncate cleanly without overflowing dst
        int n = WideCharToMultiByte(
            CP_UTF8, 0, src, wlen,
            reinterpret_cast<char *>(dst), static_cast<int>(dst_cap),
            nullptr, nullptr
        );
        return n > 0 ? static_cast<uint64_t>(n) : 0;
    }
    int n = WideCharToMultiByte(
        CP_UTF8, 0, src, wlen,
        reinterpret_cast<char *>(dst), static_cast<int>(dst_cap),
        nullptr, nullptr
    );
    return n > 0 ? static_cast<uint64_t>(n) : 0;
}

// Create HICON from embedded ZSHOT_LOGO_ICO bytes (works even without PE resource stamping).
static HICON create_icon_from_embedded(int desired_px) {
    if (ZSHOT_LOGO_ICO_LEN < 6) return nullptr;
    uint16_t count = static_cast<uint16_t>(ZSHOT_LOGO_ICO[4] | (ZSHOT_LOGO_ICO[5] << 8));
    if (count == 0 || ZSHOT_LOGO_ICO_LEN < static_cast<size_t>(6 + 16 * count)) return nullptr;

    int best_idx = -1;
    int best_score = -1000000;
    for (uint16_t i = 0; i < count; ++i) {
        const uint8_t *e = ZSHOT_LOGO_ICO + 6 + 16 * i;
        int w = (e[0] == 0) ? 256 : static_cast<int>(e[0]);
        int h = (e[1] == 0) ? 256 : static_cast<int>(e[1]);
        uint16_t bpp = static_cast<uint16_t>(e[6] | (e[7] << 8));
        uint32_t sz = static_cast<uint32_t>(e[8]) |
                      (static_cast<uint32_t>(e[9]) << 8) |
                      (static_cast<uint32_t>(e[10]) << 16) |
                      (static_cast<uint32_t>(e[11]) << 24);
        uint32_t off = static_cast<uint32_t>(e[12]) |
                       (static_cast<uint32_t>(e[13]) << 8) |
                       (static_cast<uint32_t>(e[14]) << 16) |
                       (static_cast<uint32_t>(e[15]) << 24);
        if (sz == 0 || static_cast<size_t>(off) + sz > ZSHOT_LOGO_ICO_LEN) continue;

        int diff = (w >= desired_px) ? (w - desired_px) : (desired_px - w) * 3;
        int score = -diff * 10 + static_cast<int>(bpp) - ((w != h) ? 50 : 0);
        if (score > best_score) {
            best_score = score;
            best_idx = static_cast<int>(i);
        }
    }
    if (best_idx < 0) return nullptr;

    const uint8_t *e = ZSHOT_LOGO_ICO + 6 + 16 * best_idx;
    uint32_t sz = static_cast<uint32_t>(e[8]) |
                  (static_cast<uint32_t>(e[9]) << 8) |
                  (static_cast<uint32_t>(e[10]) << 16) |
                  (static_cast<uint32_t>(e[11]) << 24);
    uint32_t off = static_cast<uint32_t>(e[12]) |
                   (static_cast<uint32_t>(e[13]) << 8) |
                   (static_cast<uint32_t>(e[14]) << 16) |
                   (static_cast<uint32_t>(e[15]) << 24);

    // CreateIconFromResourceEx accepts both DIB and PNG payloads inside ICO entries.
    HICON hi = CreateIconFromResourceEx(
        const_cast<PBYTE>(ZSHOT_LOGO_ICO + off),
        sz,
        TRUE,
        0x00030000u,
        desired_px,
        desired_px,
        LR_DEFAULTCOLOR
    );
    return hi;
}

static HICON load_zshot_tray_icon(bool *out_owned) {
    if (out_owned) *out_owned = false;
    int cx = GetSystemMetrics(SM_CXSMICON);
    if (cx <= 0) cx = 16;
    // Prefer the stamped full multi-resolution Explorer icon resource #1 (avoids duplicating 256px PNG in .rdata).
    HMODULE mod = GetModuleHandleW(nullptr);
    HANDLE h = LoadImageW(mod, MAKEINTRESOURCEW(1), IMAGE_ICON, cx, cx, LR_DEFAULTCOLOR | LR_SHARED);
    if (h) return static_cast<HICON>(h);
    // Unstamped dev/test fallback: compact embedded 16x16 + 32x32 Zshot logo.
    HICON hi = create_icon_from_embedded(cx);
    if (hi) {
        if (out_owned) *out_owned = true;
        return hi;
    }
    return LoadIconW(nullptr, IDI_APPLICATION);
}

static bool is_modifier_vk(uint32_t vk) {
    switch (vk) {
        case 0x10u: case 0x11u: case 0x12u:
        case 0xA0u: case 0xA1u: case 0xA2u: case 0xA3u: case 0xA4u: case 0xA5u:
        case 0x5Bu: case 0x5Cu:
            return true;
        default:
            return false;
    }
}

static bool is_bindable_vk(uint32_t vk) {
    if (is_modifier_vk(vk) || vk == kVkEscape) return false;
    if (vk == 0x08u || vk == 0x09u || vk == 0x0Du) return true;
    if (vk >= 0x20u && vk <= 0x28u) return true;
    if (vk >= 0x2Cu && vk <= 0x2Eu) return true;
    if (vk >= 0x30u && vk <= 0x39u) return true;
    if (vk >= 0x41u && vk <= 0x5Au) return true;
    if (vk >= 0x70u && vk <= 0x87u) return true;
    return false;
}

static inline bool key_down_async(int vk) {
    return (static_cast<uint16_t>(GetAsyncKeyState(vk)) & 0x8000u) != 0;
}

static uint32_t current_mod_mask() {
    uint32_t m = 0;
    if (key_down_async(VK_MENU)) m |= ZSHOT_MOD_ALT;
    if (key_down_async(VK_CONTROL)) m |= ZSHOT_MOD_CTRL;
    if (key_down_async(VK_SHIFT)) m |= ZSHOT_MOD_SHIFT;
    if (key_down_async(VK_LWIN) || key_down_async(VK_RWIN)) m |= ZSHOT_MOD_WIN;
    return m;
}

struct PlatHost {
    HWND hwnd = nullptr;
    SRWLOCK mu = SRWLOCK_INIT;
    ZshotPlatEvent queue[kEventQueueCap]{};
    uint32_t q_head = 0;
    uint32_t q_tail = 0;


    // Tray state
    bool tray_added = false;
    HICON tray_icon = nullptr;
    bool tray_icon_owned = false;
    wchar_t hint_region[64]{};
    wchar_t hint_copy[64]{};
    wchar_t hint_full[64]{};

    // Hotkey state
    ZshotHotkeyBindingsC bindings{};
    bool fallback_registered = false;
    bool fallback_suspended = false;
};

// Global hook state (Win32 WH_KEYBOARD_LL callbacks do not carry a user context pointer)
static SRWLOCK g_hook_mu = SRWLOCK_INIT;
static HWND g_hook_target = nullptr;
static HHOOK g_action_hook = nullptr;
static HHOOK g_record_hook = nullptr;
static ZshotHotkeyBindingsC g_hook_bindings{};

static void host_push_event(PlatHost *h, uint32_t kind, uint32_t flags, uint64_t p1, uint64_t p2) {
    if (!h) return;
    ZshotPlatEvent ev{ kind, flags, p1, p2 };

    AcquireSRWLockExclusive(&h->mu);
    uint32_t next_tail = (h->q_tail + 1u) % kEventQueueCap;
    if (next_tail != h->q_head) {
        h->queue[h->q_tail] = ev;
        h->q_tail = next_tail;
    }
    ReleaseSRWLockExclusive(&h->mu);
}

static bool add_tray_icon_internal(PlatHost *h) {
    if (!h || !h->hwnd) return false;
    if (!h->tray_icon) {
        h->tray_icon = load_zshot_tray_icon(&h->tray_icon_owned);
    }
    NOTIFYICONDATAW nid{};
    nid.cbSize = sizeof(nid);
    nid.hWnd = h->hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = ZSHOT_WM_TRAYICON;
    nid.hIcon = h->tray_icon;
    wcsncpy_s(nid.szTip, L"Zshot \u2014 \u5de6\u952e\u622a\u56fe", _TRUNCATE);

    for (int attempt = 0; attempt < 3; ++attempt) {
        if (Shell_NotifyIconW(NIM_ADD, &nid)) {
            h->tray_added = true;
            return true;
        }
        if (attempt + 1 < 3) Sleep(50);
    }
    return false;
}

static void remove_tray_icon_internal(PlatHost *h) {
    if (!h || !h->hwnd || !h->tray_added) return;
    NOTIFYICONDATAW nid{};
    nid.cbSize = sizeof(nid);
    nid.hWnd = h->hwnd;
    nid.uID = 1;
    Shell_NotifyIconW(NIM_DELETE, &nid);
    h->tray_added = false;
}

static void format_menu_label(wchar_t *dst, size_t cap, const wchar_t *title, const wchar_t *hint) {
    if (hint && hint[0] != L'\0') {
        _snwprintf_s(dst, cap, _TRUNCATE, L"%ls\t%ls", title, hint);
    } else {
        wcsncpy_s(dst, cap, title, _TRUNCATE);
    }
}

static uint32_t show_tray_popup_menu(PlatHost *h) {
    if (!h || !h->hwnd) return ZSHOT_TRAY_CMD_NONE;
    HMENU menu = CreatePopupMenu();
    if (!menu) return ZSHOT_TRAY_CMD_NONE;

    wchar_t lbl_region[128]{};
    wchar_t lbl_copy[128]{};
    wchar_t lbl_full[128]{};

    AcquireSRWLockShared(&h->mu);
    format_menu_label(lbl_region, 128, L"\u533a\u57df\u622a\u56fe", h->hint_region);
    format_menu_label(lbl_copy, 128, L"\u4ec5\u590d\u5236\u5230\u526a\u8d34\u677f", h->hint_copy);
    format_menu_label(lbl_full, 128, L"\u5168\u5c4f\u622a\u56fe", h->hint_full);
    ReleaseSRWLockShared(&h->mu);

    InsertMenuW(menu, 0, MF_BYPOSITION | MF_STRING, kTrayMenuRegion, lbl_region);
    InsertMenuW(menu, 1, MF_BYPOSITION | MF_STRING, kTrayMenuCopyOnly, lbl_copy);
    InsertMenuW(menu, 2, MF_BYPOSITION | MF_STRING, kTrayMenuFullscreen, lbl_full);
    InsertMenuW(menu, 3, MF_BYPOSITION | MF_SEPARATOR, 0, nullptr);
    InsertMenuW(menu, 4, MF_BYPOSITION | MF_STRING, kTrayMenuSettings, L"\u8bbe\u7f6e");
    InsertMenuW(menu, 5, MF_BYPOSITION | MF_STRING, kTrayMenuExit, L"\u9000\u51fa");

    POINT pt{};
    GetCursorPos(&pt);
    SetForegroundWindow(h->hwnd);
    BOOL cmd = TrackPopupMenu(
        menu,
        TPM_LEFTALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD,
        pt.x, pt.y, 0, h->hwnd, nullptr
    );
    PostMessageW(h->hwnd, WM_NULL, 0, 0);
    DestroyMenu(menu);

    switch (static_cast<uint32_t>(cmd)) {
        case kTrayMenuRegion:     return ZSHOT_TRAY_CMD_REGION;
        case kTrayMenuCopyOnly:   return ZSHOT_TRAY_CMD_COPY_ONLY;
        case kTrayMenuFullscreen: return ZSHOT_TRAY_CMD_FULLSCREEN;
        case kTrayMenuSettings:   return ZSHOT_TRAY_CMD_SETTINGS;
        case kTrayMenuExit:       return ZSHOT_TRAY_CMD_QUIT;
        default:                  return ZSHOT_TRAY_CMD_NONE;
    }
}

static LRESULT CALLBACK hidden_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_NCCREATE) {
        auto *cs = reinterpret_cast<CREATESTRUCTW *>(lp);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(cs->lpCreateParams));
        return DefWindowProcW(hwnd, msg, wp, lp);
    }

    auto *h = reinterpret_cast<PlatHost *>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
    if (!h) return DefWindowProcW(hwnd, msg, wp, lp);

    uint32_t tb_msg = get_taskbar_created_msg();
    if (tb_msg != 0 && msg == tb_msg) {
        if (h->tray_added) {
            h->tray_added = false;
            add_tray_icon_internal(h);
        }
        return 0;
    }

    switch (msg) {
        case ZSHOT_WM_HOTKEY:
            host_push_event(h, ZSHOT_PLAT_EV_HOTKEY, 0, static_cast<uint64_t>(wp), 0);
            return 0;
        case WM_HOTKEY:
            if (wp >= 1 && wp <= 3) {
                host_push_event(h, ZSHOT_PLAT_EV_HOTKEY, 1, static_cast<uint64_t>(wp), 0);
            }
            return 0;
        case ZSHOT_WM_HOTKEY_RECORDED:
            host_push_event(h, ZSHOT_PLAT_EV_HOTKEY_RECORDED, 0, static_cast<uint64_t>(wp), 0);
            return 0;
        case ZSHOT_WM_SETTINGS:
            host_push_event(h, ZSHOT_PLAT_EV_OPEN_SETTINGS, 0, 0, 0);
            return 0;
        case ZSHOT_WM_PIN_MENU:
            host_push_event(h, ZSHOT_PLAT_EV_PIN_MENU, 0, static_cast<uint64_t>(wp), static_cast<uint64_t>(lp));
            return 0;
        case ZSHOT_WM_TRAYICON: {
            uint32_t ev = static_cast<uint32_t>(lp) & 0xFFFFu;
            if (ev == WM_LBUTTONUP) {
                host_push_event(h, ZSHOT_PLAT_EV_TRAY_CMD, 0, ZSHOT_TRAY_CMD_REGION, 0);
            } else if (ev == WM_RBUTTONUP) {
                uint32_t cmd = show_tray_popup_menu(h);
                if (cmd != ZSHOT_TRAY_CMD_NONE) {
                    host_push_event(h, ZSHOT_PLAT_EV_TRAY_CMD, 0, cmd, 0);
                }
            }
            return 0;
        }
        case WM_CLOSE:
            host_push_event(h, ZSHOT_PLAT_EV_QUIT, 0, 0, 0);
            return 0;
        default:
            return DefWindowProcW(hwnd, msg, wp, lp);
    }
}

static uint32_t match_hotkey_action(const ZshotHotkeyBindingsC &b, uint32_t vk, uint32_t mods) {
    if (b.region.vk != 0 && b.region.vk == vk && b.region.modifiers == mods) return ZSHOT_ACT_REGION;
    if (b.copy_only.vk != 0 && b.copy_only.vk == vk && b.copy_only.modifiers == mods) return ZSHOT_ACT_COPY_ONLY;
    if (b.fullscreen.vk != 0 && b.fullscreen.vk == vk && b.fullscreen.modifiers == mods) return ZSHOT_ACT_FULLSCREEN;
    return 0;
}

static LRESULT CALLBACK ll_action_hook_proc(int code, WPARAM wp, LPARAM lp) {
    if (code >= 0 && lp != 0) {
        auto *info = reinterpret_cast<const KBDLLHOOKSTRUCT *>(lp);
        uint32_t msg = static_cast<uint32_t>(wp);
        bool key_up = (msg == WM_KEYUP || msg == WM_SYSKEYUP);
        bool key_down = (msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN);
        if (key_up || key_down) {
            uint32_t vk = info->vkCode;
            uint32_t mods = current_mod_mask();

            ZshotHotkeyBindingsC b{};
            HWND target = nullptr;
            AcquireSRWLockShared(&g_hook_mu);
            b = g_hook_bindings;
            target = g_hook_target;
            ReleaseSRWLockShared(&g_hook_mu);

            uint32_t act = match_hotkey_action(b, vk, mods);
            if (act != 0) {
                // PrtSc fires on KeyUp only (often arrives KeyUp-only); others on KeyDown only.
                // Both edges are swallowed when the combo matches a binding.
                bool fire = (vk == kVkSnapshot) ? key_up : key_down;
                if (fire && target) {
                    PostMessageW(target, ZSHOT_WM_HOTKEY, static_cast<WPARAM>(act), 0);
                }
                return 1;
            }
        }
    }
    return CallNextHookEx(nullptr, code, wp, lp);
}

static LRESULT CALLBACK ll_record_hook_proc(int code, WPARAM wp, LPARAM lp) {
    if (code >= 0 && lp != 0) {
        auto *info = reinterpret_cast<const KBDLLHOOKSTRUCT *>(lp);
        uint32_t msg = static_cast<uint32_t>(wp);
        bool key_up = (msg == WM_KEYUP || msg == WM_SYSKEYUP);
        bool key_down = (msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN);
        uint32_t vk = info->vkCode;
        if (vk == kVkEscape && key_down) {
            // Signal cancel (param1 = 0) without swallowing Esc so UI cancel handling still works.
            AcquireSRWLockShared(&g_hook_mu);
            HWND target = g_hook_target;
            ReleaseSRWLockShared(&g_hook_mu);
            if (target) {
                PostMessageW(target, ZSHOT_WM_HOTKEY_RECORDED, 0, 0);
            }
            return CallNextHookEx(nullptr, code, wp, lp);
        }
        if (is_bindable_vk(vk) && (key_up || key_down)) {
            bool complete = (vk == kVkSnapshot) ? key_up : key_down;
            if (complete) {
                uint32_t mods = current_mod_mask();
                uint64_t packed = (static_cast<uint64_t>(mods) << 16) | static_cast<uint64_t>(vk & 0xFFFFu);
                AcquireSRWLockShared(&g_hook_mu);
                HWND target = g_hook_target;
                ReleaseSRWLockShared(&g_hook_mu);
                if (target) {
                    PostMessageW(target, ZSHOT_WM_HOTKEY_RECORDED, static_cast<WPARAM>(packed), 0);
                }
            }
            return 1;
        }
    }
    return CallNextHookEx(nullptr, code, wp, lp);
}

static void uninstall_ll_hooks_locked() {
    if (g_record_hook) {
        UnhookWindowsHookEx(g_record_hook);
        g_record_hook = nullptr;
    }
    if (g_action_hook) {
        UnhookWindowsHookEx(g_action_hook);
        g_action_hook = nullptr;
    }
}

// Returns the registered hotkeys as bits: 1 region, 2 copy only, 4 fullscreen.
static int32_t register_fallback_hotkeys(HWND hwnd, const ZshotHotkeyBindingsC &b) {
    if (!hwnd) return 0;
    UnregisterHotKey(hwnd, 1);
    UnregisterHotKey(hwnd, 2);
    UnregisterHotKey(hwnd, 3);
    int32_t registered = 0;
    auto reg = [&](int id, const ZshotHotkeySpec &s) {
        uint32_t vk = s.vk ? s.vk : kVkSnapshot;
        if (RegisterHotKey(hwnd, id, MOD_NOREPEAT | s.modifiers, vk)) registered |= 1 << (id - 1);
    };
    reg(1, b.region);
    reg(2, b.copy_only);
    reg(3, b.fullscreen);
    return registered;
}

static bool real_window_rect(HWND hwnd, RECT *out_rc) {
    if (!IsWindowVisible(hwnd) || IsIconic(hwnd)) return false;
    int32_t cloaked = 0;
    DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &cloaked, sizeof(cloaked));
    if (cloaked != 0) return false;
    DWORD ex = static_cast<DWORD>(GetWindowLongPtrW(hwnd, GWL_EXSTYLE));
    if ((ex & WS_EX_TOOLWINDOW) && (ex & WS_EX_NOACTIVATE)) return false;

    RECT wr{};
    if (FAILED(DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &wr, sizeof(wr)))) {
        if (!GetWindowRect(hwnd, &wr)) return false;
    }
    if (wr.right - wr.left <= 5 || wr.bottom - wr.top <= 5) return false;
    *out_rc = wr;
    return true;
}

struct EnumSnapCtx {
    HWND exclude;
    ZshotSnapWindow *out;
    size_t cap;
    size_t count;
};

static BOOL CALLBACK enum_snap_proc(HWND hwnd, LPARAM lp) {
    auto *ctx = reinterpret_cast<EnumSnapCtx *>(lp);
    if (ctx->count >= ctx->cap) return FALSE;
    if (hwnd == ctx->exclude) return TRUE;
    RECT wr{};
    if (!real_window_rect(hwnd, &wr)) return TRUE;
    ZshotSnapWindow &slot = ctx->out[ctx->count++];
    slot.hwnd = reinterpret_cast<uint64_t>(hwnd);
    slot.rect.x = wr.left;
    slot.rect.y = wr.top;
    slot.rect.w = wr.right - wr.left;
    slot.rect.h = wr.bottom - wr.top;
    return TRUE;
}

struct FocusUnderCtx {
    HWND exclude;
    int32_t sx;
    int32_t sy;
    HWND found;
};

static BOOL CALLBACK focus_under_proc(HWND hwnd, LPARAM lp) {
    auto *ctx = reinterpret_cast<FocusUnderCtx *>(lp);
    if (hwnd == ctx->exclude) return TRUE;
    RECT wr{};
    if (!real_window_rect(hwnd, &wr)) return TRUE;
    if (ctx->sx >= wr.left && ctx->sx < wr.right && ctx->sy >= wr.top && ctx->sy < wr.bottom) {
        ctx->found = hwnd;
        return FALSE;
    }
    return TRUE;
}

static bool open_clipboard_retry() {
    for (int i = 0; i < 4; ++i) {
        if (OpenClipboard(nullptr)) return true;
        Sleep(5);
    }
    return false;
}

} // namespace

extern "C" {

void zshot_plat_set_dpi_aware(void) {
    (void)SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
}

uint64_t zshot_plat_single_instance_acquire(void) {
    HANDLE h = CreateMutexW(nullptr, TRUE, L"Local\\Zshot.SingleInstance");
    if (!h) return 0;
    if (GetLastError() == ERROR_ALREADY_EXISTS) {
        CloseHandle(h);
        return 0;
    }
    return reinterpret_cast<uint64_t>(h);
}

void zshot_plat_single_instance_release(uint64_t handle) {
    if (!handle) return;
    HANDLE h = reinterpret_cast<HANDLE>(handle);
    ReleaseMutex(h);
    CloseHandle(h);
}

uint64_t zshot_plat_working_set_bytes(void) {
    PROCESS_MEMORY_COUNTERS_EX pmc{};
    pmc.cb = sizeof(pmc);
    if (GetProcessMemoryInfo(GetCurrentProcess(), reinterpret_cast<PROCESS_MEMORY_COUNTERS *>(&pmc), sizeof(pmc))) {
        return static_cast<uint64_t>(pmc.WorkingSetSize);
    }
    return 0;
}

uint64_t zshot_plat_private_bytes(void) {
    PROCESS_MEMORY_COUNTERS_EX pmc{};
    pmc.cb = sizeof(pmc);
    if (GetProcessMemoryInfo(GetCurrentProcess(), reinterpret_cast<PROCESS_MEMORY_COUNTERS *>(&pmc), sizeof(pmc))) {
        return static_cast<uint64_t>(pmc.PrivateUsage);
    }
    return 0;
}

void zshot_plat_local_time(ZshotLocalTime *out) {
    if (!out) return;
    SYSTEMTIME st{};
    GetLocalTime(&st);
    out->year = st.wYear;
    out->month = st.wMonth;
    out->day = st.wDay;
    out->hour = st.wHour;
    out->minute = st.wMinute;
    out->second = st.wSecond;
    out->millis = st.wMilliseconds;
    out->pad = 0;
}

int32_t zshot_plat_attach_console(void) {
    HANDLE h_out = GetStdHandle(STD_OUTPUT_HANDLE);
    DWORD ftype = (h_out && h_out != INVALID_HANDLE_VALUE) ? GetFileType(h_out) : FILE_TYPE_UNKNOWN;
    if (ftype == FILE_TYPE_PIPE || ftype == FILE_TYPE_DISK) return 1;
    if (AttachConsole(ATTACH_PARENT_PROCESS)) {
        FILE *fp = nullptr;
        freopen_s(&fp, "CONOUT$", "w", stdout);
        freopen_s(&fp, "CONOUT$", "w", stderr);
        return 1;
    }
    return 0;
}

uint64_t zshot_plat_host_create(void) {
    HINSTANCE hinst = GetModuleHandleW(nullptr);
    static const wchar_t *kClassName = L"ZshotHiddenClass";
    WNDCLASSEXW wc{};
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = hidden_wndproc;
    wc.hInstance = hinst;
    wc.lpszClassName = kClassName;
    ATOM a = RegisterClassExW(&wc);
    if (!a && GetLastError() != ERROR_CLASS_ALREADY_EXISTS) {
        return 0;
    }
    (void)get_taskbar_created_msg();

    auto *h = static_cast<PlatHost *>(calloc(1, sizeof(PlatHost)));
    if (!h) return 0;
    InitializeSRWLock(&h->mu);

    // Top-level hidden window (NOT HWND_MESSAGE) so "TaskbarCreated" broadcasts arrive!
    HWND hwnd = CreateWindowExW(
        0, kClassName, L"ZshotHidden", 0,
        0, 0, 0, 0,
        nullptr, nullptr, hinst, h
    );
    if (!hwnd) {
        free(h);
        return 0;
    }
    h->hwnd = hwnd;
    return reinterpret_cast<uint64_t>(h);
}

void zshot_plat_host_destroy(uint64_t host) {
    if (!host) return;
    auto *h = reinterpret_cast<PlatHost *>(host);
    zshot_plat_hook_uninstall(host);
    zshot_plat_tray_destroy(host);
    if (h->tray_icon && h->tray_icon_owned) {
        DestroyIcon(h->tray_icon);
        h->tray_icon = nullptr;
    }
    if (h->hwnd) {
        SetWindowLongPtrW(h->hwnd, GWLP_USERDATA, 0);
        DestroyWindow(h->hwnd);
        h->hwnd = nullptr;
    }
    free(h);
}

uint64_t zshot_plat_host_hwnd(uint64_t host) {
    if (!host) return 0;
    return reinterpret_cast<uint64_t>(reinterpret_cast<PlatHost *>(host)->hwnd);
}

int32_t zshot_plat_hook_install(uint64_t host, const ZshotHotkeyBindingsC *bindings) {
    if (!host || !bindings) return 0;
    auto *h = reinterpret_cast<PlatHost *>(host);
    h->bindings = *bindings;

    AcquireSRWLockExclusive(&g_hook_mu);
    uninstall_ll_hooks_locked();
    g_hook_target = h->hwnd;
    g_hook_bindings = *bindings;
    g_action_hook = SetWindowsHookExW(WH_KEYBOARD_LL, ll_action_hook_proc, nullptr, 0);
    bool ll_ok = (g_action_hook != nullptr);
    ReleaseSRWLockExclusive(&g_hook_mu);

    int32_t registered = register_fallback_hotkeys(h->hwnd, *bindings);
    h->fallback_registered = (registered != 0);
    return ll_ok ? -1 : registered;
}

void zshot_plat_hook_uninstall(uint64_t host) {
    if (!host) return;
    auto *h = reinterpret_cast<PlatHost *>(host);

    AcquireSRWLockExclusive(&g_hook_mu);
    if (g_hook_target == h->hwnd) {
        uninstall_ll_hooks_locked();
        g_hook_target = nullptr;
    }
    ReleaseSRWLockExclusive(&g_hook_mu);

    if (h->fallback_registered && h->hwnd) {
        UnregisterHotKey(h->hwnd, 1);
        UnregisterHotKey(h->hwnd, 2);
        UnregisterHotKey(h->hwnd, 3);
        h->fallback_registered = false;
    }
}

int32_t zshot_plat_hook_update(uint64_t host, const ZshotHotkeyBindingsC *bindings) {
    if (!host || !bindings) return 0;
    auto *h = reinterpret_cast<PlatHost *>(host);
    h->bindings = *bindings;

    AcquireSRWLockExclusive(&g_hook_mu);
    g_hook_target = h->hwnd;
    g_hook_bindings = *bindings;
    bool ll_ok = (g_action_hook != nullptr || g_record_hook != nullptr);
    ReleaseSRWLockExclusive(&g_hook_mu);

    int32_t registered = register_fallback_hotkeys(h->hwnd, *bindings);
    h->fallback_registered = (registered != 0);
    return ll_ok ? -1 : registered;
}

int32_t zshot_plat_hook_start_record(uint64_t host) {
    if (!host) return 0;
    auto *h = reinterpret_cast<PlatHost *>(host);

    // Suspend RegisterHotKey fallback IDs 1..3 during recording so bound combos don't fire WM_HOTKEY.
    if (h->fallback_registered && h->hwnd) {
        UnregisterHotKey(h->hwnd, 1);
        UnregisterHotKey(h->hwnd, 2);
        UnregisterHotKey(h->hwnd, 3);
        h->fallback_registered = false;
        h->fallback_suspended = true;
    }

    AcquireSRWLockExclusive(&g_hook_mu);
    uninstall_ll_hooks_locked();
    g_hook_target = h->hwnd;
    g_record_hook = SetWindowsHookExW(WH_KEYBOARD_LL, ll_record_hook_proc, nullptr, 0);
    bool ok = (g_record_hook != nullptr);
    if (!ok) {
        g_action_hook = SetWindowsHookExW(WH_KEYBOARD_LL, ll_action_hook_proc, nullptr, 0);
    }
    ReleaseSRWLockExclusive(&g_hook_mu);

    if (!ok && h->fallback_suspended && h->hwnd) {
        h->fallback_registered = register_fallback_hotkeys(h->hwnd, h->bindings) != 0;
        h->fallback_suspended = false;
    }
    return ok ? 1 : 0;
}

void zshot_plat_hook_stop_record(uint64_t host) {
    if (!host) return;
    auto *h = reinterpret_cast<PlatHost *>(host);

    AcquireSRWLockExclusive(&g_hook_mu);
    if (g_record_hook) {
        UnhookWindowsHookEx(g_record_hook);
        g_record_hook = nullptr;
        g_hook_target = h->hwnd;
        g_action_hook = SetWindowsHookExW(WH_KEYBOARD_LL, ll_action_hook_proc, nullptr, 0);
    }
    ReleaseSRWLockExclusive(&g_hook_mu);

    if (h->fallback_suspended && h->hwnd) {
        h->fallback_registered = register_fallback_hotkeys(h->hwnd, h->bindings) != 0;
        h->fallback_suspended = false;
    }
}

int32_t zshot_plat_tray_create(
    uint64_t host,
    const uint8_t *region_hint, size_t region_hint_len,
    const uint8_t *copy_hint, size_t copy_hint_len,
    const uint8_t *full_hint, size_t full_hint_len
) {
    if (!host) return 0;
    auto *h = reinterpret_cast<PlatHost *>(host);
    zshot_plat_tray_update_hints(host, region_hint, region_hint_len, copy_hint, copy_hint_len, full_hint, full_hint_len);
    return add_tray_icon_internal(h) ? 1 : 0;
}

void zshot_plat_tray_update_hints(
    uint64_t host,
    const uint8_t *region_hint, size_t region_hint_len,
    const uint8_t *copy_hint, size_t copy_hint_len,
    const uint8_t *full_hint, size_t full_hint_len
) {
    if (!host) return;
    auto *h = reinterpret_cast<PlatHost *>(host);
    AcquireSRWLockExclusive(&h->mu);
    utf8_to_wide(region_hint, region_hint_len, h->hint_region, 64);
    utf8_to_wide(copy_hint, copy_hint_len, h->hint_copy, 64);
    utf8_to_wide(full_hint, full_hint_len, h->hint_full, 64);
    ReleaseSRWLockExclusive(&h->mu);
}

void zshot_plat_tray_destroy(uint64_t host) {
    if (!host) return;
    remove_tray_icon_internal(reinterpret_cast<PlatHost *>(host));
}

int32_t zshot_plat_tray_notify(
    uint64_t host,
    const uint8_t *title_utf8, size_t title_len,
    const uint8_t *text_utf8, size_t text_len
) {
    if (!host) return 0;
    auto *h = reinterpret_cast<PlatHost *>(host);
    if (!h->tray_added) return 0;
    // Converted in full first, because utf8_to_wide returns nothing if the buffer is too small.
    wchar_t title[256]{};
    wchar_t text[4096]{};
    utf8_to_wide(title_utf8, title_len, title, 256);
    utf8_to_wide(text_utf8, text_len, text, 4096);
    NOTIFYICONDATAW nid{};
    nid.cbSize = sizeof(nid);
    nid.hWnd = h->hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_INFO;
    nid.dwInfoFlags = NIIF_WARNING;
    wcsncpy_s(nid.szInfoTitle, title, _TRUNCATE);
    wcsncpy_s(nid.szInfo, text, _TRUNCATE);
    return Shell_NotifyIconW(NIM_MODIFY, &nid) ? 1 : 0;
}

uint64_t zshot_plat_poll_events(uint64_t host, uint32_t wait_ms, ZshotPlatEvent *out, size_t cap) {
    if (!host) return 0;
    auto *h = reinterpret_cast<PlatHost *>(host);

    auto pump = [&]() {
        MSG msg{};
        while (PeekMessageW(&msg, nullptr, 0, 0, PM_REMOVE)) {
            if (msg.message == WM_QUIT) {
                host_push_event(h, ZSHOT_PLAT_EV_QUIT, 0, 0, 0);
            } else {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    };

    pump();

    auto has_events = [&]() -> bool {
        AcquireSRWLockShared(&h->mu);
        bool any = (h->q_head != h->q_tail);
        ReleaseSRWLockShared(&h->mu);
        return any;
    };

    if (!has_events() && wait_ms > 0) {
        MsgWaitForMultipleObjectsEx(0, nullptr, wait_ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        pump();
    }

    if (!out || cap == 0) return 0;
    uint64_t n = 0;
    AcquireSRWLockExclusive(&h->mu);
    while (h->q_head != h->q_tail && n < cap) {
        out[n++] = h->queue[h->q_head];
        h->q_head = (h->q_head + 1u) % kEventQueueCap;
    }
    ReleaseSRWLockExclusive(&h->mu);
    return n;
}

int32_t zshot_plat_clipboard_set_dib(
    const uint8_t *bgra, size_t bgra_len, uint32_t w, uint32_t h, uint32_t stride
) {
    if (!bgra || w == 0 || h == 0 || stride < w * 4u) return 0;
    size_t need_src = static_cast<size_t>(h - 1u) * stride + static_cast<size_t>(w) * 4u;
    if (bgra_len < need_src) return 0;

    size_t packed_stride = static_cast<size_t>(w) * 4u;
    size_t img_bytes = packed_stride * static_cast<size_t>(h);
    size_t total = sizeof(BITMAPINFOHEADER) + img_bytes;

    HGLOBAL hg = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, total);
    if (!hg) return 0;
    uint8_t *ptr = static_cast<uint8_t *>(GlobalLock(hg));
    if (!ptr) {
        GlobalFree(hg);
        return 0;
    }

    auto *bih = reinterpret_cast<BITMAPINFOHEADER *>(ptr);
    bih->biSize = sizeof(BITMAPINFOHEADER);
    bih->biWidth = static_cast<LONG>(w);
    bih->biHeight = static_cast<LONG>(h); // positive = bottom-up DIB (required by WeChat / GDI+ apps)
    bih->biPlanes = 1;
    bih->biBitCount = 32;
    bih->biCompression = BI_RGB;
    bih->biSizeImage = static_cast<DWORD>(img_bytes);

    // Quick opacity probe: blend onto white only if any pixel has alpha < 255.
    bool all_opaque = true;
    for (uint32_t y = 0; y < h && all_opaque; ++y) {
        const uint8_t *row = bgra + static_cast<size_t>(y) * stride;
        for (uint32_t x = 0; x < w; ++x) {
            if (row[x * 4u + 3u] != 255u) {
                all_opaque = false;
                break;
            }
        }
    }

    uint8_t *dst = ptr + sizeof(BITMAPINFOHEADER);
    for (uint32_t y = 0; y < h; ++y) {
        const uint8_t *srow = bgra + static_cast<size_t>(h - 1u - y) * stride;
        uint8_t *drow = dst + static_cast<size_t>(y) * packed_stride;
        if (all_opaque) {
            memcpy(drow, srow, packed_stride);
        } else {
            for (uint32_t x = 0; x < w; ++x) {
                uint32_t b = srow[x * 4u + 0u];
                uint32_t g = srow[x * 4u + 1u];
                uint32_t r = srow[x * 4u + 2u];
                uint32_t a = srow[x * 4u + 3u];
                uint32_t inv = 255u - a;
                drow[x * 4u + 0u] = static_cast<uint8_t>((b * a + 255u * inv + 127u) / 255u);
                drow[x * 4u + 1u] = static_cast<uint8_t>((g * a + 255u * inv + 127u) / 255u);
                drow[x * 4u + 2u] = static_cast<uint8_t>((r * a + 255u * inv + 127u) / 255u);
                drow[x * 4u + 3u] = 255u;
            }
        }
    }
    GlobalUnlock(hg);

    if (!open_clipboard_retry()) {
        GlobalFree(hg);
        return 0;
    }
    EmptyClipboard();
    HANDLE handed = SetClipboardData(CF_DIB, hg);
    CloseClipboard();
    if (!handed) {
        GlobalFree(hg);
        return 0;
    }
    return 1;
}

uint64_t zshot_plat_clipboard_get_dib(uint32_t *out_w, uint32_t *out_h, uint8_t *out_bgra, size_t cap) {
    if (out_w) *out_w = 0;
    if (out_h) *out_h = 0;
    if (!open_clipboard_retry()) return 0;

    uint64_t written = 0;
    HANDLE hdata = GetClipboardData(CF_DIB);
    if (hdata) {
        SIZE_T total = GlobalSize(hdata);
        const uint8_t *ptr = static_cast<const uint8_t *>(GlobalLock(hdata));
        if (ptr && total >= sizeof(BITMAPINFOHEADER)) {
            const auto *bih = reinterpret_cast<const BITMAPINFOHEADER *>(ptr);
            if (bih->biBitCount == 32 && bih->biWidth > 0 && bih->biHeight != 0) {
                uint32_t w = static_cast<uint32_t>(bih->biWidth);
                bool bottom_up = (bih->biHeight > 0);
                uint32_t h = static_cast<uint32_t>(bottom_up ? bih->biHeight : -bih->biHeight);
                size_t row_bytes = static_cast<size_t>(w) * 4u;
                size_t img_bytes = row_bytes * static_cast<size_t>(h);
                size_t hdr_bytes = bih->biSize;
                if (bih->biCompression == BI_BITFIELDS) hdr_bytes += 12u;
                if (hdr_bytes + img_bytes <= total && out_bgra && cap >= img_bytes) {
                    const uint8_t *src = ptr + hdr_bytes;
                    for (uint32_t y = 0; y < h; ++y) {
                        uint32_t sy = bottom_up ? (h - 1u - y) : y;
                        memcpy(out_bgra + static_cast<size_t>(y) * row_bytes, src + static_cast<size_t>(sy) * row_bytes, row_bytes);
                    }
                    if (out_w) *out_w = w;
                    if (out_h) *out_h = h;
                    written = static_cast<uint64_t>(img_bytes);
                }
            }
            GlobalUnlock(hdata);
        }
    }
    CloseClipboard();
    return written;
}

int32_t zshot_plat_clipboard_set_text(const uint8_t *utf8, size_t len) {
    int wlen = 0;
    if (utf8 && len > 0) {
        wlen = MultiByteToWideChar(CP_UTF8, 0, reinterpret_cast<const char *>(utf8), static_cast<int>(len), nullptr, 0);
        if (wlen <= 0) return 0;
    }
    size_t bytes = static_cast<size_t>(wlen + 1) * sizeof(wchar_t);
    HGLOBAL hg = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes);
    if (!hg) return 0;
    wchar_t *wptr = static_cast<wchar_t *>(GlobalLock(hg));
    if (!wptr) {
        GlobalFree(hg);
        return 0;
    }
    if (wlen > 0) {
        MultiByteToWideChar(CP_UTF8, 0, reinterpret_cast<const char *>(utf8), static_cast<int>(len), wptr, wlen);
    }
    wptr[wlen] = L'\0';
    GlobalUnlock(hg);

    if (!open_clipboard_retry()) {
        GlobalFree(hg);
        return 0;
    }
    EmptyClipboard();
    HANDLE handed = SetClipboardData(CF_UNICODETEXT, hg);
    CloseClipboard();
    if (!handed) {
        GlobalFree(hg);
        return 0;
    }
    return 1;
}

uint64_t zshot_plat_clipboard_get_text(uint8_t *out, size_t cap) {
    if (!out || cap == 0) return 0;
    if (!open_clipboard_retry()) return 0;
    uint64_t written = 0;
    HANDLE hdata = GetClipboardData(CF_UNICODETEXT);
    if (hdata) {
        const wchar_t *wptr = static_cast<const wchar_t *>(GlobalLock(hdata));
        if (wptr) {
            written = wide_to_utf8(wptr, -1, out, cap);
            GlobalUnlock(hdata);
        }
    }
    CloseClipboard();
    return written;
}

ZshotRectI zshot_plat_work_area(ZshotRectI near_rect) {
    RECT rc = {near_rect.x, near_rect.y, near_rect.x + near_rect.w, near_rect.y + near_rect.h};
    MONITORINFO mi = {};
    mi.cbSize = sizeof(mi);
    GetMonitorInfoW(MonitorFromRect(&rc, MONITOR_DEFAULTTONEAREST), &mi);
    return {mi.rcWork.left, mi.rcWork.top, mi.rcWork.right - mi.rcWork.left, mi.rcWork.bottom - mi.rcWork.top};
}

ZshotPointI zshot_plat_cursor_pos(void) {
    POINT pt{};
    GetCursorPos(&pt);
    ZshotPointI out{ static_cast<int32_t>(pt.x), static_cast<int32_t>(pt.y) };
    return out;
}

uint64_t zshot_plat_enum_snap_windows(uint64_t exclude_hwnd, ZshotSnapWindow *out, size_t cap) {
    if (!out || cap == 0) return 0;
    EnumSnapCtx ctx{ reinterpret_cast<HWND>(exclude_hwnd), out, cap, 0 };
    EnumWindows(enum_snap_proc, reinterpret_cast<LPARAM>(&ctx));
    return static_cast<uint64_t>(ctx.count);
}

void zshot_plat_focus_window_under(int32_t sx, int32_t sy, uint64_t exclude_hwnd) {
    FocusUnderCtx ctx{ reinterpret_cast<HWND>(exclude_hwnd), sx, sy, nullptr };
    EnumWindows(focus_under_proc, reinterpret_cast<LPARAM>(&ctx));
    if (ctx.found) {
        SetForegroundWindow(ctx.found);
    }
}

// Where Task Manager and Windows Settings remember which entries of the Run key are switched off.
static const wchar_t *const kStartupApprovedKey =
    L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run";

int32_t zshot_plat_autostart_get(void) {
    wchar_t buf[1024]{};
    DWORD cb = sizeof(buf);
    LSTATUS st = RegGetValueW(
        HKEY_CURRENT_USER,
        L"Software\\Microsoft\\Windows\\CurrentVersion\\Run",
        L"Zshot",
        RRF_RT_REG_SZ,
        nullptr,
        buf,
        &cb
    );
    if (st != ERROR_SUCCESS) return 0;
    // An odd first byte means switched off. Entries that were never touched have no value.
    BYTE approved[64]{};
    cb = sizeof(approved);
    st = RegGetValueW(HKEY_CURRENT_USER, kStartupApprovedKey, L"Zshot", RRF_RT_REG_BINARY, nullptr, approved, &cb);
    return (st == ERROR_SUCCESS && cb > 0 && (approved[0] & 1u) != 0) ? 2 : 1;
}

int32_t zshot_plat_autostart_set(int32_t enabled) {
    static const wchar_t *kRunKey = L"Software\\Microsoft\\Windows\\CurrentVersion\\Run";
    static const wchar_t *kVal = L"Zshot";
    // The choice made here replaces an earlier one made in Task Manager.
    RegDeleteKeyValueW(HKEY_CURRENT_USER, kStartupApprovedKey, kVal);
    if (!enabled) {
        LSTATUS st = RegDeleteKeyValueW(HKEY_CURRENT_USER, kRunKey, kVal);
        return (st == ERROR_SUCCESS || st == ERROR_FILE_NOT_FOUND) ? 1 : 0;
    }
    wchar_t exe[MAX_PATH * 2]{};
    DWORD n = GetModuleFileNameW(nullptr, exe, MAX_PATH * 2);
    if (n == 0 || n >= MAX_PATH * 2 - 4) return 0;
    wchar_t cmd[MAX_PATH * 2 + 4]{};
    _snwprintf_s(cmd, MAX_PATH * 2 + 4, _TRUNCATE, L"\"%ls\"", exe);
    DWORD cb = static_cast<DWORD>((wcslen(cmd) + 1) * sizeof(wchar_t));
    LSTATUS st = RegSetKeyValueW(HKEY_CURRENT_USER, kRunKey, kVal, REG_SZ, cmd, cb);
    return (st == ERROR_SUCCESS) ? 1 : 0;
}

uint64_t zshot_plat_get_known_folder(uint32_t kind, uint8_t *out, size_t cap) {
    if (!out || cap == 0) return 0;
    if (kind == ZSHOT_FOLDER_EXE_DIR) {
        wchar_t exe[MAX_PATH * 2]{};
        DWORD n = GetModuleFileNameW(nullptr, exe, MAX_PATH * 2);
        if (n == 0) return 0;
        for (int i = static_cast<int>(n) - 1; i >= 0; --i) {
            if (exe[i] == L'\\' || exe[i] == L'/') {
                exe[i] = L'\0';
                break;
            }
        }
        return wide_to_utf8(exe, -1, out, cap);
    }
    const GUID *rfid = (kind == ZSHOT_FOLDER_PICTURES) ? &FOLDERID_Pictures : &FOLDERID_LocalAppData;
    PWSTR pw = nullptr;
    if (FAILED(SHGetKnownFolderPath(*rfid, 0, nullptr, &pw)) || !pw) return 0;
    uint64_t len = wide_to_utf8(pw, -1, out, cap);
    CoTaskMemFree(pw);
    return len;
}

int32_t zshot_plat_shell_open(const uint8_t *target_utf8, size_t len) {
    if (!target_utf8 || len == 0) return 0;
    wchar_t wtarget[2048]{};
    if (utf8_to_wide(target_utf8, len, wtarget, 2048) == 0) return 0;
    HINSTANCE res = ShellExecuteW(nullptr, L"open", wtarget, nullptr, nullptr, SW_SHOWNORMAL);
    return (reinterpret_cast<uintptr_t>(res) > 32u) ? 1 : 0;
}

uint64_t zshot_plat_pick_folder(
    uint64_t owner_hwnd,
    const uint8_t *initial_utf8, size_t initial_len,
    uint8_t *out, size_t cap
) {
    if (!out || cap == 0) return 0;
    HRESULT hr_com = CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
    bool uninit = SUCCEEDED(hr_com);

    uint64_t written = 0;
    IFileOpenDialog *dlg = nullptr;
    if (SUCCEEDED(CoCreateInstance(CLSID_FileOpenDialog, nullptr, CLSCTX_INPROC_SERVER, IID_IFileOpenDialog, reinterpret_cast<void **>(&dlg))) && dlg) {
        DWORD opts = 0;
        if (SUCCEEDED(dlg->GetOptions(&opts))) {
            dlg->SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM);
        }
        if (initial_utf8 && initial_len > 0) {
            wchar_t winit[1024]{};
            if (utf8_to_wide(initial_utf8, initial_len, winit, 1024) > 0) {
                IShellItem *folder = nullptr;
                if (SUCCEEDED(SHCreateItemFromParsingName(winit, nullptr, IID_IShellItem, reinterpret_cast<void **>(&folder))) && folder) {
                    dlg->SetFolder(folder);
                    folder->Release();
                }
            }
        }
        if (SUCCEEDED(dlg->Show(reinterpret_cast<HWND>(owner_hwnd)))) {
            IShellItem *res = nullptr;
            if (SUCCEEDED(dlg->GetResult(&res)) && res) {
                PWSTR pw = nullptr;
                if (SUCCEEDED(res->GetDisplayName(SIGDN_FILESYSPATH, &pw)) && pw) {
                    written = wide_to_utf8(pw, -1, out, cap);
                    CoTaskMemFree(pw);
                }
                res->Release();
            }
        }
        dlg->Release();
    }
    if (uninit) CoUninitialize();
    return written;
}

uint64_t zshot_plat_pick_save_png(
    uint64_t owner_hwnd,
    const uint8_t *initial_dir_utf8, size_t initial_dir_len,
    const uint8_t *default_name_utf8, size_t default_name_len,
    uint8_t *out, size_t cap
) {
    if (!out || cap == 0) return 0;
    HRESULT hr_com = CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
    bool uninit = SUCCEEDED(hr_com);

    uint64_t written = 0;
    IFileSaveDialog *dlg = nullptr;
    if (SUCCEEDED(CoCreateInstance(CLSID_FileSaveDialog, nullptr, CLSCTX_INPROC_SERVER, IID_IFileSaveDialog, reinterpret_cast<void **>(&dlg))) && dlg) {
        static const COMDLG_FILTERSPEC kSpec[1] = { { L"PNG Image (*.png)", L"*.png" } };
        dlg->SetFileTypes(1, kSpec);
        dlg->SetDefaultExtension(L"png");
        if (default_name_utf8 && default_name_len > 0) {
            wchar_t wname[260]{};
            if (utf8_to_wide(default_name_utf8, default_name_len, wname, 260) > 0) {
                dlg->SetFileName(wname);
            }
        }
        if (initial_dir_utf8 && initial_dir_len > 0) {
            wchar_t wdir[1024]{};
            if (utf8_to_wide(initial_dir_utf8, initial_dir_len, wdir, 1024) > 0) {
                IShellItem *folder = nullptr;
                if (SUCCEEDED(SHCreateItemFromParsingName(wdir, nullptr, IID_IShellItem, reinterpret_cast<void **>(&folder))) && folder) {
                    dlg->SetFolder(folder);
                    folder->Release();
                }
            }
        }
        if (SUCCEEDED(dlg->Show(reinterpret_cast<HWND>(owner_hwnd)))) {
            IShellItem *res = nullptr;
            if (SUCCEEDED(dlg->GetResult(&res)) && res) {
                PWSTR pw = nullptr;
                if (SUCCEEDED(res->GetDisplayName(SIGDN_FILESYSPATH, &pw)) && pw) {
                    written = wide_to_utf8(pw, -1, out, cap);
                    CoTaskMemFree(pw);
                }
                res->Release();
            }
        }
        dlg->Release();
    }
    if (uninit) CoUninitialize();
    return written;
}

} // extern "C"
