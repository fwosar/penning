mod artwork;
mod details;
mod global;
mod icons;
mod offers;
mod pages;
mod picker;
mod pictures;
mod settings;
mod state;
mod text;
mod theme;
mod titlebar;
mod widgets;
mod winetricks;

use std::borrow::Cow;
use std::process::ExitCode;

use gpui_kit::component::{Theme, ThemeMode, TitleBar};
use gpui_kit::*;
use penning_core::paths::Paths;
use penning_core::supervisor;

use crate::state::Penning;

const FONTS: [&[u8]; 4] = [
    include_bytes!("../../../data/fonts/figtree/Figtree-Regular.ttf"),
    include_bytes!("../../../data/fonts/figtree/Figtree-Medium.ttf"),
    include_bytes!("../../../data/fonts/figtree/Figtree-SemiBold.ttf"),
    include_bytes!("../../../data/fonts/figtree/Figtree-Bold.ttf"),
];

fn main() -> ExitCode {
    let paths = match supervisor::intercept() {
        Some(result) => result.map(|()| None),
        None => Paths::from_env().map(Some),
    };
    match paths {
        Ok(Some(paths)) => open(paths),
        Ok(None) => {}
        Err(error) => {
            eprintln!("penning: {error}");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

fn open(paths: Paths) {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            Theme::change(ThemeMode::Dark, None, cx);
            Theme::global_mut(cx).window_radius = px(12.);
            if let Err(error) = cx.text_system().add_fonts(FONTS.map(Cow::Borrowed).into()) {
                eprintln!("penning: loading the font: {error}");
            }
            state::bind_keys(cx);
            let options = WindowOptions {
                app_id: Some("io.github.fwosar.Penning".into()),
                titlebar: Some(TitlebarOptions {
                    title: Some("Penning".into()),
                    ..TitleBar::title_bar_options()
                }),
                // Our top bar is the title bar.
                window_decorations: Some(WindowDecorations::Client),
                // The desktop is visible around the rounded corners.
                window_background: WindowBackgroundAppearance::Transparent,
                window_min_size: Some(size(px(600.), px(400.))),
                ..TitleBar::window_options()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| Penning::new(paths, window, cx))
            })
            .detach_and_log_err(cx);
        });
}
