use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{window_corner_radii, window_paddings};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::ZonedDateTime;

use crate::icons::Icon;
use crate::pictures::{Drawn, Pictures};
use crate::state::{Key, Penning, Place, Target};
use crate::text;
use crate::theme::Colors;
use crate::titlebar;
use crate::widgets::{
    Action, Entries, at, button, compact, list, marked, menu, plain, press, round,
};

const PAGE_MARGIN: f32 = 14.;
const TILE_GAP: f32 = 8.;
const TILE_PADDING: f32 = 9.;
const TILE_WIDTH: f32 = 174.;
const CAPTION_HEIGHT: f32 = 50.;
/// Includes the buttons and the space above them.
const HEADER_HEIGHT: f32 = 46.;
const ICON_BUTTONS_BELOW: f32 = 800.;
const TRANSPORT_HEIGHTS: (f32, f32) = (96., 168.);

/// dxdiag is missing because Wine's has no window.
const TOOLS: &[(&str, &[&str])] = &[
    ("winecfg", &["winecfg"]),
    ("regedit", &["regedit"]),
    ("Task Manager", &["taskmgr"]),
    ("Control Panel", &["control"]),
    ("Uninstaller", &["uninstaller"]),
    ("Explorer", &["explorer"]),
    ("cmd", &["wineconsole", "cmd"]),
    ("Game controllers", &["control", "joy.cpl"]),
];

fn content_size(window: &Window) -> (f32, f32) {
    let view = window.viewport_size();
    let shadow = window_paddings(window);
    let frame = match window.window_decorations() {
        Decorations::Client { tiling } => {
            let line = |tiled: bool| if tiled { 0. } else { 1. };
            (
                line(tiling.left) + line(tiling.right),
                line(tiling.top) + line(tiling.bottom),
            )
        }
        Decorations::Server => (0., 0.),
    };
    (
        f32::from(view.width - shadow.left - shadow.right) - frame.0,
        f32::from(view.height - shadow.top - shadow.bottom) - frame.1,
    )
}

impl Render for Penning {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Something may have been removed or renamed outside of the window.
        if let Place::Chamber(name) = &self.place
            && self.chamber(name).is_none()
        {
            self.place = Place::Favourites;
        }
        let gone = self.settings.as_ref().is_some_and(|s| match &s.target {
            Target::Global => false,
            Target::Chamber(name) => self.chamber(name).is_none(),
            Target::Program(key) => self.program(key).is_none(),
        });
        if gone {
            self.settings = None;
            self.fields.clear();
        }

        let listed = self.listed(cx);
        let current = self.current(&listed);
        let (target, colors) = self.colors(current.as_ref(), window);
        self.color_components(&target, cx);
        let (width, height) = content_size(window);
        let height = height - titlebar::HEIGHT;
        let radii = window_corner_radii(window, cx);

        let title_bar = self.title_bar(width, &colors, window, cx);
        let short = width < ICON_BUTTONS_BELOW;
        let header = match self.place.clone() {
            Place::Favourites => self.global_header("Favourites", short, &colors, cx),
            Place::Running => self.global_header("Running", short, &colors, cx),
            Place::Chamber(name) => self.chamber_header(&name, short, &colors, cx),
        };
        let bar = (height * 0.16)
            .round()
            .clamp(TRANSPORT_HEIGHTS.0, TRANSPORT_HEIGHTS.1);
        let shelf = self.shelf(listed, current.as_ref(), width, &colors, cx);
        let transport = current
            .as_ref()
            .map(|key| self.transport(key, (width, bar), radii, &colors, cx));
        let details = self
            .settings
            .is_some()
            .then(|| self.details((width, height), radii, &colors, window, cx));
        let context = self.context_menu(&colors, cx);
        div()
            .key_context("Penning")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::leave))
            .on_action(cx.listener(Self::find))
            .on_action(cx.listener(Self::play))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .rounded_tl(radii.top_left)
            .rounded_tr(radii.top_right)
            .rounded_bl(radii.bottom_left)
            .rounded_br(radii.bottom_right)
            .bg(colors.background)
            .text_color(colors.text)
            .font_family("Figtree")
            .text_size(px(14.))
            .child(title_bar)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(header)
                    .child(shelf)
                    .children(transport)
                    .children(details)
                    .children(self.question(radii, &colors, cx)),
            )
            .children(context)
            .children(self.menu.is_some().then(|| {
                // Catches the click that closes the menu.
                let close = |this: &mut Self, cx: &mut Context<Self>| {
                    this.menu = None;
                    cx.notify();
                };
                deferred(
                    div()
                        .id("outside")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, _, _, cx| close(this, cx)),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| close(this, cx))),
                )
                .with_priority(1)
            }))
            .children(self.notice(&colors, cx).map(|notice| {
                deferred(
                    div()
                        .absolute()
                        .bottom(px(bar + 16.))
                        .left(px(PAGE_MARGIN))
                        .right(px(PAGE_MARGIN))
                        .flex()
                        .justify_center()
                        .child(notice),
                )
                .with_priority(3)
            }))
    }
}

pub fn entry(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    current: bool,
    colors: &Colors,
) -> Stateful<Div> {
    press(id, label)
        .aria_selected(current)
        .h(px(34.))
        .px(px(11.))
        .rounded(px(6.))
        .text_color(if current { colors.accent } else { colors.muted })
        .when(current, |entry| entry.bg(colors.selected))
        .font_weight(FontWeight::MEDIUM)
}

impl Penning {
    pub fn facts(&self, chamber: &str) -> String {
        let Some(chamber) = self.chamber(chamber) else {
            return String::new();
        };
        let config = &chamber.config;
        let mut facts = vec![chamber.proton.as_str()];
        if config.gamescope.enabled {
            facts.push("Gamescope");
        } else {
            facts.push(match config.display {
                penning_core::config::Display::Wayland => "Wayland",
                penning_core::config::Display::X11 => "X11",
            });
        }
        if !config.network {
            facts.push("No network");
        }
        facts.join(" · ")
    }

    fn header(
        &self,
        title: impl Into<SharedString>,
        short: bool,
        colors: &Colors,
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .flex_none()
            .h(px(HEADER_HEIGHT))
            .px(px(PAGE_MARGIN + TILE_PADDING))
            .pt(px(14.))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(21.))
                    .font_weight(FontWeight::BOLD)
                    .child(title.into()),
            )
            .children(self.stop_all(short, colors, cx))
    }

    fn global_header(
        &self,
        title: &'static str,
        short: bool,
        colors: &Colors,
        cx: &mut Context<Self>,
    ) -> Div {
        self.header(title, short, colors, cx).child(
            compact("global-settings", "Settings", Icon::Settings, short, colors).on_click(
                cx.listener(|this, _, _, cx| this.open_settings(Target::Global, "Proton", cx)),
            ),
        )
    }

    fn chamber_header(
        &self,
        name: &str,
        short: bool,
        colors: &Colors,
        cx: &mut Context<Self>,
    ) -> Div {
        let chamber = self.chamber(name).expect("checked before");
        let target = Target::Chamber(name.into());
        let row = self
            .header(chamber.title().to_string(), short, colors, cx)
            .children(self.file_buttons("files", name, short, colors, cx))
            .child(self.tools("tools", name, short, colors, cx))
            .child(
                compact(
                    "chamber-settings",
                    "Settings",
                    Icon::Settings,
                    short,
                    colors,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open_settings(target.clone(), "General", cx);
                })),
            );
        let error = chamber.error.clone().map(|error| {
            div()
                .px(px(PAGE_MARGIN + TILE_PADDING))
                .pt(px(10.))
                .text_color(colors.accent)
                .child(error)
        });
        div().flex_none().child(row).children(error)
    }

    fn stop_all(
        &self,
        short: bool,
        colors: &Colors,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let running = match &self.place {
            Place::Favourites => self
                .programs()
                .any(|(key, program)| program.favourite && self.is_running(&key)),
            Place::Running => self.chambers.iter().any(|chamber| chamber.is_running),
            Place::Chamber(name) => self.chamber(name)?.is_running,
        };
        running.then(|| {
            marked(
                "stop-all",
                "Stop all",
                Icon::Stop,
                colors.danger,
                short,
                colors,
            )
            .on_click(cx.listener(|this, _, _, cx| this.stop_all_shown(cx)))
        })
    }

    /// `id` tells multiple copies apart.
    pub fn file_buttons(
        &self,
        id: &'static str,
        chamber: &str,
        short: bool,
        colors: &Colors,
        cx: &mut Context<Self>,
    ) -> [Stateful<Div>; 2] {
        let show = |index: usize, label: &'static str, icon| {
            compact((id, index), label, icon, short, colors)
        };
        let (run, open) = (chamber.to_string(), chamber.to_string());
        [
            show(0, "Run file", Icon::Play)
                .on_click(cx.listener(move |this, _, _, cx| this.run_file(run.clone(), cx))),
            show(1, "Browse", Icon::Folder)
                .on_click(cx.listener(move |this, _, _, cx| this.open_drive(&open, cx))),
        ]
    }

    /// `id` tells multiple copies apart.
    pub fn tools(
        &self,
        id: &'static str,
        chamber: &str,
        short: bool,
        colors: &Colors,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let open = self.menu.as_deref() == Some(id);
        let list = open.then(|| {
            let entries = tool_entries(chamber);
            menu("tools-entry".into(), entries, 190., 32., colors, cx)
        });
        div()
            .relative()
            .flex_none()
            .child(
                compact(id, "Tools", Icon::Tools, short, colors)
                    .aria_expanded(open)
                    .when(!short, |tools| {
                        tools.child(Icon::Down.draw(12., colors.muted))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.menu = Some(id.into());
                        cx.notify();
                    })),
            )
            .children(list)
    }

    fn shelf(
        &mut self,
        listed: Vec<Key>,
        current: Option<&Key>,
        width: f32,
        colors: &Colors,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let room = width - 2. * PAGE_MARGIN;
        let columns = ((room + TILE_GAP) / (TILE_WIDTH + TILE_GAP))
            .floor()
            .max(1.);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        {
            self.columns = columns as usize;
        }
        let searching = !self.search.read(cx).value().trim().is_empty();
        let chamber = match &self.place {
            Place::Chamber(name) if !searching => Some(name.clone()),
            _ => None,
        };
        let nothing =
            (listed.is_empty() && chamber.is_none()).then(|| self.nothing(searching, colors, cx));
        let in_chamber = matches!(self.place, Place::Chamber(_));
        let tiles: Vec<_> = listed
            .into_iter()
            .enumerate()
            .map(|(index, key)| {
                let selected = Some(&key) == current;
                self.tile(index, key, selected, in_chamber, TILE_WIDTH, cx)
                    .into_any_element()
            })
            .collect();
        let add = chamber.map(|chamber| self.add_tile(chamber, TILE_WIDTH, colors, cx));
        div()
            .id("shelf")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .track_scroll(&self.shelf)
            .flex()
            .flex_wrap()
            .content_start()
            .gap(px(TILE_GAP))
            .p(px(PAGE_MARGIN))
            .children(tiles)
            .children(add)
            .children(nothing)
            .vertical_scrollbar(&self.shelf)
    }

    fn nothing(
        &self,
        searching: bool,
        colors: &Colors,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let no_chambers = self.chambers.is_empty();
        let text = match self.place {
            _ if searching => "Nothing found",
            Place::Running => "No programs running",
            _ => "No favourites yet",
        };
        div()
            .w_full()
            .pt(px(48.))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(14.))
            .text_color(colors.muted)
            .child(text)
            .when(no_chambers, |nothing| {
                nothing.child(
                    button("first-chamber", "New chamber", Icon::Plus, colors)
                        .on_click(cx.listener(|this, _, window, cx| this.name_chamber(window, cx))),
                )
            })
    }

    fn add_tile(
        &self,
        chamber: String,
        tile: f32,
        colors: &Colors,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let cover = tile - 2. * TILE_PADDING;
        let found = self.found_menu(&chamber, tile, colors, cx);
        let any = self.chamber(&chamber).is_some_and(|c| !c.found.is_empty());
        div()
            .relative()
            .flex_none()
            .w(px(tile))
            .p(px(TILE_PADDING))
            .child(
                press("add-program", "Add program")
                    .flex_col()
                    .items_start()
                    .text_color(colors.muted)
                    .child(
                        div()
                            .w(px(cover))
                            .h(px((cover * 1.5).round()))
                            .rounded(px(6.))
                            .border_1()
                            .border_dashed()
                            .border_color(colors.edge)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(Icon::Plus.draw(26., colors.muted)),
                    )
                    .child(
                        div()
                            .pt(px(8.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Add program"),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if any {
                            this.menu = Some("add".into());
                            cx.notify();
                        } else {
                            this.add_program(chamber.clone(), cx);
                        }
                    })),
            )
            .children(found)
    }

    fn found_menu(
        &self,
        chamber: &str,
        tile: f32,
        colors: &Colors,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        if self.menu.as_deref() != Some("add") {
            return None;
        }
        let mut entries: Entries = Vec::new();
        for program in &self.chamber(chamber)?.found {
            let (chamber, program) = (chamber.to_string(), program.clone());
            entries.push((
                program.name.clone().into(),
                Box::new(move |this, _, cx| this.add_found(&chamber, program.clone(), cx)),
            ));
        }
        let chamber = chamber.to_string();
        entries.push((
            "Choose file".into(),
            Box::new(move |this, _, cx| this.add_program(chamber.clone(), cx)),
        ));
        let width = tile.max(220.);
        Some(menu("add-entry".into(), entries, width, 60., colors, cx))
    }

    fn tile(
        &self,
        index: usize,
        key: Key,
        selected: bool,
        in_chamber: bool,
        width: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let pictures = self.pictures.get(&key);
        let colors = pictures.map(|p| p.colors).unwrap_or_default();
        let running = self.is_running(&key);
        let starting = self.starting.contains(&key);
        let inner = width - 2. * TILE_PADDING;
        let height = (inner * 1.5).round();
        let time = self
            .played(&key)
            .map(|played| text::duration(played.seconds));
        let facts = match (in_chamber, time) {
            (true, time) => time.unwrap_or_default(),
            (false, Some(time)) => format!("{} · {time}", self.title(&key.chamber)),
            (false, None) => self.title(&key.chamber),
        };
        let group = SharedString::from(format!("tile-{index}"));
        let badge = running.then(|| {
            div()
                .absolute()
                .left(px(8.))
                .top(px(8.))
                .h(px(23.))
                .px(px(8.))
                .flex()
                .items_center()
                .gap(px(6.))
                .rounded(px(4.))
                .bg(colors.bar.opacity(0.9))
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(colors.running)
                .child(div().size(px(6.)).rounded_full().bg(colors.running))
                .child("Running")
        });
        let (icon, verb, ground, color) = if running {
            (Icon::Stop, "Stop", colors.edge, colors.text)
        } else {
            (Icon::Play, "Play", colors.accent, colors.on_accent)
        };
        let play = press(("play-tile", index), format!("{verb} {}", key.name))
            // Otherwise the tile below would be clicked as well.
            .occlude()
            .absolute()
            .right(px(TILE_PADDING + 9.))
            .top(px(TILE_PADDING + height - 51.))
            .justify_center()
            .size(px(42.))
            .rounded_full()
            .bg(ground)
            .shadow_md()
            .when(!running && !starting, |button| {
                button
                    .opacity(0.)
                    .group_hover(group.clone(), |style| style.opacity(1.))
                    .focus(|style| style.opacity(1.))
            })
            .when(starting, |button| button.opacity(0.6))
            .child(icon.draw(17., color))
            .on_click({
                let key = key.clone();
                cx.listener(move |this, _, _, cx| this.toggle(key.clone(), cx))
            });
        div()
            .group(group)
            .relative()
            .flex_none()
            .w(px(width))
            .rounded(px(9.))
            .when(selected, |tile| tile.bg(colors.selected))
            .child(
                plain(("tile", index), key.name.clone())
                    .aria_selected(selected)
                    .flex_col()
                    .items_start()
                    .w_full()
                    .p(px(TILE_PADDING))
                    .rounded(px(9.))
                    .child(
                        div()
                            .relative()
                            .w(px(inner))
                            .h(px(height))
                            .child(cover(pictures, &key, inner, &colors))
                            .children(badge),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(CAPTION_HEIGHT - TILE_PADDING))
                            .pt(px(8.))
                            .child(
                                div()
                                    .truncate()
                                    .line_height(px(18.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(key.name.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .line_height(px(17.))
                                    .text_size(px(12.))
                                    .text_color(colors.muted)
                                    .child(facts),
                            ),
                    )
                    .on_click(cx.listener({
                        let key = key.clone();
                        move |this, event: &ClickEvent, window, cx| {
                            this.select(key.clone(), window, cx);
                            if event.click_count() == 2 {
                                this.start(key.clone(), cx);
                            }
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener({
                            let key = key.clone();
                            move |this, event: &MouseDownEvent, window, cx| {
                                this.select(key.clone(), window, cx);
                                this.context = Some((key.clone(), event.position));
                                this.menu = Some("program".into());
                            }
                        }),
                    ),
            )
            .children(selected.then(|| {
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(9.))
                    .border_2()
                    .border_color(colors.accent)
            }))
            .child(play)
    }

    fn context_menu(&self, colors: &Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (key, position) = self.context.clone()?;
        let chamber = key.chamber.clone();
        let entries = match self.menu.as_deref()? {
            "program" => self.program_entries(&key)?,
            "program-tools" => file_entries(&chamber)
                .into_iter()
                .chain(tool_entries(&chamber))
                .collect(),
            _ => return None,
        };
        let id = SharedString::from("program-entry");
        let list = list(id, entries, 220., colors, cx);
        Some(at(list, position).into_any_element())
    }

    fn program_entries(&self, key: &Key) -> Option<Entries> {
        let favourite = self.program(key)?.favourite;
        let program = |action: fn(&mut Self, Key, &mut Context<Self>)| -> Action {
            let key = key.clone();
            Box::new(move |this, _, cx| action(this, key.clone(), cx))
        };
        let chamber = |action: fn(&mut Self, String, &mut Window, &mut Context<Self>)| -> Action {
            let name = key.chamber.clone();
            Box::new(move |this, window, cx| action(this, name.clone(), window, cx))
        };
        let play = if self.is_running(key) { "Stop" } else { "Play" };
        let change_favourite = if favourite {
            "Remove from favourites"
        } else {
            "Add to favourites"
        };
        let name = self.title(&key.chamber);
        Some(vec![
            (play.into(), program(Self::toggle)),
            (
                "Details".into(),
                program(|this, key, cx| this.open_settings(Target::Program(key), "Overview", cx)),
            ),
            (
                "Program settings".into(),
                program(|this, key, cx| this.open_settings(Target::Program(key), "General", cx)),
            ),
            (
                change_favourite.into(),
                program(|this, key, cx| this.change_favourite(&key, cx)),
            ),
            (
                "Open folder".into(),
                program(|this, key, cx| this.open_program_folder(&key, cx)),
            ),
            (
                format!("Open {name}").into(),
                chamber(|this, name, window, cx| this.open(Place::Chamber(name), window, cx)),
            ),
            (
                format!("{name} tools").into(),
                chamber(|this, _, _, _| this.menu = Some("program-tools".into())),
            ),
            (
                format!("{name} settings").into(),
                chamber(|this, name, _, cx| {
                    this.open_settings(Target::Chamber(name), "General", cx);
                }),
            ),
        ])
    }

    fn change_favourite(&mut self, key: &Key, cx: &mut Context<Self>) {
        let change = |config: &mut penning_core::config::Config| {
            let program = config.program_mut(&key.name)?;
            program.favourite = !program.favourite;
            Ok(())
        };
        self.edit(&key.chamber, change, cx);
    }

    pub fn play_button(
        &self,
        id: &'static str,
        key: &Key,
        colors: &Colors,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (icon, label, ground, color) = if self.is_running(key) {
            // Never use the accent here, it could be red.
            (Icon::Stop, "Stop", colors.edge, colors.text)
        } else {
            (Icon::Play, "Play", colors.accent, colors.on_accent)
        };
        let key = key.clone();
        press(id, label)
            .justify_center()
            .gap(px(8.))
            .w(px(124.))
            .h(px(42.))
            .rounded(px(6.))
            .bg(ground)
            .text_color(color)
            .text_size(px(15.))
            .font_weight(FontWeight::BOLD)
            .when(self.starting.contains(&key), |button| button.opacity(0.6))
            .child(icon.draw(16., color))
            .child(label)
            .on_click(cx.listener(move |this, _, _, cx| this.toggle(key.clone(), cx)))
    }

    fn transport(
        &self,
        key: &Key,
        (width, height): (f32, f32),
        radii: Corners<Pixels>,
        colors: &Colors,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let pictures = self.pictures.get(key);
        let picture = pictures.and_then(|p| p.banner.as_ref().or(p.cover.as_ref()));
        let banner = picture.map(|picture| {
            // Show the whole banner if there's room, and part of the cover.
            let art = (height * picture.aspect_ratio.max(1.8)).min(width * 0.42);
            div()
                .relative()
                .flex_none()
                .w(px(art))
                .h_full()
                .child(
                    img(picture.image.clone())
                        .size_full()
                        .rounded_bl(radii.bottom_left)
                        .object_fit(ObjectFit::Cover),
                )
                .child(div().absolute().inset_0().bg(linear_gradient(
                    90.,
                    linear_color_stop(colors.panel.opacity(0.), 0.6),
                    linear_color_stop(colors.panel, 1.),
                )))
        });
        let has_banner = banner.is_some();
        let played = self.played(key);
        let last = match &played {
            Some(played) => text::day(played.last, &ZonedDateTime::now()),
            None => "Never played".into(),
        };
        let mut facts = Vec::new();
        if !self.is_running(key) {
            facts.push(last);
        }
        facts.extend(played.map(|played| text::duration(played.seconds)));
        facts.push(self.title(&key.chamber));
        let running = self.is_running(key).then(|| {
            div()
                .flex_none()
                .text_color(colors.running)
                .child("Running ·")
        });
        let (overview, settings, starred) = (key.clone(), key.clone(), key.clone());
        let (star, label, star_color) = if self.program(key).is_some_and(|p| p.favourite) {
            (Icon::Favourite, "Remove from favourites", colors.accent)
        } else {
            (Icon::Favourites, "Add to favourites", colors.text)
        };
        div()
            .flex_none()
            .h(px(height))
            .w_full()
            .pr(px(20.))
            .flex()
            .items_center()
            .gap(px(10.))
            .border_t_1()
            .border_color(colors.line)
            .rounded_bl(radii.bottom_left)
            .rounded_br(radii.bottom_right)
            .bg(colors.panel)
            .child(
                plain("details", format!("Details of {}", key.name))
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .hover(|style| style.text_color(colors.accent))
                    .children(banner)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .when(!has_banner, |names| {
                                names.pl(px(PAGE_MARGIN + TILE_PADDING))
                            })
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(22.))
                                    .line_height(px(30.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(key.name.clone()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap(px(4.))
                                    .text_size(px(13.))
                                    .text_color(colors.muted)
                                    .children(running)
                                    .child(div().min_w_0().truncate().child(facts.join(" · "))),
                            ),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_settings(Target::Program(overview.clone()), "Overview", cx);
                    })),
            )
            .child(
                round("favourite", label, star, star_color).on_click(
                    cx.listener(move |this, _, _, cx| this.change_favourite(&starred, cx)),
                ),
            )
            .child(
                round("settings", "Program settings", Icon::Settings, colors.text).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.open_settings(Target::Program(settings.clone()), "General", cx);
                    }),
                ),
            )
            .child(self.play_button("play", key, colors, cx))
    }
}

fn file_entries(chamber: &str) -> Entries {
    let (run, open) = (chamber.to_string(), chamber.to_string());
    vec![
        (
            "Run file".into(),
            Box::new(move |this, _, cx| this.run_file(run.clone(), cx)),
        ),
        (
            "Browse".into(),
            Box::new(move |this, _, cx| this.open_drive(&open, cx)),
        ),
    ]
}

fn tool_entries(chamber: &str) -> Entries {
    let name = chamber.to_string();
    let mut entries: Entries = vec![(
        "Winetricks".into(),
        Box::new({
            let name = name.clone();
            move |this, _, cx| {
                this.open_settings(Target::Chamber(name.clone()), "Winetricks", cx);
            }
        }),
    )];
    for (label, command) in TOOLS {
        let name = name.clone();
        entries.push((
            (*label).into(),
            Box::new(move |this, _, cx| {
                let command = command.iter().map(Into::into).collect();
                this.run(name.clone(), command, cx);
            }),
        ));
    }
    entries
}

fn cover(pictures: Option<&Pictures>, key: &Key, width: f32, colors: &Colors) -> AnyElement {
    match pictures.and_then(|p| p.cover.as_ref()) {
        Some(cover) => img(cover.image.clone())
            .size_full()
            .rounded(px(6.))
            .object_fit(ObjectFit::Cover)
            .into_any_element(),
        None => div()
            .size_full()
            .rounded(px(6.))
            .bg(linear_gradient(
                155.,
                linear_color_stop(colors.switch_off, 0.),
                linear_color_stop(colors.button, 1.),
            ))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(64.))
            .font_weight(FontWeight::BOLD)
            .child(match pictures.and_then(|p| p.icon.as_ref()) {
                Some(icon) => {
                    // Small icons would get blurry.
                    let pixels = f32::from(icon.image.size(0).width.0 as u16);
                    let size = (width * 0.5).min(pixels.max(48.));
                    img(icon.image.clone())
                        .size(px(size))
                        .object_fit(ObjectFit::Contain)
                        .into_any_element()
                }
                None => {
                    let first = key.name.chars().next().unwrap_or(' ');
                    first.to_uppercase().to_string().into_any_element()
                }
            })
            .into_any_element(),
    }
}

pub fn banner(pictures: Option<&Pictures>, height: f32, width: f32, colors: &Colors) -> Div {
    let image = pictures.and_then(|p| p.banner.as_ref()).map(|picture| {
        // Faces are rarely in the middle, so cut off more at the bottom than at
        // the top.
        let full = width / picture.aspect_ratio;
        let above = ((full - height) * 0.25).max(0.);
        img(picture.image.clone())
            .absolute()
            .left_0()
            .top(px(-above))
            .w(px(width))
            .h(px(full.max(height)))
            .object_fit(ObjectFit::Cover)
    });
    div()
        .relative()
        .w_full()
        .h(px(height))
        .overflow_hidden()
        .bg(if image.is_some() {
            colors.background
        } else {
            colors.selected
        })
        .children(image)
        .child(div().absolute().inset_0().bg(linear_gradient(
            0.,
            linear_color_stop(colors.background, 0.02),
            linear_color_stop(colors.background.opacity(0.), 0.6),
        )))
}

pub fn title(name: &str, pictures: Option<&Pictures>, limit: (f32, f32), size: f32) -> Div {
    let title = div().flex_1().min_w_0();
    match pictures.and_then(|p| p.logo.as_ref()) {
        Some(Drawn {
            image,
            aspect_ratio,
        }) => {
            let width = limit.0.min(limit.1 * aspect_ratio);
            title.child(
                img(image.clone())
                    .w(px(width))
                    .h(px(width / aspect_ratio))
                    .max_w_full()
                    .object_fit(ObjectFit::Contain),
            )
        }
        None => title.child(
            div()
                .truncate()
                .text_size(px(size))
                .line_height(relative(1.2))
                .font_weight(FontWeight::BOLD)
                .child(name.to_string()),
        ),
    }
}
