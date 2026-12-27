use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;
use penning_core::config::LATEST;
use penning_core::proton::{self, Release};
use penning_core::steamgriddb::{Client, KEY_PAGE, has_key, set_key};
use penning_core::voices;

use crate::artwork::field;
use crate::icons::Icon;
use crate::settings::{Control, Row, variable_rows};
use crate::state::{Penning, Target};
use crate::theme::Colors;
use crate::widgets::press;

const VOICES: &str = "English voices";

#[derive(Default)]
pub struct Releases {
    known: Vec<Release>,
    is_loading: bool,
    has_failed: bool,
}

pub struct KeyField {
    input: Entity<InputState>,
    _save: Subscription,
}

impl KeyField {
    pub fn new(window: &mut Window, cx: &mut Context<Penning>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).masked(true));
        let save = cx.subscribe(&input, |this, input, event, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.save_key(&input, cx);
            }
        });
        Self { input, _save: save }
    }
}

impl Penning {
    pub fn look_for_releases(&mut self, cx: &mut Context<Self>) {
        let releases = &mut self.releases;
        let is_known = match &self.newer {
            Some(newer) => releases.known.contains(newer),
            None => !releases.known.is_empty(),
        };
        if releases.is_loading || is_known {
            return;
        }
        releases.is_loading = true;
        releases.has_failed = false;
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async { proton::releases() })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.releases.is_loading = false;
                match found {
                    Ok(found) => this.releases.known = found,
                    Err(_) => this.releases.has_failed = true,
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn global_rows(&self, category: &str) -> Vec<Row> {
        match category {
            "Environment" => variable_rows(&Target::Global, self.global.variables.clone()),
            "Text-to-speech" => vec![self.voice_row()],
            _ => self.version_rows(),
        }
    }

    /// All of Proton's voices use the same model.
    fn voice_row(&self) -> Row {
        let control = match &self.progress {
            Some((name, done)) if name == VOICES => {
                Control::Status(format!("{:.0} %", done * 100.).into())
            }
            _ if voices::are_installed(&self.paths) => Control::Button(
                Icon::Trash,
                "Remove",
                Box::new(|this, _, cx| this.in_background(cx, voices::remove)),
            ),
            // Only one download at a time.
            Some(_) => Control::Status("".into()),
            None => Control::Button(
                Icon::Download,
                "Install",
                Box::new(|this, _, cx| {
                    this.download(VOICES.into(), voices::install, |_, _| {}, cx);
                }),
            ),
        };
        Row::new(VOICES, control)
    }

    fn version_rows(&self) -> Vec<Row> {
        let installed = self.paths.proton_versions().unwrap_or_default();
        let newest = installed.last();
        let mut rows: Vec<_> = proton::versions(&installed, &self.releases.known)
            .into_iter()
            .map(|(version, release)| {
                let control = match (&self.progress, release) {
                    (Some((other, done)), _) if *other == version => {
                        Control::Status(format!("{:.0} %", done * 100.).into())
                    }
                    // Only one at a time.
                    (Some(_), Some(_)) => Control::Status("".into()),
                    (None, Some(release)) => Control::Button(
                        Icon::Download,
                        "Install",
                        Box::new(move |this, _, cx| this.install_proton(release.clone(), cx)),
                    ),
                    (_, None) => self.installed(&version, newest == Some(&version)),
                };
                Row::new(version, control)
            })
            .collect();
        if self.releases.is_loading {
            rows.push(Row::new(
                "Other versions",
                Control::Status("Loading".into()),
            ));
        } else if self.releases.has_failed {
            let retry = Control::Button(
                Icon::Reset,
                "Try again",
                Box::new(|this, _, cx| {
                    this.look_for_releases(cx);
                    cx.notify();
                }),
            );
            rows.push(Row::new("Other versions could not be loaded", retry));
        }
        rows
    }

    fn installed(&self, version: &str, is_newest: bool) -> Control {
        let users: Vec<_> = self
            .chambers
            .iter()
            .filter(|chamber| {
                let wanted = &chamber.config.proton;
                wanted == version || is_newest && wanted == LATEST
            })
            .map(|chamber| chamber.title())
            .collect();
        if !users.is_empty() {
            return Control::Status(format!("Used by {}", users.join(", ")).into());
        }
        if is_newest {
            // New chambers will use it.
            return Control::Status("Installed".into());
        }
        let version = version.to_string();
        Control::Button(
            Icon::Trash,
            "Remove",
            Box::new(move |this, _, cx| {
                let version = version.clone();
                this.in_background(cx, move |paths| proton::remove(paths, &version));
            }),
        )
    }

    pub fn save_key(&mut self, input: &Entity<InputState>, cx: &mut Context<Self>) {
        let key = input.read(cx).value().trim().to_string();
        self.set_key(&key, cx);
    }

    fn set_key(&mut self, key: &str, cx: &mut Context<Self>) {
        match set_key(&self.paths, key).and_then(|()| Client::new(&self.paths)) {
            Ok(client) => {
                self.use_key(client);
                self.key_field = None;
                self.message = None;
                cx.notify();
            }
            Err(error) => self.fail(error, cx),
        }
    }

    /// Once the key is saved, it's never shown again.
    pub fn key_page(
        &mut self,
        colors: &Colors,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        if self.key_field.is_none() && has_key(&self.paths) {
            let change = Control::Button(
                Icon::Key,
                "Change",
                Box::new(|this, window, cx| {
                    this.key_field = Some(KeyField::new(window, cx));
                    cx.notify();
                }),
            );
            let row = Row::new("SteamGridDB API key", change).with(
                Icon::Clear,
                "Remove key",
                Box::new(|this, _, cx| this.set_key("", cx)),
            );
            return self.row(row, colors, window, cx).into_any_element();
        }
        let key = self
            .key_field
            .get_or_insert_with(|| KeyField::new(window, cx));
        div()
            .pt(px(6.))
            .child(key_row(key, colors, cx))
            .into_any_element()
    }
}

pub fn key_row(
    key: &KeyField,
    colors: &Colors,
    cx: &mut Context<Penning>,
) -> impl IntoElement + use<> {
    let button = |id: &'static str, label: &'static str, colors: &Colors| {
        press(id, label)
            .h(px(36.))
            .px(px(14.))
            .rounded(px(8.))
            .bg(colors.button)
            .font_weight(FontWeight::SEMIBOLD)
            .child(label)
    };
    let input = key.input.clone();
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(div().flex_none().child("SteamGridDB API key"))
        .child(field(&key.input, "SteamGridDB API key", colors))
        .child(button("get-key", "Get key", colors).on_click(|_, _, cx| cx.open_url(KEY_PAGE)))
        .child(
            button("save-key", "Save", colors)
                .bg(colors.accent)
                .text_color(colors.on_accent)
                .on_click(cx.listener(move |this, _, _, cx| this.save_key(&input, cx))),
        )
}
