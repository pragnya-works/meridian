//! The window the panel and menu tests draw.

use egui_kittest::Harness;
use meridian_ui::shell::Shell;

/// The window at its usual size, laid out and settled.
pub fn harness(shell: Shell) -> Harness<'static, Shell> {
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1280.0, 820.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(|ui, shell: &mut Shell| shell.ui(ui), shell);
    harness.run_steps(6);
    harness
}
