fn main() {
    // pin the Slint language edition (1.19) so the build is reproducible and
    // warning-free, as an upstream PR would require
    let cfg = slint_build::CompilerConfiguration::new().with_edition((1, 19));
    slint_build::compile_with_config("ui/app.slint", cfg).expect("failed to compile ui/app.slint");
}
