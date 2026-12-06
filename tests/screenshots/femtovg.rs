// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! Offscreen screenshot tests for FemtoVG's shared item renderer.
//!
//! They run with the other screenshot tests when the `femtovg` feature is enabled, and pass without
//! rendering on a machine without a WGPU adapter, unless `SLINT_TEST_REQUIRE_WGPU` is set.

use i_slint_core::api::PhysicalSize;
use slint_interpreter::ComponentHandle;

/// The lowest `base_threshold` for a FemtoVG case.
///
/// GPU rasterizers round anti-aliasing and gradient interpolation differently: WARP and llvmpipe,
/// the software adapters on Windows and Linux CI, put channels up to 4 levels off references made
/// with Metal.
const MIN_BASE_THRESHOLD: f32 = 4.5;

pub struct TestCase {
    pub absolute_path: std::path::PathBuf,
    pub reference_path: std::path::PathBuf,
    pub base_threshold: f32,
    pub size: PhysicalSize,
    pub scale_factor: f32,
    pub skip_warp: bool,
    pub skip_llvmpipe: bool,
}

pub fn run_test(testcase: TestCase) -> Result<(), Box<dyn std::error::Error>> {
    let Some(wgpu) = test_renderers::femtovg::init() else {
        return Ok(());
    };
    if (testcase.skip_warp && wgpu.is_warp) || (testcase.skip_llvmpipe && wgpu.is_llvmpipe) {
        return Ok(());
    }
    let source = std::fs::read_to_string(&testcase.absolute_path)?;
    let mut compiler = slint_interpreter::Compiler::default();
    compiler.set_style("fluent".into());
    compiler.set_edition(test_driver_lib::edition_version_or_current(&source));
    compiler.compiler_configuration(i_slint_core::InternalToken).experimental_features =
        i_slint_compiler::ExperimentalFeatures::all();
    let compiled = test_renderers::poll_once(
        compiler.build_from_source(source, testcase.absolute_path.clone()),
    )
    .unwrap();
    compiled.print_diagnostics();
    assert!(!compiled.has_errors());
    let component = compiled.components().last().unwrap().create()?;
    component.window().dispatch_event(i_slint_core::platform::WindowEvent::ScaleFactorChanged {
        scale_factor: testcase.scale_factor,
    });
    component.window().set_size(testcase.size);
    component.show()?;
    let screenshot = component.window().take_snapshot()?;
    crate::testing::compare_images(
        testcase.reference_path.to_str().unwrap(),
        &screenshot,
        Default::default(),
        &crate::testing::TestCaseOptions {
            base_threshold: testcase.base_threshold.max(MIN_BASE_THRESHOLD),
            ..Default::default()
        },
    )?;
    Ok(())
}
