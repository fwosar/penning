use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::ZonedDateTime;

use crate::icons::Icon;
use crate::pages::{banner, entry, title};
use crate::state::{Key, Penning, Place, Target};
use crate::text;
use crate::theme::Colors;
use crate::widgets::{compact, press, round};

const WIDTH: f32 = 960.;
const HEIGHT: f32 = 660.;
const CATEGORIES_WIDTH: f32 = 164.;
const STACKED_BELOW: f32 = 640.;
const MARGIN: f32 = 24.;
const ICON_BUTTONS_BELOW: f32 = 740.;

const CHAMBER: &[&str] = &[
    "General",
    "Display",
    "Graphics",
    "System",
    "Environment",
    "Access",
    "Winetricks",
];
const GLOBAL: &[&str] = &["Proton", "Text-to-speech", "Artwork", "Environment"];
const PROGRAM: &[&str] = &[
    "Overview",
    "General",
    "Artwork",
    "Graphics",
    "System",
    "Environment",
];

impl Penning {
    pub fn details(
        &mut self,
        room: (f32, f32),
        radii: Corners<Pixels>,
        colors: &Colors,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let settings = self.settings.clone().expect("settings are open");
        let width = WIDTH.min(room.0 * 0.94).floor();
        let height = HEIGHT.min(room.1 * 0.94).floor();
        let narrow = width < STACKED_BELOW;
        let (name, kind, categories) = match &settings.target {
            Target::Global => ("Penning".into(), "Settings", GLOBAL),
            Target::Chamber(name) => (self.title(name), "Chamber settings", CHAMBER),
            Target::Program(key) => (key.name.clone(), "Program settings", PROGRAM),
        };
        let heading = match settings.category {
            "Overview" => name.clone(),
            _ => format!("{name} · {kind}"),
        };
        // Start each category at the top.
        let page_id = SharedString::from(format!("page-{}", settings.category));
        // Without the border.
        let inner = width - 2. - if narrow { 0. } else { CATEGORIES_WIDTH };
        let page = match &settings.target {
            Target::Program(key) if settings.category == "Overview" => {
                self.overview(key, inner, colors, cx).into_any_element()
            }
            _ => self.settings_page(colors, window, cx).into_any_element(),
        };
        let categories = div()
            .id("categories")
            .flex_none()
            .flex()
            .gap(px(3.))
            .p(px(8.))
            .bg(colors.bar)
            .border_color(colors.line)
            .map(|list| match narrow {
                true => list.flex_wrap().border_b_1(),
                false => list
                    .flex_col()
                    .w(px(CATEGORIES_WIDTH))
                    .border_r_1()
                    .rounded_bl(px(9.)),
            })
            .children(categories.iter().map(|&category| {
                let target = settings.target.clone();
                entry(category, category, category == settings.category, colors)
                    .child(category)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_settings(target.clone(), category, cx);
                    }))
            }));
        let dialog = div()
            .id("dialog")
            .role(Role::Dialog)
            .aria_label(heading.clone())
            // Clicking inside must not close it.
            .occlude()
            .w(px(width))
            .h(px(height))
            .flex()
            .flex_col()
            .rounded(px(10.))
            .border_1()
            .border_color(colors.edge)
            .bg(colors.background)
            .shadow_lg()
            .child(
                div()
                    .flex_none()
                    .h(px(44.))
                    .pl(px(16.))
                    .pr(px(6.))
                    .flex()
                    .items_center()
                    .rounded_t(px(9.))
                    .border_b_1()
                    .border_color(colors.line)
                    .bg(colors.panel)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(heading),
                    )
                    .child(
                        round("close-details", "Close", Icon::Clear, colors.text)
                            .on_click(cx.listener(|this, _, window, cx| this.shut(window, cx))),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .when(narrow, |body| body.flex_col())
                    .child(categories)
                    .child(
                        div().flex_1().min_w_0().min_h_0().child(
                            div()
                                .size_full()
                                .child(page)
                                .overflow_y_scrollbar()
                                .id(page_id),
                        ),
                    ),
            );
        div()
            .id("behind-details")
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .rounded_bl(radii.bottom_left)
            .rounded_br(radii.bottom_right)
            .bg(black().opacity(0.66))
            .on_click(cx.listener(|this, _, window, cx| this.shut(window, cx)))
            .child(dialog)
    }

    fn shut(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_settings(cx);
        self.focus.focus(window, cx);
    }

    fn overview(
        &self,
        key: &Key,
        width: f32,
        colors: &Colors,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let pictures = self.pictures.get(key);
        let has_banner = pictures.is_some_and(|p| p.banner.is_some());
        let height = if has_banner { width / 2.2 } else { 150. };
        let played = self.played(key);
        let last = played.map_or("Never".into(), |p| text::day(p.last, &ZonedDateTime::now()));
        let time = played.map_or("None".into(), |p| text::duration(p.seconds));
        let path = self
            .program(key)
            .map(|program| program.path.clone())
            .unwrap_or_default();
        let fact = |label: &'static str, value: String| {
            div()
                .min_w_0()
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(colors.muted)
                        .child(label),
                )
                .child(
                    div()
                        .pt(px(2.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(value),
                )
        };
        let (chamber, target) = (key.chamber.clone(), Target::Chamber(key.chamber.clone()));
        let name = self.title(&chamber);
        let short = width < ICON_BUTTONS_BELOW;
        div()
            .child(
                banner(pictures, height, width, colors).child(
                    div()
                        .absolute()
                        .left(px(MARGIN))
                        .right(px(MARGIN))
                        .bottom(px(16.))
                        .flex()
                        .items_end()
                        .gap(px(16.))
                        .child(title(&key.name, pictures, (width * 0.45, 100.), 36.))
                        .child(self.play_button("play-details", key, colors, cx)),
                ),
            )
            .child(
                div()
                    .px(px(MARGIN))
                    .pt(px(14.))
                    .flex()
                    .flex_wrap()
                    .gap_x(px(44.))
                    .gap_y(px(14.))
                    .child(fact("Last played", last))
                    .child(fact("Play time", time))
                    .child(fact("Executable", path)),
            )
            .child(
                div()
                    .m(px(MARGIN))
                    .mt(px(20.))
                    .p(px(8.))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(colors.line)
                    .bg(colors.panel)
                    .child(
                        press("open-chamber", format!("Open {name}"))
                            .h(px(32.))
                            .px(px(8.))
                            .gap(px(8.))
                            .rounded(px(6.))
                            .font_weight(FontWeight::BOLD)
                            .child(Icon::Chamber.draw(16., colors.muted))
                            .child(name)
                            .on_click(cx.listener({
                                let chamber = chamber.clone();
                                move |this, _, window, cx| {
                                    this.open(Place::Chamber(chamber.clone()), window, cx);
                                }
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(80.))
                            .truncate()
                            .text_size(px(12.5))
                            .text_color(colors.muted)
                            .child(self.facts(&chamber)),
                    )
                    .children(self.file_buttons("overview-files", &chamber, short, colors, cx))
                    .child(self.tools("overview-tools", &chamber, short, colors, cx))
                    .child(
                        compact(
                            "overview-settings",
                            "Chamber settings",
                            Icon::Settings,
                            short,
                            colors,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_settings(target.clone(), "General", cx);
                        })),
                    ),
            )
    }
}
