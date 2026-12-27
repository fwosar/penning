use std::sync::{Arc, LazyLock};

use gpui_kit::component::TitleBar;
use gpui_kit::component::input::Input;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::icons::Icon;
use crate::state::{Order, Penning, Place};
use crate::theme::Colors;
use crate::widgets::{Entries, dot, menu, plain, press, round};

pub const HEIGHT: f32 = 50.;
const LABELS_FROM: f32 = 980.;
const GAP: f32 = 4.;
const MIN_DRAG_WIDTH: f32 = 28.;
const TEXT_SIZE: f32 = 14.;
const CHAMBERS_WIDTH: f32 = 110.;
const CHAMBERS_ICON_WIDTH: f32 = 55.;

static LOGO: LazyLock<Arc<Image>> = LazyLock::new(|| {
    let file =
        include_bytes!("../../../data/icons/hicolor/24x24/apps/io.github.fwosar.Penning.svg");
    Arc::new(Image::from_bytes(ImageFormat::Svg, file.to_vec()))
});

fn text_width(text: &str, window: &Window) -> f32 {
    let mut font = font("Figtree");
    font.weight = FontWeight::MEDIUM;
    let run = TextRun {
        len: text.len(),
        font,
        color: black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line =
        window
            .text_system()
            .shape_line(text.to_string().into(), px(TEXT_SIZE), &[run], None);
    f32::from(line.width)
}

fn tab(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    icon: Icon,
    current: bool,
    colors: &Colors,
) -> Stateful<Div> {
    let color = if current { colors.accent } else { colors.muted };
    press(id, label)
        .aria_selected(current)
        .gap(px(8.))
        .h(px(32.))
        .px(px(10.))
        .rounded(px(6.))
        .when(current, |tab| tab.bg(colors.selected))
        .text_color(color)
        .font_weight(FontWeight::MEDIUM)
        .child(icon.draw(15., color))
}

impl Penning {
    pub fn title_bar(
        &self,
        width: f32,
        colors: &Colors,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let roomy = width >= LABELS_FROM;
        let buttons = window_buttons(window, cx);
        // The chambers come last, because it depends on how much space the rest
        // needs.
        let place = |label: &str| match roomy {
            true => 43. + text_width(label, window),
            false => 35.,
        };
        let search = (width * 0.18).clamp(110., 260.);
        let sort = if roomy {
            60. + text_width(self.order.label(), window)
        } else {
            35.
        };
        #[allow(clippy::cast_precision_loss)]
        let controls = buttons.len() as f32 * 34. + 12.;
        let taken = 14. + 38. + place("Favourites") + place("Running") + 14. + 36.;
        let taken = taken + MIN_DRAG_WIDTH + sort + search + 36. + controls + 12. + 8. * GAP;

        // A tiling desktop can make the window smaller than it wants to be. The
        // window buttons still have to be visible then.
        let cramped = width - taken < CHAMBERS_ICON_WIDTH;
        let left = div()
            .flex()
            .when(cramped, |left| left.min_w_0().overflow_hidden())
            .when(!cramped, |left| left.flex_none())
            .items_center()
            .gap(px(GAP))
            // Otherwise the bar below would get the click and move the window.
            .occlude()
            .child(self.place_tab(
                "favourites",
                Icon::Favourites,
                Place::Favourites,
                roomy,
                colors,
                cx,
            ))
            .child(self.place_tab("live", Icon::Running, Place::Running, roomy, colors, cx))
            .child(div().w(px(1.)).h(px(20.)).mx(px(4.)).bg(colors.line))
            .child(self.chamber_tabs(width - taken, colors, window, cx))
            .child(self.new_chamber_button(colors, cx));
        let right = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(GAP))
            .occlude()
            .child(self.sort_button(roomy, colors, cx))
            .child(
                div()
                    .w(px(search))
                    .h(px(32.))
                    .pl(px(10.))
                    .flex()
                    .items_center()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(colors.edge)
                    .bg(colors.field)
                    .child(Icon::Search.draw(14., colors.muted))
                    .child(
                        Input::new(&self.search)
                            .appearance(false)
                            .aria_label("Search"),
                    ),
            )
            .child(self.bell(colors, cx))
            .child(div().w(px(1.)).h(px(20.)).mx(px(4.)).bg(colors.line))
            .children(
                buttons
                    .into_iter()
                    .map(|button| window_button(button, window, colors)),
            );
        TitleBar::new()
            .window_controls(false)
            .h(px(HEIGHT))
            .pl(px(14.))
            .bg(colors.bar)
            .border_color(colors.line)
            .child(
                // The wrapper the title bar adds wouldn't shrink.
                div()
                    .flex_none()
                    .w(px(width - 14.))
                    .h_full()
                    .pr(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(GAP))
                    .text_size(px(TEXT_SIZE))
                    .child(img(LOGO.clone()).flex_none().size(px(24.)).mr(px(10.)))
                    .child(left)
                    .child(div().flex_1().min_w(px(MIN_DRAG_WIDTH)))
                    .child(right),
            )
    }

    fn place_tab(
        &self,
        id: &'static str,
        icon: Icon,
        place: Place,
        roomy: bool,
        colors: &Colors,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let label = match place {
            Place::Running => "Running",
            _ => "Favourites",
        };
        tab(id, label, icon, self.place == place, colors)
            .when(roomy, |tab| tab.child(label))
            .when(!roomy, |tab| {
                tab.tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open(place.clone(), window, cx);
            }))
    }

    fn chamber_tabs(
        &self,
        room: f32,
        colors: &Colors,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let is_current = |name: &str| matches!(&self.place, Place::Chamber(c) if c == name);
        let needed: f32 = self
            .chambers
            .iter()
            .map(|chamber| {
                let dot = if chamber.is_running { 15. } else { 0. };
                43. + text_width(chamber.title(), window) + dot + GAP
            })
            .sum();
        if needed <= room {
            let tabs = self.chambers.iter().enumerate().map(|(index, chamber)| {
                let (name, title) = (chamber.name.clone(), chamber.title().to_string());
                let current = is_current(&name);
                tab(
                    ("chamber", index),
                    title.clone(),
                    Icon::Chamber,
                    current,
                    colors,
                )
                .child(title)
                .children(chamber.is_running.then(|| dot(("running", index), colors)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open(Place::Chamber(name.clone()), window, cx);
                }))
            });
            return div().flex().gap(px(GAP)).children(tabs).into_any_element();
        }
        let shown = match &self.place {
            Place::Chamber(name) => self.title(name),
            _ => "Chambers".into(),
        };
        let current = matches!(self.place, Place::Chamber(_));
        let open = self.menu.as_deref() == Some("chambers");
        let list = open.then(|| {
            let entries: Entries = self
                .chambers
                .iter()
                .map(|chamber| {
                    let name = chamber.name.clone();
                    let label = match chamber.is_running {
                        true => format!("{} · Running", chamber.title()).into(),
                        false => chamber.title().to_string().into(),
                    };
                    let open: crate::widgets::Action = Box::new(move |this, window, cx| {
                        this.open(Place::Chamber(name.clone()), window, cx);
                    });
                    (label, open)
                })
                .collect();
            menu("chambers-entry".into(), entries, 200., 32., colors, cx)
        });
        let running = self.chambers.iter().any(|chamber| chamber.is_running);
        let color = if current { colors.accent } else { colors.muted };
        div()
            .relative()
            .child(
                tab("chambers", "Chambers", Icon::Chamber, current, colors)
                    .aria_expanded(open)
                    .when(room >= CHAMBERS_WIDTH, |tab| {
                        tab.max_w(px(room))
                            .child(div().min_w_0().truncate().child(shown))
                    })
                    .children(running.then(|| dot("any-running", colors)))
                    .child(Icon::Down.draw(12., color))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.menu = Some("chambers".into());
                        cx.notify();
                    })),
            )
            .children(list)
            .into_any_element()
    }

    fn new_chamber_button(&self, colors: &Colors, cx: &mut Context<Self>) -> AnyElement {
        match &self.new_chamber {
            Some(input) => div()
                .w(px(140.))
                .h(px(32.))
                .flex()
                .items_center()
                .rounded(px(6.))
                .border_1()
                .border_color(colors.accent)
                .bg(colors.field)
                .child(Input::new(input).appearance(false).aria_label("Name"))
                .into_any_element(),
            None => round("new-chamber", "New chamber", Icon::Plus, colors.muted)
                .on_click(cx.listener(|this, _, window, cx| this.name_chamber(window, cx)))
                .into_any_element(),
        }
    }

    fn sort_button(
        &self,
        roomy: bool,
        colors: &Colors,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let open = self.menu.as_deref() == Some("sort");
        let list = open.then(|| {
            let entries: Entries = Order::ALL
                .iter()
                .map(|&(label, order)| {
                    let choose: crate::widgets::Action =
                        Box::new(move |this, _, _| this.order = order);
                    (label.into(), choose)
                })
                .collect();
            menu("order".into(), entries, 150., 32., colors, cx)
        });
        let label = self.order.label();
        div()
            .relative()
            .child(
                tab("sort", "Sort by", Icon::Sort, false, colors)
                    .role(Role::ComboBox)
                    .aria_value(label)
                    .aria_expanded(open)
                    .when(roomy, |button| {
                        button
                            .child(label)
                            .child(Icon::Down.draw(12., colors.muted))
                    })
                    .tooltip(|window, cx| Tooltip::new("Sort by").build(window, cx))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.menu = Some("sort".into());
                        cx.notify();
                    })),
            )
            .children(list)
    }

    fn bell(&self, colors: &Colors, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let open = self.menu.as_deref() == Some("notifications");
        let list = open.then(|| self.notifications(colors, cx));
        let label = if self.offers.is_empty() {
            "Notifications"
        } else {
            "New notifications"
        };
        div()
            .relative()
            .child(
                round("notifications", label, Icon::Bell, colors.muted)
                    .aria_expanded(open)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.menu = Some("notifications".into());
                        cx.notify();
                    }))
                    .children((!self.offers.is_empty()).then(|| {
                        div()
                            .absolute()
                            .top(px(5.))
                            .right(px(5.))
                            .size(px(8.))
                            .rounded_full()
                            .bg(colors.accent)
                    })),
            )
            .children(list)
    }
}

/// The window buttons that the desktop wants and supports. It doesn't matter if
/// it claims to draw decorations itself: Hyprland and Sway do, and then draw no
/// buttons.
fn window_buttons(window: &Window, cx: &App) -> Vec<WindowButton> {
    let layout = cx
        .button_layout()
        .unwrap_or_else(WindowButtonLayout::linux_default);
    let supported = window.window_controls();
    layout
        .left
        .into_iter()
        .chain(layout.right)
        .flatten()
        .filter(|button| match button {
            WindowButton::Minimize => supported.minimize,
            WindowButton::Maximize => supported.maximize,
            WindowButton::Close => true,
        })
        .collect()
}

fn window_button(
    button: WindowButton,
    window: &Window,
    colors: &Colors,
) -> impl IntoElement + use<> {
    let (label, icon) = match button {
        WindowButton::Minimize => ("Minimize", Icon::Minimize),
        WindowButton::Maximize if window.is_maximized() => ("Restore", Icon::Restore),
        WindowButton::Maximize => ("Maximize", Icon::Maximize),
        WindowButton::Close => ("Close", Icon::Clear),
    };
    let hover = match button {
        WindowButton::Close => rgb(0xb3372f).into(),
        _ => colors.button,
    };
    // The name is the ID, because it's still the same button when the window is
    // maximized.
    plain(button.id(), label)
        .justify_center()
        .size(px(30.))
        .rounded_full()
        .child(icon.draw(16., colors.text))
        .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
        .hover(move |style| style.bg(hover))
        .on_click(move |_, window, _| match button {
            WindowButton::Minimize => window.minimize_window(),
            WindowButton::Maximize => window.zoom_window(),
            WindowButton::Close => window.remove_window(),
        })
}
