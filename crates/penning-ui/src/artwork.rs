use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use penning_core::Error;
use penning_core::art::{self, Picture};
use penning_core::steamgriddb::{Client, Found, Game};

use crate::global::{KeyField, key_row};
use crate::icons::Icon;
use crate::pages::entry;
use crate::pictures::{Drawn, thumbnail};
use crate::settings::small;
use crate::state::{Key, Penning};
use crate::theme::Colors;
use crate::widgets::{Action, menu, press};

const PARALLEL_DOWNLOADS: usize = 6;

const KINDS: [(&str, Picture); 3] = [
    ("Cover", Picture::Cover),
    ("Banner", Picture::Banner),
    ("Logo", Picture::Logo),
];

pub struct Artwork {
    program: Key,
    client: Option<Client>,
    query: Entity<InputState>,
    key: KeyField,
    change_key: bool,
    kind: Picture,
    /// `None` before the first search.
    games: Option<Vec<Game>>,
    game: Option<u64>,
    found: HashMap<(u64, Picture), Vec<Found>>,
    thumbnails: HashMap<String, Drawn>,
    busy: usize,
    taking: Option<String>,
    _search: Subscription,
}

impl Artwork {
    fn new(
        program: Key,
        client: Option<Client>,
        window: &mut Window,
        cx: &mut Context<Penning>,
    ) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).default_value(program.name.clone()));
        let search = cx.subscribe(&query, |this, _, event, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.search_artwork(cx);
            }
        });
        Self {
            program,
            client,
            query,
            key: KeyField::new(window, cx),
            change_key: false,
            kind: Picture::Cover,
            games: None,
            game: None,
            found: HashMap::new(),
            thumbnails: HashMap::new(),
            busy: 0,
            taking: None,
            _search: search,
        }
    }
}

/// Different games can have the same name, so this adds the year.
fn label(game: &Game) -> SharedString {
    let year = |seconds: i64| 1970 + seconds.div_euclid(31_556_952);
    match game.release_date {
        Some(date) => format!("{} ({})", game.name, year(date)).into(),
        None => game.name.clone().into(),
    }
}

impl Penning {
    /// The user didn't ask for this, so don't complain if nothing is found.
    pub fn find_artwork(&self, key: Key, cx: &mut Context<Self>) {
        let Ok(Some(client)) = Client::new(&self.paths) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let name = key.name.clone();
            let found = cx
                .background_executor()
                .spawn(async move { client.first_pictures(&name) })
                .await;
            let _ = this.update(cx, |this, cx| {
                for (kind, file) in found.unwrap_or_default() {
                    // By now it may have been removed, renamed or given a
                    // picture.
                    let wanted = this
                        .program(&key)
                        .is_some_and(|program| program.art.get(kind).is_none());
                    if wanted {
                        let file = Some(file.path());
                        let _ = art::set(&this.paths, &key.chamber, &key.name, kind, file);
                    }
                }
                this.reload(cx);
            });
        })
        .detach();
    }

    /// The answer is ignored if the user has left the page by then.
    fn ask<T: Send + 'static>(
        &mut self,
        cx: &mut Context<Self>,
        question: impl FnOnce(&Client) -> penning_core::Result<T> + Send + 'static,
        then: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
    ) {
        let Some(artwork) = &mut self.artwork else {
            return;
        };
        let Some(client) = artwork.client.clone() else {
            return;
        };
        artwork.busy += 1;
        self.message = None;
        cx.notify();
        let page = artwork.query.entity_id();
        cx.spawn(async move |this, cx| {
            let answer = cx
                .background_executor()
                .spawn(async move { question(&client) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(artwork) = &mut this.artwork else {
                    return;
                };
                if artwork.query.entity_id() != page {
                    return;
                }
                artwork.busy -= 1;
                match answer {
                    Ok(answer) => then(this, answer, cx),
                    Err(error) => {
                        artwork.taking = None;
                        artwork.change_key |= matches!(error, Error::Key);
                        this.fail(error, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn search_artwork(&mut self, cx: &mut Context<Self>) {
        let Some(artwork) = &self.artwork else {
            return;
        };
        let name = artwork.query.read(cx).value().trim().to_string();
        if name.is_empty() {
            return;
        }
        self.ask(
            cx,
            move |client| client.search(&name),
            |this, games, cx| {
                let artwork = this.artwork.as_mut().expect("checked by ask");
                artwork.game = games.first().map(|game| game.id);
                artwork.games = Some(games);
                this.find_pictures(cx);
            },
        );
    }

    fn find_pictures(&mut self, cx: &mut Context<Self>) {
        let Some(artwork) = &self.artwork else {
            return;
        };
        let Some(game) = artwork.game else {
            return;
        };
        let kind = artwork.kind;
        if artwork.found.contains_key(&(game, kind)) {
            return;
        }
        self.ask(
            cx,
            move |client| client.pictures(game, kind),
            move |this, found, cx| {
                let thumbs = found.iter().map(|found| found.thumb.clone()).collect();
                let artwork = this.artwork.as_mut().expect("checked by ask");
                artwork.found.insert((game, kind), found);
                this.read_thumbnails(thumbs, cx);
            },
        );
    }

    fn read_thumbnails(&mut self, urls: Vec<String>, cx: &mut Context<Self>) {
        let Some(artwork) = &self.artwork else {
            return;
        };
        let Some(client) = artwork.client.clone() else {
            return;
        };
        let page = artwork.query.entity_id();
        let urls = Arc::new(urls);
        let next = Arc::new(AtomicUsize::new(0));
        for _ in 0..PARALLEL_DOWNLOADS {
            let (client, urls, next) = (client.clone(), urls.clone(), next.clone());
            cx.spawn(async move |this, cx| {
                while let Some(url) = urls.get(next.fetch_add(1, Ordering::Relaxed)).cloned() {
                    let read = cx
                        .background_executor()
                        .spawn({
                            let (client, url) = (client.clone(), url.clone());
                            async move { thumbnail(&client.download(&url).ok()?) }
                        })
                        .await;
                    let shown = this.update(cx, |this, cx| {
                        let artwork = this.artwork.as_mut()?;
                        if artwork.query.entity_id() != page {
                            return None;
                        }
                        if let Some(read) = read {
                            artwork.thumbnails.insert(url, read);
                            cx.notify();
                        }
                        Some(())
                    });
                    if !matches!(shown, Ok(Some(()))) {
                        return;
                    }
                }
            })
            .detach();
        }
    }

    fn take_picture(&mut self, found: Found, cx: &mut Context<Self>) {
        let Some(artwork) = &mut self.artwork else {
            return;
        };
        if artwork.taking.is_some() {
            return;
        }
        artwork.taking = Some(found.url.clone());
        let (key, kind, paths) = (artwork.program.clone(), artwork.kind, self.paths.clone());
        self.ask(
            cx,
            move |client| {
                let file = client.fetch(&found)?;
                art::set(&paths, &key.chamber, &key.name, kind, Some(file.path()))
            },
            |this, (), cx| {
                this.artwork.as_mut().expect("checked by ask").taking = None;
                this.reload(cx);
            },
        );
    }

    pub fn use_key(&mut self, client: Option<Client>) {
        if let Some(artwork) = &mut self.artwork {
            artwork.client = client;
            artwork.change_key = false;
        }
    }

    pub fn artwork_page(
        &mut self,
        program: &Key,
        colors: &Colors,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        if self.artwork.as_ref().is_none_or(|a| a.program != *program) {
            let client = Client::new(&self.paths).unwrap_or_else(|error| {
                self.fail(error, cx);
                None
            });
            self.artwork = Some(Artwork::new(program.clone(), client, window, cx));
        }
        let artwork = self.artwork.as_ref().expect("it was just made");
        let ask_key = artwork.client.is_none() || artwork.change_key;
        div()
            .child(self.kinds(artwork, colors, cx))
            .child(if ask_key {
                key_row(&artwork.key, colors, cx).into_any_element()
            } else {
                self.search_row(artwork, colors, cx).into_any_element()
            })
            .children((!ask_key).then(|| found_pictures(artwork, colors, cx)))
    }

    fn kinds(
        &self,
        artwork: &Artwork,
        colors: &Colors,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (kind, key) = (artwork.kind, artwork.program.clone());
        let has = self
            .program(&key)
            .is_some_and(|program| program.art.get(kind).is_some());
        let clear = has.then(|| {
            let key = key.clone();
            small("clear-picture", "Remove picture", Icon::Clear, colors.text)
                .bg(colors.button)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_picture(&key, kind, None, cx);
                }))
        });
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .mb(px(14.))
            .children(KINDS.map(|(name, other)| {
                entry(name, name, other == kind, colors)
                    .child(name)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(artwork) = &mut this.artwork {
                            artwork.kind = other;
                        }
                        this.find_pictures(cx);
                        cx.notify();
                    }))
            }))
            .child(div().flex_1())
            .children(clear)
            .child(
                small("choose-file", "Choose file", Icon::Folder, colors.text)
                    .bg(colors.button)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.pick_picture(key.clone(), kind, cx);
                    })),
            )
    }

    fn search_row(
        &self,
        artwork: &Artwork,
        colors: &Colors,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let games = artwork.games.as_deref().unwrap_or_default();
        let game = games.iter().find(|game| Some(game.id) == artwork.game);
        let open = self.menu.as_deref() == Some("games");
        let list = open.then(|| {
            let entries = games
                .iter()
                .map(|game| {
                    let id = game.id;
                    let choose: Action = Box::new(move |this, _, cx| {
                        if let Some(artwork) = &mut this.artwork {
                            artwork.game = Some(id);
                        }
                        this.find_pictures(cx);
                    });
                    (label(game), choose)
                })
                .collect();
            menu("game".into(), entries, 300., 36., colors, cx)
        });
        let chosen = game.map(|game| {
            div()
                .relative()
                .flex_1()
                .min_w_0()
                .child(
                    press("games", "Game")
                        .role(Role::ComboBox)
                        .aria_value(label(game))
                        .aria_expanded(open)
                        .justify_between()
                        .gap(px(8.))
                        .h(px(36.))
                        .px(px(10.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(colors.edge)
                        .bg(colors.field)
                        .child(div().min_w_0().truncate().child(label(game)))
                        .child(Icon::Down.draw(14., colors.muted))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.menu = Some("games".into());
                            cx.notify();
                        })),
                )
                .children(list)
        });
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(field(&artwork.query, "Name", colors))
            .child(
                small(
                    "search-artwork",
                    "Search SteamGridDB",
                    Icon::Search,
                    colors.text,
                )
                .bg(colors.button)
                .when(artwork.busy > 0, |button| button.opacity(0.5))
                .on_click(cx.listener(|this, _, _, cx| this.search_artwork(cx))),
            )
            .children(chosen)
            .child(
                small("change-key", "Change API key", Icon::Key, colors.text)
                    .bg(colors.button)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(artwork) = &mut this.artwork {
                            artwork.change_key = true;
                        }
                        cx.notify();
                    })),
            )
    }
}

pub fn field(input: &Entity<InputState>, label: &'static str, colors: &Colors) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .h(px(36.))
        .flex()
        .items_center()
        .rounded(px(6.))
        .border_1()
        .border_color(colors.edge)
        .bg(colors.field)
        .child(Input::new(input).appearance(false).aria_label(label))
}

fn found_pictures(
    artwork: &Artwork,
    colors: &Colors,
    cx: &mut Context<Penning>,
) -> impl IntoElement + use<> {
    let found = artwork
        .game
        .and_then(|game| artwork.found.get(&(game, artwork.kind)));
    let nothing = artwork.busy == 0
        && match (&artwork.games, found) {
            (Some(games), None) => games.is_empty(),
            (_, Some(found)) => found.is_empty(),
            (None, None) => false,
        };
    let (width, height) = match artwork.kind {
        Picture::Cover => (114., 171.),
        Picture::Banner => (304., 98.),
        Picture::Logo => (198., 110.),
    };
    let contain = artwork.kind == Picture::Logo;
    let pictures: Vec<_> = found
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(index, found)| {
            let thumbnail = artwork.thumbnails.get(&found.thumb);
            let taking = artwork.taking.as_ref() == Some(&found.url);
            let found = found.clone();
            press(("found", index), format!("Picture {}", index + 1))
                .justify_center()
                .w(px(width))
                .h(px(height))
                .rounded(px(8.))
                .bg(colors.button)
                .when(contain, |logo| logo.p(px(12.)))
                .when(taking, |picture| picture.opacity(0.4))
                .children(thumbnail.map(|thumbnail| {
                    img(thumbnail.image.clone())
                        .size_full()
                        .rounded(px(8.))
                        .object_fit(if contain {
                            ObjectFit::Contain
                        } else {
                            ObjectFit::Cover
                        })
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.take_picture(found.clone(), cx);
                }))
        })
        .collect();
    div()
        .flex()
        .flex_wrap()
        .gap(px(12.))
        .pt(px(18.))
        .children(pictures)
        .children(nothing.then(|| div().text_color(colors.muted).child("Nothing found")))
}
