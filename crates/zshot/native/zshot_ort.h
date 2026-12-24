// C interface of ort_bridge.cpp, mirrored in src/ocr/runtime.rs: dynamic ONNX Runtime (`onnxruntime.dll`) loader & inference
// Loaded dynamically via LoadLibraryW + OrtGetApiBase with zero static ORT link.
#pragma once
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct ZshotOrtTensorShape {
    int64_t dims[4];
    uint32_t rank; // 1..4
    uint32_t pad;
} ZshotOrtTensorShape;

// Loads exactly the given onnxruntime.dll and creates OrtEnv. Returns a handle, or 0 on failure.
uint64_t zshot_ort_init(const uint8_t *dll_path_utf8, size_t dll_path_len);
void     zshot_ort_shutdown(uint64_t ort_ctx);

// Creates an OrtSession from a UTF-8 .onnx model file path (CPU EP, ORT_ENABLE_ALL, optional intra_op_threads; 0 = auto).
// Returns opaque session handle or 0 on error.
uint64_t zshot_ort_session_create(
    uint64_t ort_ctx,
    const uint8_t *model_path_utf8, size_t model_path_len,
    uint32_t intra_op_threads
);
void     zshot_ort_session_destroy(uint64_t session);


// Runs single-input / single-output float32 inference (covers PP-OCRv6 DBNet det & SVTR/CTC rec).
// If input_name_len == 0 or output_name_len == 0, automatically uses the session's first input/output name.
// Writes output float32 elements into `out_data` and fills `out_shape`.
// Returns total output float32 count written (>=0), or -1 on error, or -(needed_count) if out_cap too small.
int64_t  zshot_ort_run_f32(
    uint64_t ort_ctx,
    uint64_t session,
    const uint8_t *input_name_utf8, size_t input_name_len,
    const float *in_data, size_t in_len,
    const ZshotOrtTensorShape *in_shape,
    const uint8_t *output_name_utf8, size_t output_name_len,
    float *out_data, size_t out_cap,
    ZshotOrtTensorShape *out_shape
);

// Runs single-input / single-output 3D CTC float32 inference ([batch, seq_len, vocab]) and computes
// per-timestep argmax directly on ORT's output buffer with zero large logits copy.
// Writes `batch * seq_len` winning indices into `out_indices` and probabilities into `out_probs`.
// Returns total timesteps written (`batch * seq_len` >= 0), -1 on error, or -(needed_timesteps) if out_cap too small.
int64_t  zshot_ort_run_f32_argmax(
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
);

// Writes last human-readable ORT error string (UTF-8) for diagnostics; returns length written.
uint64_t zshot_ort_last_error(uint64_t ort_ctx, uint8_t *out, size_t cap);




#ifdef __cplusplus
}
#endif
