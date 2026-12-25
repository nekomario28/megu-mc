// SPDX-License-Identifier: LGPL-3.0-or-later
//! Uncaptured-error classification and device-loss telemetry.


/// Coarse class of one [`wgpu::Error`] — the three arms `wgpu` itself
/// distinguishes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GpuErrorClass {
    /// A bug in code or data handed to `wgpu`: the submission that raised it
    /// is invalid, and every frame after it re-submits the poisoned resource.
    Validation,
    /// Allocation failure.
    OutOfMemory,
    /// Backend/driver failure the API does not classify further.
    Internal,
}

impl GpuErrorClass {
    /// Every class, in counter order.
    pub const ALL: [Self; 3] = [Self::Validation, Self::OutOfMemory, Self::Internal];

    /// Lowercase tag used in the log line.
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Validation => "validation",
            Self::OutOfMemory => "out-of-memory",
            Self::Internal => "internal",
        }
    }
}

/// Classify one uncaptured [`wgpu::Error`].
pub fn gpu_error_class(error: &wgpu::Error) -> GpuErrorClass {
    match error {
        wgpu::Error::Validation { .. } => GpuErrorClass::Validation,
        wgpu::Error::OutOfMemory { .. } => GpuErrorClass::OutOfMemory,
        wgpu::Error::Internal { .. } => GpuErrorClass::Internal,
    }
}

/// One human-readable line per uncaptured GPU error.
///
/// `wgpu::Error`'s own `Display` prints only the description (and
/// `"Out of Memory"` with no detail), so the class tag is prepended here:
/// a log line then says *which* failure killed the frame without the reader
/// having to know the enum's shape.
pub fn describe_gpu_error(error: &wgpu::Error) -> String {
    format!("{}: {error}", gpu_error_class(error).tag())
}

/// Cumulative GPU error counters for the process.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GpuErrorCounts {
    pub validation: u64,
    pub out_of_memory: u64,
    pub internal: u64,
    /// Device-lost callbacks (a lost device is *not* an `wgpu::Error`, so it
    /// has its own lane).
    pub device_lost: u64,
}

impl GpuErrorCounts {
    /// Total uncaptured errors, device loss excluded.
    pub const fn errors(self) -> u64 {
        self.validation + self.out_of_memory + self.internal
    }

    /// Whether nothing has gone wrong yet.
    pub const fn is_clean(self) -> bool {
        self.errors() == 0 && self.device_lost == 0
    }

    /// Count for one class.
    pub const fn of(self, class: GpuErrorClass) -> u64 {
        match class {
            GpuErrorClass::Validation => self.validation,
            GpuErrorClass::OutOfMemory => self.out_of_memory,
            GpuErrorClass::Internal => self.internal,
        }
    }
}

/// Process-wide uncaptured-error counters. `wgpu`'s sink is a plain callback
/// with no return channel, so the counters live beside it as the observable
/// half: a test or an F3 overlay can read them without a logging harness.
pub(super) struct GpuErrorCounters {
    pub(super) validation: std::sync::atomic::AtomicU64,
    pub(super) out_of_memory: std::sync::atomic::AtomicU64,
    pub(super) internal: std::sync::atomic::AtomicU64,
    pub(super) device_lost: std::sync::atomic::AtomicU64,
}

pub(super) static GPU_ERROR_COUNTERS: GpuErrorCounters = GpuErrorCounters {
    validation: std::sync::atomic::AtomicU64::new(0),
    out_of_memory: std::sync::atomic::AtomicU64::new(0),
    internal: std::sync::atomic::AtomicU64::new(0),
    device_lost: std::sync::atomic::AtomicU64::new(0),
};

/// Snapshot of [`GPU_ERROR_COUNTERS`].
pub fn gpu_error_counts() -> GpuErrorCounts {
    use std::sync::atomic::Ordering::Relaxed;
    GpuErrorCounts {
        validation: GPU_ERROR_COUNTERS.validation.load(Relaxed),
        out_of_memory: GPU_ERROR_COUNTERS.out_of_memory.load(Relaxed),
        internal: GPU_ERROR_COUNTERS.internal.load(Relaxed),
        device_lost: GPU_ERROR_COUNTERS.device_lost.load(Relaxed),
    }
}

/// Count and log one uncaptured GPU error. This is the body of the
/// [`wgpu::Device::on_uncaptured_error`] sink registered in
/// [`request_gpu_device`]; it is a plain function so the classification and
/// the counters are provable without a GPU.
pub fn record_gpu_error(error: &wgpu::Error) {
    use std::sync::atomic::Ordering::Relaxed;
    match gpu_error_class(error) {
        GpuErrorClass::Validation => {
            GPU_ERROR_COUNTERS.validation.fetch_add(1, Relaxed);
        }
        GpuErrorClass::OutOfMemory => {
            GPU_ERROR_COUNTERS.out_of_memory.fetch_add(1, Relaxed);
        }
        GpuErrorClass::Internal => {
            GPU_ERROR_COUNTERS.internal.fetch_add(1, Relaxed);
        }
    }
    eprintln!(
        "{}: uncaptured GPU {} error — this frame's submission was invalid; \
         subsequent frames keep the poisoned resource until it is rebuilt",
        crate::CLIENT_GPU_NAME,
        describe_gpu_error(error)
    );
}

/// Count and log one device-lost notification.
///
/// `DeviceLostReason::Destroyed` is the ordinary teardown path (window close
/// or `Device::destroy`), so it is counted but not reported as a fault; every
/// other reason means the driver dropped the device mid-session and the
/// following frames cannot render.
pub fn record_gpu_device_lost(reason: wgpu::DeviceLostReason, message: &str) {
    use std::sync::atomic::Ordering::Relaxed;
    GPU_ERROR_COUNTERS.device_lost.fetch_add(1, Relaxed);
    if reason != wgpu::DeviceLostReason::Destroyed {
        eprintln!(
            "{}: GPU device lost ({reason:?}) — {} ; the session must rebuild \
             its pipelines and buffers",
            crate::CLIENT_GPU_NAME,
            if message.is_empty() {
                "no driver message"
            } else {
                message
            }
        );
    }
}
