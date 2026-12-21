// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use slint_interpreter::ComponentHandle;
use test_renderers::poll_once;

pub struct TestCase {
    pub absolute_path: std::path::PathBuf,
    pub relative_path: std::path::PathBuf,
    pub reference_path: std::path::PathBuf,
}

pub fn run_test(testcase: TestCase) -> Result<(), Box<dyn std::error::Error>> {
    test_renderers::skia::init();

    let source = std::fs::read_to_string(&testcase.absolute_path)?;
    let mut compiler = slint_interpreter::Compiler::default();
    compiler.set_style("fluent".into());
    compiler.set_edition(test_driver_lib::edition_version_or_current(&source));
    let compiled =
        poll_once(compiler.build_from_source(source, testcase.absolute_path.clone())).unwrap();

    if compiled.has_errors() {
        compiled.print_diagnostics();
        return Err(format!(
            "build error in {:?} \n {:?}",
            testcase.absolute_path,
            compiled.diagnostics().collect::<Vec<_>>()
        )
        .into());
    }

    let def = compiled.components().last().expect("There must be at least one exported component");
    let component = def.create().unwrap();
    component.show().unwrap();

    let screenshot = component.window().take_snapshot().unwrap();

    // Images are rendered a bit differently on macOs.
    // Elsewhere the tolerance covers a last-bit difference of 2 per channel: tagging the raster
    // target as sRGB puts Skia on its color managed pipeline, whose float math rounds slightly
    // differently between the Linux and the Windows build even though every conversion is sRGB to
    // sRGB and therefore a no-op.
    let base_threshold = if cfg!(target_os = "macos") { 33. } else { 4. };

    crate::testing::compare_images(
        testcase.reference_path.to_str().unwrap(),
        &screenshot,
        Default::default(),
        &crate::testing::TestCaseOptions { base_threshold, ..Default::default() },
    )?;

    Ok(())
}
