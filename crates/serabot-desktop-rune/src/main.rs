#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod app;

use app::App;
use rune::AppSpec;

fn main() {
    if std::env::args()
        .skip(1)
        .any(|arg| arg == "--version" || arg == "-V")
    {
        use std::io::Write;
        let _ = writeln!(
            std::io::stdout(),
            "serabot-desktop-rune {}",
            env!("CARGO_PKG_VERSION")
        );
        return;
    }
    // Any headless run draws synthetic data, never the member's own.
    let headless = std::env::args().any(|arg| arg == "--scene" || arg.starts_with("--scene="));
    rune::set_app_id("SeraBot.Rune");
    rune::run(AppSpec::<App> {
        min_size: Some((920.0, 620.0)),
        scenes: app::shell::scenes(),
        poll: Some(app::poll),
        on_key: Some(app::on_key),
        ..AppSpec::new(
            "SeraBot Rune",
            (1280.0, 820.0),
            if headless { App::offline } else { App::live },
            app::view,
        )
    });
}
