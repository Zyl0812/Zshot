// Production D3D11 + Persistent Warm DXGI Desktop Duplication + WinRT WGC Fallback +
// Precompiled DXBC HDR Tonemap Pipeline.
// Zero C++ STL, zero exceptions, zero d3dcompiler_47.dll, zero DirectML.dll, zero msvcp140.dll.
#include "zshot_capture.h"
#include "shaders_dxbc.h"

#include <windows.h>
#include <d3d11.h>
#include <dxgi1_6.h>
#include <shellapi.h>
#include <roapi.h>
#include <winstring.h>
#include <windows.foundation.h>
#include <windows.graphics.capture.h>
#include <Windows.Graphics.Capture.Interop.h>
#include <windows.graphics.directx.direct3d11.interop.h>
#include <math.h>
#include <new>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

namespace {

constexpr uint32_t kMaxMonitors = 16;
constexpr float kRefWhiteNits = 80.0f;
constexpr uint32_t kFrameWaitMs = 500;
constexpr uint32_t kDupSliceMs = 20;

typedef HRESULT (WINAPI *PFN_GetDpiForMonitor)(HMONITOR, int, UINT *, UINT *);
static INIT_ONCE g_shcore_once = INIT_ONCE_STATIC_INIT;
static PFN_GetDpiForMonitor g_get_dpi_for_monitor = nullptr;

static BOOL CALLBACK shcore_init_cb(PINIT_ONCE, PVOID, PVOID *) {
    HMODULE mod = LoadLibraryW(L"shcore.dll");
    if (mod) {
        g_get_dpi_for_monitor = reinterpret_cast<PFN_GetDpiForMonitor>(
            reinterpret_cast<void *>(GetProcAddress(mod, "GetDpiForMonitor"))
        );
    }
    return TRUE;
}

template <typename T>
static inline void safe_release(T *&p) {
    if (p) {
        p->Release();
        p = nullptr;
    }
}

static inline float f16_to_f32(uint16_t h) {
    uint32_t sign = (static_cast<uint32_t>(h >> 15) & 1u) << 31;
    uint32_t exp = (static_cast<uint32_t>(h >> 10) & 0x1Fu);
    uint32_t mant = static_cast<uint32_t>(h & 0x3FFu);
    uint32_t bits = 0;
    if (exp == 0) {
        if (mant == 0) {
            bits = sign;
        } else {
            uint32_t m = mant;
            uint32_t e = 127u - 15u;
            while ((m & 0x400u) == 0) {
                m <<= 1;
                e -= 1;
            }
            m &= 0x3FFu;
            bits = sign | ((e + 1u) << 23) | (m << 13);
        }
    } else if (exp == 31) {
        bits = sign | 0x7F800000u | (mant << 13);
    } else {
        bits = sign | ((exp + (127u - 15u)) << 23) | (mant << 13);
    }
    float f = 0.0f;
    memcpy(&f, &bits, sizeof(f));
    return f;
}

static bool is_near_black_bgra(const uint8_t *px, uint32_t w, uint32_t h, uint32_t stride) {
    if (w == 0 || h == 0) return true;
    uint32_t step_x = (w / 32u > 1u) ? (w / 32u) : 1u;
    uint32_t step_y = (h / 32u > 1u) ? (h / 32u) : 1u;
    uint64_t sum = 0;
    uint64_t count = 0;
    uint8_t max_c = 0;
    for (uint32_t y = 0; y < h; y += step_y) {
        const uint8_t *row = px + static_cast<size_t>(y) * stride;
        for (uint32_t x = 0; x < w; x += step_x) {
            uint8_t b = row[x * 4u + 0u];
            uint8_t g = row[x * 4u + 1u];
            uint8_t r = row[x * 4u + 2u];
            if (r > max_c) max_c = r;
            if (g > max_c) max_c = g;
            if (b > max_c) max_c = b;
            uint32_t yv = (54u * r + 183u * g + 19u * b) >> 8;
            sum += yv;
            count++;
        }
    }
    if (count == 0) return true;
    return (sum / count) < 4ull && max_c < 16u;
}

static bool is_near_black_fp16(const uint8_t *px, uint32_t w, uint32_t h, uint32_t stride) {
    if (w == 0 || h == 0) return true;
    uint32_t step_x = (w / 32u > 1u) ? (w / 32u) : 1u;
    uint32_t step_y = (h / 32u > 1u) ? (h / 32u) : 1u;
    float max_abs = 0.0f;
    uint64_t count = 0;
    for (uint32_t y = 0; y < h; y += step_y) {
        const uint8_t *row = px + static_cast<size_t>(y) * stride;
        for (uint32_t x = 0; x < w; x += step_x) {
            const uint8_t *p = row + x * 8u;
            uint16_t rh = static_cast<uint16_t>(p[0] | (p[1] << 8));
            uint16_t gh = static_cast<uint16_t>(p[2] | (p[3] << 8));
            uint16_t bh = static_cast<uint16_t>(p[4] | (p[5] << 8));
            float r = fabsf(f16_to_f32(rh));
            float g = fabsf(f16_to_f32(gh));
            float b = fabsf(f16_to_f32(bh));
            if (r > max_abs) max_abs = r;
            if (g > max_abs) max_abs = g;
            if (b > max_abs) max_abs = b;
            count++;
        }
    }
    return count == 0 || max_abs < 0.02f;
}

// Analytical CPU reference matching hdr.rs (for WARP golden shader verification)
static float srgb_oetf_cpu(float linear) {
    float x = fabsf(linear);
    if (x <= 0.0031308f) return linear * 12.92f;
    float sign = (linear < 0.0f) ? -1.0f : 1.0f;
    return sign * (1.055f * powf(x, 1.0f / 2.4f) - 0.055f);
}

static uint8_t tonemap_srgb8_cpu(float scrgb, float sdr_white_nits) {
    float out = (sdr_white_nits > 1.0f) ? sdr_white_nits : 1.0f;
    float lin = scrgb * (kRefWhiteNits / out);
    float v = srgb_oetf_cpu(lin);
    if (v < 0.0f) v = 0.0f;
    if (v > 1.0f) v = 1.0f;
    float scaled = floorf(v * 255.0f + 0.5f);
    if (scaled < 0.0f) scaled = 0.0f;
    if (scaled > 255.0f) scaled = 255.0f;
    return static_cast<uint8_t>(scaled);
}

struct MonitorRec {
    ZshotMonitorInfo info{};
    IDXGIOutput *output = nullptr;
    LUID adapter_luid{};
    bool has_luid = false;
    DXGI_MODE_ROTATION rotation = DXGI_MODE_ROTATION_IDENTITY;
    wchar_t gdi_device[32]{};
};

// Persistent DXGI Desktop Duplication slot per monitor (keeps GPU desktop copy hot!)
struct DupSlot {
    HMONITOR hmonitor = nullptr;
    int32_t x = 0;
    int32_t y = 0;
    uint32_t w = 0;
    uint32_t h = 0;
    bool is_hdr = false;
    DXGI_MODE_ROTATION mon_rotation = DXGI_MODE_ROTATION_IDENTITY;
    DXGI_MODE_ROTATION rotation = DXGI_MODE_ROTATION_IDENTITY;
    IDXGIOutputDuplication *dup = nullptr;
    ID3D11Texture2D *cached_gpu = nullptr;
    bool has_valid_cache = false;
};

struct GpuPipeline {
    ID3D11Device *device = nullptr;
    ID3D11DeviceContext *ctx = nullptr;
    ID3D11VertexShader *vs = nullptr;
    ID3D11PixelShader *ps_tonemap = nullptr;
    ID3D11PixelShader *ps_copy = nullptr;
    ID3D11PixelShader *ps_white_lift = nullptr;
    ID3D11SamplerState *sampler = nullptr;
    ID3D11SamplerState *point_sampler = nullptr;
    ID3D11Buffer *cbuffer = nullptr;
    LUID adapter_luid{};
};

static bool init_gpu_shaders(GpuPipeline &g) {
    if (!g.device) return false;
    if (FAILED(g.device->CreateVertexShader(ZSHOT_VS_MAIN_DXBC, ZSHOT_VS_MAIN_DXBC_LEN, nullptr, &g.vs))) return false;
    if (FAILED(g.device->CreatePixelShader(ZSHOT_PS_MAIN_DXBC, ZSHOT_PS_MAIN_DXBC_LEN, nullptr, &g.ps_tonemap))) return false;
    if (FAILED(g.device->CreatePixelShader(ZSHOT_PS_COPY_DXBC, ZSHOT_PS_COPY_DXBC_LEN, nullptr, &g.ps_copy))) return false;
    if (FAILED(g.device->CreatePixelShader(ZSHOT_PS_WHITE_LIFT_DXBC, ZSHOT_PS_WHITE_LIFT_DXBC_LEN, nullptr, &g.ps_white_lift))) return false;

    D3D11_SAMPLER_DESC sd{};
    sd.Filter = D3D11_FILTER_MIN_MAG_MIP_LINEAR;
    sd.AddressU = D3D11_TEXTURE_ADDRESS_CLAMP;
    sd.AddressV = D3D11_TEXTURE_ADDRESS_CLAMP;
    sd.AddressW = D3D11_TEXTURE_ADDRESS_CLAMP;
    sd.ComparisonFunc = D3D11_COMPARISON_NEVER;
    sd.MaxLOD = D3D11_FLOAT32_MAX;
    if (FAILED(g.device->CreateSamplerState(&sd, &g.sampler))) return false;

    sd.Filter = D3D11_FILTER_MIN_MAG_MIP_POINT;
    if (FAILED(g.device->CreateSamplerState(&sd, &g.point_sampler))) return false;

    D3D11_BUFFER_DESC bd{};
    bd.ByteWidth = 16;
    bd.Usage = D3D11_USAGE_DYNAMIC;
    bd.BindFlags = D3D11_BIND_CONSTANT_BUFFER;
    bd.CPUAccessFlags = D3D11_CPU_ACCESS_WRITE;
    if (FAILED(g.device->CreateBuffer(&bd, nullptr, &g.cbuffer))) return false;

    return true;
}

static void release_gpu_pipeline(GpuPipeline &g) {
    safe_release(g.cbuffer);
    safe_release(g.point_sampler);
    safe_release(g.sampler);
    safe_release(g.ps_white_lift);
    safe_release(g.ps_copy);
    safe_release(g.ps_tonemap);
    safe_release(g.vs);
    safe_release(g.ctx);
    safe_release(g.device);
}

static ID3D11Texture2D *create_tex2d(
    ID3D11Device *dev, uint32_t w, uint32_t h, DXGI_FORMAT fmt,
    UINT bind_flags, D3D11_USAGE usage, UINT cpu_flags
) {
    D3D11_TEXTURE2D_DESC d{};
    d.Width = w;
    d.Height = h;
    d.MipLevels = 1;
    d.ArraySize = 1;
    d.Format = fmt;
    d.SampleDesc.Count = 1;
    d.Usage = usage;
    d.BindFlags = bind_flags;
    d.CPUAccessFlags = cpu_flags;
    ID3D11Texture2D *tex = nullptr;
    if (FAILED(dev->CreateTexture2D(&d, nullptr, &tex))) return nullptr;
    return tex;
}

enum class BlitMode { Copy, Tonemap, WhiteLift };

struct BlitCB {
    float sdr_white;
    uint32_t rot; // DXGI_MODE_ROTATION: 1=IDENTITY, 2=ROTATE90, 3=ROTATE180, 4=ROTATE270
    float pad0;
    float pad1;
};

static bool gpu_blit(
    GpuPipeline &g,
    ID3D11Texture2D *src,
    ID3D11Texture2D *dst,
    uint32_t dst_x, uint32_t dst_y, uint32_t w, uint32_t h,
    BlitMode mode,
    float sdr_white_nits,
    uint32_t rotation = static_cast<uint32_t>(DXGI_MODE_ROTATION_IDENTITY)
) {
    if (!g.device || !g.ctx || !src || !dst) return false;
    ID3D11ShaderResourceView *srv = nullptr;
    ID3D11RenderTargetView *rtv = nullptr;
    if (FAILED(g.device->CreateShaderResourceView(src, nullptr, &srv)) || !srv) return false;
    if (FAILED(g.device->CreateRenderTargetView(dst, nullptr, &rtv)) || !rtv) {
        srv->Release();
        return false;
    }

    if (g.cbuffer) {
        D3D11_MAPPED_SUBRESOURCE mapped{};
        if (SUCCEEDED(g.ctx->Map(g.cbuffer, 0, D3D11_MAP_WRITE_DISCARD, 0, &mapped))) {
            BlitCB cb{
                (sdr_white_nits > 1.0f) ? sdr_white_nits : 1.0f,
                rotation,
                0.0f,
                0.0f
            };
            memcpy(mapped.pData, &cb, sizeof(cb));
            g.ctx->Unmap(g.cbuffer, 0);
        }
    }

    D3D11_VIEWPORT vp{};
    vp.TopLeftX = static_cast<float>(dst_x);
    vp.TopLeftY = static_cast<float>(dst_y);
    vp.Width = static_cast<float>(w);
    vp.Height = static_cast<float>(h);
    vp.MinDepth = 0.0f;
    vp.MaxDepth = 1.0f;

    g.ctx->RSSetViewports(1, &vp);
    g.ctx->OMSetRenderTargets(1, &rtv, nullptr);
    g.ctx->VSSetShader(g.vs, nullptr, 0);
    g.ctx->VSSetConstantBuffers(0, 1, &g.cbuffer);
    ID3D11PixelShader *ps = (mode == BlitMode::Tonemap) ? g.ps_tonemap :
                            (mode == BlitMode::WhiteLift) ? g.ps_white_lift : g.ps_copy;
    g.ctx->PSSetShader(ps, nullptr, 0);
    if (mode != BlitMode::Copy) {
        g.ctx->PSSetConstantBuffers(0, 1, &g.cbuffer);
    }
    g.ctx->PSSetShaderResources(0, 1, &srv);
    ID3D11SamplerState *samp = (mode == BlitMode::Copy && g.point_sampler) ? g.point_sampler : g.sampler;
    g.ctx->PSSetSamplers(0, 1, &samp);
    g.ctx->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    g.ctx->Draw(3, 0);

    ID3D11ShaderResourceView *null_srv[1] = { nullptr };
    g.ctx->PSSetShaderResources(0, 1, null_srv);
    g.ctx->OMSetRenderTargets(0, nullptr, nullptr);
    g.ctx->ClearState();

    rtv->Release();
    srv->Release();
    return true;
}

// ============================================================================
// Minimal zero-STL WinRT WGC FrameArrived handler (pure COM ABI)
// ============================================================================
using WgcFramePool = ABI::Windows::Graphics::Capture::IDirect3D11CaptureFramePool;
using WgcFrame = ABI::Windows::Graphics::Capture::IDirect3D11CaptureFrame;
using WgcItem = ABI::Windows::Graphics::Capture::IGraphicsCaptureItem;
using WgcSession = ABI::Windows::Graphics::Capture::IGraphicsCaptureSession;
using WgcHandlerBase = __FITypedEventHandler_2_Windows__CGraphics__CCapture__CDirect3D11CaptureFramePool_IInspectable;

struct WgcEventSink final : public WgcHandlerBase {
    LONG ref_count = 1;
    SRWLOCK mu = SRWLOCK_INIT;
    HANDLE arrived_event = nullptr;
    WgcFrame *latest_frame = nullptr;

    WgcEventSink() {
        arrived_event = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    }

    ~WgcEventSink() {
        AcquireSRWLockExclusive(&mu);
        safe_release(latest_frame);
        ReleaseSRWLockExclusive(&mu);
        if (arrived_event) {
            CloseHandle(arrived_event);
            arrived_event = nullptr;
        }
    }

    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID riid, void **ppv) override {
        if (!ppv) return E_POINTER;
        if (riid == IID_IUnknown || riid == __uuidof(WgcHandlerBase) || riid == IID_IAgileObject) {
            *ppv = static_cast<WgcHandlerBase *>(this);
            AddRef();
            return S_OK;
        }
        *ppv = nullptr;
        return E_NOINTERFACE;
    }

    ULONG STDMETHODCALLTYPE AddRef() override {
        return static_cast<ULONG>(InterlockedIncrement(&ref_count));
    }

    ULONG STDMETHODCALLTYPE Release() override {
        ULONG r = static_cast<ULONG>(InterlockedDecrement(&ref_count));
        if (r == 0) {
            this->~WgcEventSink();
            free(this);
        }
        return r;
    }

    HRESULT STDMETHODCALLTYPE Invoke(WgcFramePool *sender, IInspectable *) override {
        if (!sender) return S_OK;
        WgcFrame *frame = nullptr;
        if (SUCCEEDED(sender->TryGetNextFrame(&frame)) && frame) {
            AcquireSRWLockExclusive(&mu);
            safe_release(latest_frame);
            latest_frame = frame;
            ReleaseSRWLockExclusive(&mu);
            if (arrived_event) SetEvent(arrived_event);
        }
        return S_OK;
    }

    WgcFrame *take_latest() {
        AcquireSRWLockExclusive(&mu);
        WgcFrame *f = latest_frame;
        latest_frame = nullptr;
        ReleaseSRWLockExclusive(&mu);
        return f;
    }
};

static WgcEventSink *create_wgc_sink() {
    void *mem = malloc(sizeof(WgcEventSink));
    if (!mem) return nullptr;
    return new (mem) WgcEventSink();
}

static bool wgc_close_obj(IUnknown *unk) {
    if (!unk) return false;
    ABI::Windows::Foundation::IClosable *cl = nullptr;
    if (SUCCEEDED(unk->QueryInterface(__uuidof(ABI::Windows::Foundation::IClosable), reinterpret_cast<void **>(&cl))) && cl) {
        cl->Close();
        cl->Release();
        return true;
    }
    return false;
}

static WgcItem *wgc_create_item_for_monitor(HMONITOR hmon) {
    static const wchar_t kClassName[] = L"Windows.Graphics.Capture.GraphicsCaptureItem";
    HSTRING hstr = nullptr;
    HSTRING_HEADER hdr{};
    if (FAILED(WindowsCreateStringReference(kClassName, static_cast<UINT32>(wcslen(kClassName)), &hdr, &hstr))) {
        return nullptr;
    }
    IGraphicsCaptureItemInterop *interop = nullptr;
    if (FAILED(RoGetActivationFactory(hstr, __uuidof(IGraphicsCaptureItemInterop), reinterpret_cast<void **>(&interop))) || !interop) {
        return nullptr;
    }
    WgcItem *item = nullptr;
    HRESULT hr = interop->CreateForMonitor(hmon, __uuidof(WgcItem), reinterpret_cast<void **>(&item));
    interop->Release();
    return SUCCEEDED(hr) ? item : nullptr;
}

struct WgcLiveSession {
    HMONITOR hmonitor = nullptr;
    bool is_hdr = false;
    float sdr_white_nits = kRefWhiteNits;
    // Fast path: uses CaptureCtx's persistent DXGI Duplication if true, else WGC pool below.
    bool use_dxgi = false;
    WgcFramePool *pool = nullptr;
    WgcSession *session = nullptr;
    EventRegistrationToken token{};
    WgcEventSink *sink = nullptr;
    ID3D11Texture2D *last_tex = nullptr;
};

struct CaptureCtx;

struct CapturedFrame {
    CaptureCtx *owner = nullptr;
    int32_t pool_slot = -1;
    ID3D11Texture2D *sdr_texture = nullptr; // AddRef'd
    int32_t origin_x = 0;
    int32_t origin_y = 0;
    uint32_t width = 0;
    uint32_t height = 0;
    bool is_hdr = false;
    bool used_dxgi = false;
};

struct CaptureCtx {
    SRWLOCK mu = SRWLOCK_INIT;
    GpuPipeline gpu{};
    IDXGIFactory1 *software_factory = nullptr; // only set on the software adapter
    bool ro_initialized = false;
    DWORD ro_init_tid = 0;
    ABI::Windows::Graphics::DirectX::Direct3D11::IDirect3DDevice *winrt_device = nullptr;
    WgcItem *warm_item = nullptr;

    // Cached monitor enumeration (auto-refreshed when virtual desktop bounds change)
    MonitorRec monitors[kMaxMonitors]{};
    uint32_t monitor_count = 0;
    int32_t cached_vx = 0;
    int32_t cached_vy = 0;
    int32_t cached_vw = 0;
    int32_t cached_vh = 0;
    bool monitors_valid = false;

    // Persistent warm DXGI Desktop Duplication slots
    DupSlot dup_slots[kMaxMonitors]{};
    uint32_t dup_count = 0;

    // Pooled GPU render targets (2-slot ping-pong for sdr_display so zero per-shot alloc churn!)
    ID3D11Texture2D *composite_tex = nullptr;
    uint32_t comp_w = 0;
    uint32_t comp_h = 0;
    DXGI_FORMAT comp_fmt = DXGI_FORMAT_UNKNOWN;

    ID3D11Texture2D *sdr_pool[2]{ nullptr, nullptr };
    uint32_t sdr_w[2]{ 0, 0 };
    uint32_t sdr_h[2]{ 0, 0 };
    bool sdr_in_use[2]{ false, false };

    // Pooled CPU readback staging textures (64x64 near-black + dynamic growable crop staging)
    ID3D11Texture2D *staging_64_bgra = nullptr;
    ID3D11Texture2D *staging_64_fp16 = nullptr;
    ID3D11Texture2D *staging_read = nullptr;
    uint32_t staging_read_w = 0;
    uint32_t staging_read_h = 0;

    // Temp single-monitor SDR scratch for live_grab_region HDR tonemap
    ID3D11Texture2D *live_sdr_tex = nullptr;
    uint32_t live_sdr_w = 0;
    uint32_t live_sdr_h = 0;
};

static void clear_monitors_locked(CaptureCtx *c) {
    for (uint32_t i = 0; i < c->monitor_count; ++i) {
        safe_release(c->monitors[i].output);
    }
    c->monitor_count = 0;
    c->monitors_valid = false;
}

static void clear_dups_locked(CaptureCtx *c) {
    for (uint32_t i = 0; i < c->dup_count; ++i) {
        safe_release(c->dup_slots[i].dup);
        safe_release(c->dup_slots[i].cached_gpu);
        c->dup_slots[i].has_valid_cache = false;
    }
    c->dup_count = 0;
}

static void ensure_ro_initialized_locked(CaptureCtx *c) {
    if (!c || c->ro_initialized) return;
    // STA matches the Win32 UI thread (CoInitializeEx(COINIT_APARTMENTTHREADED) in render_dcomp & IFileDialog);
    // WGC CreateFreeThreaded + agile WgcEventSink work cleanly in STA (and if a background thread is already MTA,
    // RPC_E_CHANGED_MODE leaves it initialized without mismatching RoUninitialize).
    HRESULT hr = RoInitialize(RO_INIT_SINGLETHREADED);
    if (SUCCEEDED(hr)) {
        c->ro_initialized = true;
        c->ro_init_tid = GetCurrentThreadId();
    }
}

static bool ensure_winrt_device_locked(CaptureCtx *c) {
    if (c->winrt_device) return true;
    if (!c->gpu.device) return false;
    ensure_ro_initialized_locked(c);
    IDXGIDevice *dxgi = nullptr;
    if (FAILED(c->gpu.device->QueryInterface(__uuidof(IDXGIDevice), reinterpret_cast<void **>(&dxgi))) || !dxgi) {
        return false;
    }
    IInspectable *insp = nullptr;
    HRESULT hr = CreateDirect3D11DeviceFromDXGIDevice(dxgi, &insp);
    dxgi->Release();
    if (FAILED(hr) || !insp) return false;
    hr = insp->QueryInterface(
        __uuidof(ABI::Windows::Graphics::DirectX::Direct3D11::IDirect3DDevice),
        reinterpret_cast<void **>(&c->winrt_device)
    );
    insp->Release();
    return SUCCEEDED(hr) && c->winrt_device != nullptr;
}

// Query DisplayConfig SDR white level per GDI device name (`\\.\DISPLAY1`).
struct DeviceWhiteEntry {
    wchar_t dev[32];
    float nits;
};

static uint32_t query_sdr_white_table(DeviceWhiteEntry *out, uint32_t cap) {
    uint32_t pc = 0, mc = 0;
    if (GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &pc, &mc) != ERROR_SUCCESS || pc == 0) return 0;
    auto *paths = static_cast<DISPLAYCONFIG_PATH_INFO *>(calloc(pc, sizeof(DISPLAYCONFIG_PATH_INFO)));
    auto *modes = static_cast<DISPLAYCONFIG_MODE_INFO *>(calloc(mc ? mc : 1, sizeof(DISPLAYCONFIG_MODE_INFO)));
    if (!paths || !modes) {
        free(paths);
        free(modes);
        return 0;
    }
    uint32_t count = 0;
    if (QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &pc, paths, &mc, modes, nullptr) == ERROR_SUCCESS) {
        for (uint32_t i = 0; i < pc && count < cap; ++i) {
            DISPLAYCONFIG_SOURCE_DEVICE_NAME src{};
            src.header.type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
            src.header.size = sizeof(src);
            src.header.adapterId = paths[i].sourceInfo.adapterId;
            src.header.id = paths[i].sourceInfo.id;
            if (DisplayConfigGetDeviceInfo(&src.header) != ERROR_SUCCESS) continue;

            DISPLAYCONFIG_SDR_WHITE_LEVEL sdr{};
            sdr.header.type = DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL;
            sdr.header.size = sizeof(sdr);
            sdr.header.adapterId = paths[i].targetInfo.adapterId;
            sdr.header.id = paths[i].targetInfo.id;
            sdr.SDRWhiteLevel = 1000;
            float nits = kRefWhiteNits;
            if (DisplayConfigGetDeviceInfo(&sdr.header) == ERROR_SUCCESS && sdr.SDRWhiteLevel > 0) {
                nits = (static_cast<float>(sdr.SDRWhiteLevel) / 1000.0f) * kRefWhiteNits;
            }
            wcsncpy_s(out[count].dev, src.viewGdiDeviceName, _TRUNCATE);
            out[count].nits = nits;
            count++;
        }
    }
    free(paths);
    free(modes);
    return count;
}

struct EnumMonBag {
    HMONITOR hmons[kMaxMonitors];
    RECT rects[kMaxMonitors];
    uint32_t count;
};

static BOOL CALLBACK enum_mon_proc(HMONITOR hm, HDC, LPRECT lprc, LPARAM lp) {
    auto *bag = reinterpret_cast<EnumMonBag *>(lp);
    if (bag->count < kMaxMonitors && lprc) {
        bag->hmons[bag->count] = hm;
        bag->rects[bag->count] = *lprc;
        bag->count++;
    }
    return TRUE;
}

static bool fg_covers_rect(int32_t mx, int32_t my, int32_t mw, int32_t mh) {
    HWND fg = GetForegroundWindow();
    if (!fg) return false;
    RECT rc{};
    if (!GetWindowRect(fg, &rc)) return false;
    int32_t w = rc.right - rc.left;
    int32_t h = rc.bottom - rc.top;
    return abs(w - mw) <= 4 && abs(h - mh) <= 4 && abs(rc.left - mx) <= 4 && abs(rc.top - my) <= 4;
}

static void refresh_monitors_locked(CaptureCtx *c) {
    clear_monitors_locked(c);
    InitOnceExecuteOnce(&g_shcore_once, shcore_init_cb, nullptr, nullptr);

    EnumMonBag bag{};
    EnumDisplayMonitors(nullptr, nullptr, enum_mon_proc, reinterpret_cast<LPARAM>(&bag));

    // Enumerate DXGI outputs to get HDR ColorSpace, Adapter LUID, AttachedToDesktop, Rotation.
    struct DxOut {
        IDXGIOutput *out;
        RECT rc;
        bool hdr;
        bool attached;
        LUID luid;
        DXGI_MODE_ROTATION rotation;
    };
    DxOut dxouts[kMaxMonitors * 2]{};
    uint32_t dx_n = 0;

    IDXGIFactory1 *factory = nullptr;
    if (c->gpu.device) {
        IDXGIDevice *dxgi = nullptr;
        if (SUCCEEDED(c->gpu.device->QueryInterface(__uuidof(IDXGIDevice), reinterpret_cast<void **>(&dxgi))) && dxgi) {
            IDXGIAdapter *ad = nullptr;
            if (SUCCEEDED(dxgi->GetAdapter(&ad)) && ad) {
                (void)ad->GetParent(__uuidof(IDXGIFactory1), reinterpret_cast<void **>(&factory));
                ad->Release();
            }
            dxgi->Release();
        }
    }
    if (factory && !factory->IsCurrent()) {
        factory->Release();
        factory = nullptr;
    }
    if (!factory) {
        (void)CreateDXGIFactory1(__uuidof(IDXGIFactory1), reinterpret_cast<void **>(&factory));
    }
    if (factory) {
        for (UINT ai = 0; ; ++ai) {
            IDXGIAdapter1 *ad = nullptr;
            if (factory->EnumAdapters1(ai, &ad) == DXGI_ERROR_NOT_FOUND || !ad) break;
            DXGI_ADAPTER_DESC1 adesc{};
            ad->GetDesc1(&adesc);
            for (UINT oi = 0; dx_n < kMaxMonitors * 2; ++oi) {
                IDXGIOutput *o = nullptr;
                if (ad->EnumOutputs(oi, &o) == DXGI_ERROR_NOT_FOUND || !o) break;
                DXGI_OUTPUT_DESC od{};
                if (SUCCEEDED(o->GetDesc(&od))) {
                    bool is_hdr = false;
                    IDXGIOutput6 *o6 = nullptr;
                    if (SUCCEEDED(o->QueryInterface(__uuidof(IDXGIOutput6), reinterpret_cast<void **>(&o6))) && o6) {
                        DXGI_OUTPUT_DESC1 od1{};
                        if (SUCCEEDED(o6->GetDesc1(&od1))) {
                            is_hdr = (od1.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020);
                        }
                        o6->Release();
                    }
                    DXGI_MODE_ROTATION rot = (od.Rotation != DXGI_MODE_ROTATION_UNSPECIFIED)
                        ? od.Rotation : DXGI_MODE_ROTATION_IDENTITY;
                    dxouts[dx_n++] = DxOut{ o, od.DesktopCoordinates, is_hdr, od.AttachedToDesktop != FALSE, adesc.AdapterLuid, rot };
                } else {
                    o->Release();
                }
            }
            ad->Release();
        }
        factory->Release();
    }

    DeviceWhiteEntry white_tbl[kMaxMonitors]{};
    uint32_t white_n = query_sdr_white_table(white_tbl, kMaxMonitors);

    QUERY_USER_NOTIFICATION_STATE quns = QUNS_ACCEPTS_NOTIFICATIONS;
    bool d3d_fs = SUCCEEDED(SHQueryUserNotificationState(&quns)) && (quns == QUNS_RUNNING_D3D_FULL_SCREEN);

    for (uint32_t i = 0; i < bag.count && c->monitor_count < kMaxMonitors; ++i) {
        MonitorRec &rec = c->monitors[c->monitor_count++];
        memset(&rec, 0, sizeof(rec));
        HMONITOR hm = bag.hmons[i];
        RECT r = bag.rects[i];
        rec.info.hmonitor = reinterpret_cast<uint64_t>(hm);
        rec.info.x = r.left;
        rec.info.y = r.top;
        rec.info.w = r.right - r.left;
        rec.info.h = r.bottom - r.top;
        rec.info.sdr_white_nits = kRefWhiteNits;
        rec.info.dpi_scale = 1.0f;
        rec.rotation = DXGI_MODE_ROTATION_IDENTITY;

        MONITORINFOEXW mi{};
        mi.cbSize = sizeof(mi);
        if (GetMonitorInfoW(hm, reinterpret_cast<MONITORINFO *>(&mi))) {
            rec.info.is_primary = (mi.dwFlags & MONITORINFOF_PRIMARY) ? 1u : 0u;
            wcsncpy_s(rec.gdi_device, mi.szDevice, _TRUNCATE);
            for (uint32_t wi = 0; wi < white_n; ++wi) {
                if (wcscmp(white_tbl[wi].dev, mi.szDevice) == 0) {
                    rec.info.sdr_white_nits = white_tbl[wi].nits;
                    break;
                }
            }
        }
        if (g_get_dpi_for_monitor) {
            UINT dx = 96, dy = 96;
            if (SUCCEEDED(g_get_dpi_for_monitor(hm, 0, &dx, &dy)) && dx >= 48) {
                rec.info.dpi_scale = static_cast<float>(dx) / 96.0f;
            }
        }

        bool attached = true;
        for (uint32_t di = 0; di < dx_n; ++di) {
            if (dxouts[di].rc.left == r.left && dxouts[di].rc.top == r.top) {
                rec.output = dxouts[di].out;
                rec.output->AddRef();
                rec.info.is_hdr = dxouts[di].hdr ? 1u : 0u;
                rec.adapter_luid = dxouts[di].luid;
                rec.has_luid = true;
                rec.rotation = dxouts[di].rotation;
                attached = dxouts[di].attached;
                if (rec.adapter_luid.LowPart == c->gpu.adapter_luid.LowPart &&
                    rec.adapter_luid.HighPart == c->gpu.adapter_luid.HighPart) {
                    rec.info.dxgi_allowed = 1u;
                }
                break;
            }
        }
        rec.info.is_exclusive = (!attached || d3d_fs) ? 1u : 0u;
    }

    for (uint32_t di = 0; di < dx_n; ++di) {
        dxouts[di].out->Release();
    }

    c->cached_vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
    c->cached_vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
    c->cached_vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
    c->cached_vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
    c->monitors_valid = true;
}

static void update_live_exclusive_locked(CaptureCtx *c) {
    QUERY_USER_NOTIFICATION_STATE quns = QUNS_ACCEPTS_NOTIFICATIONS;
    bool d3d_fs = SUCCEEDED(SHQueryUserNotificationState(&quns)) && (quns == QUNS_RUNNING_D3D_FULL_SCREEN);
    for (uint32_t i = 0; i < c->monitor_count; ++i) {
        bool attached = true;
        if (c->monitors[i].output) {
            DXGI_OUTPUT_DESC od{};
            if (SUCCEEDED(c->monitors[i].output->GetDesc(&od))) {
                attached = (od.AttachedToDesktop != FALSE);
            }
        }
        c->monitors[i].info.is_exclusive = (!attached || d3d_fs) ? 1u : 0u;
    }
}

static const MonitorRec *find_monitor_by_hmon_locked(const CaptureCtx *c, HMONITOR hm) {
    uint64_t key = reinterpret_cast<uint64_t>(hm);
    for (uint32_t i = 0; i < c->monitor_count; ++i) {
        if (c->monitors[i].info.hmonitor == key) return &c->monitors[i];
    }
    return nullptr;
}

static void ensure_monitors_locked(CaptureCtx *c) {
    int32_t vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
    int32_t vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
    int32_t vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
    int32_t vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
    if (!c->monitors_valid || vx != c->cached_vx || vy != c->cached_vy || vw != c->cached_vw || vh != c->cached_vh) {
        clear_dups_locked(c);
        refresh_monitors_locked(c);
    }
}

static bool texture_is_near_black_locked(CaptureCtx *c, ID3D11Texture2D *tex) {
    if (!c || !tex) return true;
    D3D11_TEXTURE2D_DESC td{};
    tex->GetDesc(&td);
    uint32_t w = (td.Width < 64u) ? td.Width : 64u;
    uint32_t h = (td.Height < 64u) ? td.Height : 64u;
    if (w == 0 || h == 0) return true;

    bool is_fp16 = (td.Format == DXGI_FORMAT_R16G16B16A16_FLOAT);
    ID3D11Texture2D *&st = is_fp16 ? c->staging_64_fp16 : c->staging_64_bgra;
    if (!st) {
        st = create_tex2d(
            c->gpu.device, 64, 64,
            is_fp16 ? DXGI_FORMAT_R16G16B16A16_FLOAT : DXGI_FORMAT_B8G8R8A8_UNORM,
            0, D3D11_USAGE_STAGING, D3D11_CPU_ACCESS_READ
        );
        if (!st) return false;
    }
    D3D11_BOX box{ 0, 0, 0, w, h, 1 };
    c->gpu.ctx->CopySubresourceRegion(st, 0, 0, 0, 0, tex, 0, &box);
    D3D11_MAPPED_SUBRESOURCE mapped{};
    if (FAILED(c->gpu.ctx->Map(st, 0, D3D11_MAP_READ, 0, &mapped))) return false;
    bool black = is_fp16
        ? is_near_black_fp16(static_cast<const uint8_t *>(mapped.pData), w, h, mapped.RowPitch)
        : is_near_black_bgra(static_cast<const uint8_t *>(mapped.pData), w, h, mapped.RowPitch);
    c->gpu.ctx->Unmap(st, 0);
    return black;
}

static DupSlot *find_or_create_dup_slot_locked(CaptureCtx *c, const MonitorRec &mon, bool want_hdr) {
    HMONITOR hm = reinterpret_cast<HMONITOR>(mon.info.hmonitor);
    bool hdr = want_hdr && (mon.info.is_hdr != 0);
    DupSlot *slot = nullptr;
    for (uint32_t i = 0; i < c->dup_count; ++i) {
        if (c->dup_slots[i].hmonitor == hm) {
            slot = &c->dup_slots[i];
            break;
        }
    }
    if (!slot) {
        if (c->dup_count >= kMaxMonitors) return nullptr;
        slot = &c->dup_slots[c->dup_count++];
        memset(slot, 0, sizeof(*slot));
        slot->hmonitor = hm;
    }

    // Re-create duplication if dimensions, monitor rotation, or HDR mode changed
    if (slot->dup && (slot->w != static_cast<uint32_t>(mon.info.w) ||
                      slot->h != static_cast<uint32_t>(mon.info.h) ||
                      slot->mon_rotation != mon.rotation ||
                      slot->is_hdr != hdr)) {
        safe_release(slot->dup);
        safe_release(slot->cached_gpu);
        slot->has_valid_cache = false;
    }

    if (!slot->dup) {
        if (!mon.output) return nullptr;
        HRESULT hr = E_FAIL;
        if (hdr) {
            IDXGIOutput5 *o5 = nullptr;
            if (SUCCEEDED(mon.output->QueryInterface(__uuidof(IDXGIOutput5), reinterpret_cast<void **>(&o5))) && o5) {
                DXGI_FORMAT fmts[1] = { DXGI_FORMAT_R16G16B16A16_FLOAT };
                hr = o5->DuplicateOutput1(c->gpu.device, 0, 1, fmts, &slot->dup);
                o5->Release();
            }
        }
        if (FAILED(hr)) {
            hdr = false;
            IDXGIOutput1 *o1 = nullptr;
            if (SUCCEEDED(mon.output->QueryInterface(__uuidof(IDXGIOutput1), reinterpret_cast<void **>(&o1))) && o1) {
                hr = o1->DuplicateOutput(c->gpu.device, &slot->dup);
                o1->Release();
            }
        }
        if (FAILED(hr) || !slot->dup) return nullptr;
        DXGI_OUTDUPL_DESC dd{};
        slot->dup->GetDesc(&dd);
        DXGI_MODE_ROTATION dup_rot = (dd.Rotation != DXGI_MODE_ROTATION_UNSPECIFIED)
            ? dd.Rotation
            : ((mon.rotation != DXGI_MODE_ROTATION_UNSPECIFIED) ? mon.rotation : DXGI_MODE_ROTATION_IDENTITY);
        slot->x = mon.info.x;
        slot->y = mon.info.y;
        slot->w = static_cast<uint32_t>(mon.info.w);
        slot->h = static_cast<uint32_t>(mon.info.h);
        slot->is_hdr = hdr;
        slot->mon_rotation = mon.rotation;
        slot->rotation = dup_rot;
        slot->has_valid_cache = false;
    }
    return slot;
}

static uint32_t effective_dup_rotation(const DupSlot *slot, const D3D11_TEXTURE2D_DESC &td) {
    DXGI_MODE_ROTATION r = slot ? slot->rotation : DXGI_MODE_ROTATION_IDENTITY;
    if (r == DXGI_MODE_ROTATION_ROTATE90 || r == DXGI_MODE_ROTATION_ROTATE270) {
        // Standard Windows DXGI Duplication hands back an unrotated panel surface (mon.h x mon.w).
        // If a virtual/custom driver already pre-rotated it to desktop size (mon.w x mon.h), do not double-rotate.
        if (slot->w != slot->h && td.Width == slot->w && td.Height == slot->h) {
            return static_cast<uint32_t>(DXGI_MODE_ROTATION_IDENTITY);
        }
        return static_cast<uint32_t>(r);
    }
    if (r == DXGI_MODE_ROTATION_ROTATE180) {
        return static_cast<uint32_t>(DXGI_MODE_ROTATION_ROTATE180);
    }
    return static_cast<uint32_t>(DXGI_MODE_ROTATION_IDENTITY);
}

// Copies (or GPU-rotates when DXGI_MODE_ROTATION != IDENTITY) an acquired DXGI Duplication
// surface into slot->cached_gpu in upright desktop orientation (slot->w x slot->h).
static bool update_slot_cache_from_tex_locked(CaptureCtx *c, DupSlot *slot, ID3D11Texture2D *src_tex) {
    D3D11_TEXTURE2D_DESC sd{};
    src_tex->GetDesc(&sd);
    uint32_t eff_rot = effective_dup_rotation(slot, sd);
    bool swap_wh = (eff_rot == static_cast<uint32_t>(DXGI_MODE_ROTATION_ROTATE90) ||
                    eff_rot == static_cast<uint32_t>(DXGI_MODE_ROTATION_ROTATE270));
    uint32_t dst_w = swap_wh ? sd.Height : sd.Width;
    uint32_t dst_h = swap_wh ? sd.Width : sd.Height;

    if (slot->cached_gpu) {
        D3D11_TEXTURE2D_DESC cd{};
        slot->cached_gpu->GetDesc(&cd);
        if (cd.Width != dst_w || cd.Height != dst_h || cd.Format != sd.Format) {
            safe_release(slot->cached_gpu);
        }
    }
    if (!slot->cached_gpu) {
        slot->cached_gpu = create_tex2d(
            c->gpu.device, dst_w, dst_h, sd.Format,
            D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET,
            D3D11_USAGE_DEFAULT, 0
        );
        if (!slot->cached_gpu) return false;
    }

    if (eff_rot == static_cast<uint32_t>(DXGI_MODE_ROTATION_IDENTITY)) {
        c->gpu.ctx->CopyResource(slot->cached_gpu, src_tex);
        return true;
    }
    ID3D11Texture2D *srv_tex = src_tex;
    ID3D11Texture2D *tmp_srv = nullptr;
    if ((sd.BindFlags & D3D11_BIND_SHADER_RESOURCE) == 0) {
        tmp_srv = create_tex2d(
            c->gpu.device, sd.Width, sd.Height, sd.Format,
            D3D11_BIND_SHADER_RESOURCE, D3D11_USAGE_DEFAULT, 0
        );
        if (!tmp_srv) return false;
        c->gpu.ctx->CopyResource(tmp_srv, src_tex);
        srv_tex = tmp_srv;
    }
    bool ok = gpu_blit(c->gpu, srv_tex, slot->cached_gpu, 0, 0, dst_w, dst_h, BlitMode::Copy, kRefWhiteNits, eff_rot);
    safe_release(tmp_srv);
    return ok;
}

// Persistent warm DXGI Desktop Duplication grab (~0.2 - 2 ms warm!).
// Returns borrowed pointer to slot->cached_gpu (valid while CaptureCtx lock held).
// On DXGI_ERROR_ACCESS_LOST (e.g. Win+Alt+B HDR toggle or mode switch at same resolution),
// refreshes MonitorRec/IDXGIOutput metadata before retrying so HDR/sdr_white never go stale.
static ID3D11Texture2D *grab_dxgi_dup_locked(
    CaptureCtx *c, HMONITOR hm, bool want_hdr, bool *out_hdr, bool *out_refreshed
) {
    for (int retry = 0; retry < 2; ++retry) {
        const MonitorRec *mon = find_monitor_by_hmon_locked(c, hm);
        if (!mon || !mon->info.dxgi_allowed || !mon->output) return nullptr;
        bool eff_want_hdr = want_hdr || (mon->info.is_hdr != 0);

        DupSlot *slot = find_or_create_dup_slot_locked(c, *mon, eff_want_hdr);
        if (!slot || !slot->dup) return nullptr;

        if (slot->has_valid_cache && slot->cached_gpu) {
            // Non-blocking drain (0 ms!) to pick up any newer presented frames immediately.
            bool lost = false;
            for (int drain = 0; drain < 4; ++drain) {
                DXGI_OUTDUPL_FRAME_INFO fi{};
                IDXGIResource *res = nullptr;
                HRESULT hr = slot->dup->AcquireNextFrame(0, &fi, &res);
                if (hr == DXGI_ERROR_WAIT_TIMEOUT) {
                    // Desktop unchanged since cached_gpu was updated: zero-wait hit!
                    break;
                }
                if (hr == DXGI_ERROR_ACCESS_LOST || hr == DXGI_ERROR_INVALID_CALL) {
                    lost = true;
                    break;
                }
                if (FAILED(hr)) {
                    break;
                }
                if (fi.LastPresentTime.QuadPart != 0 && res) {
                    ID3D11Texture2D *tex = nullptr;
                    if (SUCCEEDED(res->QueryInterface(__uuidof(ID3D11Texture2D), reinterpret_cast<void **>(&tex))) && tex) {
                        (void)update_slot_cache_from_tex_locked(c, slot, tex);
                        tex->Release();
                    }
                }
                safe_release(res);
                slot->dup->ReleaseFrame();
            }
            if (lost) {
                clear_dups_locked(c);
                refresh_monitors_locked(c);
                update_live_exclusive_locked(c);
                if (out_refreshed) *out_refreshed = true;
                continue;
            }
            if (out_hdr) *out_hdr = slot->is_hdr;
            return slot->cached_gpu;
        }

        // Cold acquire: wait up to kFrameWaitMs for first real present (skip pointer-only wakes).
        ULONGLONG start_ms = GetTickCount64();
        bool lost = false;
        while (GetTickCount64() - start_ms <= kFrameWaitMs) {
            DXGI_OUTDUPL_FRAME_INFO fi{};
            IDXGIResource *res = nullptr;
            HRESULT hr = slot->dup->AcquireNextFrame(kDupSliceMs, &fi, &res);
            if (hr == DXGI_ERROR_WAIT_TIMEOUT) {
                continue;
            }
            if (hr == DXGI_ERROR_ACCESS_LOST || hr == DXGI_ERROR_INVALID_CALL) {
                lost = true;
                break;
            }
            if (FAILED(hr)) {
                return nullptr;
            }
            bool got_frame = false;
            if (fi.LastPresentTime.QuadPart != 0 && res) {
                ID3D11Texture2D *tex = nullptr;
                if (SUCCEEDED(res->QueryInterface(__uuidof(ID3D11Texture2D), reinterpret_cast<void **>(&tex))) && tex) {
                    if (update_slot_cache_from_tex_locked(c, slot, tex)) {
                        slot->has_valid_cache = true;
                        got_frame = true;
                    }
                    tex->Release();
                }
            }
            safe_release(res);
            slot->dup->ReleaseFrame();
            if (got_frame) {
                if (out_hdr) *out_hdr = slot->is_hdr;
                return slot->cached_gpu;
            }
        }
        if (lost) {
            clear_dups_locked(c);
            refresh_monitors_locked(c);
            update_live_exclusive_locked(c);
            if (out_refreshed) *out_refreshed = true;
            continue;
        }
        break;
    }
    return nullptr;
}

// One-shot WinRT WGC capture fallback (returns newly owned ID3D11Texture2D*, caller Releases).
static ID3D11Texture2D *grab_wgc_oneshot_locked(CaptureCtx *c, const MonitorRec &mon, bool want_hdr, bool *out_hdr) {
    if (!ensure_winrt_device_locked(c)) return nullptr;
    HMONITOR hm = reinterpret_cast<HMONITOR>(mon.info.hmonitor);
    WgcItem *item = wgc_create_item_for_monitor(hm);
    if (!item) return nullptr;

    // Cache as warm item to keep OS capture plumbing loaded
    safe_release(c->warm_item);
    c->warm_item = item;
    c->warm_item->AddRef();

    ABI::Windows::Graphics::SizeInt32 sz{};
    if (FAILED(item->get_Size(&sz)) || sz.Width <= 0 || sz.Height <= 0) {
        item->Release();
        return nullptr;
    }

    static const wchar_t kPoolClass[] = L"Windows.Graphics.Capture.Direct3D11CaptureFramePool";
    HSTRING hstr = nullptr;
    HSTRING_HEADER hdr_str{};
    if (FAILED(WindowsCreateStringReference(kPoolClass, static_cast<UINT32>(wcslen(kPoolClass)), &hdr_str, &hstr))) {
        item->Release();
        return nullptr;
    }
    ABI::Windows::Graphics::Capture::IDirect3D11CaptureFramePoolStatics2 *pool_stat = nullptr;
    if (FAILED(RoGetActivationFactory(
            hstr,
            __uuidof(ABI::Windows::Graphics::Capture::IDirect3D11CaptureFramePoolStatics2),
            reinterpret_cast<void **>(&pool_stat))) || !pool_stat) {
        item->Release();
        return nullptr;
    }

    bool use_hdr = want_hdr && (mon.info.is_hdr != 0);
    auto fmt = use_hdr
        ? ABI::Windows::Graphics::DirectX::DirectXPixelFormat_R16G16B16A16Float
        : ABI::Windows::Graphics::DirectX::DirectXPixelFormat_B8G8R8A8UIntNormalized;

    WgcFramePool *pool = nullptr;
    HRESULT hr = pool_stat->CreateFreeThreaded(c->winrt_device, fmt, 1, sz, &pool);
    pool_stat->Release();
    if (FAILED(hr) || !pool) {
        item->Release();
        return nullptr;
    }

    WgcSession *session = nullptr;
    hr = pool->CreateCaptureSession(item, &session);
    item->Release();
    if (FAILED(hr) || !session) {
        wgc_close_obj(pool);
        pool->Release();
        return nullptr;
    }

    // Border off, cursor off, secondary windows on (best-effort across Windows 10/11 builds)
    ABI::Windows::Graphics::Capture::IGraphicsCaptureSession2 *s2 = nullptr;
    if (SUCCEEDED(session->QueryInterface(__uuidof(ABI::Windows::Graphics::Capture::IGraphicsCaptureSession2), reinterpret_cast<void **>(&s2))) && s2) {
        s2->put_IsCursorCaptureEnabled(FALSE);
        s2->Release();
    }
    ABI::Windows::Graphics::Capture::IGraphicsCaptureSession3 *s3 = nullptr;
    if (SUCCEEDED(session->QueryInterface(__uuidof(ABI::Windows::Graphics::Capture::IGraphicsCaptureSession3), reinterpret_cast<void **>(&s3))) && s3) {
        s3->put_IsBorderRequired(FALSE);
        s3->Release();
    }
    ABI::Windows::Graphics::Capture::IGraphicsCaptureSession6 *s6 = nullptr;
    if (SUCCEEDED(session->QueryInterface(__uuidof(ABI::Windows::Graphics::Capture::IGraphicsCaptureSession6), reinterpret_cast<void **>(&s6))) && s6) {
        s6->put_IncludeSecondaryWindows(TRUE);
        s6->Release();
    }

    WgcEventSink *sink = create_wgc_sink();
    EventRegistrationToken tok{};
    if (!sink || FAILED(pool->add_FrameArrived(sink, &tok))) {
        safe_release(sink);
        wgc_close_obj(session);
        session->Release();
        wgc_close_obj(pool);
        pool->Release();
        return nullptr;
    }

    ID3D11Texture2D *owned = nullptr;
    if (SUCCEEDED(session->StartCapture())) {
        if (WaitForSingleObject(sink->arrived_event, kFrameWaitMs) == WAIT_OBJECT_0) {
            WgcFrame *frame = sink->take_latest();
            if (frame) {
                ABI::Windows::Graphics::DirectX::Direct3D11::IDirect3DSurface *surf = nullptr;
                if (SUCCEEDED(frame->get_Surface(&surf)) && surf) {
                    Windows::Graphics::DirectX::Direct3D11::IDirect3DDxgiInterfaceAccess *access = nullptr;
                    if (SUCCEEDED(surf->QueryInterface(__uuidof(Windows::Graphics::DirectX::Direct3D11::IDirect3DDxgiInterfaceAccess), reinterpret_cast<void **>(&access))) && access) {
                        ID3D11Texture2D *src = nullptr;
                        if (SUCCEEDED(access->GetInterface(__uuidof(ID3D11Texture2D), reinterpret_cast<void **>(&src))) && src) {
                            D3D11_TEXTURE2D_DESC td{};
                            src->GetDesc(&td);
                            owned = create_tex2d(
                                c->gpu.device, td.Width, td.Height, td.Format,
                                D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET,
                                D3D11_USAGE_DEFAULT, 0
                            );
                            if (owned) {
                                c->gpu.ctx->CopyResource(owned, src);
                            }
                            src->Release();
                        }
                        access->Release();
                    }
                    surf->Release();
                }
                wgc_close_obj(frame);
                frame->Release();
            }
        }
    }

    pool->remove_FrameArrived(tok);
    wgc_close_obj(session);
    session->Release();
    wgc_close_obj(pool);
    pool->Release();
    sink->Release();

    if (owned && out_hdr) *out_hdr = use_hdr;
    return owned;
}

// Returns an AddRef'd (+1) ID3D11Texture2D*. Uses pooled slot 0 or 1 when free;
// falls back to an unpooled texture (*out_slot = -1) if >2 frames are live simultaneously
// so live frames are never aliased or overwritten.
static ID3D11Texture2D *acquire_pooled_sdr_locked(CaptureCtx *c, uint32_t w, uint32_t h, int32_t *out_slot) {
    int32_t idx = !c->sdr_in_use[0] ? 0 : (!c->sdr_in_use[1] ? 1 : -1);
    if (idx < 0) {
        if (out_slot) *out_slot = -1;
        return create_tex2d(
            c->gpu.device, w, h, DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET,
            D3D11_USAGE_DEFAULT, 0
        );
    }
    if (c->sdr_pool[idx] && c->sdr_w[idx] == w && c->sdr_h[idx] == h) {
        c->sdr_in_use[idx] = true;
        c->sdr_pool[idx]->AddRef();
        if (out_slot) *out_slot = idx;
        return c->sdr_pool[idx];
    }
    safe_release(c->sdr_pool[idx]);
    c->sdr_pool[idx] = create_tex2d(
        c->gpu.device, w, h, DXGI_FORMAT_B8G8R8A8_UNORM,
        D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET,
        D3D11_USAGE_DEFAULT, 0
    );
    c->sdr_w[idx] = c->sdr_pool[idx] ? w : 0;
    c->sdr_h[idx] = c->sdr_pool[idx] ? h : 0;
    c->sdr_in_use[idx] = (c->sdr_pool[idx] != nullptr);
    if (c->sdr_pool[idx]) {
        c->sdr_pool[idx]->AddRef();
        if (out_slot) *out_slot = idx;
    } else if (out_slot) {
        *out_slot = -1;
    }
    return c->sdr_pool[idx];
}

static ID3D11Texture2D *acquire_pooled_composite_locked(CaptureCtx *c, uint32_t w, uint32_t h, DXGI_FORMAT fmt) {
    if (c->composite_tex && c->comp_w == w && c->comp_h == h && c->comp_fmt == fmt) {
        return c->composite_tex;
    }
    safe_release(c->composite_tex);
    c->composite_tex = create_tex2d(
        c->gpu.device, w, h, fmt,
        D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET,
        D3D11_USAGE_DEFAULT, 0
    );
    c->comp_w = c->composite_tex ? w : 0;
    c->comp_h = c->composite_tex ? h : 0;
    c->comp_fmt = c->composite_tex ? fmt : DXGI_FORMAT_UNKNOWN;
    return c->composite_tex;
}

static uint64_t readback_bgra_region_locked(
    CaptureCtx *c, ID3D11Texture2D *tex,
    uint32_t x, uint32_t y, uint32_t w, uint32_t h,
    uint8_t *dst, size_t dst_cap
) {
    if (!c || !tex || !dst || w == 0 || h == 0) return 0;
    D3D11_TEXTURE2D_DESC td{};
    tex->GetDesc(&td);
    if (td.Format != DXGI_FORMAT_B8G8R8A8_UNORM) return 0;
    if (x >= td.Width || y >= td.Height) return 0;
    if (w > td.Width - x) w = td.Width - x;
    if (h > td.Height - y) h = td.Height - y;

    size_t row_bytes = static_cast<size_t>(w) * 4u;
    size_t total_bytes = row_bytes * static_cast<size_t>(h);
    if (dst_cap < total_bytes) return 0;

    // Persistent growable staging texture (never re-allocated for smaller/equal crops!)
    if (!c->staging_read || c->staging_read_w < w || c->staging_read_h < h) {
        uint32_t nw = (w > c->staging_read_w) ? w : c->staging_read_w;
        uint32_t nh = (h > c->staging_read_h) ? h : c->staging_read_h;
        safe_release(c->staging_read);
        c->staging_read = create_tex2d(
            c->gpu.device, nw, nh, DXGI_FORMAT_B8G8R8A8_UNORM,
            0, D3D11_USAGE_STAGING, D3D11_CPU_ACCESS_READ
        );
        c->staging_read_w = c->staging_read ? nw : 0;
        c->staging_read_h = c->staging_read ? nh : 0;
        if (!c->staging_read) return 0;
    }

    D3D11_BOX box{ x, y, 0, x + w, y + h, 1 };
    c->gpu.ctx->CopySubresourceRegion(c->staging_read, 0, 0, 0, 0, tex, 0, &box);

    D3D11_MAPPED_SUBRESOURCE mapped{};
    if (FAILED(c->gpu.ctx->Map(c->staging_read, 0, D3D11_MAP_READ, 0, &mapped))) return 0;
    const uint8_t *src = static_cast<const uint8_t *>(mapped.pData);
    for (uint32_t r = 0; r < h; ++r) {
        memcpy(dst + static_cast<size_t>(r) * row_bytes, src + static_cast<size_t>(r) * mapped.RowPitch, row_bytes);
    }
    c->gpu.ctx->Unmap(c->staging_read, 0);
    return static_cast<uint64_t>(total_bytes);
}

} // namespace

extern "C" {

uint64_t zshot_cap_init(void) {
    auto *c = static_cast<CaptureCtx *>(calloc(1, sizeof(CaptureCtx)));
    if (!c) return 0;
    InitializeSRWLock(&c->mu);

    static const D3D_FEATURE_LEVEL kLevels[2] = { D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0 };
    D3D_FEATURE_LEVEL fl{};
    UINT flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT;
    HRESULT hr = D3D11CreateDevice(
        nullptr, D3D_DRIVER_TYPE_HARDWARE, nullptr, flags,
        kLevels, 2, D3D11_SDK_VERSION,
        &c->gpu.device, &fl, &c->gpu.ctx
    );
    if (FAILED(hr)) {
        hr = D3D11CreateDevice(
            nullptr, D3D_DRIVER_TYPE_WARP, nullptr, flags,
            kLevels, 2, D3D11_SDK_VERSION,
            &c->gpu.device, &fl, &c->gpu.ctx
        );
    }
    if (FAILED(hr) || !c->gpu.device || !c->gpu.ctx || !init_gpu_shaders(c->gpu)) {
        release_gpu_pipeline(c->gpu);
        free(c);
        return 0;
    }

    // Record adapter LUID for DXGI Duplication LUID gating
    IDXGIDevice *dxgi = nullptr;
    if (SUCCEEDED(c->gpu.device->QueryInterface(__uuidof(IDXGIDevice), reinterpret_cast<void **>(&dxgi))) && dxgi) {
        IDXGIAdapter *ad = nullptr;
        if (SUCCEEDED(dxgi->GetAdapter(&ad)) && ad) {
            DXGI_ADAPTER_DESC desc{};
            if (SUCCEEDED(ad->GetDesc(&desc))) {
                c->gpu.adapter_luid = desc.AdapterLuid;
                // Microsoft Basic Render Driver, used while no real driver is running.
                if (desc.VendorId == 0x1414u && desc.DeviceId == 0x8Cu) {
                    ad->GetParent(__uuidof(IDXGIFactory1), reinterpret_cast<void **>(&c->software_factory));
                }
            }
            ad->Release();
        }
        dxgi->Release();
    }

    // Pre-populate cached monitor/HDR/DPI metadata during device init (~0.4 ms via GetParent)
    // so the very first capture (T2->T3) skips enumeration overhead.
    AcquireSRWLockExclusive(&c->mu);
    refresh_monitors_locked(c);
    ReleaseSRWLockExclusive(&c->mu);

    return reinterpret_cast<uint64_t>(c);
}

void zshot_cap_shutdown(uint64_t ctx) {
    if (!ctx) return;
    auto *c = reinterpret_cast<CaptureCtx *>(ctx);
    AcquireSRWLockExclusive(&c->mu);
    clear_dups_locked(c);
    clear_monitors_locked(c);
    safe_release(c->composite_tex);
    safe_release(c->sdr_pool[0]);
    safe_release(c->sdr_pool[1]);
    safe_release(c->staging_64_bgra);
    safe_release(c->staging_64_fp16);
    safe_release(c->staging_read);
    safe_release(c->live_sdr_tex);
    safe_release(c->warm_item);
    safe_release(c->winrt_device);
    safe_release(c->software_factory);
    release_gpu_pipeline(c->gpu);
    bool do_ro_uninit = c->ro_initialized && (c->ro_init_tid == GetCurrentThreadId());
    ReleaseSRWLockExclusive(&c->mu);
    if (do_ro_uninit) RoUninitialize();
    free(c);
}

void zshot_cap_warm_up(uint64_t ctx) {
    if (!ctx) return;
    auto *c = reinterpret_cast<CaptureCtx *>(ctx);
    AcquireSRWLockExclusive(&c->mu);
    ensure_monitors_locked(c);
    // Prime persistent DXGI Duplication + initial cached GPU frame on each allowed monitor
    // so even the very first hotkey hits the ~1 ms warm path!
    HMONITOR warm_hmons[kMaxMonitors]{};
    uint32_t warm_n = c->monitor_count;
    for (uint32_t i = 0; i < warm_n; ++i) {
        warm_hmons[i] = reinterpret_cast<HMONITOR>(c->monitors[i].info.hmonitor);
    }
    for (uint32_t i = 0; i < warm_n; ++i) {
        const MonitorRec *m = find_monitor_by_hmon_locked(c, warm_hmons[i]);
        if (m && m->info.dxgi_allowed) {
            bool hdr = false;
            bool refreshed = false;
            (void)grab_dxgi_dup_locked(c, warm_hmons[i], m->info.is_hdr != 0, &hdr, &refreshed);
        }
    }
    // Also keep one WGC item loaded in case exclusive-fullscreen / cross-GPU fallback is needed.
    if (!c->warm_item && c->monitor_count > 0) {
        ensure_ro_initialized_locked(c);
        HMONITOR hm = reinterpret_cast<HMONITOR>(c->monitors[0].info.hmonitor);
        c->warm_item = wgc_create_item_for_monitor(hm);
    }
    ReleaseSRWLockExclusive(&c->mu);
}

uint64_t zshot_cap_d3d11_device(uint64_t ctx) {
    if (!ctx) return 0;
    return reinterpret_cast<uint64_t>(reinterpret_cast<CaptureCtx *>(ctx)->gpu.device);
}

int32_t zshot_cap_device_lost(uint64_t ctx) {
    if (!ctx) return 0;
    auto *c = reinterpret_cast<CaptureCtx *>(ctx);
    if (FAILED(c->gpu.device->GetDeviceRemovedReason())) return 1;
    return (c->software_factory && !c->software_factory->IsCurrent()) ? 1 : 0;
}

uint64_t zshot_cap_enum_monitors(uint64_t ctx, ZshotMonitorInfo *out, size_t cap) {
    if (!ctx) return 0;
    auto *c = reinterpret_cast<CaptureCtx *>(ctx);
    AcquireSRWLockExclusive(&c->mu);
    ensure_monitors_locked(c);
    update_live_exclusive_locked(c);
    uint32_t n = c->monitor_count;
    if (out && cap > 0) {
        if (n > cap) n = static_cast<uint32_t>(cap);
        for (uint32_t i = 0; i < n; ++i) {
            out[i] = c->monitors[i].info;
        }
    } else {
        n = c->monitor_count;
    }
    ReleaseSRWLockExclusive(&c->mu);
    return static_cast<uint64_t>(n);
}

uint64_t zshot_cap_monitor_from_foreground(uint64_t ctx) {
    if (!ctx) return 0;
    auto *c = reinterpret_cast<CaptureCtx *>(ctx);
    HWND fg = GetForegroundWindow();
    RECT rc{};
    bool has_fg = (fg != nullptr && GetWindowRect(fg, &rc));
    int32_t cx = has_fg ? ((rc.left + rc.right) / 2) : 0;
    int32_t cy = has_fg ? ((rc.top + rc.bottom) / 2) : 0;

    AcquireSRWLockExclusive(&c->mu);
    ensure_monitors_locked(c);
    uint64_t res = 0;
    if (has_fg) {
        for (uint32_t i = 0; i < c->monitor_count; ++i) {
            const auto &m = c->monitors[i].info;
            if (cx >= m.x && cy >= m.y && cx < m.x + m.w && cy < m.y + m.h) {
                res = m.hmonitor;
                break;
            }
        }
    }
    if (res == 0 && c->monitor_count > 0) res = c->monitors[0].info.hmonitor;
    ReleaseSRWLockExclusive(&c->mu);
    return res;
}

int32_t zshot_cap_capture(uint64_t ctx, uint64_t target_hmonitor, ZshotFrameInfo *out_info) {
    if (!ctx || !out_info) return 0;
    memset(out_info, 0, sizeof(*out_info));
    auto *c = reinterpret_cast<CaptureCtx *>(ctx);

    AcquireSRWLockExclusive(&c->mu);
    ensure_monitors_locked(c);
    update_live_exclusive_locked(c);
    if (c->monitor_count == 0) {
        ReleaseSRWLockExclusive(&c->mu);
        return 0;
    }

    HMONITOR target_hmons[kMaxMonitors]{};
    uint32_t idx_n = 0;
    bool capture_all = false;

    if (target_hmonitor != 0) {
        HMONITOR req = reinterpret_cast<HMONITOR>(target_hmonitor);
        const MonitorRec *found = find_monitor_by_hmon_locked(c, req);
        target_hmons[idx_n++] = found ? req : reinterpret_cast<HMONITOR>(c->monitors[0].info.hmonitor);
    } else {
        // Check if foreground monitor is in exclusive fullscreen
        uint32_t fg_i = 0;
        HWND fg = GetForegroundWindow();
        RECT fg_rc{};
        if (fg && GetWindowRect(fg, &fg_rc)) {
            int32_t cx = (fg_rc.left + fg_rc.right) / 2;
            int32_t cy = (fg_rc.top + fg_rc.bottom) / 2;
            for (uint32_t i = 0; i < c->monitor_count; ++i) {
                const auto &m = c->monitors[i].info;
                if (cx >= m.x && cy >= m.y && cx < m.x + m.w && cy < m.y + m.h) {
                    fg_i = i;
                    break;
                }
            }
        }
        const auto &fm = c->monitors[fg_i].info;
        bool exclusive_guess = (fm.is_exclusive != 0) && fg_covers_rect(fm.x, fm.y, fm.w, fm.h);
        if (exclusive_guess) {
            target_hmons[idx_n++] = reinterpret_cast<HMONITOR>(fm.hmonitor);
            capture_all = false;
        } else {
            for (uint32_t i = 0; i < c->monitor_count; ++i) {
                target_hmons[idx_n++] = reinterpret_cast<HMONITOR>(c->monitors[i].info.hmonitor);
            }
            capture_all = (idx_n > 1);
        }
    }

    bool any_hdr = false;
    float sdr_white = kRefWhiteNits;
    for (uint32_t k = 0; k < idx_n; ++k) {
        const MonitorRec *m = find_monitor_by_hmon_locked(c, target_hmons[k]);
        if (m && m->info.is_hdr) {
            if (!any_hdr) sdr_white = m->info.sdr_white_nits;
            any_hdr = true;
        }
    }

    struct Piece {
        int32_t mx;
        int32_t my;
        uint32_t mw;
        uint32_t mh;
        ID3D11Texture2D *tex;
        bool owned;
        bool is_hdr;
    };
    Piece pieces[kMaxMonitors]{};
    uint32_t piece_n = 0;
    bool used_dxgi = false;
    bool refreshed_during_capture = false;

    for (uint32_t k = 0; k < idx_n; ++k) {
        const MonitorRec *mon = find_monitor_by_hmon_locked(c, target_hmons[k]);
        if (!mon) continue;
        ID3D11Texture2D *tex = nullptr;
        bool tex_owned = false;
        bool tex_hdr = false;

        // Primary fast path: persistent warm DXGI Desktop Duplication (~0.2 - 2 ms!).
        if (mon->info.dxgi_allowed) {
            bool did_refresh = false;
            tex = grab_dxgi_dup_locked(c, target_hmons[k], any_hdr, &tex_hdr, &did_refresh);
            if (did_refresh) {
                refreshed_during_capture = true;
                mon = find_monitor_by_hmon_locked(c, target_hmons[k]);
                if (!mon) continue;
            }
            if (tex) {
                // Guard against near-black frames when exclusive fullscreen hint is active
                if (mon->info.is_exclusive && texture_is_near_black_locked(c, tex)) {
                    tex = nullptr;
                } else {
                    used_dxgi = true;
                }
            }
        }

        // Fallback path: WinRT WGC one-shot capture
        if (!tex) {
            tex = grab_wgc_oneshot_locked(c, *mon, any_hdr || (mon->info.is_hdr != 0), &tex_hdr);
            if (tex) tex_owned = true;
        }

        if (tex) {
            uint32_t mw = (mon->info.w > 1) ? static_cast<uint32_t>(mon->info.w) : 1u;
            uint32_t mh = (mon->info.h > 1) ? static_cast<uint32_t>(mon->info.h) : 1u;
            pieces[piece_n++] = Piece{ mon->info.x, mon->info.y, mw, mh, tex, tex_owned, tex_hdr };
        }
    }

    // Recompute HDR/white-level metadata if DXGI_ERROR_ACCESS_LOST refreshed monitors mid-capture.
    if (refreshed_during_capture) {
        any_hdr = false;
        sdr_white = kRefWhiteNits;
        for (uint32_t k = 0; k < idx_n; ++k) {
            const MonitorRec *m = find_monitor_by_hmon_locked(c, target_hmons[k]);
            if (m && m->info.is_hdr) {
                if (!any_hdr) sdr_white = m->info.sdr_white_nits;
                any_hdr = true;
            }
        }
        for (uint32_t p = 0; p < piece_n; ++p) {
            if (pieces[p].is_hdr) any_hdr = true;
        }
    }

    if (piece_n == 0) {
        ReleaseSRWLockExclusive(&c->mu);
        return 0;
    }

    int32_t origin_x = 0, origin_y = 0;
    uint32_t width = 1, height = 1;
    if (capture_all) {
        origin_x = c->cached_vx;
        origin_y = c->cached_vy;
        width = (c->cached_vw > 1) ? static_cast<uint32_t>(c->cached_vw) : 1u;
        height = (c->cached_vh > 1) ? static_cast<uint32_t>(c->cached_vh) : 1u;
    } else {
        const MonitorRec *m0 = find_monitor_by_hmon_locked(c, target_hmons[0]);
        if (!m0 && c->monitor_count > 0) m0 = &c->monitors[0];
        if (m0) {
            origin_x = m0->info.x;
            origin_y = m0->info.y;
            width = (m0->info.w > 1) ? static_cast<uint32_t>(m0->info.w) : 1u;
            height = (m0->info.h > 1) ? static_cast<uint32_t>(m0->info.h) : 1u;
        }
    }

    int32_t pool_slot = -1;
    ID3D11Texture2D *sdr_display = acquire_pooled_sdr_locked(c, width, height, &pool_slot);
    bool ok = false;
    if (sdr_display) {
        bool single_exact = false;
        if (piece_n == 1 && pieces[0].mx == origin_x && pieces[0].my == origin_y) {
            D3D11_TEXTURE2D_DESC pd{};
            pieces[0].tex->GetDesc(&pd);
            single_exact = (pd.Width == width && pd.Height == height);
        }
        if (single_exact) {
            // Single-monitor exact-bounds fast path (SDR or HDR): blit/tonemap directly without allocating composite_tex!
            BlitMode mode = pieces[0].is_hdr ? BlitMode::Tonemap : BlitMode::Copy;
            ok = gpu_blit(c->gpu, pieces[0].tex, sdr_display, 0, 0, width, height, mode, sdr_white);
        } else {
            DXGI_FORMAT comp_fmt = any_hdr ? DXGI_FORMAT_R16G16B16A16_FLOAT : DXGI_FORMAT_B8G8R8A8_UNORM;
            ID3D11Texture2D *comp = acquire_pooled_composite_locked(c, width, height, comp_fmt);
            if (comp) {
                // Clear pooled composite so unoccupied regions on mismatched multi-monitor layouts never show stale pixels.
                ID3D11RenderTargetView *clear_rtv = nullptr;
                if (SUCCEEDED(c->gpu.device->CreateRenderTargetView(comp, nullptr, &clear_rtv)) && clear_rtv) {
                    const float black[4] = { 0.0f, 0.0f, 0.0f, 1.0f };
                    c->gpu.ctx->ClearRenderTargetView(clear_rtv, black);
                    clear_rtv->Release();
                }
                for (uint32_t p = 0; p < piece_n; ++p) {
                    int64_t rx = static_cast<int64_t>(pieces[p].mx) - static_cast<int64_t>(origin_x);
                    int64_t ry = static_cast<int64_t>(pieces[p].my) - static_cast<int64_t>(origin_y);
                    uint32_t dx = (rx > 0) ? static_cast<uint32_t>(rx) : 0u;
                    uint32_t dy = (ry > 0) ? static_cast<uint32_t>(ry) : 0u;
                    D3D11_TEXTURE2D_DESC pd{};
                    pieces[p].tex->GetDesc(&pd);
                    if (any_hdr && !pieces[p].is_hdr) {
                        gpu_blit(c->gpu, pieces[p].tex, comp, dx, dy, pieces[p].mw, pieces[p].mh, BlitMode::WhiteLift, sdr_white);
                    } else if (pd.Width == pieces[p].mw && pd.Height == pieces[p].mh &&
                               dx + pd.Width <= width && dy + pd.Height <= height) {
                        c->gpu.ctx->CopySubresourceRegion(comp, 0, dx, dy, 0, pieces[p].tex, 0, nullptr);
                    } else {
                        gpu_blit(c->gpu, pieces[p].tex, comp, dx, dy, pieces[p].mw, pieces[p].mh, BlitMode::Copy, kRefWhiteNits);
                    }
                }
                ok = gpu_blit(
                    c->gpu, comp, sdr_display, 0, 0, width, height,
                    any_hdr ? BlitMode::Tonemap : BlitMode::Copy, sdr_white
                );
            }
        }
    }

    for (uint32_t p = 0; p < piece_n; ++p) {
        if (pieces[p].owned) pieces[p].tex->Release();
    }

    if (!ok || !sdr_display) {
        if (sdr_display) sdr_display->Release();
        if (pool_slot >= 0 && pool_slot < 2) c->sdr_in_use[pool_slot] = false;
        ReleaseSRWLockExclusive(&c->mu);
        return 0;
    }

    auto *frame = static_cast<CapturedFrame *>(calloc(1, sizeof(CapturedFrame)));
    if (!frame) {
        sdr_display->Release();
        if (pool_slot >= 0 && pool_slot < 2) c->sdr_in_use[pool_slot] = false;
        ReleaseSRWLockExclusive(&c->mu);
        return 0;
    }
    // acquire_pooled_sdr_locked already returned a +1 owned reference!
    frame->owner = c;
    frame->pool_slot = pool_slot;
    frame->sdr_texture = sdr_display;
    frame->origin_x = origin_x;
    frame->origin_y = origin_y;
    frame->width = width;
    frame->height = height;
    frame->is_hdr = any_hdr;
    frame->used_dxgi = used_dxgi;

    out_info->frame_handle = reinterpret_cast<uint64_t>(frame);
    out_info->sdr_texture = reinterpret_cast<uint64_t>(sdr_display);
    out_info->origin_x = origin_x;
    out_info->origin_y = origin_y;
    out_info->width = width;
    out_info->height = height;
    out_info->is_hdr = any_hdr ? 1u : 0u;
    out_info->used_dxgi_dup = used_dxgi ? 1u : 0u;

    ReleaseSRWLockExclusive(&c->mu);
    return 1;
}

void zshot_cap_release_frame(uint64_t frame_handle) {
    if (!frame_handle) return;
    auto *f = reinterpret_cast<CapturedFrame *>(frame_handle);
    if (f->owner && f->pool_slot >= 0 && f->pool_slot < 2) {
        AcquireSRWLockExclusive(&f->owner->mu);
        f->owner->sdr_in_use[f->pool_slot] = false;
        ReleaseSRWLockExclusive(&f->owner->mu);
    }
    safe_release(f->sdr_texture);
    free(f);
}

uint64_t zshot_cap_read_bgra_region(
    uint64_t ctx,
    uint64_t frame_handle,
    uint32_t x, uint32_t y, uint32_t w, uint32_t h,
    uint8_t *dst, size_t dst_cap
) {
    if (!ctx || !frame_handle) return 0;
    auto *c = reinterpret_cast<CaptureCtx *>(ctx);
    auto *f = reinterpret_cast<CapturedFrame *>(frame_handle);
    AcquireSRWLockExclusive(&c->mu);
    uint64_t n = readback_bgra_region_locked(c, f->sdr_texture, x, y, w, h, dst, dst_cap);
    ReleaseSRWLockExclusive(&c->mu);
    return n;
}

uint64_t zshot_cap_live_open(uint64_t ctx, uint64_t hmonitor) {
    if (!ctx) return 0;
    auto *c = reinterpret_cast<CaptureCtx *>(ctx);
    AcquireSRWLockExclusive(&c->mu);
    ensure_monitors_locked(c);
    const MonitorRec *mon = nullptr;
    for (uint32_t i = 0; i < c->monitor_count; ++i) {
        if (hmonitor == 0 || c->monitors[i].info.hmonitor == hmonitor) {
            mon = &c->monitors[i];
            break;
        }
    }
    if (!mon) {
        ReleaseSRWLockExclusive(&c->mu);
        return 0;
    }

    auto *live = static_cast<WgcLiveSession *>(calloc(1, sizeof(WgcLiveSession)));
    if (!live) {
        ReleaseSRWLockExclusive(&c->mu);
        return 0;
    }
    live->hmonitor = reinterpret_cast<HMONITOR>(mon->info.hmonitor);
    live->is_hdr = (mon->info.is_hdr != 0);
    live->sdr_white_nits = mon->info.sdr_white_nits;

    // Fast path: reuse persistent DXGI Duplication (no yellow border, ~1 ms per 450 ms tick!)
    if (mon->info.dxgi_allowed) {
        bool hdr = false;
        bool refreshed = false;
        if (grab_dxgi_dup_locked(c, live->hmonitor, live->is_hdr, &hdr, &refreshed) != nullptr) {
            live->use_dxgi = true;
            live->is_hdr = hdr;
            if (refreshed) {
                if (const MonitorRec *rm = find_monitor_by_hmon_locked(c, live->hmonitor)) {
                    live->sdr_white_nits = rm->info.sdr_white_nits;
                }
            }
            ReleaseSRWLockExclusive(&c->mu);
            return reinterpret_cast<uint64_t>(live);
        }
    }

    // Fallback: real persistent WinRT WgcLive session (CreateFreeThreaded)
    bool ok = false;
    if (ensure_winrt_device_locked(c)) {
        WgcItem *item = wgc_create_item_for_monitor(live->hmonitor);
        if (item) {
            ABI::Windows::Graphics::SizeInt32 sz{};
            if (SUCCEEDED(item->get_Size(&sz)) && sz.Width > 0 && sz.Height > 0) {
                static const wchar_t kPoolClass[] = L"Windows.Graphics.Capture.Direct3D11CaptureFramePool";
                HSTRING hstr = nullptr;
                HSTRING_HEADER hdr_str{};
                if (SUCCEEDED(WindowsCreateStringReference(kPoolClass, static_cast<UINT32>(wcslen(kPoolClass)), &hdr_str, &hstr))) {
                    ABI::Windows::Graphics::Capture::IDirect3D11CaptureFramePoolStatics2 *ps = nullptr;
                    if (SUCCEEDED(RoGetActivationFactory(hstr, __uuidof(ABI::Windows::Graphics::Capture::IDirect3D11CaptureFramePoolStatics2), reinterpret_cast<void **>(&ps))) && ps) {
                        auto fmt = live->is_hdr
                            ? ABI::Windows::Graphics::DirectX::DirectXPixelFormat_R16G16B16A16Float
                            : ABI::Windows::Graphics::DirectX::DirectXPixelFormat_B8G8R8A8UIntNormalized;
                        if (SUCCEEDED(ps->CreateFreeThreaded(c->winrt_device, fmt, 1, sz, &live->pool)) && live->pool) {
                            if (SUCCEEDED(live->pool->CreateCaptureSession(item, &live->session)) && live->session) {
                                ABI::Windows::Graphics::Capture::IGraphicsCaptureSession2 *s2 = nullptr;
                                if (SUCCEEDED(live->session->QueryInterface(__uuidof(ABI::Windows::Graphics::Capture::IGraphicsCaptureSession2), reinterpret_cast<void **>(&s2))) && s2) {
                                    s2->put_IsCursorCaptureEnabled(FALSE);
                                    s2->Release();
                                }
                                ABI::Windows::Graphics::Capture::IGraphicsCaptureSession3 *s3 = nullptr;
                                if (SUCCEEDED(live->session->QueryInterface(__uuidof(ABI::Windows::Graphics::Capture::IGraphicsCaptureSession3), reinterpret_cast<void **>(&s3))) && s3) {
                                    s3->put_IsBorderRequired(FALSE);
                                    s3->Release();
                                }
                                ABI::Windows::Graphics::Capture::IGraphicsCaptureSession6 *s6 = nullptr;
                                if (SUCCEEDED(live->session->QueryInterface(__uuidof(ABI::Windows::Graphics::Capture::IGraphicsCaptureSession6), reinterpret_cast<void **>(&s6))) && s6) {
                                    s6->put_IncludeSecondaryWindows(TRUE);
                                    s6->Release();
                                }
                                live->sink = create_wgc_sink();
                                if (live->sink && SUCCEEDED(live->pool->add_FrameArrived(live->sink, &live->token))) {
                                    if (SUCCEEDED(live->session->StartCapture())) {
                                        WaitForSingleObject(live->sink->arrived_event, kFrameWaitMs);
                                        ok = true;
                                    }
                                }
                            }
                        }
                        ps->Release();
                    }
                }
            }
            item->Release();
        }
    }

    ReleaseSRWLockExclusive(&c->mu);
    if (!ok) {
        zshot_cap_live_close(reinterpret_cast<uint64_t>(live));
        return 0;
    }
    return reinterpret_cast<uint64_t>(live);
}

void zshot_cap_live_close(uint64_t live_handle) {
    if (!live_handle) return;
    auto *live = reinterpret_cast<WgcLiveSession *>(live_handle);
    if (live->pool && live->sink) {
        live->pool->remove_FrameArrived(live->token);
    }
    if (live->session) {
        wgc_close_obj(live->session);
        safe_release(live->session);
    }
    if (live->pool) {
        wgc_close_obj(live->pool);
        safe_release(live->pool);
    }
    safe_release(live->sink);
    safe_release(live->last_tex);
    free(live);
}

uint64_t zshot_cap_live_grab_region(
    uint64_t ctx,
    uint64_t live_handle,
    uint32_t x, uint32_t y, uint32_t w, uint32_t h,
    uint8_t *dst, size_t dst_cap
) {
    if (!ctx || !live_handle || !dst || w == 0 || h == 0) return 0;
    auto *c = reinterpret_cast<CaptureCtx *>(ctx);
    auto *live = reinterpret_cast<WgcLiveSession *>(live_handle);

    AcquireSRWLockExclusive(&c->mu);
    ID3D11Texture2D *src_tex = nullptr;
    bool src_hdr = live->is_hdr;

    if (live->use_dxgi) {
        ensure_monitors_locked(c);
        bool refreshed = false;
        src_tex = grab_dxgi_dup_locked(c, live->hmonitor, live->is_hdr, &src_hdr, &refreshed);
        if (refreshed) {
            live->is_hdr = src_hdr;
            if (const MonitorRec *rm = find_monitor_by_hmon_locked(c, live->hmonitor)) {
                live->sdr_white_nits = rm->info.sdr_white_nits;
            }
        }
    } else if (live->sink) {
        WgcFrame *frame = live->sink->take_latest();
        if (frame) {
            ABI::Windows::Graphics::DirectX::Direct3D11::IDirect3DSurface *surf = nullptr;
            if (SUCCEEDED(frame->get_Surface(&surf)) && surf) {
                Windows::Graphics::DirectX::Direct3D11::IDirect3DDxgiInterfaceAccess *access = nullptr;
                if (SUCCEEDED(surf->QueryInterface(__uuidof(Windows::Graphics::DirectX::Direct3D11::IDirect3DDxgiInterfaceAccess), reinterpret_cast<void **>(&access))) && access) {
                    ID3D11Texture2D *ft = nullptr;
                    if (SUCCEEDED(access->GetInterface(__uuidof(ID3D11Texture2D), reinterpret_cast<void **>(&ft))) && ft) {
                        D3D11_TEXTURE2D_DESC td{};
                        ft->GetDesc(&td);
                        bool need_recreate = (live->last_tex == nullptr);
                        if (!need_recreate) {
                            D3D11_TEXTURE2D_DESC ld{};
                            live->last_tex->GetDesc(&ld);
                            if (ld.Width != td.Width || ld.Height != td.Height || ld.Format != td.Format) {
                                safe_release(live->last_tex);
                                need_recreate = true;
                            }
                        }
                        if (need_recreate) {
                            live->last_tex = create_tex2d(
                                c->gpu.device, td.Width, td.Height, td.Format,
                                D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET,
                                D3D11_USAGE_DEFAULT, 0
                            );
                        }
                        if (live->last_tex) {
                            c->gpu.ctx->CopyResource(live->last_tex, ft);
                        }
                        ft->Release();
                    }
                    access->Release();
                }
                surf->Release();
            }
            wgc_close_obj(frame);
            frame->Release();
        }
        src_tex = live->last_tex;
    }

    uint64_t written = 0;
    if (src_tex) {
        D3D11_TEXTURE2D_DESC sd{};
        src_tex->GetDesc(&sd);
        if (sd.Format == DXGI_FORMAT_B8G8R8A8_UNORM && !src_hdr) {
            // Direct crop readback without extra fullscreen copy, forcing alpha=255 in CPU copy
            written = readback_bgra_region_locked(c, src_tex, x, y, w, h, dst, dst_cap);
            for (uint64_t i = 3; i < written; i += 4) dst[i] = 255u;
        } else {
            // HDR -> tonemap into pooled live_sdr_tex, then crop readback
            if (!c->live_sdr_tex || c->live_sdr_w != sd.Width || c->live_sdr_h != sd.Height) {
                safe_release(c->live_sdr_tex);
                c->live_sdr_tex = create_tex2d(
                    c->gpu.device, sd.Width, sd.Height, DXGI_FORMAT_B8G8R8A8_UNORM,
                    D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET,
                    D3D11_USAGE_DEFAULT, 0
                );
                c->live_sdr_w = c->live_sdr_tex ? sd.Width : 0;
                c->live_sdr_h = c->live_sdr_tex ? sd.Height : 0;
            }
            if (c->live_sdr_tex && gpu_blit(c->gpu, src_tex, c->live_sdr_tex, 0, 0, sd.Width, sd.Height, BlitMode::Tonemap, live->sdr_white_nits)) {
                written = readback_bgra_region_locked(c, c->live_sdr_tex, x, y, w, h, dst, dst_cap);
            }
        }
    }

    ReleaseSRWLockExclusive(&c->mu);
    return written;
}

// Golden WARP D3D11 test: verifies precompiled DXBC white_lift -> tonemap matches CPU math within <= 1/255.
int32_t zshot_cap_warp_shader_test(void) {
    GpuPipeline g{};
    D3D_FEATURE_LEVEL fl_in = D3D_FEATURE_LEVEL_11_0;
    D3D_FEATURE_LEVEL fl_out{};
    if (FAILED(D3D11CreateDevice(
            nullptr, D3D_DRIVER_TYPE_WARP, nullptr, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            &fl_in, 1, D3D11_SDK_VERSION, &g.device, &fl_out, &g.ctx))) {
        return 0;
    }
    if (!init_gpu_shaders(g)) {
        release_gpu_pipeline(g);
        return 0;
    }

    uint8_t src_px[4] = { 40u, 80u, 200u, 255u }; // B, G, R, A
    D3D11_TEXTURE2D_DESC sd{};
    sd.Width = 1;
    sd.Height = 1;
    sd.MipLevels = 1;
    sd.ArraySize = 1;
    sd.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
    sd.SampleDesc.Count = 1;
    sd.Usage = D3D11_USAGE_DEFAULT;
    sd.BindFlags = D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET;
    D3D11_SUBRESOURCE_DATA srd{ src_px, 4, 0 };

    ID3D11Texture2D *src = nullptr;
    ID3D11Texture2D *comp = create_tex2d(g.device, 1, 1, DXGI_FORMAT_R16G16B16A16_FLOAT, D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET, D3D11_USAGE_DEFAULT, 0);
    ID3D11Texture2D *disp = create_tex2d(g.device, 1, 1, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET, D3D11_USAGE_DEFAULT, 0);
    ID3D11Texture2D *stg  = create_tex2d(g.device, 1, 1, DXGI_FORMAT_B8G8R8A8_UNORM, 0, D3D11_USAGE_STAGING, D3D11_CPU_ACCESS_READ);

    bool pass = false;
    if (SUCCEEDED(g.device->CreateTexture2D(&sd, &srd, &src)) && src && comp && disp && stg) {
        const float sdr_white = 203.0f;
        if (gpu_blit(g, src, comp, 0, 0, 1, 1, BlitMode::WhiteLift, sdr_white) &&
            gpu_blit(g, comp, disp, 0, 0, 1, 1, BlitMode::Tonemap, sdr_white)) {
            g.ctx->CopyResource(stg, disp);
            D3D11_MAPPED_SUBRESOURCE mapped{};
            if (SUCCEEDED(g.ctx->Map(stg, 0, D3D11_MAP_READ, 0, &mapped))) {
                const uint8_t *got = static_cast<const uint8_t *>(mapped.pData);
                auto lift = [&](uint8_t v) { return (static_cast<float>(v) / 255.0f) * (sdr_white / kRefWhiteNits); };
                uint8_t exp[3] = {
                    tonemap_srgb8_cpu(lift(40u), sdr_white),
                    tonemap_srgb8_cpu(lift(80u), sdr_white),
                    tonemap_srgb8_cpu(lift(200u), sdr_white),
                };
                pass = true;
                for (int i = 0; i < 3; ++i) {
                    int diff = static_cast<int>(got[i]) - static_cast<int>(exp[i]);
                    if (diff < 0) diff = -diff;
                    if (diff > 1) pass = false;
                }
                if (got[3] != 255u) pass = false;
                g.ctx->Unmap(stg, 0);
            }
        }
    }

    safe_release(stg);
    safe_release(disp);
    safe_release(comp);
    safe_release(src);
    release_gpu_pipeline(g);
    return pass ? 1 : 0;
}

// WARP rotation test: verifies all 4 DXGI_MODE_ROTATION modes (IDENTITY/90/180/270) on an
// asymmetric 64x32 -> 32x64 texture (BGRA8 + HDR FP16 >1.0 scRGB) and negative-origin portrait compositing.
int32_t zshot_cap_warp_rotation_test(void) {
    GpuPipeline g{};
    D3D_FEATURE_LEVEL fl_in = D3D_FEATURE_LEVEL_11_0;
    D3D_FEATURE_LEVEL fl_out{};
    if (FAILED(D3D11CreateDevice(
            nullptr, D3D_DRIVER_TYPE_WARP, nullptr, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            &fl_in, 1, D3D11_SDK_VERSION, &g.device, &fl_out, &g.ctx))) {
        return 0;
    }
    if (!init_gpu_shaders(g)) {
        release_gpu_pipeline(g);
        return 0;
    }

    const uint32_t SW = 64u, SH = 32u;
    uint8_t src_bgra[SW * SH * 4u];
    memset(src_bgra, 0x20, sizeof(src_bgra));
    for (uint32_t i = 3u; i < sizeof(src_bgra); i += 4u) src_bgra[i] = 255u;

    auto set_px = [&](uint32_t x, uint32_t y, uint8_t b, uint8_t gr, uint8_t r) {
        size_t o = (static_cast<size_t>(y) * SW + x) * 4u;
        src_bgra[o + 0u] = b;
        src_bgra[o + 1u] = gr;
        src_bgra[o + 2u] = r;
        src_bgra[o + 3u] = 255u;
    };
    // 4 distinct corners + 1 asymmetric interior marker (10, 5)
    set_px(0u, 0u, 0u, 0u, 255u);       // TL = RED
    set_px(SW - 1u, 0u, 0u, 255u, 0u);  // TR = GREEN
    set_px(0u, SH - 1u, 255u, 0u, 0u);  // BL = BLUE
    set_px(SW - 1u, SH - 1u, 0u, 255u, 255u); // BR = YELLOW
    set_px(10u, 5u, 255u, 0u, 255u);    // (10,5) = MAGENTA

    D3D11_TEXTURE2D_DESC sd{};
    sd.Width = SW;
    sd.Height = SH;
    sd.MipLevels = 1;
    sd.ArraySize = 1;
    sd.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
    sd.SampleDesc.Count = 1;
    sd.Usage = D3D11_USAGE_DEFAULT;
    sd.BindFlags = D3D11_BIND_SHADER_RESOURCE;
    D3D11_SUBRESOURCE_DATA srd{ src_bgra, SW * 4u, 0 };

    ID3D11Texture2D *src = nullptr;
    bool pass = SUCCEEDED(g.device->CreateTexture2D(&sd, &srd, &src)) && src != nullptr;

    auto check_rot = [&](uint32_t rot, uint32_t dw, uint32_t dh,
                         uint8_t tl_b, uint8_t tl_g, uint8_t tl_r,
                         uint8_t tr_b, uint8_t tr_g, uint8_t tr_r,
                         uint8_t bl_b, uint8_t bl_g, uint8_t bl_r,
                         uint8_t br_b, uint8_t br_g, uint8_t br_r,
                         uint32_t mx, uint32_t my) -> bool {
        ID3D11Texture2D *dst = create_tex2d(g.device, dw, dh, DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET, D3D11_USAGE_DEFAULT, 0);
        ID3D11Texture2D *stg = create_tex2d(g.device, dw, dh, DXGI_FORMAT_B8G8R8A8_UNORM,
            0, D3D11_USAGE_STAGING, D3D11_CPU_ACCESS_READ);
        bool ok = false;
        if (dst && stg && gpu_blit(g, src, dst, 0, 0, dw, dh, BlitMode::Copy, kRefWhiteNits, rot)) {
            g.ctx->CopyResource(stg, dst);
            D3D11_MAPPED_SUBRESOURCE m{};
            if (SUCCEEDED(g.ctx->Map(stg, 0, D3D11_MAP_READ, 0, &m))) {
                const uint8_t *p = static_cast<const uint8_t *>(m.pData);
                auto eq = [&](uint32_t x, uint32_t y, uint8_t b, uint8_t gr, uint8_t r) {
                    const uint8_t *px = p + static_cast<size_t>(y) * m.RowPitch + static_cast<size_t>(x) * 4u;
                    return px[0] == b && px[1] == gr && px[2] == r && px[3] == 255u;
                };
                ok = eq(0u, 0u, tl_b, tl_g, tl_r) &&
                     eq(dw - 1u, 0u, tr_b, tr_g, tr_r) &&
                     eq(0u, dh - 1u, bl_b, bl_g, bl_r) &&
                     eq(dw - 1u, dh - 1u, br_b, br_g, br_r) &&
                     eq(mx, my, 255u, 0u, 255u);
                g.ctx->Unmap(stg, 0);
            }
        }
        safe_release(stg);
        safe_release(dst);
        return ok;
    };

    // 1. IDENTITY (64x32): TL=R, TR=G, BL=B, BR=Y, magenta=(10, 5)
    if (pass) pass = check_rot(1u, 64u, 32u, 0,0,255, 0,255,0, 255,0,0, 0,255,255, 10u, 5u);
    // 2. ROTATE90 (32x64, 90 deg CW): sx=dy, sy=31-dx -> TL=BL(B), TR=TL(R), BL=BR(Y), BR=TR(G), magenta=(26, 10)
    if (pass) pass = check_rot(2u, 32u, 64u, 255,0,0, 0,0,255, 0,255,255, 0,255,0, 26u, 10u);
    // 3. ROTATE180 (64x32, 180 deg): sx=63-dx, sy=31-dy -> TL=BR(Y), TR=BL(B), BL=TR(G), BR=TL(R), magenta=(53, 26)
    if (pass) pass = check_rot(3u, 64u, 32u, 0,255,255, 255,0,0, 0,255,0, 0,0,255, 53u, 26u);
    // 4. ROTATE270 (32x64, 270 deg CW / 90 deg CCW): sx=63-dy, sy=dx -> TL=TR(G), TR=BR(Y), BL=TL(R), BR=BL(B), magenta=(5, 53)
    if (pass) pass = check_rot(4u, 32u, 64u, 0,255,0, 0,255,255, 0,0,255, 255,0,0, 5u, 53u);

    // 5. HDR FP16 ROTATE270 round-trip + negative-origin (-32, 0) portrait + (0, 0) landscape composite (96x64)
    if (pass) {
        ID3D11Texture2D *src_fp16 = create_tex2d(g.device, SW, SH, DXGI_FORMAT_R16G16B16A16_FLOAT,
            D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET, D3D11_USAGE_DEFAULT, 0);
        ID3D11Texture2D *rot_fp16 = create_tex2d(g.device, SH, SW, DXGI_FORMAT_R16G16B16A16_FLOAT,
            D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET, D3D11_USAGE_DEFAULT, 0);
        ID3D11Texture2D *comp = create_tex2d(g.device, 96u, 64u, DXGI_FORMAT_R16G16B16A16_FLOAT,
            D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET, D3D11_USAGE_DEFAULT, 0);
        ID3D11Texture2D *disp = create_tex2d(g.device, 96u, 64u, DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET, D3D11_USAGE_DEFAULT, 0);
        ID3D11Texture2D *stg = create_tex2d(g.device, 96u, 64u, DXGI_FORMAT_B8G8R8A8_UNORM,
            0, D3D11_USAGE_STAGING, D3D11_CPU_ACCESS_READ);
        bool hdr_ok = false;
        if (src_fp16 && rot_fp16 && comp && disp && stg) {
            const float sdr_white = 200.0f;
            // Lift BGRA -> FP16 (>1.0 scRGB!), rotate 270 deg CW (90 deg CCW) in FP16 -> upright 32x64
            if (gpu_blit(g, src, src_fp16, 0, 0, SW, SH, BlitMode::WhiteLift, sdr_white, 1u) &&
                gpu_blit(g, src_fp16, rot_fp16, 0, 0, SH, SW, BlitMode::Copy, kRefWhiteNits, 4u)) {
                ID3D11RenderTargetView *crtv = nullptr;
                if (SUCCEEDED(g.device->CreateRenderTargetView(comp, nullptr, &crtv)) && crtv) {
                    const float black[4] = { 0.0f, 0.0f, 0.0f, 1.0f };
                    g.ctx->ClearRenderTargetView(crtv, black);
                    crtv->Release();
                }
                // Composite portrait monitor at (-32, 0) -> dx=0 and landscape monitor at (0, 0) -> dx=32 (origin_x=-32)
                g.ctx->CopySubresourceRegion(comp, 0, 0u, 0u, 0, rot_fp16, 0, nullptr);
                g.ctx->CopySubresourceRegion(comp, 0, 32u, 0u, 0, src_fp16, 0, nullptr);
                if (gpu_blit(g, comp, disp, 0, 0, 96u, 64u, BlitMode::Tonemap, sdr_white, 1u)) {
                    g.ctx->CopyResource(stg, disp);
                    D3D11_MAPPED_SUBRESOURCE m{};
                    if (SUCCEEDED(g.ctx->Map(stg, 0, D3D11_MAP_READ, 0, &m))) {
                        const uint8_t *p = static_cast<const uint8_t *>(m.pData);
                        auto near_px = [&](uint32_t x, uint32_t y, uint8_t b, uint8_t gr, uint8_t r) {
                            const uint8_t *px = p + static_cast<size_t>(y) * m.RowPitch + static_cast<size_t>(x) * 4u;
                            return abs(static_cast<int>(px[0]) - static_cast<int>(b)) <= 2 &&
                                   abs(static_cast<int>(px[1]) - static_cast<int>(gr)) <= 2 &&
                                   abs(static_cast<int>(px[2]) - static_cast<int>(r)) <= 2 &&
                                   px[3] == 255u;
                        };
                        // Left portrait monitor (0..31, 0..63): ROTATE270 -> TL=GREEN, TR=YELLOW, BL=RED, BR=BLUE, (5,53)=MAGENTA
                        // Right landscape monitor (32..95, 0..31): IDENTITY -> (32,0)=RED, (95,0)=GREEN
                        // Unoccupied gap (60, 50): cleared black (0,0,0,255)
                        hdr_ok = near_px(0u, 0u, 0, 255, 0) &&
                                 near_px(31u, 0u, 0, 255, 255) &&
                                 near_px(0u, 63u, 0, 0, 255) &&
                                 near_px(31u, 63u, 255, 0, 0) &&
                                 near_px(5u, 53u, 255, 0, 255) &&
                                 near_px(32u, 0u, 0, 0, 255) &&
                                 near_px(95u, 0u, 0, 255, 0) &&
                                 near_px(60u, 50u, 0, 0, 0);
                        g.ctx->Unmap(stg, 0);
                    }
                }
            }
        }
        safe_release(stg);
        safe_release(disp);
        safe_release(comp);
        safe_release(rot_fp16);
        safe_release(src_fp16);
        pass = hdr_ok;
    }

    safe_release(src);
    release_gpu_pipeline(g);
    return pass ? 1 : 0;
}

} // extern "C"
