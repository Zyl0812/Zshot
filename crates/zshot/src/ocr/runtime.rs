//! ONNX Runtime, loaded from `onnxruntime.dll` when text recognition is first used.

use std::path::Path;
use std::rc::Rc;

use crate::error::{Error, Result};

type Handle = u64;

/// Matches `ZshotOrtTensorShape`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct TensorShape {
    dims: [i64; 4],
    rank: u32,
    pad: u32,
}

unsafe extern "C" {
    fn zshot_ort_init(dll: *const u8, dll_len: usize) -> Handle;
    fn zshot_ort_shutdown(runtime: Handle);
    fn zshot_ort_session_create(
        runtime: Handle,
        path: *const u8,
        path_len: usize,
        threads: u32,
    ) -> Handle;
    fn zshot_ort_session_destroy(session: Handle);
    fn zshot_ort_run_f32(
        runtime: Handle,
        session: Handle,
        input_name: *const u8,
        input_name_len: usize,
        input: *const f32,
        input_len: usize,
        input_shape: *const TensorShape,
        output_name: *const u8,
        output_name_len: usize,
        output: *mut f32,
        output_cap: usize,
        output_shape: *mut TensorShape,
    ) -> i64;
    fn zshot_ort_run_f32_argmax(
        runtime: Handle,
        session: Handle,
        input_name: *const u8,
        input_name_len: usize,
        input: *const f32,
        input_len: usize,
        input_shape: *const TensorShape,
        output_name: *const u8,
        output_name_len: usize,
        indices: *mut u32,
        scores: *mut f32,
        output_cap: usize,
        output_shape: *mut TensorShape,
    ) -> i64;
    fn zshot_ort_last_error(runtime: Handle, out: *mut u8, cap: usize) -> u64;
}

/// The loaded library. Unloaded again when the last session is gone.
pub struct Runtime(Handle);

impl Runtime {
    /// Loads exactly the given DLL; other copies on the system are never picked up.
    pub fn load(dll: &Path) -> Result<Rc<Self>> {
        let path = dll.to_string_lossy();
        match unsafe { zshot_ort_init(path.as_ptr(), path.len()) } {
            0 => Err(Error::new(format!("无法加载 ONNX Runtime：{path}"))),
            handle => Ok(Rc::new(Self(handle))),
        }
    }

    fn error(&self, what: &str) -> Error {
        let mut buf = [0; 512];
        let len = unsafe { zshot_ort_last_error(self.0, buf.as_mut_ptr(), buf.len()) };
        let detail = String::from_utf8_lossy(&buf[..buf.len().min(len as usize)]);
        Error::new(format!("{what}：{detail}"))
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        unsafe { zshot_ort_shutdown(self.0) }
    }
}

/// A batch of images as `[batch, 3, height, width]`.
pub struct Tensor {
    pub data: Vec<f32>,
    pub batch: usize,
    pub height: usize,
    pub width: usize,
}

impl Tensor {
    pub fn zeroed(batch: usize, height: usize, width: usize) -> Self {
        Self {
            data: vec![0.0; batch * 3 * height * width],
            batch,
            height,
            width,
        }
    }

    fn shape(&self) -> TensorShape {
        TensorShape {
            dims: [self.batch as i64, 3, self.height as i64, self.width as i64],
            rank: 4,
            pad: 0,
        }
    }
}

/// A loaded model with one input and one output.
pub struct Session {
    handle: Handle,
    runtime: Rc<Runtime>,
}

impl Session {
    pub fn open(runtime: &Rc<Runtime>, model: &Path) -> Result<Self> {
        let path = model.to_string_lossy();
        // Zero threads lets the runtime decide.
        match unsafe { zshot_ort_session_create(runtime.0, path.as_ptr(), path.len(), 0) } {
            0 => Err(runtime.error("OCR 模型加载失败")),
            handle => Ok(Self {
                handle,
                runtime: Rc::clone(runtime),
            }),
        }
    }

    /// Calls `run` with a capacity and a shape to fill. It returns the number of values, or the
    /// negated number it needs; then it is called again. An empty tensor name means the first one.
    fn run(
        &self,
        mut capacity: usize,
        mut run: impl FnMut(usize, &mut TensorShape) -> i64,
    ) -> Result<[usize; 4]> {
        let mut shape = TensorShape::default();
        let mut count = run(capacity, &mut shape);
        if count < -1 {
            capacity = count.unsigned_abs() as usize;
            count = run(capacity, &mut shape);
        }
        if count < 0 || count as usize > capacity {
            return Err(self.runtime.error("OCR 推理失败"));
        }
        Ok(shape.dims.map(|d| d.max(0) as usize))
    }

    /// Fills `output` with a `[1, 1, height, width]` map and returns its height and width.
    pub fn run_map(&self, input: &Tensor, output: &mut Vec<f32>) -> Result<(usize, usize)> {
        let shape = input.shape();
        let [_, _, height, width] = self.run(input.height * input.width, |cap, out_shape| {
            output.resize(cap, 0.0);
            unsafe {
                zshot_ort_run_f32(
                    self.runtime.0,
                    self.handle,
                    [].as_ptr(),
                    0,
                    input.data.as_ptr(),
                    input.data.len(),
                    &shape,
                    [].as_ptr(),
                    0,
                    output.as_mut_ptr(),
                    output.len(),
                    out_shape,
                )
            }
        })?;
        if output.len() < height * width {
            return Err(Error::new("OCR 模型的输出格式不正确"));
        }
        Ok((height, width))
    }

    /// For a `[batch, steps, classes]` output: the best class of every step, one row per image.
    pub fn run_argmax(&self, input: &Tensor) -> Result<Vec<Vec<u32>>> {
        let shape = input.shape();
        let mut classes = Vec::new();
        let mut scores = Vec::new();
        // The models emit one step per 8 pixels; the rest is head room.
        let capacity = input.batch * (input.width / 4 + 32);
        let [batch, steps, ..] = self.run(capacity, |cap, out_shape| {
            classes.resize(cap, 0);
            scores.resize(cap, 0.0);
            unsafe {
                zshot_ort_run_f32_argmax(
                    self.runtime.0,
                    self.handle,
                    [].as_ptr(),
                    0,
                    input.data.as_ptr(),
                    input.data.len(),
                    &shape,
                    [].as_ptr(),
                    0,
                    classes.as_mut_ptr(),
                    scores.as_mut_ptr(),
                    scores.len(),
                    out_shape,
                )
            }
        })?;
        if steps == 0 {
            return Ok(vec![Vec::new(); batch]);
        }
        Ok(classes
            .chunks_exact(steps)
            .take(batch)
            .map(<[u32]>::to_vec)
            .collect())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        unsafe { zshot_ort_session_destroy(self.handle) }
    }
}
