use anyhow::{Context, Result, bail};
use libloading::{Library, Symbol};
use std::ffi::{CString, c_char, c_void};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// Minimal self-contained PTX 7.0 micro-kernel targeting sm_50+.
/// Forward-compatible across NVIDIA drivers (450..595+) via JIT compilation.
/// Zero CUDA Toolkit or PyTorch dependency; allocates only 4 MiB VRAM and exits cleanly to 0 MiB.
const PULSE_PTX: &str = r#"
.version 7.0
.target sm_50
.address_size 64

.visible .entry tend_pulse(
    .param .u64 out_ptr,
    .param .u32 n,
    .param .u32 iters
)
{
    .reg .pred %p<3>;
    .reg .b32 %r<8>;
    .reg .f32 %f<4>;
    .reg .b64 %rd<4>;

    ld.param.u64 %rd1, [out_ptr];
    ld.param.u32 %r1, [n];
    ld.param.u32 %r2, [iters];

    mov.u32 %r3, %ctaid.x;
    mov.u32 %r4, %ntid.x;
    mov.u32 %r5, %tid.x;
    mad.lo.u32 %r6, %r3, %r4, %r5;
    setp.ge.u32 %p1, %r6, %r1;
    @%p1 bra DONE;

    cvt.rn.f32.u32 %f1, %r6;
    mov.f32 %f2, 0f3F7FFFF0;
    mov.f32 %f3, 0f3DCCCCCD;
    mov.u32 %r7, 0;
LOOP:
    setp.ge.u32 %p2, %r7, %r2;
    @%p2 bra STORE;
    fma.rn.f32 %f1, %f1, %f2, %f3;
    add.u32 %r7, %r7, 1;
    bra LOOP;
STORE:
    mul.wide.u32 %rd2, %r6, 4;
    add.s64 %rd3, %rd1, %rd2;
    st.global.f32 [%rd3], %f1;
DONE:
    ret;
}
"#;

type CuResult = i32;
type CuDevice = i32;
type CuContext = *mut c_void;
type CuModule = *mut c_void;
type CuFunction = *mut c_void;
type CuDevicePtr = u64;
type CuLaunchKernelFn = unsafe extern "C" fn(
    CuFunction,
    u32,
    u32,
    u32,
    u32,
    u32,
    u32,
    u32,
    *mut c_void,
    *mut *mut c_void,
    *mut *mut c_void,
) -> CuResult;

const CUDA_SUCCESS: CuResult = 0;

/// Check whether libcuda.so.1 is loadable on this machine (used by `tend doctor`).
pub fn probe_libcuda() -> Result<String> {
    unsafe {
        let lib = Library::new("libcuda.so.1")
            .or_else(|_| Library::new("libcuda.so"))
            .context("could not dlopen libcuda.so.1")?;
        let cu_init: Symbol<unsafe extern "C" fn(u32) -> CuResult> =
            lib.get(b"cuInit\0").context("missing cuInit symbol")?;
        let rc = cu_init(0);
        if rc != CUDA_SUCCESS {
            bail!("cuInit(0) returned CUDA error code {rc}");
        }
        let cu_count: Symbol<unsafe extern "C" fn(*mut i32) -> CuResult> = lib
            .get(b"cuDeviceGetCount\0")
            .context("missing cuDeviceGetCount symbol")?;
        let mut count: i32 = 0;
        let rc = cu_count(&mut count);
        if rc != CUDA_SUCCESS {
            bail!("cuDeviceGetCount returned CUDA error code {rc}");
        }
        Ok(format!("{count} CUDA device(s) visible via libcuda.so.1"))
    }
}

/// Execute a short duty-cycled GPU micro-pulse inside an isolated short-lived subprocess.
/// When this process exits, the OS kernel guarantees 0 MiB CUDA context / VRAM residue.
pub fn run_gpu_pulse(
    device_index: i32,
    duration_secs: u64,
    target_util_pct: u32,
    stop_flag: Arc<AtomicBool>,
) -> Result<()> {
    unsafe {
        let lib = Library::new("libcuda.so.1")
            .or_else(|_| Library::new("libcuda.so"))
            .context("failed to load libcuda.so.1; is an NVIDIA driver installed?")?;

        let cu_init: Symbol<unsafe extern "C" fn(u32) -> CuResult> = lib.get(b"cuInit\0")?;
        let cu_device_get: Symbol<unsafe extern "C" fn(*mut CuDevice, i32) -> CuResult> =
            lib.get(b"cuDeviceGet\0")?;
        let cu_ctx_create: Symbol<unsafe extern "C" fn(*mut CuContext, u32, CuDevice) -> CuResult> =
            lib.get(b"cuCtxCreate_v2\0")?;
        let cu_ctx_destroy: Symbol<unsafe extern "C" fn(CuContext) -> CuResult> =
            lib.get(b"cuCtxDestroy_v2\0")?;
        let cu_mod_load: Symbol<unsafe extern "C" fn(*mut CuModule, *const c_void) -> CuResult> =
            lib.get(b"cuModuleLoadData\0")?;
        let cu_mod_fn: Symbol<
            unsafe extern "C" fn(*mut CuFunction, CuModule, *const c_char) -> CuResult,
        > = lib.get(b"cuModuleGetFunction\0")?;
        let cu_mem_alloc: Symbol<unsafe extern "C" fn(*mut CuDevicePtr, usize) -> CuResult> =
            lib.get(b"cuMemAlloc_v2\0")?;
        let cu_mem_free: Symbol<unsafe extern "C" fn(CuDevicePtr) -> CuResult> =
            lib.get(b"cuMemFree_v2\0")?;
        let cu_launch: Symbol<CuLaunchKernelFn> = lib.get(b"cuLaunchKernel\0")?;
        let cu_sync: Symbol<unsafe extern "C" fn() -> CuResult> =
            lib.get(b"cuCtxSynchronize\0")?;

        check_cu(cu_init(0), "cuInit")?;

        let mut dev: CuDevice = 0;
        check_cu(cu_device_get(&mut dev, device_index), "cuDeviceGet")?;

        let mut ctx: CuContext = std::ptr::null_mut();
        check_cu(cu_ctx_create(&mut ctx, 0, dev), "cuCtxCreate_v2")?;

        let result = (|| -> Result<()> {
            let ptx_c = CString::new(PULSE_PTX)?;
            let mut module: CuModule = std::ptr::null_mut();
            check_cu(
                cu_mod_load(&mut module, ptx_c.as_ptr() as *const c_void),
                "cuModuleLoadData",
            )?;

            let fn_name = CString::new("tend_pulse")?;
            let mut func: CuFunction = std::ptr::null_mut();
            check_cu(
                cu_mod_fn(&mut func, module, fn_name.as_ptr()),
                "cuModuleGetFunction",
            )?;

            // Allocate a tiny 4 MiB buffer (1,048,576 f32 elements).
            let n: u32 = 1_048_576;
            let bytes = (n as usize) * std::mem::size_of::<f32>();
            let mut d_ptr: CuDevicePtr = 0;
            check_cu(cu_mem_alloc(&mut d_ptr, bytes), "cuMemAlloc_v2")?;

            let run_res = (|| -> Result<()> {
                let block_x: u32 = 256;
                let grid_x: u32 = n.div_ceil(block_x);
                let iters: u32 = 16_384;
                let duty = (target_util_pct.clamp(10, 80) as f64) / 100.0;

                let deadline = Instant::now() + Duration::from_secs(duration_secs.max(1));
                while Instant::now() < deadline && !stop_flag.load(Ordering::Relaxed) {
                    let t0 = Instant::now();
                    let mut p_out = d_ptr;
                    let mut p_n = n;
                    let mut p_iters = iters;
                    let mut kernel_params: [*mut c_void; 3] = [
                        (&mut p_out as *mut u64).cast(),
                        (&mut p_n as *mut u32).cast(),
                        (&mut p_iters as *mut u32).cast(),
                    ];

                    check_cu(
                        cu_launch(
                            func,
                            grid_x,
                            1,
                            1,
                            block_x,
                            1,
                            1,
                            0,
                            std::ptr::null_mut(),
                            kernel_params.as_mut_ptr(),
                            std::ptr::null_mut(),
                        ),
                        "cuLaunchKernel",
                    )?;
                    check_cu(cu_sync(), "cuCtxSynchronize")?;

                    let elapsed = t0.elapsed();
                    if duty < 0.99 {
                        let rest_secs = elapsed.as_secs_f64() * ((1.0 - duty) / duty);
                        let rest = Duration::from_secs_f64(rest_secs.clamp(0.002, 0.080));
                        let remaining = deadline.saturating_duration_since(Instant::now());
                        if !stop_flag.load(Ordering::Relaxed) && !remaining.is_zero() {
                            thread::sleep(rest.min(remaining));
                        }
                    }
                }
                Ok(())
            })();

            let _ = cu_mem_free(d_ptr);
            run_res
        })();

        let _ = cu_ctx_destroy(ctx);
        result
    }
}

fn check_cu(rc: CuResult, op: &str) -> Result<()> {
    if rc == CUDA_SUCCESS {
        Ok(())
    } else {
        bail!("{op} failed with CUDA driver error code {rc}")
    }
}
