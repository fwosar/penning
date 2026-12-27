use std::collections::BTreeSet;

use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use penning_core::winetricks::{Category, Verb, install, installed, verbs};

use crate::icons::Icon;
use crate::pages::entry;
use crate::settings::small;
use crate::state::Penning;
use crate::theme::Colors;

const CATEGORIES: [(&str, Category); 5] = [
    ("Components", Category::Components),
    ("Fonts", Category::Fonts),
    ("Settings", Category::Settings),
    ("Apps", Category::Apps),
    ("Benchmarks", Category::Benchmarks),
];

pub struct Winetricks {
    chamber: String,
    proton: String,
    verbs: Vec<Verb>,
    installed: BTreeSet<String>,
    category: Category,
    search: Entity<InputState>,
    _subscription: Subscription,
}

impl Penning {
    fn open_winetricks(
        &mut self,
        chamber: &str,
        proton: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let read = verbs(&self.paths, proton)
            .and_then(|verbs| Ok((verbs, installed(&self.paths, chamber)?)));
        let (verbs, installed) = read.unwrap_or_else(|error| {
            self.fail(error, cx);
            Default::default()
        });
        let search = cx.new(|cx| InputState::new(window, cx));
        let subscription = cx.observe(&search, |_, _, cx| cx.notify());
        self.winetricks = Some(Winetricks {
            chamber: chamber.into(),
            proton: proton.into(),
            verbs,
            installed,
            category: Category::Components,
            search,
            _subscription: subscription,
        });
    }

    fn install(&mut self, chamber: String, verb: Verb, cx: &mut Context<Self>) {
        let Some(config) = self.chamber(&chamber).map(|c| c.config.clone()) else {
            return;
        };
        if self.is_installing(&chamber) {
            return;
        }
        self.message = None;
        self.installing.insert(chamber.clone(), verb.name.clone());
        cx.notify();
        let paths = self.paths.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn({
                    let chamber = chamber.clone();
                    async move { install(&paths, &chamber, &config, &verb) }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.installing.remove(&chamber);
                if let Err(error) = result {
                    this.fail(error, cx);
                }
                this.read_installed(&chamber);
                cx.notify();
            });
        })
        .detach();
    }

    /// No matter who started it.
    fn is_installing(&self, chamber: &str) -> bool {
        self.installing.contains_key(chamber)
            || self
                .chamber(chamber)
                .is_some_and(|chamber| chamber.running.winetricks)
    }

    pub fn read_installed(&mut self, chamber: &str) {
        if let Some(open) = &mut self.winetricks
            && open.chamber == chamber
            && let Ok(installed) = installed(&self.paths, chamber)
        {
            open.installed = installed;
        }
    }

    pub fn winetricks_page(
        &mut self,
        chamber: &str,
        colors: &Colors,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let proton = self
            .chamber(chamber)
            .map(|chamber| chamber.config.proton.clone())
            .unwrap_or_default();
        let current = self.winetricks.as_ref();
        if current.is_none_or(|open| open.chamber != chamber || open.proton != proton) {
            self.open_winetricks(chamber, &proton, window, cx);
        }
        let open = self.winetricks.as_ref().expect("it was just made");
        let search = open.search.read(cx).value().trim().to_lowercase();
        let busy = self.is_installing(chamber);
        let installing = self.installing.get(chamber);
        let rows: Vec<_> = open
            .verbs
            .iter()
            // A search covers all categories.
            .filter(|verb| match search.as_str() {
                "" => verb.category == open.category,
                search => {
                    verb.name.to_lowercase().contains(search)
                        || verb.title.to_lowercase().contains(search)
                }
            })
            .map(|verb| {
                // Settings can be applied again, for example after a different
                // one.
                let done =
                    verb.category != Category::Settings && open.installed.contains(&verb.name);
                let now = installing == Some(&verb.name);
                verb_row(chamber, verb, done, now, busy, colors, cx)
            })
            .collect();
        let category = search.is_empty().then_some(open.category);
        div()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .mb(px(14.))
                    .children(CATEGORIES.map(|(name, other)| {
                        entry(name, name, category == Some(other), colors)
                            .child(name)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if let Some(open) = &mut this.winetricks {
                                    open.category = other;
                                    open.search.update(cx, |search, cx| {
                                        search.set_value("", window, cx);
                                    });
                                }
                                cx.notify();
                            }))
                    })),
            )
            .child(
                div()
                    .h(px(36.))
                    .pl(px(10.))
                    .mb(px(8.))
                    .flex()
                    .items_center()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(colors.edge)
                    .bg(colors.field)
                    .child(Icon::Search.draw(15., colors.muted))
                    .child(
                        Input::new(&open.search)
                            .appearance(false)
                            .aria_label("Search"),
                    ),
            )
            .children(rows)
    }
}

fn verb_row(
    chamber: &str,
    verb: &Verb,
    done: bool,
    now: bool,
    busy: bool,
    colors: &Colors,
    cx: &mut Context<Penning>,
) -> impl IntoElement + use<> {
    let end = if now {
        div()
            .flex_none()
            .text_color(colors.accent)
            .child("Installing…")
            .into_any_element()
    } else if done {
        div()
            .id(SharedString::from(format!("installed-{}", verb.name)))
            .role(Role::Status)
            .aria_label("Installed")
            .flex_none()
            .w(px(44.))
            .flex()
            .justify_center()
            .child(Icon::Check.draw(16., colors.accent))
            .into_any_element()
    } else {
        let (chamber, verb) = (chamber.to_string(), verb.clone());
        let id = SharedString::from(format!("install-{}", verb.name));
        small(id, "Install", Icon::Download, colors.text)
            .bg(colors.button)
            .when(busy, |button| button.opacity(0.4))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.install(chamber.clone(), verb.clone(), cx);
            }))
            .into_any_element()
    };
    div()
        .flex()
        .items_center()
        .gap(px(14.))
        .h(px(50.))
        .border_b_1()
        .border_color(colors.line)
        .child(
            div()
                .flex_none()
                .w(px(150.))
                .truncate()
                .child(verb.name.clone()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(colors.muted)
                .child(verb.title.clone()),
        )
        .child(end)
}
