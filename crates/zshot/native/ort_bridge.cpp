// Dynamic ONNX Runtime (`onnxruntime.dll`) loader & CPU inference bridge.
// Loaded via LoadLibraryW + OrtGetApiBase: zero onnxruntime.lib, zero DirectML.dll, zero msvcp140.dll.
#include "zshot_ort.h"

#include <windows.h>
#include <string.h>

namespace {

// Minimal exact C-ABI subset of Microsoft's onnxruntime_c_api.h (slots 0..101, stable since ORT 1.0).
struct OrtEnv;
struct OrtStatus;
struct OrtMemoryInfo;
struct OrtSession;
struct OrtValue;
struct OrtRunOptions;
struct OrtTypeInfo;
struct OrtTensorTypeAndShapeInfo;
struct OrtSessionOptions;
struct OrtCustomOpDomain;
struct OrtCustomOp;
struct OrtAllocator;
struct OrtKernelInfo;
struct OrtKernelContext;
struct OrtApi;

using OrtStatusPtr = OrtStatus *;

enum OrtLoggingLevel : int32_t {
    ORT_LOGGING_LEVEL_VERBOSE = 0,
    ORT_LOGGING_LEVEL_INFO = 1,
    ORT_LOGGING_LEVEL_WARNING = 2,
    ORT_LOGGING_LEVEL_ERROR = 3,
    ORT_LOGGING_LEVEL_FATAL = 4,
};

enum ONNXTensorElementDataType : int32_t {
    ONNX_TENSOR_ELEMENT_DATA_TYPE_UNDEFINED = 0,
    ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT = 1,
};

enum GraphOptimizationLevel : int32_t {
    ORT_DISABLE_ALL = 0,
    ORT_ENABLE_BASIC = 1,
    ORT_ENABLE_EXTENDED = 2,
    ORT_ENABLE_ALL = 99,
};

enum OrtAllocatorType : int32_t {
    OrtInvalidAllocator = -1,
    OrtDeviceAllocator = 0,
    OrtArenaAllocator = 1,
};

enum OrtMemType : int32_t {
    OrtMemTypeCPUInput = -2,
    OrtMemTypeCPUOutput = -1,
    OrtMemTypeDefault = 0,
};

struct OrtApiBase {
    const OrtApi *(WINAPI *GetApi)(uint32_t version);
    const char *(WINAPI *GetVersionString)(void);
};

// Exact slot-for-slot layout matching onnxruntime_c_api.h (indices 0..101).
struct OrtApi {
    void *CreateStatus;                                                              // 0
    int32_t (WINAPI *GetErrorCode)(const OrtStatus *status);                         // 1
    const char *(WINAPI *GetErrorMessage)(const OrtStatus *status);                  // 2
    OrtStatusPtr (WINAPI *CreateEnv)(OrtLoggingLevel lvl, const char *logid, OrtEnv **out); // 3
    void *CreateEnvWithCustomLogger;                                                 // 4
    void *EnableTelemetryEvents;                                                     // 5
    void *DisableTelemetryEvents;                                                    // 6
    OrtStatusPtr (WINAPI *CreateSession)(
        const OrtEnv *env, const wchar_t *model_path, const OrtSessionOptions *options, OrtSession **out); // 7
    void *CreateSessionFromArray;                                                    // 8
    OrtStatusPtr (WINAPI *Run)(
        OrtSession *session,
        const OrtRunOptions *run_options,
        const char *const *input_names,
        const OrtValue *const *inputs,
        size_t input_len,
        const char *const *output_names,
        size_t output_names_len,
        OrtValue **outputs);                                                         // 9
    OrtStatusPtr (WINAPI *CreateSessionOptions)(OrtSessionOptions **options);        // 10
    void *SetOptimizedModelFilePath;                                                 // 11
    void *CloneSessionOptions;                                                       // 12
    void *SetSessionExecutionMode;                                                   // 13
    void *EnableProfiling;                                                           // 14
    void *DisableProfiling;                                                          // 15
    OrtStatusPtr (WINAPI *EnableMemPattern)(OrtSessionOptions *options);             // 16
    void *DisableMemPattern;                                                         // 17
    OrtStatusPtr (WINAPI *EnableCpuMemArena)(OrtSessionOptions *options);            // 18
    void *DisableCpuMemArena;                                                        // 19
    void *SetSessionLogId;                                                           // 20
    void *SetSessionLogVerbosityLevel;                                               // 21
    void *SetSessionLogSeverityLevel;                                                // 22
    OrtStatusPtr (WINAPI *SetSessionGraphOptimizationLevel)(
        OrtSessionOptions *options, GraphOptimizationLevel level);                   // 23
    OrtStatusPtr (WINAPI *SetIntraOpNumThreads)(OrtSessionOptions *options, int n);  // 24
    OrtStatusPtr (WINAPI *SetInterOpNumThreads)(OrtSessionOptions *options, int n);  // 25
    void *CreateCustomOpDomain;                                                      // 26
    void *CustomOpDomain_Add;                                                        // 27
    void *AddCustomOpDomain;                                                         // 28
    void *RegisterCustomOpsLibrary;                                                  // 29
    OrtStatusPtr (WINAPI *SessionGetInputCount)(const OrtSession *session, size_t *out);  // 30
    OrtStatusPtr (WINAPI *SessionGetOutputCount)(const OrtSession *session, size_t *out); // 31
    void *SessionGetOverridableInitializerCount;                                     // 32
    void *SessionGetInputTypeInfo;                                                   // 33
    void *SessionGetOutputTypeInfo;                                                  // 34
    void *SessionGetOverridableInitializerTypeInfo;                                  // 35
    OrtStatusPtr (WINAPI *SessionGetInputName)(
        const OrtSession *session, size_t index, OrtAllocator *allocator, char **value); // 36
    OrtStatusPtr (WINAPI *SessionGetOutputName)(
        const OrtSession *session, size_t index, OrtAllocator *allocator, char **value); // 37
    void *SessionGetOverridableInitializerName;                                      // 38
    void *CreateRunOptions;                                                          // 39
    void *RunOptionsSetRunLogVerbosityLevel;                                         // 40
    void *RunOptionsSetRunLogSeverityLevel;                                          // 41
    void *RunOptionsSetRunTag;                                                       // 42
    void *RunOptionsGetRunLogVerbosityLevel;                                         // 43
    void *RunOptionsGetRunLogSeverityLevel;                                          // 44
    void *RunOptionsGetRunTag;                                                       // 45
    void *RunOptionsSetTerminate;                                                    // 46
    void *RunOptionsUnsetTerminate;                                                  // 47
    void *CreateTensorAsOrtValue;                                                    // 48
    OrtStatusPtr (WINAPI *CreateTensorWithDataAsOrtValue)(
        const OrtMemoryInfo *info,
        void *p_data,
        size_t p_data_len,
        const int64_t *shape,
        size_t shape_len,
        ONNXTensorElementDataType type,
        OrtValue **out);                                                             // 49
    OrtStatusPtr (WINAPI *IsTensor)(const OrtValue *value, int *out);                // 50
    OrtStatusPtr (WINAPI *GetTensorMutableData)(OrtValue *value, void **out);        // 51
    void *FillStringTensor;                                                          // 52
    void *GetStringTensorDataLength;                                                 // 53
    void *GetStringTensorContent;                                                    // 54
    void *CastTypeInfoToTensorInfo;                                                  // 55
    void *GetOnnxTypeFromTypeInfo;                                                   // 56
    void *CreateTensorTypeAndShapeInfo;                                              // 57
    void *SetTensorElementType;                                                      // 58
    void *SetDimensions;                                                             // 59
    OrtStatusPtr (WINAPI *GetTensorElementType)(
        const OrtTensorTypeAndShapeInfo *info, ONNXTensorElementDataType *out);      // 60
    OrtStatusPtr (WINAPI *GetDimensionsCount)(
        const OrtTensorTypeAndShapeInfo *info, size_t *out);                         // 61
    OrtStatusPtr (WINAPI *GetDimensions)(
        const OrtTensorTypeAndShapeInfo *info, int64_t *dim_values, size_t len);     // 62
    void *GetSymbolicDimensions;                                                     // 63
    OrtStatusPtr (WINAPI *GetTensorShapeElementCount)(
        const OrtTensorTypeAndShapeInfo *info, size_t *out);                         // 64
    OrtStatusPtr (WINAPI *GetTensorTypeAndShape)(
        const OrtValue *value, OrtTensorTypeAndShapeInfo **out);                     // 65
    void *GetTypeInfo;                                                               // 66
    void *GetValueType;                                                              // 67
    void *CreateMemoryInfo;                                                          // 68
    OrtStatusPtr (WINAPI *CreateCpuMemoryInfo)(
        OrtAllocatorType type, OrtMemType mem_type, OrtMemoryInfo **out);            // 69
    void *CompareMemoryInfo;                                                         // 70
    void *MemoryInfoGetName;                                                         // 71
    void *MemoryInfoGetId;                                                           // 72
    void *MemoryInfoGetMemType;                                                      // 73
    void *MemoryInfoGetType;                                                         // 74
    void *AllocatorAlloc;                                                            // 75
    OrtStatusPtr (WINAPI *AllocatorFree)(OrtAllocator *ort_allocator, void *p);      // 76
    void *AllocatorGetInfo;                                                          // 77
    OrtStatusPtr (WINAPI *GetAllocatorWithDefaultOptions)(OrtAllocator **out);       // 78
    void *AddFreeDimensionOverride;                                                  // 79
    void *GetValue;                                                                  // 80
    void *GetValueCount;                                                             // 81
    void *CreateValue;                                                               // 82
    void *CreateOpaqueValue;                                                         // 83
    void *GetOpaqueValue;                                                            // 84
    void *KernelInfoGetAttribute_float;                                              // 85
    void *KernelInfoGetAttribute_int64;                                              // 86
    void *KernelInfoGetAttribute_string;                                             // 87
    void *KernelContext_GetInputCount;                                               // 88
    void *KernelContext_GetOutputCount;                                              // 89
    void *KernelContext_GetInput;                                                    // 90
    void *KernelContext_GetOutput;                                                   // 91
    void (WINAPI *ReleaseEnv)(OrtEnv *input);                                        // 92
    void (WINAPI *ReleaseStatus)(OrtStatus *input);                                  // 93
    void (WINAPI *ReleaseMemoryInfo)(OrtMemoryInfo *input);                          // 94
    void (WINAPI *ReleaseSession)(OrtSession *input);                                // 95
    void (WINAPI *ReleaseValue)(OrtValue *input);                                    // 96
    void (WINAPI *ReleaseRunOptions)(OrtRunOptions *input);                          // 97
    void (WINAPI *ReleaseTypeInfo)(OrtTypeInfo *input);                              // 98
    void (WINAPI *ReleaseTensorTypeAndShapeInfo)(OrtTensorTypeAndShapeInfo *input);  // 99
    void (WINAPI *ReleaseSessionOptions)(OrtSessionOptions *input);                  // 100
    void (WINAPI *ReleaseCustomOpDomain)(OrtCustomOpDomain *input);                  // 101
};

using OrtGetApiBaseFn = const OrtApiBase *(WINAPI *)(void);

struct OrtContext {
    HMODULE dll = nullptr;
    const OrtApiBase *api_base = nullptr;
    const OrtApi *api = nullptr;
    OrtEnv *env = nullptr;
    OrtMemoryInfo *cpu_mem_info = nullptr;
    OrtAllocator *allocator = nullptr;
    char version[64] = {};
    char dll_path[512] = {};
    char last_error[512] = {};
};

struct OrtSessionHandle {
    const OrtApi *api = nullptr;
    OrtSession *session = nullptr;
    char default_in[128] = {};
    char default_out[128] = {};
};

static void set_error(OrtContext *ctx, const char *msg) {
    if (!ctx) return;
    if (!msg) {
        ctx->last_error[0] = '\0';
        return;
    }
    size_t n = strlen(msg);
    if (n >= sizeof(ctx->last_error)) n = sizeof(ctx->last_error) - 1;
    memcpy(ctx->last_error, msg, n);
    ctx->last_error[n] = '\0';
}

static bool check_status(OrtContext *ctx, OrtStatusPtr st) {
    if (!st) return true;
    if (ctx && ctx->api && ctx->api->GetErrorMessage) {
        set_error(ctx, ctx->api->GetErrorMessage(st));
    }
    if (ctx && ctx->api && ctx->api->ReleaseStatus) {
        ctx->api->ReleaseStatus(st);
    }
    return false;
}

static bool utf8_to_wide_buf(const uint8_t *src, size_t len, wchar_t *dst, size_t dst_cap) {
    if (!dst || dst_cap == 0) return false;
    if (!src || len == 0) {
        dst[0] = L'\0';
        return true;
    }
    int n = MultiByteToWideChar(
        CP_UTF8, 0, reinterpret_cast<const char *>(src), static_cast<int>(len),
        dst, static_cast<int>(dst_cap - 1));
    if (n <= 0) return false;
    dst[n] = L'\0';
    return true;
}

static HMODULE load_onnxruntime_dll(const uint8_t *path_utf8, size_t path_len) {
    wchar_t path[1024];
    if (!path_utf8 || !utf8_to_wide_buf(path_utf8, path_len, path, 1024)) return nullptr;
    // No fallback to a search by name: that could pick up somebody else's DLL. The altered
    // search path lets the C++ runtime next to it be found.
    return LoadLibraryExW(path, nullptr, LOAD_WITH_ALTERED_SEARCH_PATH);
}

static bool validate_input_shape(const ZshotOrtTensorShape *shape, size_t in_len) {
    if (!shape || shape->rank == 0 || shape->rank > 4) return false;
    uint64_t total = 1;
    for (uint32_t i = 0; i < shape->rank; ++i) {
        if (shape->dims[i] < 0) return false;
        uint64_t d = static_cast<uint64_t>(shape->dims[i]);
        if (d > 0 && total > (UINT64_MAX / d)) return false;
        total *= d;
    }
    return total <= static_cast<uint64_t>(in_len);
}

static size_t copy_str_to_buf(const char *src, uint8_t *out, size_t cap) {
    if (!src || !out || cap == 0) return 0;
    size_t n = strlen(src);
    if (n > cap) n = cap;
    memcpy(out, src, n);
    return n;
}

} // namespace

extern "C" {

uint64_t zshot_ort_init(const uint8_t *dll_path_utf8, size_t dll_path_len) {
    HMODULE dll = load_onnxruntime_dll(dll_path_utf8, dll_path_len);
    if (!dll) return 0;

    auto get_base = reinterpret_cast<OrtGetApiBaseFn>(GetProcAddress(dll, "OrtGetApiBase"));
    if (!get_base) {
        FreeLibrary(dll);
        return 0;
    }

    const OrtApiBase *api_base = get_base();
    if (!api_base || !api_base->GetApi) {
        FreeLibrary(dll);
        return 0;
    }

    // Request ORT API v17 (falls back to 16/14 for older DLLs; our slots 0..101 are stable across all).
    const OrtApi *api = api_base->GetApi(17);
    if (!api) api = api_base->GetApi(16);
    if (!api) api = api_base->GetApi(14);
    if (!api) {
        FreeLibrary(dll);
        return 0;
    }

    auto *ctx = static_cast<OrtContext *>(HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(OrtContext)));
    if (!ctx) {
        FreeLibrary(dll);
        return 0;
    }

    ctx->dll = dll;
    ctx->api_base = api_base;
    ctx->api = api;

    if (api_base->GetVersionString) {
        const char *ver = api_base->GetVersionString();
        if (ver) {
            size_t vn = strlen(ver);
            if (vn >= sizeof(ctx->version)) vn = sizeof(ctx->version) - 1;
            memcpy(ctx->version, ver, vn);
            ctx->version[vn] = '\0';
        }
    }

    wchar_t mod_path[1024];
    DWORD mlen = GetModuleFileNameW(dll, mod_path, 1024);
    if (mlen > 0 && mlen < 1024) {
        int u8len = WideCharToMultiByte(
            CP_UTF8, 0, mod_path, static_cast<int>(mlen),
            ctx->dll_path, static_cast<int>(sizeof(ctx->dll_path) - 1), nullptr, nullptr);
        if (u8len > 0) ctx->dll_path[u8len] = '\0';
    }

    if (!check_status(ctx, api->CreateEnv(ORT_LOGGING_LEVEL_ERROR, "zshot", &ctx->env)) || !ctx->env) {
        HeapFree(GetProcessHeap(), 0, ctx);
        FreeLibrary(dll);
        return 0;
    }

    if (!check_status(ctx, api->CreateCpuMemoryInfo(OrtArenaAllocator, OrtMemTypeDefault, &ctx->cpu_mem_info)) ||
        !ctx->cpu_mem_info) {
        api->ReleaseEnv(ctx->env);
        HeapFree(GetProcessHeap(), 0, ctx);
        FreeLibrary(dll);
        return 0;
    }

    if (!check_status(ctx, api->GetAllocatorWithDefaultOptions(&ctx->allocator)) || !ctx->allocator) {
        api->ReleaseMemoryInfo(ctx->cpu_mem_info);
        api->ReleaseEnv(ctx->env);
        HeapFree(GetProcessHeap(), 0, ctx);
        FreeLibrary(dll);
        return 0;
    }

    return reinterpret_cast<uint64_t>(ctx);
}

void zshot_ort_shutdown(uint64_t ort_ctx) {
    if (!ort_ctx) return;
    auto *ctx = reinterpret_cast<OrtContext *>(ort_ctx);
    if (ctx->api) {
        if (ctx->cpu_mem_info) ctx->api->ReleaseMemoryInfo(ctx->cpu_mem_info);
        if (ctx->env) ctx->api->ReleaseEnv(ctx->env);
    }
    HMODULE dll = ctx->dll;
    HeapFree(GetProcessHeap(), 0, ctx);
    if (dll) FreeLibrary(dll);
}

uint64_t zshot_ort_session_create(
    uint64_t ort_ctx,
    const uint8_t *model_path_utf8, size_t model_path_len,
    uint32_t intra_op_threads
) {
    if (!ort_ctx || !model_path_utf8 || model_path_len == 0) return 0;
    auto *ctx = reinterpret_cast<OrtContext *>(ort_ctx);
    set_error(ctx, "");

    wchar_t path_w[1024];
    if (!utf8_to_wide_buf(model_path_utf8, model_path_len, path_w, 1024)) {
        set_error(ctx, "invalid model path UTF-8");
        return 0;
    }

    OrtSessionOptions *opts = nullptr;
    if (!check_status(ctx, ctx->api->CreateSessionOptions(&opts)) || !opts) {
        return 0;
    }

    bool ok = true;
    ok = ok && check_status(ctx, ctx->api->SetSessionGraphOptimizationLevel(opts, ORT_ENABLE_ALL));
    if (ok && intra_op_threads > 0) {
        ok = check_status(ctx, ctx->api->SetIntraOpNumThreads(opts, static_cast<int>(intra_op_threads)));
    }
    if (ok) {
        ok = check_status(ctx, ctx->api->SetInterOpNumThreads(opts, 1));
    }
    if (ok) {
        ok = check_status(ctx, ctx->api->EnableMemPattern(opts));
    }
    if (ok) {
        ok = check_status(ctx, ctx->api->EnableCpuMemArena(opts));
    }

    OrtSession *session = nullptr;
    if (ok) {
        ok = check_status(ctx, ctx->api->CreateSession(ctx->env, path_w, opts, &session));
    }
    ctx->api->ReleaseSessionOptions(opts);
    if (!ok || !session) {
        return 0;
    }

    auto *handle = static_cast<OrtSessionHandle *>(
        HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(OrtSessionHandle)));
    if (!handle) {
        ctx->api->ReleaseSession(session);
        set_error(ctx, "out of memory allocating session handle");
        return 0;
    }
    handle->api = ctx->api;
    handle->session = session;

    // Cache first input and output names so Run doesn't allocate/query on every call.
    size_t in_count = 0, out_count = 0;
    if (check_status(ctx, ctx->api->SessionGetInputCount(session, &in_count)) && in_count > 0) {
        char *raw = nullptr;
        if (check_status(ctx, ctx->api->SessionGetInputName(session, 0, ctx->allocator, &raw)) && raw) {
            size_t n = strlen(raw);
            if (n >= sizeof(handle->default_in)) n = sizeof(handle->default_in) - 1;
            memcpy(handle->default_in, raw, n);
            handle->default_in[n] = '\0';
            ctx->api->AllocatorFree(ctx->allocator, raw);
        }
    }
    if (check_status(ctx, ctx->api->SessionGetOutputCount(session, &out_count)) && out_count > 0) {
        char *raw = nullptr;
        if (check_status(ctx, ctx->api->SessionGetOutputName(session, 0, ctx->allocator, &raw)) && raw) {
            size_t n = strlen(raw);
            if (n >= sizeof(handle->default_out)) n = sizeof(handle->default_out) - 1;
            memcpy(handle->default_out, raw, n);
            handle->default_out[n] = '\0';
            ctx->api->AllocatorFree(ctx->allocator, raw);
        }
    }

    return reinterpret_cast<uint64_t>(handle);
}

void zshot_ort_session_destroy(uint64_t session) {
    if (!session) return;
    auto *handle = reinterpret_cast<OrtSessionHandle *>(session);
    if (handle->api && handle->session) {
        handle->api->ReleaseSession(handle->session);
    }
    HeapFree(GetProcessHeap(), 0, handle);
}

int64_t zshot_ort_run_f32(
    uint64_t ort_ctx,
    uint64_t session,
    const uint8_t *input_name_utf8, size_t input_name_len,
    const float *in_data, size_t in_len,
    const ZshotOrtTensorShape *in_shape,
    const uint8_t *output_name_utf8, size_t output_name_len,
    float *out_data, size_t out_cap,
    ZshotOrtTensorShape *out_shape
) {
    if (out_shape) {
        memset(out_shape, 0, sizeof(*out_shape));
    }
    if (!ort_ctx || !session || !in_data || !validate_input_shape(in_shape, in_len)) {
        if (ort_ctx) set_error(reinterpret_cast<OrtContext *>(ort_ctx), "invalid run_f32 arguments");
        return -1;
    }

    auto *ctx = reinterpret_cast<OrtContext *>(ort_ctx);
    auto *handle = reinterpret_cast<OrtSessionHandle *>(session);
    set_error(ctx, "");

    char in_name_buf[128];
    const char *in_name = handle->default_in;
    if (input_name_utf8 && input_name_len > 0) {
        size_t n = input_name_len < sizeof(in_name_buf) - 1 ? input_name_len : sizeof(in_name_buf) - 1;
        memcpy(in_name_buf, input_name_utf8, n);
        in_name_buf[n] = '\0';
        in_name = in_name_buf;
    }

    char out_name_buf[128];
    const char *out_name = handle->default_out;
    if (output_name_utf8 && output_name_len > 0) {
        size_t n = output_name_len < sizeof(out_name_buf) - 1 ? output_name_len : sizeof(out_name_buf) - 1;
        memcpy(out_name_buf, output_name_utf8, n);
        out_name_buf[n] = '\0';
        out_name = out_name_buf;
    }

    OrtValue *in_val = nullptr;
    if (!check_status(
            ctx,
            ctx->api->CreateTensorWithDataAsOrtValue(
                ctx->cpu_mem_info,
                const_cast<float *>(in_data),
                in_len * sizeof(float),
                in_shape->dims,
                in_shape->rank,
                ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT,
                &in_val)) ||
        !in_val) {
        return -1;
    }

    const char *in_names[1] = {in_name};
    const OrtValue *in_vals[1] = {in_val};
    const char *out_names[1] = {out_name};
    OrtValue *out_val = nullptr;

    bool run_ok = check_status(
        ctx,
        ctx->api->Run(handle->session, nullptr, in_names, in_vals, 1, out_names, 1, &out_val));
    ctx->api->ReleaseValue(in_val);
    if (!run_ok || !out_val) {
        if (out_val) ctx->api->ReleaseValue(out_val);
        return -1;
    }

    OrtTensorTypeAndShapeInfo *info = nullptr;
    if (!check_status(ctx, ctx->api->GetTensorTypeAndShape(out_val, &info)) || !info) {
        ctx->api->ReleaseValue(out_val);
        return -1;
    }

    ONNXTensorElementDataType elem_type = ONNX_TENSOR_ELEMENT_DATA_TYPE_UNDEFINED;
    size_t rank = 0;
    size_t elem_count = 0;
    bool meta_ok = check_status(ctx, ctx->api->GetTensorElementType(info, &elem_type)) &&
                   check_status(ctx, ctx->api->GetDimensionsCount(info, &rank)) &&
                   check_status(ctx, ctx->api->GetTensorShapeElementCount(info, &elem_count));

    int64_t dims[4] = {0, 0, 0, 0};
    if (meta_ok && rank > 0) {
        size_t qrank = rank <= 4 ? rank : 4;
        meta_ok = check_status(ctx, ctx->api->GetDimensions(info, dims, qrank));
    }
    ctx->api->ReleaseTensorTypeAndShapeInfo(info);

    if (!meta_ok || elem_type != ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT) {
        if (meta_ok && elem_type != ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT) {
            set_error(ctx, "output tensor element type is not float32");
        }
        ctx->api->ReleaseValue(out_val);
        return -1;
    }

    if (out_shape) {
        out_shape->rank = static_cast<uint32_t>(rank <= 4 ? rank : 4);
        for (uint32_t i = 0; i < 4; ++i) {
            out_shape->dims[i] = dims[i];
        }
    }

    if (elem_count > out_cap || (!out_data && elem_count > 0)) {
        ctx->api->ReleaseValue(out_val);
        set_error(ctx, "output buffer capacity too small");
        // Avoid colliding with -1 generic error if elem_count == 1.
        return elem_count == 1 ? -2 : -static_cast<int64_t>(elem_count);
    }

    if (elem_count > 0) {
        void *raw_out = nullptr;
        if (!check_status(ctx, ctx->api->GetTensorMutableData(out_val, &raw_out)) || !raw_out) {
            ctx->api->ReleaseValue(out_val);
            return -1;
        }
        memcpy(out_data, raw_out, elem_count * sizeof(float));
    }

    ctx->api->ReleaseValue(out_val);
    return static_cast<int64_t>(elem_count);
}

int64_t zshot_ort_run_f32_argmax(
    uint64_t ort_ctx,
    uint64_t session,
    const uint8_t *input_name_utf8, size_t input_name_len,
    const float *in_data, size_t in_len,
    const ZshotOrtTensorShape *in_shape,
    const uint8_t *output_name_utf8, size_t output_name_len,
    uint32_t *out_indices,
    float *out_probs,
    size_t out_cap,
    ZshotOrtTensorShape *out_shape
) {
    if (out_shape) {
        memset(out_shape, 0, sizeof(*out_shape));
    }
    if (!ort_ctx || !session || !in_data || !validate_input_shape(in_shape, in_len)) {
        if (ort_ctx) set_error(reinterpret_cast<OrtContext *>(ort_ctx), "invalid run_f32_argmax arguments");
        return -1;
    }

    auto *ctx = reinterpret_cast<OrtContext *>(ort_ctx);
    auto *handle = reinterpret_cast<OrtSessionHandle *>(session);
    set_error(ctx, "");

    char in_name_buf[128];
    const char *in_name = handle->default_in;
    if (input_name_utf8 && input_name_len > 0) {
        size_t n = input_name_len < sizeof(in_name_buf) - 1 ? input_name_len : sizeof(in_name_buf) - 1;
        memcpy(in_name_buf, input_name_utf8, n);
        in_name_buf[n] = '\0';
        in_name = in_name_buf;
    }

    char out_name_buf[128];
    const char *out_name = handle->default_out;
    if (output_name_utf8 && output_name_len > 0) {
        size_t n = output_name_len < sizeof(out_name_buf) - 1 ? output_name_len : sizeof(out_name_buf) - 1;
        memcpy(out_name_buf, output_name_utf8, n);
        out_name_buf[n] = '\0';
        out_name = out_name_buf;
    }

    OrtValue *in_val = nullptr;
    if (!check_status(
            ctx,
            ctx->api->CreateTensorWithDataAsOrtValue(
                ctx->cpu_mem_info,
                const_cast<float *>(in_data),
                in_len * sizeof(float),
                in_shape->dims,
                in_shape->rank,
                ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT,
                &in_val)) ||
        !in_val) {
        return -1;
    }

    const char *in_names[1] = {in_name};
    const OrtValue *in_vals[1] = {in_val};
    const char *out_names[1] = {out_name};
    OrtValue *out_val = nullptr;

    bool run_ok = check_status(
        ctx,
        ctx->api->Run(handle->session, nullptr, in_names, in_vals, 1, out_names, 1, &out_val));
    ctx->api->ReleaseValue(in_val);
    if (!run_ok || !out_val) {
        if (out_val) ctx->api->ReleaseValue(out_val);
        return -1;
    }

    OrtTensorTypeAndShapeInfo *info = nullptr;
    if (!check_status(ctx, ctx->api->GetTensorTypeAndShape(out_val, &info)) || !info) {
        ctx->api->ReleaseValue(out_val);
        return -1;
    }

    ONNXTensorElementDataType elem_type = ONNX_TENSOR_ELEMENT_DATA_TYPE_UNDEFINED;
    size_t rank = 0;
    bool meta_ok = check_status(ctx, ctx->api->GetTensorElementType(info, &elem_type)) &&
                   check_status(ctx, ctx->api->GetDimensionsCount(info, &rank));
    int64_t dims[4] = {0, 0, 0, 0};
    if (meta_ok && rank > 0) {
        size_t qrank = rank <= 4 ? rank : 4;
        meta_ok = check_status(ctx, ctx->api->GetDimensions(info, dims, qrank));
    }
    ctx->api->ReleaseTensorTypeAndShapeInfo(info);

    if (!meta_ok || elem_type != ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT || rank != 3 ||
        dims[0] < 0 || dims[1] < 0 || dims[2] <= 0) {
        set_error(ctx, "expected 3D float32 CTC logits [batch, time, vocab]");
        ctx->api->ReleaseValue(out_val);
        return -1;
    }

    if (out_shape) {
        out_shape->rank = 3;
        out_shape->dims[0] = dims[0];
        out_shape->dims[1] = dims[1];
        out_shape->dims[2] = dims[2];
        out_shape->dims[3] = 0;
    }

    size_t rows = static_cast<size_t>(dims[0]) * static_cast<size_t>(dims[1]);
    size_t vocab = static_cast<size_t>(dims[2]);
    if (rows > out_cap || (rows > 0 && (!out_indices || !out_probs))) {
        ctx->api->ReleaseValue(out_val);
        set_error(ctx, "argmax output buffer capacity too small");
        return rows == 1 ? -2 : -static_cast<int64_t>(rows);
    }

    if (rows > 0) {
        void *raw_out = nullptr;
        if (!check_status(ctx, ctx->api->GetTensorMutableData(out_val, &raw_out)) || !raw_out) {
            ctx->api->ReleaseValue(out_val);
            return -1;
        }
        const float *logits = reinterpret_cast<const float *>(raw_out);
        for (size_t r = 0; r < rows; ++r) {
            const float *row = logits + r * vocab;
            // Two-pass vectorizable max + index locate (auto-vectorizes to AVX2/AVX-512).
            float best = row[0];
            for (size_t v = 1; v < vocab; ++v) {
                float x = row[v];
                if (x > best) best = x;
            }
            uint32_t best_idx = 0;
            for (size_t v = 0; v < vocab; ++v) {
                if (row[v] >= best) {
                    best_idx = static_cast<uint32_t>(v);
                    break;
                }
            }
            out_indices[r] = best_idx;
            out_probs[r] = best;
        }
    }

    ctx->api->ReleaseValue(out_val);
    return static_cast<int64_t>(rows);
}

uint64_t zshot_ort_last_error(uint64_t ort_ctx, uint8_t *out, size_t cap) {
    if (!ort_ctx) return 0;
    auto *ctx = reinterpret_cast<OrtContext *>(ort_ctx);
    return static_cast<uint64_t>(copy_str_to_buf(ctx->last_error, out, cap));
}

} // extern "C"
