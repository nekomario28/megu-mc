// SPDX-License-Identifier: LGPL-3.0-or-later

use super::super::{
    describe_gpu_error, gpu_error_class, gpu_error_counts, record_gpu_device_lost,
    record_gpu_error, GpuErrorClass, GpuErrorCounts,
};

fn validation(description: &str) -> wgpu::Error {
    wgpu::Error::Validation {
        source: Box::new(std::fmt::Error),
        description: description.to_owned(),
    }
}

/// The class tag is what an operator reads in the log, so each `wgpu` arm
/// has to map to a distinct one and survive a round trip through the
/// counters.
#[test]
fn uncaptured_errors_are_classified_and_counted() {
    let oom = wgpu::Error::OutOfMemory {
        source: Box::new(std::fmt::Error),
    };
    let internal = wgpu::Error::Internal {
        source: Box::new(std::fmt::Error),
        description: "driver reset".to_owned(),
    };
    assert_eq!(gpu_error_class(&validation("x")), GpuErrorClass::Validation);
    assert_eq!(gpu_error_class(&oom), GpuErrorClass::OutOfMemory);
    assert_eq!(gpu_error_class(&internal), GpuErrorClass::Internal);
    assert_eq!(GpuErrorClass::ALL.map(GpuErrorClass::tag).len(), 3);

    let before = gpu_error_counts();
    record_gpu_error(&validation("buffer is destroyed"));
    record_gpu_error(&oom);
    record_gpu_error(&internal);
    let after = gpu_error_counts();
    assert_eq!(after.validation, before.validation + 1);
    assert_eq!(after.out_of_memory, before.out_of_memory + 1);
    assert_eq!(after.internal, before.internal + 1);
    assert!(after.errors() >= before.errors() + 3);
    // The line names the class *and* keeps wgpu's own description: a
    // validation failure has to say which resource it rejected.
    let line = describe_gpu_error(&validation("buffer is destroyed"));
    assert_eq!(line, "validation: buffer is destroyed");
    assert_eq!(describe_gpu_error(&oom), "out-of-memory: Out of Memory");
}

/// A destroyed device is ordinary teardown; any other reason is a fault.
/// Both forms are counted so the counter cannot hide a lost session.
#[test]
fn device_loss_has_its_own_counter() {
    let before = gpu_error_counts().device_lost;
    record_gpu_device_lost(wgpu::DeviceLostReason::Destroyed, "");
    record_gpu_device_lost(wgpu::DeviceLostReason::Unknown, "driver reset");
    assert_eq!(gpu_error_counts().device_lost, before + 2);
}

/// `is_clean`/`of` are the F3-overlay read of the same counters.
#[test]
fn counts_report_per_class_and_cleanliness() {
    let clean = GpuErrorCounts::default();
    assert!(clean.is_clean());
    assert_eq!(clean.errors(), 0);
    let dirty = GpuErrorCounts {
        validation: 2,
        out_of_memory: 1,
        internal: 0,
        device_lost: 1,
    };
    assert!(!dirty.is_clean());
    assert_eq!(dirty.errors(), 3);
    assert_eq!(dirty.of(GpuErrorClass::Validation), 2);
    assert_eq!(dirty.of(GpuErrorClass::OutOfMemory), 1);
    assert_eq!(dirty.of(GpuErrorClass::Internal), 0);
}
