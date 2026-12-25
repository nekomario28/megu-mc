// SPDX-License-Identifier: LGPL-3.0-or-later
//! Wiring guard for the font-sheet GPU upload — the beta.3 white-block
//! regression.
//!
//! `maybe_load_vanilla_fonts` publishes three pieces as one commit: the
//! external glyph atlas, the baked provider [`FontAtlas`] sheet whose UVs
//! every text quad samples, and the `ui-font-atlas` GPU texture. The GPU
//! half used to sit behind `if let Some(active) = self.active.as_mut()`,
//! and `init_gpu` invoked the probe *before* publishing `self.active` —
//! so on any host with local font assets the CPU sheet swapped while the
//! texture kept the built-in image `GpuRenderer::new` uploaded at
//! construction. The loaded latches then suppressed every later probe and
//! every quad sampled texels its UV space never painted: garbled white
//! blocks on all menu/UI text.
//!
//! A GPU-less environment cannot run the wgpu seam itself, so these tests
//! pin the wiring the way `entity_overlay_pass_tests` pins its staging
//! contract: the probe must defer until a renderer exists, the upload must
//! follow the install unconditionally, `init_gpu` must invoke the probe
//! only after `self.active` is published, and dropping the readiness
//! latches must be paired with an immediate re-probe.

/// Body of the method whose `fn name(` starts at `start`, bounded by the
/// next 4-space-indented `fn` item (doc comments between items are
/// included harmlessly — they carry no call-site tokens).
fn method_body(source: &str, start: usize) -> &str {
    let tail = &source[start..];
    let end = [
        "\n    fn ",
        "\n    pub fn ",
        "\n    pub(crate) fn ",
        "\n    pub(super) fn ",
        "\n    pub(in crate::window) fn ",
    ]
    .iter()
    .filter_map(|pat| tail[1..].find(pat).map(|offset| start + 1 + offset))
    .min()
    .unwrap_or(source.len());
    &source[start..end]
}

#[test]
fn font_probe_defers_until_a_renderer_can_receive_the_sheet() {
    let source = include_str!("../../src/window/assets.rs");
    let start = source
        .find("fn maybe_load_vanilla_fonts(")
        .expect("the vanilla font probe must exist");
    let body = method_body(source, start);

    // The whole probe — CPU installs *and* the GPU upload — must sit behind
    // a live-renderer guard, so a sheet can never be committed CPU-side
    // while `ui-font-atlas` keeps sampling the previous texture.
    let defer = body
        .find("let Some(active) = self.active.as_mut() else")
        .expect(
            "maybe_load_vanilla_fonts must defer the entire probe while \
             self.active is None — a CPU-only sheet commit is the white-block defect",
        );
    let probe = body
        .find("try_load_local_minecraft_fonts_detailed")
        .expect("the local font probe must be invoked");
    assert!(
        defer < probe,
        "the renderer-presence guard must run before any font install"
    );

    // The GPU half must be unconditional inside the guarded region: the
    // conditional `if let Some(active)` wrapper is exactly what let the
    // sheet install while the texture upload was skipped.
    assert!(
        !body.contains("if let Some(active) = self.active.as_mut()"),
        "upload_font_atlas must not hide behind an optional-renderer branch"
    );
    let install = body
        .find("install_font_atlas")
        .expect("the baked sheet must be installed");
    let upload = body
        .find("upload_font_atlas(&sheet)")
        .expect("the baked sheet must reach the GPU renderer");
    assert!(
        install < upload,
        "install_font_atlas must precede upload_font_atlas in the commit"
    );
}

#[test]
fn init_gpu_probes_fonts_only_after_publishing_the_renderer() {
    let source = include_str!("../../src/window/gpu.rs");
    let start = source.find("fn init_gpu(").expect("init_gpu must exist");
    let body = method_body(source, start);

    // `GpuRenderer::new` uploads whatever `font_atlas()` returns *at
    // construction* — the built-in sheet. The probe must run after
    // `self.active` is published or its upload has no renderer to reach.
    let published = body
        .find("self.active = Some(active)")
        .expect("init_gpu must publish the active window");
    let probe = body
        .find("self.maybe_load_vanilla_fonts()")
        .expect("init_gpu must still probe local fonts before the first frame");
    assert_eq!(
        body.matches("self.maybe_load_vanilla_fonts()").count(),
        1,
        "init_gpu must invoke the font probe exactly once"
    );
    assert!(
        published < probe,
        "the font probe must run after self.active = Some(active) — \
         probing earlier commits the CPU sheet with no GPU upload"
    );
}

#[test]
fn dropping_font_latches_is_paired_with_a_reprobe() {
    let source = include_str!("../../src/window/assets.rs");
    // `apply_settings` clears both readiness latches when Force Unicode
    // Font / Japanese glyph variants change — Vanilla's `flb` re-resolves
    // the provider chain on that exact change. A latch drop with no probe
    // leaves the stale chain installed forever, so the reset must be
    // followed by `maybe_load_vanilla_fonts` in the same branch.
    let reset = source
        .find("self.vanilla_ascii_loaded = false;")
        .expect("the font-option change must drop the readiness latches");
    let window = &source[reset..reset + 1200];
    assert!(
        window.contains("self.maybe_load_vanilla_fonts()"),
        "clearing vanilla_ascii_loaded/unifont_loaded must re-probe the \
         font chain — otherwise the new options never reach the renderer"
    );
}
