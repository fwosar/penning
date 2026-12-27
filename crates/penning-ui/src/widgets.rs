use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::*;

use crate::icons::Icon;
use crate::state::Penning;
use crate::theme::Colors;

pub fn press(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    plain(id, label).hover(|style| style.opacity(0.85))
}

/// Has no hover style, because that can only be set once.
pub fn plain(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .tab_index(0)
        .cursor_pointer()
        .flex()
        .flex_none()
        .items_center()
        .focus_visible(|style| {
            style.shadow(vec![BoxShadow {
                color: white(),
                offset: point(px(0.), px(0.)),
                blur_radius: px(0.),
                spread_radius: px(2.),
                inset: false,
            }])
        })
}

pub fn round(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    icon: Icon,
    color: Hsla,
) -> Stateful<Div> {
    let label = label.into();
    press(id, label.clone())
        .justify_center()
        .size(px(32.))
        .rounded(px(6.))
        .child(icon.draw(16., color))
        .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
}

pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    icon: Icon,
    colors: &Colors,
) -> Stateful<Div> {
    compact(id, label, icon, false, colors)
}

pub fn compact(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    icon: Icon,
    short: bool,
    colors: &Colors,
) -> Stateful<Div> {
    marked(id, label, icon, colors.text, short, colors)
}

pub fn marked(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    icon: Icon,
    mark: Hsla,
    short: bool,
    colors: &Colors,
) -> Stateful<Div> {
    if short {
        return round(id, label, icon, mark).bg(colors.button);
    }
    let label = label.into();
    press(id, label.clone())
        .gap(px(8.))
        .h(px(32.))
        .px(px(12.))
        .rounded(px(6.))
        .bg(colors.button)
        .text_color(colors.text)
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .child(icon.draw(15., mark))
        .child(label)
}

pub fn dot(id: impl Into<ElementId>, colors: &Colors) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Status)
        .aria_label("Running")
        .flex_none()
        .size(px(7.))
        .rounded_full()
        .bg(colors.running)
}

pub type Action = Box<dyn Fn(&mut Penning, &mut Window, &mut Context<Penning>)>;
pub type Entries = Vec<(SharedString, Action)>;

pub fn menu(
    id: SharedString,
    entries: Entries,
    width: f32,
    button: f32,
    colors: &Colors,
    cx: &mut Context<Penning>,
) -> impl IntoElement + use<> {
    below(list(id, entries, width, colors, cx), width, button)
}

pub fn below(open: impl IntoElement, width: f32, button: f32) -> impl IntoElement {
    div()
        .absolute()
        .right_0()
        .top(px(button + 8.))
        .w(px(width))
        .child(over(anchored(), open))
}

pub fn at(open: impl IntoElement, position: Point<Pixels>) -> impl IntoElement {
    over(anchored().position(position), open)
}

fn over(place: Anchored, open: impl IntoElement) -> impl IntoElement {
    deferred(place.snap_to_window_with_margin(px(8.)).child(open)).with_priority(2)
}

pub fn sheet(width: f32, colors: &Colors) -> Stateful<Div> {
    div()
        .id("menu")
        .occlude()
        .w(px(width))
        .max_h(px(480.))
        .overflow_y_scroll()
        .p(px(6.))
        .rounded(px(10.))
        .border_1()
        .border_color(colors.edge)
        .bg(colors.menu)
        .text_color(colors.text)
        .shadow_lg()
        .flex()
        .flex_col()
}

pub fn list(
    id: SharedString,
    entries: Entries,
    width: f32,
    colors: &Colors,
    cx: &mut Context<Penning>,
) -> Stateful<Div> {
    let colors = *colors;
    let entries: Vec<_> = entries
        .into_iter()
        .enumerate()
        .map(|(index, (label, action))| {
            plain((id.clone(), index), label.clone())
                .role(Role::MenuItem)
                .h(px(32.))
                .px(px(10.))
                .rounded(px(6.))
                .hover(|style| style.bg(colors.selected).text_color(colors.accent))
                .child(div().truncate().child(label))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.menu = None;
                    action(this, window, cx);
                    cx.notify();
                }))
        })
        .collect();
    sheet(width, &colors).role(Role::Menu).children(entries)
}
