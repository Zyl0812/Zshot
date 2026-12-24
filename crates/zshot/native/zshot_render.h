// C interface of render_dcomp.cpp, mirrored in src/render.rs: DirectComposition + D2D1 + DirectWrite + native windows
// Owns overlay (2-visual DComp), pin HWNDs + DeferWindowPos,
// non-activating PinToolbar, Settings window, IME, 27 geometric vector icons, and
// DWrite/D2D/WIC CPU text rasterizer.
#pragma once
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

// Ready sentinel message posted after DComp WaitForCommitCompletion (T7)
#define ZSHOT_REN_WM_READY_SENTINEL 0x8020u

// Window kinds / event targets
#define ZSHOT_WIN_OVERLAY       1u
#define ZSHOT_WIN_PIN           2u
#define ZSHOT_WIN_PIN_TOOLBAR   3u
#define ZSHOT_WIN_SETTINGS      4u

// Modifier bitmask in ZshotUiEvent.mods
#define ZSHOT_UI_MOD_ALT        1u
#define ZSHOT_UI_MOD_CTRL       2u
#define ZSHOT_UI_MOD_SHIFT      4u
#define ZSHOT_UI_MOD_WIN        8u

// UI event kinds (all mouse buttons supported, including RMB & MMB!)
#define ZSHOT_UI_EV_NONE          0u
#define ZSHOT_UI_EV_MOUSE_MOVE    1u  // x, y, mods
#define ZSHOT_UI_EV_MOUSE_DOWN    2u  // x, y, button (0=L,1=R,2=M), mods
#define ZSHOT_UI_EV_MOUSE_UP      3u  // x, y, button, mods
#define ZSHOT_UI_EV_MOUSE_DBLCLK  4u  // x, y, button, mods
#define ZSHOT_UI_EV_WHEEL         5u  // x, y, delta_y (i32 in data1), mods
#define ZSHOT_UI_EV_KEY_DOWN      6u  // vk in data1, mods
#define ZSHOT_UI_EV_KEY_UP        7u  // vk in data1, mods
#define ZSHOT_UI_EV_CHAR          8u  // unicode scalar in data1, mods
#define ZSHOT_UI_EV_IME_PREEDIT   9u  // read text via zshot_ren_ime_preedit (utf8 len in data1)
#define ZSHOT_UI_EV_IME_COMMIT    10u // read text via zshot_ren_ime_commit (utf8 len in data1)
#define ZSHOT_UI_EV_RESIZE        11u // w in data1, h in data2
#define ZSHOT_UI_EV_CLOSE         12u
#define ZSHOT_UI_EV_READY_SENTINEL 13u // WM_APP+32 fired after DComp WaitForCommitCompletion
#define ZSHOT_UI_EV_PIN_MENU_CMD  14u // menu command id in data1
#define ZSHOT_UI_EV_FOCUS         15u // focused (1/0) in data1
#define ZSHOT_UI_EV_TIMER         16u // timer id in data1

// Draw command opcodes for D2D1 frame submission
#define ZSHOT_CMD_FILL_RECT       1u  // x,y,w,h, radius=p0, argb=color
#define ZSHOT_CMD_STROKE_RECT     2u  // x,y,w,h, radius=p0, stroke_w=p1, argb=color, flags(bit0=dashed, p2=dash_phase)
#define ZSHOT_CMD_LINE            3u  // x0=x, y0=y, x1=w, y1=h, stroke_w=p0, argb=color
#define ZSHOT_CMD_DIM_EXCEPT      4u  // dims entire viewport with color except hole (x,y,w,h)
#define ZSHOT_CMD_ICON            5u  // x,y,w,h, icon_id=aux0 (0..26), argb=color
#define ZSHOT_CMD_TEXT            6u  // x,y,w,h, text_off=aux0, text_len=aux1, font_px=p0, argb=color, flags(align/bold/ellipsis)
#define ZSHOT_CMD_MAGNIFIER       7u  // dest rect(x,y,w,h), sample center (p0=cx, p1=cy), zoom=p2 (samples freeze sdr_tex on GPU!), flags(bit0=draw_rgb_pill)
#define ZSHOT_CMD_COVERAGE_RUNS   8u  // runs_off=aux0, runs_len=aux1, ox=x, oy=y, p0=scale(0->1), argb=color
#define ZSHOT_CMD_IMAGE_BGRA      9u  // dest rect(x,y,w,h), img_id=aux0, alpha=p0(0->1 unless flags bit0), flags(bit1=nearest)
#define ZSHOT_CMD_CLIP_PUSH       10u // x,y,w,h, radius=p0
#define ZSHOT_CMD_CLIP_POP        11u
#define ZSHOT_CMD_FILL_ELLIPSE    12u // bounding rect (x,y,w,h), argb=color
#define ZSHOT_CMD_STROKE_ELLIPSE  13u // bounding rect (x,y,w,h), stroke_w=p1, argb=color
#define ZSHOT_CMD_MARCHING_ANTS   14u // rect (x,y,w,h), elapsed_s=p0, scale=p1(0->1), dash_px=p2(0->5), argb=color(0->white)
#define ZSHOT_CMD_SHADOW_RECT     15u // rect (x,y,w,h), radius=p0, blur=p1, offset_y=p2, argb=color
#define ZSHOT_CMD_ARROW           16u // x0=x, y0=y, x1=w, y1=h, stroke_w=p0, argb=color (QQ tapered filled arrow)

// Text draw flags
#define ZSHOT_TEXT_ALIGN_LEFT     0u
#define ZSHOT_TEXT_ALIGN_CENTER   1u
#define ZSHOT_TEXT_ALIGN_RIGHT    2u
#define ZSHOT_TEXT_VALIGN_CENTER  4u
#define ZSHOT_TEXT_BOLD           8u
#define ZSHOT_TEXT_ELLIPSIS       16u
#define ZSHOT_TEXT_WRAP           32u
#define ZSHOT_TEXT_MONO           64u

// Cursor shapes
#define ZSHOT_CURSOR_ARROW        0u
#define ZSHOT_CURSOR_CROSS        1u
#define ZSHOT_CURSOR_HAND         2u
#define ZSHOT_CURSOR_IBEAM        3u
#define ZSHOT_CURSOR_SIZE_ALL     4u
#define ZSHOT_CURSOR_SIZE_NS      5u
#define ZSHOT_CURSOR_SIZE_WE      6u
#define ZSHOT_CURSOR_SIZE_NWSE    7u
#define ZSHOT_CURSOR_SIZE_NESW    8u

// 27 Vector Icon IDs matching editor.icons.IconId (0..26)
#define ZSHOT_ICON_ARROW          0u
#define ZSHOT_ICON_CANCEL         1u
#define ZSHOT_ICON_CLEAR          2u
#define ZSHOT_ICON_COMPLETE       3u
#define ZSHOT_ICON_LONG_CAPTURE   4u
#define ZSHOT_ICON_MOSAIC         5u
#define ZSHOT_ICON_OCR            6u
#define ZSHOT_ICON_PEN            7u
#define ZSHOT_ICON_PIN            8u
#define ZSHOT_ICON_RECT           9u
#define ZSHOT_ICON_REDO           10u
#define ZSHOT_ICON_SAVE           11u
#define ZSHOT_ICON_SELECT         12u
#define ZSHOT_ICON_TEXT           13u
#define ZSHOT_ICON_TRANSLATE      14u
#define ZSHOT_ICON_UNDO           15u
#define ZSHOT_ICON_CHECK          16u
#define ZSHOT_ICON_CHEVRON        17u
#define ZSHOT_ICON_CLOSE          18u
#define ZSHOT_ICON_COPY           19u
#define ZSHOT_ICON_FOLDER         20u
#define ZSHOT_ICON_GENERAL        21u
#define ZSHOT_ICON_HOTKEY         22u
#define ZSHOT_ICON_INFO           23u
#define ZSHOT_ICON_MONITOR        24u
#define ZSHOT_ICON_SETTINGS_OCR   25u
#define ZSHOT_ICON_SCREENSHOT     26u
#define ZSHOT_ICON_COUNT          27u

// Overlay invariant diagnostic bitmask
#define ZSHOT_OV_INV_TOPMOST      1u
#define ZSHOT_OV_INV_TOOLWINDOW   2u
#define ZSHOT_OV_INV_NOREDIR      4u
#define ZSHOT_OV_INV_EXCLUDE_CAP  8u
#define ZSHOT_OV_INV_DCOMP_2VIS   16u
#define ZSHOT_OV_INV_DISPLAY_HIDE 32u

typedef struct ZshotDrawCmd {
    uint32_t op;
    uint32_t flags;
    uint32_t color;     // 0xAARRGGBB
    uint32_t aux0;      // icon_id / text_off / runs_off / img_id
    uint32_t aux1;      // text_len / runs_len
    uint32_t aux2;      // reserved
    float    x;
    float    y;
    float    w;
    float    h;
    float    p0;        // radius / font_px / stroke_w / cx / alpha / scale / elapsed_s
    float    p1;        // stroke_w / cy / scale / blur
    float    p2;        // dash_phase / zoom / dash_px / offset_y
    float    p3;        // reserved
} ZshotDrawCmd;

typedef struct ZshotRunC {
    int32_t  y;
    int32_t  x0;
    int32_t  x1;
    uint32_t alpha;     // 0..255
} ZshotRunC;

typedef struct ZshotUiEvent {
    uint32_t win_kind;
    uint32_t kind;
    uint64_t win_handle;
    float    x;
    float    y;
    uint32_t button;
    uint32_t mods;      // bit0=Alt, bit1=Ctrl, bit2=Shift, bit3=Win
    int64_t  data1;
    int64_t  data2;
} ZshotUiEvent;

typedef struct ZshotDeferPosItem {
    uint64_t pin_handle;
    int32_t  x;
    int32_t  y;
    int32_t  w;
    int32_t  h;
    uint32_t flags;     // bit0=move_only (SWP_NOSIZE)
    uint32_t pad;
} ZshotDeferPosItem;

typedef struct ZshotMenuItemC {
    uint32_t id;        // 0 = separator
    uint32_t flags;     // bit0=disabled, bit1=checked
    uint32_t label_off; // byte offset into utf8 string blob
    uint32_t label_len;
} ZshotMenuItemC;

typedef struct ZshotTextMetrics {
    float width;
    float height;
    float line_height;
    float pad;
} ZshotTextMetrics;

// Renderer lifecycle (shares ID3D11Device* from native_sys::CaptureSys)
uint64_t zshot_ren_init(uint64_t d3d11_device);
void     zshot_ren_shutdown(uint64_t ren);


// Cached single-HWND topmost DirectComposition freeze overlay (2 visuals: freeze under UI)
uint64_t zshot_ren_overlay_create(uint64_t ren);
// Attaches sdr_texture to freeze visual (visual 0), resizes to virtual screen (vx,vy,vw,vh),
// shows window, and arms WM_APP+32 sentinel on next commit.
int32_t  zshot_ren_overlay_show_freeze(
    uint64_t ren, uint64_t overlay, uint64_t sdr_texture,
    int32_t vx, int32_t vy, int32_t vw, int32_t vh
);
// Detaches freeze swapchain, hides HWND, marks hidden=true (guarded against WM_DISPLAYCHANGE).
void     zshot_ren_overlay_hide(uint64_t ren, uint64_t overlay);
int32_t  zshot_ren_overlay_is_visible(uint64_t overlay);
// Hides the overlay from screen capture while it stays on the screen, and waits until that has taken effect. Only for
// long capture, which photographs what is below: NVIDIA's instant replay stops as soon as such a window is visible.
// Undone by clearing the cutout and by hiding the overlay.
void     zshot_ren_overlay_exclude_from_capture(uint64_t overlay);
// Sets SetWindowRgn click-through cutout hole for long-capture (hole_w==0 clears region).
void     zshot_ren_overlay_set_cutout(
    uint64_t overlay,
    int32_t hole_x, int32_t hole_y, int32_t hole_w, int32_t hole_h,
    int32_t keep_x, int32_t keep_y, int32_t keep_w, int32_t keep_h
);
// Returns 1 and writes the last resolved cached pixel (x, y, argb) if valid, else 0 (no GPU readback).
int32_t  zshot_ren_overlay_cached_pixel(uint64_t overlay, int32_t *out_x, int32_t *out_y, uint32_t *out_argb);

// Frame submission for Overlay, Pin, PinToolbar, or Settings window
int32_t  zshot_ren_present(
    uint64_t ren,
    uint64_t win_handle,
    const ZshotDrawCmd *cmds, size_t cmd_count,
    const uint8_t *text_blob, size_t text_len,
    const ZshotRunC *runs, size_t run_count,
    int32_t wait_for_commit_and_signal
);

// Upload/release dynamic BGRA image slot (for pin content, mosaic preview, etc.)
uint32_t zshot_ren_upload_image(uint64_t ren, uint32_t img_id, const uint8_t *bgra, size_t len, uint32_t w, uint32_t h);
void     zshot_ren_release_image(uint64_t ren, uint32_t img_id);

// Multi-HWND Pin windows + non-activating PinToolbar
uint64_t zshot_ren_pin_create(uint64_t ren, int32_t x, int32_t y, int32_t w, int32_t h, int32_t no_activate);
void     zshot_ren_win_destroy(uint64_t ren, uint64_t pin_handle);
uint64_t zshot_ren_win_hwnd(uint64_t pin_handle);
void     zshot_ren_win_set_cursor(uint64_t pin_handle, uint32_t cursor_id);
void     zshot_ren_win_set_ime_pos(uint64_t pin_handle, int32_t x, int32_t y);
int32_t  zshot_ren_pin_get_rect(uint64_t pin_handle, int32_t *out_x, int32_t *out_y, int32_t *out_w, int32_t *out_h);
// Tear-free synchronized move/resize of a pin group via BeginDeferWindowPos/EndDeferWindowPos
int32_t  zshot_ren_pin_defer_pos(const ZshotDeferPosItem *items, size_t count);
// Native Win32 RMB popup menu at screen (sx, sy); returns chosen command ID (0 if dismissed)
uint32_t zshot_ren_show_popup_menu(
    uint64_t owner_win, int32_t sx, int32_t sy,
    const ZshotMenuItemC *items, size_t item_count,
    const uint8_t *labels_utf8, size_t labels_len
);

// Native Settings window (920x660, min 720x480)
uint64_t zshot_ren_settings_open(uint64_t ren, int32_t w, int32_t h, int32_t min_w, int32_t min_h);
void     zshot_ren_settings_focus(uint64_t settings_handle);

// Common window utilities (DPI scale, periodic timers for marching ants / caret blink)
float    zshot_ren_win_dpi_scale(uint64_t win_handle);
int32_t  zshot_ren_win_set_timer(uint64_t win_handle, uint32_t timer_id, uint32_t interval_ms);
void     zshot_ren_win_kill_timer(uint64_t win_handle, uint32_t timer_id);

// Event queue + IME buffers
uint64_t zshot_ren_poll_events(uint64_t ren, uint32_t wait_ms, ZshotUiEvent *out, size_t cap);
uint64_t zshot_ren_ime_preedit(uint64_t ren, uint8_t *out, size_t cap);
uint64_t zshot_ren_ime_commit(uint64_t ren, uint8_t *out, size_t cap);

// CPU Text Rasterizer (DirectWrite + D2D1 + WIC, Microsoft YaHei UI) for export compositing
ZshotTextMetrics zshot_ren_measure_text(
    uint64_t ren, const uint8_t *utf8, size_t len, float font_px, float max_w, uint32_t flags
);
// Renders premultiplied BGRA8 text into dst (w*h*4); returns bytes written (0 on error)
uint64_t zshot_ren_raster_text_bgra(
    uint64_t ren,
    const uint8_t *utf8, size_t len,
    float font_px, uint32_t argb, uint32_t flags,
    uint32_t w, uint32_t h,
    uint8_t *dst, size_t dst_cap
);

uint64_t zshot_ren_create_test_texture(uint64_t ren, uint32_t w, uint32_t h, uint32_t argb);
void     zshot_ren_release_test_texture(uint64_t tex);
uint32_t zshot_ren_verify_overlay_invariants(uint64_t overlay);

#ifdef __cplusplus
}
#endif
