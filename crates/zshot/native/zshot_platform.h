// C interface of platform_win32.cpp, mirrored in src/platform.rs.
// Covers single-instance mutex, PerMonitorV2 DPI, ZshotHidden message window,
// WH_KEYBOARD_LL hotkey hook + recorder + RegisterHotKey fallback, tray icon & menu,
// clipboard CF_DIB / CF_UNICODETEXT, registry autostart, folder/save dialogs, snap window enum,
// working set & private bytes, and monotonic clock.
#pragma once
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

// Custom WM_APP IDs matching Rust platform/mod.rs
#define ZSHOT_WM_HOTKEY          (0x8000u + 0u)
#define ZSHOT_WM_HOTKEY_RECORDED (0x8000u + 1u)
#define ZSHOT_WM_SETTINGS        (0x8000u + 2u)
#define ZSHOT_WM_PIN_MENU        (0x8000u + 3u)
#define ZSHOT_WM_TRAYICON        (0x8000u + 4u)
#define ZSHOT_WM_READY_SENTINEL  (0x8000u + 32u)

// Hotkey action IDs (1..3 for RegisterHotKey compatibility)
#define ZSHOT_ACT_REGION         1u
#define ZSHOT_ACT_COPY_ONLY      2u
#define ZSHOT_ACT_FULLSCREEN     3u

// Modifier bitmask (matches Win32 MOD_ALT=1, MOD_CONTROL=2, MOD_SHIFT=4, MOD_WIN=8)
#define ZSHOT_MOD_ALT            1u
#define ZSHOT_MOD_CTRL           2u
#define ZSHOT_MOD_SHIFT          4u
#define ZSHOT_MOD_WIN            8u

// Tray command IDs returned via ZshotPlatEvent
#define ZSHOT_TRAY_CMD_NONE        0u
#define ZSHOT_TRAY_CMD_REGION      1u
#define ZSHOT_TRAY_CMD_COPY_ONLY   2u
#define ZSHOT_TRAY_CMD_FULLSCREEN  3u
#define ZSHOT_TRAY_CMD_SETTINGS    4u
#define ZSHOT_TRAY_CMD_QUIT        5u

// Event kinds produced by ZshotHidden message window
#define ZSHOT_PLAT_EV_NONE            0u
#define ZSHOT_PLAT_EV_HOTKEY          1u  // param1 = action (1..3)
#define ZSHOT_PLAT_EV_HOTKEY_RECORDED 2u  // param1 = packed (mods<<16 | vk), 0 = cancelled/Esc
#define ZSHOT_PLAT_EV_TRAY_CMD        3u  // param1 = ZSHOT_TRAY_CMD_*
#define ZSHOT_PLAT_EV_PIN_MENU        4u  // param1 = pin_id, param2 = menu_cmd
#define ZSHOT_PLAT_EV_OPEN_SETTINGS   5u
#define ZSHOT_PLAT_EV_QUIT            6u

// Known folder selectors
#define ZSHOT_FOLDER_LOCAL_APPDATA 0u
#define ZSHOT_FOLDER_PICTURES      1u
#define ZSHOT_FOLDER_EXE_DIR       2u

typedef struct ZshotRectI {
    int32_t x;
    int32_t y;
    int32_t w;
    int32_t h;
} ZshotRectI;

typedef struct ZshotPointI {
    int32_t x;
    int32_t y;
} ZshotPointI;

typedef struct ZshotHotkeySpec {
    uint32_t modifiers;
    uint32_t vk;
} ZshotHotkeySpec;

typedef struct ZshotHotkeyBindingsC {
    ZshotHotkeySpec region;
    ZshotHotkeySpec copy_only;
    ZshotHotkeySpec fullscreen;
} ZshotHotkeyBindingsC;

typedef struct ZshotPlatEvent {
    uint32_t kind;
    uint32_t flags;
    uint64_t param1;
    uint64_t param2;
} ZshotPlatEvent;

typedef struct ZshotLocalTime {
    uint16_t year;
    uint16_t month;
    uint16_t day;
    uint16_t hour;
    uint16_t minute;
    uint16_t second;
    uint16_t millis;
    uint16_t pad;
} ZshotLocalTime;

typedef struct ZshotSnapWindow {
    uint64_t hwnd;
    ZshotRectI rect;
} ZshotSnapWindow;

// Process-level setup & single-instance mutex
void     zshot_plat_set_dpi_aware(void);
uint64_t zshot_plat_single_instance_acquire(void); // returns non-zero handle or 0 if already running
void     zshot_plat_single_instance_release(uint64_t handle);
uint64_t zshot_plat_working_set_bytes(void);
uint64_t zshot_plat_private_bytes(void);
void     zshot_plat_local_time(ZshotLocalTime *out);
int32_t  zshot_plat_attach_console(void);

// Hidden message window + tray + LL keyboard hook + RegisterHotKey fallback
uint64_t zshot_plat_host_create(void); // returns opaque host handle (owns hidden HWND)
void     zshot_plat_host_destroy(uint64_t host);
uint64_t zshot_plat_host_hwnd(uint64_t host);

// Installs WH_KEYBOARD_LL (and RegisterHotKey fallback). Returns -1 if the LL hook is active; else the hotkeys that
// RegisterHotKey got, as bits: 1 region, 2 copy only, 4 fullscreen. hook_update returns the same.
int32_t  zshot_plat_hook_install(uint64_t host, const ZshotHotkeyBindingsC *bindings);
void     zshot_plat_hook_uninstall(uint64_t host);
int32_t  zshot_plat_hook_update(uint64_t host, const ZshotHotkeyBindingsC *bindings);
int32_t  zshot_plat_hook_start_record(uint64_t host);
void     zshot_plat_hook_stop_record(uint64_t host);

// System tray (uses embedded ZSHOT_LOGO_ICO, handles NIM_ADD 3x retry + TaskbarCreated)
int32_t  zshot_plat_tray_create(
    uint64_t host,
    const uint8_t *region_hint, size_t region_hint_len,
    const uint8_t *copy_hint, size_t copy_hint_len,
    const uint8_t *full_hint, size_t full_hint_len
);
void     zshot_plat_tray_update_hints(
    uint64_t host,
    const uint8_t *region_hint, size_t region_hint_len,
    const uint8_t *copy_hint, size_t copy_hint_len,
    const uint8_t *full_hint, size_t full_hint_len
);
void     zshot_plat_tray_destroy(uint64_t host);
// Shows a warning next to the tray icon. Returns 0 if there is no icon or Windows refused.
int32_t  zshot_plat_tray_notify(
    uint64_t host,
    const uint8_t *title_utf8, size_t title_len,
    const uint8_t *text_utf8, size_t text_len
);

// Non-blocking or blocking event pump on UI thread; returns count of events written to `out`
uint64_t zshot_plat_poll_events(uint64_t host, uint32_t wait_ms, ZshotPlatEvent *out, size_t cap);

// Clipboard: CF_DIB (bottom-up 32bpp BGRA, white-blended if alpha < 255) and CF_UNICODETEXT (UTF-8)
int32_t  zshot_plat_clipboard_set_dib(const uint8_t *bgra, size_t bgra_len, uint32_t w, uint32_t h, uint32_t stride);
// Reads CF_DIB back as top-down tight BGRA8 (fills out_w, out_h); returns bytes written or 0 if unavailable
uint64_t zshot_plat_clipboard_get_dib(uint32_t *out_w, uint32_t *out_h, uint8_t *out_bgra, size_t cap);
int32_t  zshot_plat_clipboard_set_text(const uint8_t *utf8, size_t len);
// Returns bytes written to out, or 0 if empty/unavailable
uint64_t zshot_plat_clipboard_get_text(uint8_t *out, size_t cap);

// Desktop / window geometry helpers
// The part of the monitor nearest to a rectangle that the taskbar leaves free
ZshotRectI  zshot_plat_work_area(ZshotRectI near_rect);
ZshotPointI zshot_plat_cursor_pos(void);
// Enumerates visible non-cloaked top-level window rects in z-order (excluding `exclude_hwnd`)
uint64_t    zshot_plat_enum_snap_windows(uint64_t exclude_hwnd, ZshotSnapWindow *out, size_t cap);
// Focuses the first non-excluded top-level window containing (sx, sy) for long-capture scrolling
void        zshot_plat_focus_window_under(int32_t sx, int32_t sy, uint64_t exclude_hwnd);

// System / Settings integration
int32_t  zshot_plat_autostart_get(void); // 1 enabled, 0 disabled, 2 switched off in Task Manager or Windows Settings
int32_t  zshot_plat_autostart_set(int32_t enabled);
// Writes UTF-8 path into out, returns length written (0 on error)
uint64_t zshot_plat_get_known_folder(uint32_t kind, uint8_t *out, size_t cap);
int32_t  zshot_plat_shell_open(const uint8_t *target_utf8, size_t len);
// Opens Vista IFileOpenDialog folder picker; returns UTF-8 bytes written (0 if cancelled)
uint64_t zshot_plat_pick_folder(uint64_t owner_hwnd, const uint8_t *initial_utf8, size_t initial_len, uint8_t *out, size_t cap);
// Opens Vista IFileSaveDialog for saving a PNG; returns UTF-8 bytes written (0 if cancelled)
uint64_t zshot_plat_pick_save_png(
    uint64_t owner_hwnd,
    const uint8_t *initial_dir_utf8, size_t initial_dir_len,
    const uint8_t *default_name_utf8, size_t default_name_len,
    uint8_t *out, size_t cap
);


#ifdef __cplusplus
}
#endif
