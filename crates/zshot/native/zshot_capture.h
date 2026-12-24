// C interface of capture_dx.cpp, mirrored in src/capture.rs: D3D11 + persistent DXGI Duplication + WGC + DisplayConfig capture
// Shares D3D11 device & GPU textures with render_dcomp.cpp via opaque uint64_t handles.
#pragma once
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

// Capture pixel format tags
#define ZSHOT_CAP_FMT_BGRA8 0u
#define ZSHOT_CAP_FMT_FP16  1u

typedef struct ZshotMonitorInfo {
    uint64_t hmonitor;
    int32_t  x;
    int32_t  y;
    int32_t  w;
    int32_t  h;
    float    sdr_white_nits;  // 80.0 for SDR, DisplayConfig value for HDR
    float    dpi_scale;       // effective DPI / 96.0
    uint32_t is_hdr;          // 1 if DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020
    uint32_t is_primary;      // 1 if MONITORINFOF_PRIMARY
    uint32_t dxgi_allowed;    // 1 if output adapter LUID matches D3D11 device LUID
    uint32_t is_exclusive;    // 1 if exclusive fullscreen hint detected
} ZshotMonitorInfo;

typedef struct ZshotFrameInfo {
    uint64_t frame_handle;    // opaque handle to CapturedDesktop
    uint64_t sdr_texture;     // opaque ID3D11Texture2D* (BGRA8, owned by frame)
    int32_t  origin_x;        // virtual desktop X origin in physical px
    int32_t  origin_y;        // virtual desktop Y origin in physical px
    uint32_t width;           // physical pixel width
    uint32_t height;          // physical pixel height
    uint32_t is_hdr;          // 1 if any captured monitor was HDR
    uint32_t used_dxgi_dup;   // 1 if DXGI duplication was used
} ZshotFrameInfo;

// Shared D3D11 device + precompiled DXBC shader pipeline lifecycle
uint64_t zshot_cap_init(void);          // returns opaque capture context handle, 0 on error
void     zshot_cap_shutdown(uint64_t ctx);
void     zshot_cap_warm_up(uint64_t ctx); // primes persistent DXGI dup + WGC WARM_ITEM off critical path
uint64_t zshot_cap_d3d11_device(uint64_t ctx);  // returns ID3D11Device* as uint64_t
// 1 if the device stopped working (driver update, crash or reset) or if it is the software fallback
// and the graphics adapters have changed since. Nothing created from it can be used any more.
int32_t  zshot_cap_device_lost(uint64_t ctx);

// Monitor enumeration & queries
uint64_t zshot_cap_enum_monitors(uint64_t ctx, ZshotMonitorInfo *out, size_t cap);
uint64_t zshot_cap_monitor_from_foreground(uint64_t ctx); // HMONITOR as uint64_t

// Full virtual desktop or single-monitor capture (persistent DXGI Dup fast path + WGC fallback + GPU HDR tonemap)
// target_hmonitor == 0 captures entire virtual desktop (or foreground monitor under exclusive fullscreen);
// non-zero captures that monitor only.
int32_t  zshot_cap_capture(uint64_t ctx, uint64_t target_hmonitor, ZshotFrameInfo *out_info);
void     zshot_cap_release_frame(uint64_t frame_handle);

// CPU readback of a BGRA8 crop region from a captured frame's sdr_display texture (tight w*4 rows).
// Uses persistent pooled staging textures (zero per-shot alloc churn).
// Returns bytes written (w * h * 4) or 0 on error.
uint64_t zshot_cap_read_bgra_region(
    uint64_t ctx,
    uint64_t frame_handle,
    uint32_t x, uint32_t y, uint32_t w, uint32_t h,
    uint8_t *dst, size_t dst_cap
);


// Persistent live session (DXGI Dup primary, WgcLive fallback) for 450ms long-capture polling
uint64_t zshot_cap_live_open(uint64_t ctx, uint64_t hmonitor); // returns opaque live handle or 0
void     zshot_cap_live_close(uint64_t live_handle);
// Grabs the latest frame cropped to monitor-relative (x, y, w, h) as tight BGRA8 (w*h*4).
// Returns bytes written, or 0 if no frame available / error.
uint64_t zshot_cap_live_grab_region(
    uint64_t ctx,
    uint64_t live_handle,
    uint32_t x, uint32_t y, uint32_t w, uint32_t h,
    uint8_t *dst, size_t dst_cap
);

// WARP golden self-test verifying precompiled DXBC white_lift -> tonemap error <= 1/255.
// Returns 1 on pass, 0 on fail.
int32_t  zshot_cap_warp_shader_test(void);

// WARP rotation self-test verifying all 4 DXGI_MODE_ROTATION modes (IDENTITY/90/180/270) on an
// asymmetric 64x32 -> 32x64 texture (BGRA8 + FP16 HDR) and negative-origin multi-monitor compositing.
// Returns 1 on pass, 0 on fail.
int32_t  zshot_cap_warp_rotation_test(void);

#ifdef __cplusplus
}
#endif
