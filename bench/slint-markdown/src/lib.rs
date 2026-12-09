//! slint-markdown-bench library: the bench app wiring shared by the
//! interactive binary (src/main.rs) and the headless harnesses (src/bin/).

pub mod app_wiring;
pub mod headless;
pub mod editor_view;
#[cfg(windows)]
pub mod spell;

slint::include_modules!();
