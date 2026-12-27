use std::time::Duration;

use gpui_kit::*;
use penning_core::config::Shortcut;
use penning_core::proton::{self, Release};
use penning_core::{chamber, paths::Paths};

use crate::icons::Icon;
use crate::state::{Chamber, Key, Penning, Place, Question};
use crate::theme::Colors;
use crate::widgets::{below, press, round, sheet};

const UPDATE_CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Offer {
    Program(String, Shortcut),
    Proton(Release),
    Unused(String),
}

type Close = Box<dyn Fn(&mut Penning, &mut Context<Penning>)>;

fn skipped(paths: &Paths) -> std::path::PathBuf {
    paths.data().join("skipped-proton")
}

impl Penning {
    pub fn offer_programs(&mut self, before: &[Chamber]) {
        for chamber in &self.chambers {
            let Some(before) = before.iter().find(|c| c.name == chamber.name) else {
                continue;
            };
            for program in &chamber.found {
                // Don't offer a program the user just removed from Penning.
                let known = |other: &Shortcut| other.path == program.path;
                let offer = Offer::Program(chamber.name.clone(), program.clone());
                if !before.found.contains(program)
                    && !before.config.programs.iter().any(known)
                    && !self.offers.contains(&offer)
                {
                    self.offers.push(offer);
                }
            }
        }
        let chambers = &self.chambers;
        self.offers.retain(|offer| match offer {
            Offer::Program(name, program) => chambers
                .iter()
                .any(|c| c.name == *name && c.found.contains(program)),
            _ => true,
        });
    }

    pub fn look_for_proton(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                let Ok(paths) = this.update(cx, |this, _| this.paths.clone()) else {
                    return;
                };
                // Being offline is fine, there's just nothing to offer.
                let newer = cx
                    .background_executor()
                    .spawn(async move { proton::newer(&paths) })
                    .await;
                let updated = this.update(cx, |this, cx| {
                    if let Ok(Some(release)) = newer
                        && this.newer.as_ref() != Some(&release)
                    {
                        let skipped = std::fs::read_to_string(skipped(&this.paths));
                        this.offers.retain(|o| !matches!(o, Offer::Proton(_)));
                        if skipped.unwrap_or_default() != release.version {
                            this.offers.push(Offer::Proton(release.clone()));
                        }
                        this.newer = Some(release);
                        cx.notify();
                    }
                });
                if updated.is_err() {
                    return;
                }
                cx.background_executor().timer(UPDATE_CHECK_INTERVAL).await;
            }
        })
        .detach();
    }

    pub fn install_proton(&mut self, release: Release, cx: &mut Context<Self>) {
        if self.progress.is_some() {
            return;
        }
        self.offers.retain(|o| *o != Offer::Proton(release.clone()));
        let version = release.version.clone();
        let done = move |this: &mut Self, _: &mut Context<Self>| {
            // The user picked an older version, so this isn't an update.
            if this.newer.as_ref().is_some_and(|n| n.version != version) {
                return;
            }
            this.newer = None;
            this.offer_unused(&version);
            // Old versions are large, so ask right away, unless something else
            // is open.
            let unused = |offer: &Offer| matches!(offer, Offer::Unused(_));
            if this.offers.iter().any(unused) && this.menu.is_none() && this.settings.is_none() {
                this.menu = Some("notifications".into());
            }
        };
        self.download(
            release.version.clone(),
            move |paths, progress| proton::install(paths, &release, progress),
            done,
            cx,
        );
    }

    /// Only one download runs at a time.
    pub fn download(
        &mut self,
        name: String,
        install: impl FnOnce(&Paths, &dyn Fn(f32)) -> penning_core::Result<()> + Send + 'static,
        done: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.progress.is_some() {
            return;
        }
        self.message = None;
        self.progress = Some((name, 0.));
        cx.notify();
        let paths = self.paths.clone();
        let (sender, receiver) = std::sync::mpsc::channel();
        let work = cx.background_executor().spawn(async move {
            install(&paths, &|done| {
                let _ = sender.send(done);
            })
        });
        cx.spawn(async move |this, cx| {
            let ticks = cx.spawn({
                let this = this.clone();
                async move |cx| {
                    loop {
                        cx.background_executor().timer(PROGRESS_INTERVAL).await;
                        let shown = this.update(cx, |this, cx| {
                            if let Some(done) = receiver.try_iter().last()
                                && let Some(progress) = &mut this.progress
                            {
                                progress.1 = done;
                                cx.notify();
                            }
                        });
                        if shown.is_err() {
                            return;
                        }
                    }
                }
            });
            let result = work.await;
            drop(ticks);
            let _ = this.update(cx, |this, cx| {
                this.progress = None;
                match result {
                    Ok(()) => done(this, cx),
                    Err(error) => this.fail(error, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn offer_unused(&mut self, new: &str) {
        // A chamber whose settings can't be read could be using any version.
        if self.chambers.iter().any(|chamber| chamber.error.is_some()) {
            return;
        }
        let installed = self.paths.proton_versions().unwrap_or_default();
        let configs = self.chambers.iter().map(|chamber| &chamber.config);
        let unused = proton::unused(&installed, configs);
        let unused = unused.into_iter().filter(|version| version != new);
        self.offers.extend(unused.map(Offer::Unused));
    }

    fn accept(&mut self, offer: Offer, cx: &mut Context<Self>) {
        match offer {
            Offer::Program(chamber, program) => {
                self.add_found(&chamber, program, cx);
            }
            Offer::Proton(release) => self.install_proton(release, cx),
            Offer::Unused(version) => {
                self.offers.retain(|o| *o != Offer::Unused(version.clone()));
                self.in_background(cx, move |paths| proton::remove(paths, &version));
            }
        }
        cx.notify();
    }

    fn turn_down(&mut self, offer: &Offer, cx: &mut Context<Self>) {
        self.offers.retain(|other| other != offer);
        if let Offer::Proton(release) = offer
            && let Err(error) = std::fs::write(skipped(&self.paths), &release.version)
        {
            self.fail(error, cx);
        }
        cx.notify();
    }

    pub fn add_found(&mut self, chamber: &str, mut program: Shortcut, cx: &mut Context<Self>) {
        program.name = self.free_name(chamber, &program.name);
        let key = Key {
            chamber: chamber.into(),
            name: program.name.clone(),
        };
        let path = program.path.clone();
        if self.edit(chamber, |config| config.add(program), cx) {
            let same = |offer: &Offer| matches!(offer, Offer::Program(name, other) if name == chamber && other.path == path);
            self.offers.retain(|offer| !same(offer));
            self.selected = Some(key.clone());
            // It isn't a favourite yet, so go to where it's shown.
            let place = Place::Chamber(chamber.into());
            if self.place != place {
                self.place = place;
                self.shelf.set_offset(Point::default());
            }
            self.reload(cx);
            self.find_artwork(key, cx);
        }
    }

    pub fn notice(&self, colors: &Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        let colors = *colors;
        let close = |cx: &mut Context<Self>, action: Close| {
            press("close-message", "Close")
                .justify_center()
                .size(px(32.))
                .rounded_full()
                .child(Icon::Clear.draw(14., colors.background))
                .on_click(cx.listener(move |this, _, _, cx| {
                    action(this, cx);
                    cx.notify();
                }))
        };
        let bar = |role: Role, text: String| {
            div()
                .id("message")
                .role(role)
                .occlude()
                .max_w(px(640.))
                .min_h(px(48.))
                .flex()
                .items_center()
                .gap(px(12.))
                .pl(px(18.))
                .pr(px(8.))
                .py(px(8.))
                .rounded(px(12.))
                .bg(colors.text)
                .text_color(colors.background)
                .shadow_lg()
                .child(div().min_w_0().child(text))
        };
        if let Some(message) = &self.message {
            let close = close(cx, Box::new(|this, _| this.message = None));
            let bar = bar(Role::Alert, message.clone()).child(close);
            return Some(bar.into_any_element());
        }
        if let Some((name, done)) = &self.progress {
            let text = format!("Installing {name}: {:.0} %", done * 100.);
            let bar = bar(Role::Status, text).pr(px(18.));
            return Some(bar.into_any_element());
        }
        None
    }

    pub fn notifications(
        &self,
        colors: &Colors,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        const WIDTH: f32 = 360.;
        let rows: Vec<_> = self
            .offers
            .iter()
            .enumerate()
            .map(|(index, offer)| {
                let (text, action) = match offer {
                    Offer::Program(chamber, program) => (
                        format!("{} was installed in {}", program.name, self.title(chamber)),
                        "Add",
                    ),
                    Offer::Proton(release) => {
                        (format!("{} is available", release.version), "Install")
                    }
                    Offer::Unused(version) => (format!("{version} is no longer used"), "Remove"),
                };
                let (accepted, declined) = (offer.clone(), offer.clone());
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .py(px(4.))
                    .pl(px(10.))
                    .child(div().flex_1().min_w_0().child(text))
                    .child(
                        press(("accept", index), action)
                            .h(px(30.))
                            .px(px(12.))
                            .rounded(px(6.))
                            .bg(colors.accent)
                            .text_color(colors.on_accent)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(action)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.menu = None;
                                this.accept(accepted.clone(), cx);
                            })),
                    )
                    .child(
                        round(("dismiss", index), "Dismiss", Icon::Clear, colors.muted).on_click(
                            cx.listener(move |this, _, _, cx| this.turn_down(&declined, cx)),
                        ),
                    )
            })
            .collect();
        let nothing = rows.is_empty().then(|| {
            div()
                .p(px(10.))
                .text_color(colors.muted)
                .child("No new notifications")
        });
        let open = sheet(WIDTH, colors).children(rows).children(nothing);
        below(open, WIDTH, 32.)
    }

    pub fn ask_to_delete(&mut self, chamber: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.chamber(chamber).is_some_and(|c| c.is_running) {
            return self.fail(format!("{} is running", self.title(chamber)), cx);
        }
        self.question = Some(Question::Delete(chamber.into()));
        // Take the focus away from text fields, so Escape reaches the window.
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn delete(&mut self, name: String, cx: &mut Context<Self>) {
        self.close_settings(cx);
        self.place = Place::Favourites;
        self.forget(|key| key.chamber == name);
        self.in_background(cx, move |paths| chamber::delete(paths, &name));
        cx.notify();
    }

    fn forget(&mut self, gone: impl Fn(&Key) -> bool) {
        self.pictures.retain(|key, _| !gone(key));
    }

    fn agree(&mut self, cx: &mut Context<Self>) {
        match self.question.take() {
            Some(Question::Delete(name)) => self.delete(name, cx),
            Some(Question::Restart {
                chamber, command, ..
            }) => self.restart(chamber, command, cx),
            None => {}
        }
    }

    pub fn question(
        &self,
        radii: Corners<Pixels>,
        colors: &Colors,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (text, agree) = match self.question.as_ref()? {
            Question::Delete(name) => (
                format!(
                    "Delete “{}” with all its programs and saved games?",
                    self.title(name)
                ),
                "Delete",
            ),
            Question::Restart { chamber, file, .. } => (
                format!(
                    "Stop everything in “{}” to run “{}”?",
                    self.title(chamber),
                    file.file_name().unwrap_or_default().display()
                ),
                "Stop and run",
            ),
        };
        let button = |id: &'static str, label: &'static str| {
            press(id, label)
                .h(px(42.))
                .px(px(20.))
                .rounded(px(6.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(label)
        };
        let question = div()
            .id("question")
            .role(Role::AlertDialog)
            .aria_label(text.clone())
            .w(px(420.))
            .max_w_full()
            .p(px(24.))
            .flex()
            .flex_col()
            .gap(px(22.))
            .rounded(px(14.))
            .border_1()
            .border_color(colors.edge)
            .bg(colors.panel)
            .shadow_lg()
            .text_size(px(17.))
            .child(text)
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(10.))
                    .text_size(px(15.))
                    .child(
                        button("keep", "Cancel")
                            .bg(colors.menu)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.question = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        button("agree", agree)
                            .bg(rgb(0xb3372f))
                            .text_color(white())
                            .on_click(cx.listener(|this, _, _, cx| this.agree(cx))),
                    ),
            );
        let cover = div()
            .id("behind-question")
            .absolute()
            .inset_0()
            .occlude()
            .p(px(20.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_bl(radii.bottom_left)
            .rounded_br(radii.bottom_right)
            .bg(black().opacity(0.66))
            .child(question);
        Some(deferred(cover).with_priority(4).into_any_element())
    }
}
