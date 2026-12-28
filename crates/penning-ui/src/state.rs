use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::component::{ActiveTheme as _, Theme};
use gpui_kit::*;
use penning_core::art::{self, Picture};
use penning_core::chamber::Running;
use penning_core::config::{self, Config, Global, LATEST, Shortcut, chambers};
use penning_core::launch::{Launch, Program, find_file, program_path};
use penning_core::paths::Paths;
use penning_core::played::{self, Played, Record};
use penning_core::proton::Release;
use penning_core::{Error, chamber, found};

use crate::artwork::Artwork;
use crate::global::{KeyField, Releases};
use crate::offers::Offer;
use crate::picker;
use crate::pictures::Pictures;
use crate::settings::{Custom, Field, SOFTEST_SHARPNESS, variables};
use crate::theme::Colors;
use crate::winetricks::Winetricks;

actions!(penning, [Leave, Find, Play, Left, Right, Up, Down]);

const POLL_INTERVAL: Duration = Duration::from_secs(1);
const FADE_DURATION: Duration = Duration::from_millis(250);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", Leave, Some("Penning")),
        KeyBinding::new("ctrl-f", Find, Some("Penning")),
        KeyBinding::new("enter", Play, Some("Penning")),
        KeyBinding::new("left", Left, Some("Penning")),
        KeyBinding::new("right", Right, Some("Penning")),
        KeyBinding::new("up", Up, Some("Penning")),
        KeyBinding::new("down", Down, Some("Penning")),
    ]);
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Key {
    pub chamber: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    Favourites,
    Running,
    Chamber(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Order {
    Recent,
    Name,
    PlayTime,
}

impl Order {
    pub const ALL: [(&str, Self); 3] = [
        ("Recent", Self::Recent),
        ("Name", Self::Name),
        ("Play time", Self::PlayTime),
    ];

    pub fn label(self) -> &'static str {
        let all = Self::ALL.iter().find(|(_, order)| *order == self);
        all.expect("all of them are listed").0
    }

    /// Equal programs stay in the order of their chamber.
    fn sort(self, programs: &mut [Listed]) {
        match self {
            // The times of running programs change constantly, so they all
            // count as equally recent.
            Self::Recent => {
                programs.sort_by_key(|p| Reverse(if p.running { i64::MAX } else { p.played.last }))
            }
            Self::Name => programs.sort_by_cached_key(|p| p.key.name.to_lowercase()),
            Self::PlayTime => programs.sort_by_key(|p| Reverse(p.played.seconds / 60)),
        }
    }
}

struct Listed {
    key: Key,
    running: bool,
    played: Played,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Global,
    Chamber(String),
    Program(Key),
}

impl Target {
    /// Empty for the global settings, because no chamber can have an empty
    /// name.
    pub fn chamber(&self) -> &str {
        match self {
            Self::Global => "",
            Self::Chamber(chamber) => chamber,
            Self::Program(key) => &key.chamber,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub target: Target,
    pub category: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chamber {
    /// The folder name, which never changes.
    pub name: String,
    pub config: Config,
    /// The Proton version it's using, or would use now.
    pub proton: String,
    pub is_running: bool,
    pub running: Running,
    pub played: Record,
    pub found: Vec<Shortcut>,
    pub error: Option<String>,
}

impl Chamber {
    pub fn title(&self) -> &str {
        self.config.title(&self.name)
    }
}

#[derive(Debug, Clone)]
pub enum Question {
    Delete(String),
    Restart {
        chamber: String,
        command: Vec<OsString>,
        file: PathBuf,
    },
}

struct Sharpness {
    slider: Entity<SliderState>,
    synced_value: u8,
    _changes: Subscription,
}

pub struct TextField {
    pub input: Entity<InputState>,
    pub synced_value: Option<String>,
    _changes: Subscription,
}

pub struct Penning {
    pub paths: Paths,
    pub chambers: Vec<Chamber>,
    /// Counts changes made in this window, so outdated results are ignored.
    changes: u64,
    pub pictures: HashMap<Key, Pictures>,
    loading: HashSet<Key>,
    pub starting: HashSet<Key>,
    pub place: Place,
    /// May not be on the current page.
    pub selected: Option<Key>,
    pub order: Order,
    pub shelf: ScrollHandle,
    pub columns: usize,
    fading_from: Option<(Colors, Instant)>,
    colors: Colors,
    pub settings: Option<Settings>,
    pub fields: HashMap<Field, TextField>,
    /// Lists where the user wants to enter a custom value.
    pub custom: HashSet<Custom>,
    sharpness: Option<Sharpness>,
    pub artwork: Option<Artwork>,
    pub winetricks: Option<Winetricks>,
    /// What Winetricks is installing, by chamber.
    pub installing: HashMap<String, String>,
    pub menu: Option<SharedString>,
    pub context: Option<(Key, Point<Pixels>)>,
    pub message: Option<String>,
    pub offers: Vec<Offer>,
    /// The global settings, as they were when their page was opened.
    pub global: Global,
    pub releases: Releases,
    pub key_field: Option<KeyField>,
    pub newer: Option<Release>,
    pub progress: Option<(String, f32)>,
    pub question: Option<Question>,
    pub search: Entity<InputState>,
    pub new_chamber: Option<Entity<InputState>>,
    pub focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

fn look(paths: &Paths) -> penning_core::Result<Vec<Chamber>> {
    let installed = paths.proton_versions()?;
    let look = |name: String| {
        let (config, error) = match Config::load(paths, &name) {
            Ok(config) => (config, None),
            Err(error) => (Config::default(), Some(error.to_string())),
        };
        let proton = match config.proton.as_str() {
            LATEST => installed.last().map_or("Latest", String::as_str),
            version => version,
        };
        let is_running = chamber::is_running(paths, &name).unwrap_or(false);
        let running = if is_running {
            chamber::running(paths, &name).unwrap_or_default()
        } else {
            Running::default()
        };
        let played = played::read(paths, &name).unwrap_or_default();
        let found = found::programs(paths, &name, &config).unwrap_or_default();
        Chamber {
            name,
            proton: proton.to_string(),
            config,
            is_running,
            running,
            played,
            found,
            error,
        }
    };
    let mut chambers: Vec<_> = chambers(paths)?.into_iter().map(look).collect();
    chambers.sort_by_key(|chamber| chamber.title().to_lowercase());
    Ok(chambers)
}

impl Penning {
    pub fn new(paths: Paths, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        let subscriptions = vec![cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            // The settings would cover the search results.
            if matches!(event, InputEvent::Change) && this.settings.is_some() {
                this.close_settings(cx);
            }
            cx.notify();
        })];
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let mut penning = Self {
            paths,
            chambers: Vec::new(),
            changes: 0,
            pictures: HashMap::new(),
            loading: HashSet::new(),
            starting: HashSet::new(),
            place: Place::Favourites,
            selected: None,
            order: Order::Recent,
            shelf: ScrollHandle::new(),
            columns: 1,
            fading_from: None,
            colors: Colors::default(),
            settings: None,
            fields: HashMap::new(),
            custom: HashSet::new(),
            sharpness: None,
            artwork: None,
            winetricks: None,
            installing: HashMap::new(),
            menu: None,
            context: None,
            message: None,
            offers: Vec::new(),
            global: Global::default(),
            releases: Releases::default(),
            key_field: None,
            newer: None,
            progress: None,
            question: None,
            search,
            new_chamber: None,
            focus,
            _subscriptions: subscriptions,
        };
        match look(&penning.paths) {
            Ok(chambers) => penning.update(chambers, cx),
            Err(error) => penning.fail(error, cx),
        }
        penning.look_for_proton(cx);
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL_INTERVAL).await;
                let Ok((paths, changes)) =
                    this.update(cx, |this, _| (this.paths.clone(), this.changes))
                else {
                    return;
                };
                let chambers = cx
                    .background_executor()
                    .spawn(async move { look(&paths) })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if let Ok(chambers) = chambers
                        && this.changes == changes
                    {
                        this.update(chambers, cx);
                    }
                });
            }
        })
        .detach();
        penning
    }

    fn update(&mut self, chambers: Vec<Chamber>, cx: &mut Context<Self>) {
        if self.chambers != chambers {
            let before = std::mem::replace(&mut self.chambers, chambers);
            self.offer_programs(&before);
            // Winetricks may have been started elsewhere.
            if let Some(Target::Chamber(name)) = self.settings.as_ref().map(|s| s.target.clone()) {
                self.read_installed(&name);
            }
            cx.notify();
        }
        self.load_pictures(cx);
    }

    fn load_pictures(&mut self, cx: &mut Context<Self>) {
        for chamber in &self.chambers {
            for program in &chamber.config.programs {
                let key = Key {
                    chamber: chamber.name.clone(),
                    name: program.name.clone(),
                };
                let source = (program.art.clone(), program.path.clone());
                let known = self.pictures.get(&key).map(|p| &p.source);
                if known == Some(&source) || !self.loading.insert(key.clone()) {
                    continue;
                }
                let paths = self.paths.clone();
                cx.spawn(async move |this, cx| {
                    let chamber = key.chamber.clone();
                    let pictures = cx
                        .background_executor()
                        .spawn(async move { Pictures::load(&paths, &chamber, source) })
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        this.loading.remove(&key);
                        this.pictures.insert(key, pictures);
                        cx.notify();
                    });
                })
                .detach();
            }
        }
    }

    pub fn fail(&mut self, error: impl ToString, cx: &mut Context<Self>) {
        let error = error.to_string();
        let mut rest = error.chars();
        let first = rest.next().map(char::to_uppercase);
        self.message = first.map(|first| first.chain(rest).collect());
        cx.notify();
    }

    pub fn chamber(&self, name: &str) -> Option<&Chamber> {
        self.chambers.iter().find(|chamber| chamber.name == name)
    }

    pub fn title(&self, chamber: &str) -> String {
        let found = self.chamber(chamber);
        found.map_or(chamber, Chamber::title).to_string()
    }

    pub fn program(&self, key: &Key) -> Option<&Shortcut> {
        let programs = &self.chamber(&key.chamber)?.config.programs;
        programs.iter().find(|program| program.name == key.name)
    }

    pub fn is_running(&self, key: &Key) -> bool {
        self.chamber(&key.chamber)
            .is_some_and(|chamber| chamber.running.programs.contains(&key.name))
    }

    pub fn played(&self, key: &Key) -> Option<Played> {
        let chamber = self.chamber(&key.chamber)?;
        let programs = &chamber.config.programs;
        chamber.played.of(self.program(key)?, programs)
    }

    pub fn programs(&self) -> impl Iterator<Item = (Key, &Shortcut)> {
        self.chambers.iter().flat_map(|chamber| {
            chamber.config.programs.iter().map(|program| {
                let key = Key {
                    chamber: chamber.name.clone(),
                    name: program.name.clone(),
                };
                (key, program)
            })
        })
    }

    pub fn listed(&self, cx: &App) -> Vec<Key> {
        let search = self.search.read(cx).value().trim().to_lowercase();
        let mut listed: Vec<Listed> = self
            .programs()
            .filter(|(key, program)| match &self.place {
                Place::Favourites => program.favourite,
                Place::Running => self.is_running(key),
                Place::Chamber(name) => key.chamber == *name,
            })
            .filter(|(key, _)| key.name.to_lowercase().contains(&search))
            .map(|(key, _)| Listed {
                running: self.is_running(&key),
                played: self.played(&key).unwrap_or_default(),
                key,
            })
            .collect();
        self.order.sort(&mut listed);
        listed.into_iter().map(|listed| listed.key).collect()
    }

    /// If the user's choice isn't shown, this is a running program, or else the
    /// one that ran last.
    pub fn current(&self, listed: &[Key]) -> Option<Key> {
        listed
            .iter()
            .find(|key| self.selected.as_ref() == Some(*key))
            .or_else(|| listed.iter().find(|key| self.is_running(key)))
            .or_else(|| {
                let last = |key: &&Key| self.played(key).map_or(0, |played| played.last);
                // Reversed, so if none has ever run, this is the first one.
                listed.iter().rev().max_by_key(last)
            })
            .cloned()
    }

    pub fn colors(&mut self, current: Option<&Key>, window: &Window) -> (Colors, Colors) {
        let about = match self.settings.as_ref().map(|settings| &settings.target) {
            Some(Target::Program(key)) => Some(key),
            _ => current,
        };
        let colors = about
            .and_then(|key| self.pictures.get(key))
            .map(|pictures| pictures.colors)
            .unwrap_or_default();
        if colors != self.colors {
            self.fading_from = Some((self.drawn(), Instant::now()));
            self.colors = colors;
        }
        let drawn = self.drawn();
        if self
            .fading_from
            .is_some_and(|(_, since)| since.elapsed() < FADE_DURATION)
        {
            window.request_animation_frame();
        } else {
            self.fading_from = None;
        }
        (colors, drawn)
    }

    fn drawn(&self) -> Colors {
        let Some((from, since)) = &self.fading_from else {
            return self.colors;
        };
        let part = since.elapsed().as_secs_f32() / FADE_DURATION.as_secs_f32();
        from.toward(&self.colors, part.min(1.))
    }

    /// GPUI Kit draws the text fields, so it needs the page's colours too.
    pub fn color_components(&self, colors: &Colors, cx: &mut Context<Self>) {
        if cx.theme().colors.foreground == colors.text && cx.theme().colors.caret == colors.accent {
            return;
        }
        let theme = Theme::global_mut(cx);
        theme.colors.background = colors.background;
        theme.colors.foreground = colors.text;
        theme.colors.muted_foreground = colors.muted;
        theme.colors.caret = colors.accent;
        theme.colors.selection = colors.accent.opacity(0.35);
        theme.colors.popover = colors.menu;
        theme.colors.popover_foreground = colors.text;
        theme.colors.scrollbar_thumb = colors.edge.opacity(0.6);
        theme.colors.scrollbar_thumb_hover = colors.edge;
        theme.colors.window_border = colors.edge;
    }

    pub fn edit(
        &mut self,
        chamber: &str,
        change: impl FnOnce(&mut Config) -> penning_core::Result<()>,
        cx: &mut Context<Self>,
    ) -> bool {
        self.changes += 1;
        // Read the file again, because the command line may have changed it.
        let result = Config::load(&self.paths, chamber).and_then(|mut config| {
            change(&mut config)?;
            config.save(&self.paths, chamber)?;
            Ok(config)
        });
        match result {
            Ok(config) => {
                if let Some(chamber) = self.chambers.iter_mut().find(|c| c.name == chamber) {
                    chamber.config = config;
                }
                self.message = None;
                self.load_pictures(cx);
                cx.notify();
                true
            }
            Err(error) => {
                self.fail(error, cx);
                false
            }
        }
    }

    pub fn edit_variables(
        &mut self,
        target: &Target,
        change: impl FnOnce(&mut BTreeMap<String, String>) -> penning_core::Result<()>,
        cx: &mut Context<Self>,
    ) -> bool {
        if *target != Target::Global {
            let change = |config: &mut Config| change(variables(config, target)?);
            return self.edit(target.chamber(), change, cx);
        }
        let result = Global::load(&self.paths).and_then(|mut global| {
            change(&mut global.variables)?;
            global.save(&self.paths)?;
            Ok(global)
        });
        match result {
            Ok(global) => {
                self.global = global;
                self.message = None;
                cx.notify();
                true
            }
            Err(error) => {
                self.fail(error, cx);
                false
            }
        }
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.changes += 1;
        match look(&self.paths) {
            Ok(chambers) => self.update(chambers, cx),
            Err(error) => self.fail(error, cx),
        }
    }

    pub fn open(&mut self, place: Place, window: &mut Window, cx: &mut Context<Self>) {
        self.close_settings(cx);
        self.menu = None;
        self.new_chamber = None;
        self.place = place;
        self.search
            .update(cx, |search, cx| search.set_value("", window, cx));
        self.shelf.set_offset(Point::default());
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub fn select(&mut self, key: Key, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = Some(key);
        // So the arrow keys continue from here.
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn is_shelf_in_front(&self) -> bool {
        self.settings.is_none()
            && self.menu.is_none()
            && self.question.is_none()
            && self.new_chamber.is_none()
    }

    fn step(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        // Text fields need the arrow keys themselves.
        if !self.is_shelf_in_front() || self.search.focus_handle(cx).is_focused(window) {
            cx.propagate();
            return;
        }
        let listed = self.listed(cx);
        let current = self.current(&listed);
        let Some(index) = listed.iter().position(|key| Some(key) == current.as_ref()) else {
            return;
        };
        let next = index.checked_add_signed(by);
        if let Some((next, key)) = next.and_then(|next| Some((next, listed.get(next)?))) {
            self.shelf.scroll_to_item(next);
            self.select(key.clone(), window, cx);
        }
    }

    pub fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        self.step(-1, window, cx);
    }

    pub fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        self.step(1, window, cx);
    }

    pub fn up(&mut self, _: &Up, window: &mut Window, cx: &mut Context<Self>) {
        self.step(-self.columns.cast_signed(), window, cx);
    }

    pub fn down(&mut self, _: &Down, window: &mut Window, cx: &mut Context<Self>) {
        self.step(self.columns.cast_signed(), window, cx);
    }

    /// If a button has the focus, it gets the key instead.
    pub fn play(&mut self, _: &Play, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_shelf_in_front() || !self.focus.is_focused(window) {
            cx.propagate();
            return;
        }
        if let Some(key) = self.current(&self.listed(cx)) {
            self.start(key, cx);
        }
    }

    pub fn open_settings(
        &mut self,
        target: Target,
        category: &'static str,
        cx: &mut Context<Self>,
    ) {
        self.close_settings(cx);
        self.menu = None;
        if target == Target::Global {
            match Global::load(&self.paths) {
                Ok(global) => self.global = global,
                Err(error) => self.fail(error, cx),
            }
            if category == "Proton" {
                self.look_for_releases(cx);
            }
        }
        self.settings = Some(Settings { target, category });
        cx.notify();
    }

    pub fn close_settings(&mut self, cx: &mut Context<Self>) {
        self.save_fields(cx);
        self.fields.clear();
        self.custom.clear();
        self.sharpness = None;
        self.artwork = None;
        self.key_field = None;
        self.winetricks = None;
        self.settings = None;
        cx.notify();
    }

    pub fn leave(&mut self, _: &Leave, window: &mut Window, cx: &mut Context<Self>) {
        if self.question.take().is_some() {
            // Only close the question.
        } else if self.menu.take().is_some() || self.new_chamber.take().is_some() {
            self.focus.focus(window, cx);
        } else if self.settings.is_some() {
            self.close_settings(cx);
            self.focus.focus(window, cx);
        } else if self.message.take().is_none() {
            let searching = !self.search.read(cx).value().is_empty();
            let place = if searching {
                self.place.clone()
            } else {
                Place::Favourites
            };
            self.open(place, window, cx);
        }
        cx.notify();
    }

    pub fn find(&mut self, _: &Find, window: &mut Window, cx: &mut Context<Self>) {
        self.open(Place::Favourites, window, cx);
        self.search
            .update(cx, |search, cx| search.focus(window, cx));
    }

    pub fn toggle(&mut self, key: Key, cx: &mut Context<Self>) {
        if self.is_running(&key) {
            self.stop(key, cx);
        } else {
            self.start(key, cx);
        }
    }

    pub fn start(&mut self, key: Key, cx: &mut Context<Self>) {
        if !self.is_running(&key)
            && !self.starting.contains(&key)
            && let Some(program) = self.program(&key).cloned()
        {
            self.selected = Some(key.clone());
            self.starting.insert(key.clone());
            self.launch(
                key.chamber.clone(),
                Program::Saved(program),
                Some(key),
                false,
                cx,
            );
        }
    }

    fn stop(&mut self, key: Key, cx: &mut Context<Self>) {
        self.in_background(cx, move |paths| {
            chamber::stop_program(paths, &key.chamber, &key.name)
        });
    }

    /// On the favourites page that's only the favourites. On the others it's
    /// whole chambers.
    pub fn stop_all_shown(&mut self, cx: &mut Context<Self>) {
        if self.place == Place::Favourites {
            let running: Vec<_> = self
                .programs()
                .filter(|(key, program)| program.favourite && self.is_running(key))
                .map(|(key, _)| key)
                .collect();
            for key in running {
                self.stop(key, cx);
            }
            return;
        }
        let running: Vec<_> = self
            .chambers
            .iter()
            .filter(|chamber| chamber.is_running)
            .map(|chamber| chamber.name.clone())
            .filter(|name| match &self.place {
                Place::Chamber(shown) => shown == name,
                _ => true,
            })
            .collect();
        for name in running {
            self.in_background(cx, move |paths| chamber::stop(paths, &name));
        }
    }

    pub fn run(&mut self, chamber: String, command: Vec<OsString>, cx: &mut Context<Self>) {
        self.launch(chamber, Program::Windows(command), None, false, cx);
    }

    pub fn restart(&mut self, chamber: String, command: Vec<OsString>, cx: &mut Context<Self>) {
        self.launch(chamber, Program::Windows(command), None, true, cx);
    }

    fn launch(
        &mut self,
        chamber: String,
        program: Program,
        key: Option<Key>,
        stop: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(config) = self.chamber(&chamber).map(|c| c.config.clone()) else {
            return;
        };
        self.message = None;
        cx.notify();
        let launch = Launch {
            chamber,
            config,
            program,
            // Closing the window must not close the game.
            detached: true,
        };
        let paths = self.paths.clone();
        cx.spawn(async move |this, cx| {
            let (result, launch) = cx
                .background_executor()
                .spawn(async move {
                    let run = || {
                        if stop && chamber::is_running(&paths, &launch.chamber)? {
                            chamber::stop(&paths, &launch.chamber)?;
                        }
                        chamber::run(&paths, &launch)
                    };
                    (run(), launch)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(key) = &key {
                    this.starting.remove(key);
                }
                match (result, launch.program) {
                    (Ok(_), _) => this.reload(cx),
                    (Err(Error::Hidden(file)), Program::Windows(command)) => {
                        this.question = Some(Question::Restart {
                            chamber: launch.chamber,
                            command,
                            file,
                        });
                    }
                    (Err(error), _) => this.fail(error, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn in_background(
        &mut self,
        cx: &mut Context<Self>,
        work: impl FnOnce(&Paths) -> penning_core::Result<()> + Send + 'static,
    ) {
        let paths = self.paths.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { work(&paths) })
                .await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(()) => {
                    this.reload(cx);
                    // Some of this isn't about chambers, like Proton versions.
                    cx.notify();
                }
                Err(error) => this.fail(error, cx),
            });
        })
        .detach();
    }

    fn pick(
        &mut self,
        folder: bool,
        start: Option<PathBuf>,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, PathBuf, &mut Context<Self>) + 'static,
    ) {
        self.menu = None;
        let start = start.filter(|start| start.is_dir());
        cx.spawn(async move |this, cx| {
            let picked = picker::pick(folder, start.as_deref(), cx).await;
            let _ = this.update(cx, |this, cx| match picked {
                Ok(Some(path)) => then(this, path, cx),
                Ok(None) => {}
                Err(error) => this.fail(error, cx),
            });
        })
        .detach();
    }

    pub fn pick_program(&mut self, key: Key, cx: &mut Context<Self>) {
        let start = self.c_drive(&key.chamber);
        self.pick(false, start, cx, move |this, file, cx| {
            let file = file.to_string_lossy();
            this.save_text(&Target::Program(key), &Field::Path, &file, cx);
        });
    }

    pub fn run_file(&mut self, chamber: String, cx: &mut Context<Self>) {
        self.pick(false, None, cx, |this, file, cx| {
            this.run(chamber, vec![file.into()], cx);
        });
    }

    fn c_drive(&self, chamber: &str) -> Option<PathBuf> {
        let folder = self.paths.chamber(chamber).ok()?;
        Some(folder.join("prefix/drive_c"))
    }

    pub fn open_drive(&mut self, chamber: &str, cx: &mut Context<Self>) {
        self.menu = None;
        match self.paths.chamber(chamber) {
            Ok(folder) => {
                let c_drive = folder.join("prefix/drive_c");
                if c_drive.is_dir() {
                    cx.open_with_system(&c_drive);
                } else {
                    self.fail("Nothing has run in this chamber yet, so C: is empty", cx);
                }
            }
            Err(error) => self.fail(error, cx),
        }
        cx.notify();
    }

    pub fn open_program_folder(&mut self, key: &Key, cx: &mut Context<Self>) {
        self.menu = None;
        match self.program_folder(key) {
            Ok(folder) => cx.open_with_system(&folder),
            Err(error) => self.fail(error, cx),
        }
        cx.notify();
    }

    fn program_folder(&self, key: &Key) -> penning_core::Result<PathBuf> {
        let program = self
            .program(key)
            .ok_or_else(|| Error::Refused(format!("there is no program called {}", key.name)))?;
        let prefix = self.paths.chamber(&key.chamber)?.join("prefix");
        let file = find_file(program.path.as_ref(), &prefix)?.ok_or_else(|| {
            Error::Refused(format!(
                "Wine looks up {} itself, so its folder isn't known",
                program.path
            ))
        })?;
        file.parent()
            .filter(|folder| folder.is_dir())
            .map(PathBuf::from)
            .ok_or_else(|| Error::Refused(format!("the folder of {} is gone", file.display())))
    }

    pub fn share_folder(&mut self, chamber: String, cx: &mut Context<Self>) {
        self.pick(true, None, cx, move |this, path, cx| {
            this.edit(
                &chamber,
                |config| {
                    config.share(penning_core::sandbox::Share {
                        path,
                        writable: false,
                    });
                    Ok(())
                },
                cx,
            );
        });
    }

    pub fn free_name(&self, chamber: &str, name: &str) -> String {
        let config = self.chamber(chamber).map(|c| &c.config);
        let taken = |name: &str| config.is_some_and(|c| c.program(Some(name)).is_ok());
        (1..)
            .map(|n| match n {
                1 => name.to_string(),
                n => format!("{name} {n}"),
            })
            .find(|name| !taken(name))
            .expect("some number is free")
    }

    pub fn add_program(&mut self, chamber: String, cx: &mut Context<Self>) {
        let start = self.c_drive(&chamber);
        self.pick(false, start, cx, move |this, file, cx| {
            let Ok(folder) = this.paths.chamber(&chamber) else {
                return;
            };
            let stem = file.file_stem().unwrap_or_default().to_string_lossy();
            let name = this.free_name(&chamber, &stem);
            let key = Key {
                chamber: chamber.clone(),
                name: name.clone(),
            };
            let added = this.edit(
                &chamber,
                |config| {
                    let path = program_path(file.as_os_str(), &folder.join("prefix"))?;
                    config.add(Shortcut::new(name, path))
                },
                cx,
            );
            if added {
                this.selected = Some(key.clone());
                this.find_artwork(key.clone(), cx);
                this.open_settings(Target::Program(key), "General", cx);
            }
        });
    }

    pub fn remove_program(&mut self, key: Key, cx: &mut Context<Self>) {
        if self.is_running(&key) {
            return self.fail(format!("{} is running", key.name), cx);
        }
        // Otherwise the pictures would be left behind.
        for picture in [Picture::Cover, Picture::Banner, Picture::Logo] {
            self.set_picture(&key, picture, None, cx);
        }
        let removed = self.edit(
            &key.chamber,
            |config| config.remove(&key.name).map(|_| ()),
            cx,
        );
        if removed {
            self.pictures.remove(&key);
            self.fields.clear();
            self.settings = None;
        }
    }

    pub fn pick_picture(&mut self, key: Key, picture: Picture, cx: &mut Context<Self>) {
        self.pick(false, None, cx, move |this, file, cx| {
            this.set_picture(&key, picture, Some(file), cx);
        });
    }

    pub fn set_picture(
        &mut self,
        key: &Key,
        picture: Picture,
        file: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let result = art::set(
            &self.paths,
            &key.chamber,
            &key.name,
            picture,
            file.as_deref(),
        );
        match result {
            Ok(()) => self.reload(cx),
            Err(error) => self.fail(error, cx),
        }
    }

    pub fn name_chamber(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| InputState::new(window, cx));
        input.update(cx, |input, cx| input.focus(window, cx));
        let created = cx.subscribe_in(&input, window, |this, input, event, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                let name = input.read(cx).value().trim().to_string();
                match Config::default().create(&this.paths, &name) {
                    Ok(chamber) => {
                        this.message = None;
                        this.reload(cx);
                        this.open(Place::Chamber(chamber), window, cx);
                    }
                    Err(error) => this.fail(error, cx),
                }
            }
        });
        self._subscriptions.truncate(1);
        self._subscriptions.push(created);
        self.new_chamber = Some(input);
        cx.notify();
    }

    pub fn rename_chamber(&mut self, chamber: &str, name: &str, cx: &mut Context<Self>) {
        match config::rename(&self.paths, chamber, name) {
            Ok(()) => self.reload(cx),
            Err(error) => self.fail(error, cx),
        }
    }

    pub fn rename_program(&mut self, key: &Key, name: &str, cx: &mut Context<Self>) -> bool {
        if self.is_running(key) {
            self.fail(format!("{} is running", key.name), cx);
            return false;
        }
        let renamed = self.edit(&key.chamber, |config| config.rename(&key.name, name), cx);
        if renamed {
            self.move_keys(cx, |other| {
                if other == key {
                    other.name = name.into();
                }
            });
            // It was added under its file name, so artwork may not have been
            // found.
            let key = Key {
                chamber: key.chamber.clone(),
                name: name.into(),
            };
            if self.program(&key).is_some_and(|p| p.art.is_empty()) {
                self.find_artwork(key, cx);
            }
        }
        renamed
    }

    /// The selection and pictures have to survive a rename.
    fn move_keys(&mut self, cx: &mut Context<Self>, change: impl Fn(&mut Key)) {
        let pictures = std::mem::take(&mut self.pictures);
        self.pictures = pictures
            .into_iter()
            .map(|(mut key, pictures)| {
                change(&mut key);
                (key, pictures)
            })
            .collect();
        if let Some(selected) = &mut self.selected {
            change(selected);
        }
        if let Some(Settings {
            target: Target::Program(key),
            ..
        }) = &mut self.settings
        {
            change(key);
        }
        cx.notify();
    }

    pub fn field(
        &mut self,
        field: Field,
        value: &str,
        hint: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let entry = self.fields.entry(field.clone()).or_insert_with(|| {
            let checked = field.clone();
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(hint)
                    .validate(move |text, _| checked.accepts(text))
            });
            let changes = cx.subscribe(&input, move |this, _, event, cx| match event {
                // Don't add it yet when the user moves from the name to the
                // value.
                InputEvent::PressEnter { .. } if is_new(&field) => this.add_variable(cx),
                InputEvent::Blur if is_new(&field) => {}
                InputEvent::Blur | InputEvent::PressEnter { .. } => this.save_field(&field, cx),
                _ => {}
            });
            TextField {
                input,
                synced_value: None,
                _changes: changes,
            }
        });
        if entry.synced_value.as_deref() != Some(value) {
            entry.synced_value = Some(value.into());
            let input = entry.input.clone();
            if input.read(cx).value() != value {
                input.update(cx, |input, cx| {
                    input.set_value(value.to_string(), window, cx)
                });
            }
            return input;
        }
        entry.input.clone()
    }

    fn save_field(&mut self, field: &Field, cx: &mut Context<Self>) {
        let Some(settings) = self.settings.clone() else {
            return;
        };
        let Some(entry) = self.fields.get(field) else {
            return;
        };
        let text = entry.input.read(cx).value().to_string();
        if entry.synced_value.as_deref() == Some(text.as_str()) || entry.synced_value.is_none() {
            return;
        }
        // Show the saved value again, whether it's the new one or not.
        self.fields
            .get_mut(field)
            .expect("it was just read")
            .synced_value = None;
        self.save_text(&settings.target, field, text.trim(), cx);
        cx.notify();
    }

    fn save_fields(&mut self, cx: &mut Context<Self>) {
        let fields: Vec<Field> = self.fields.keys().cloned().collect();
        for field in fields.iter().filter(|field| !is_new(field)) {
            self.save_field(field, cx);
        }
        self.add_variable(cx);
    }

    /// Right is sharper, but gamescope counts the other way.
    pub fn sharpness_slider(
        &mut self,
        sharpness: u8,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<SliderState> {
        let most = f32::from(SOFTEST_SHARPNESS);
        let value = most - f32::from(sharpness.min(SOFTEST_SHARPNESS));
        let entry = self.sharpness.get_or_insert_with(|| {
            let slider = cx.new(|_| {
                SliderState::new()
                    .min(0.)
                    .max(most)
                    .step(1.)
                    .default_value(value)
            });
            let changes = cx.subscribe(&slider, move |this, _, event, cx| match event {
                SliderEvent::Change(_) => cx.notify(),
                SliderEvent::Release(value) => {
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    this.save_sharpness((most - value.end()).round() as u8, cx);
                }
            });
            Sharpness {
                slider,
                synced_value: sharpness,
                _changes: changes,
            }
        });
        // While it's being dragged, the slider is ahead of the saved value.
        if entry.synced_value != sharpness {
            entry.synced_value = sharpness;
            entry
                .slider
                .update(cx, |slider, cx| slider.set_value(value, window, cx));
        }
        entry.slider.clone()
    }
}

fn is_new(field: &Field) -> bool {
    matches!(field, Field::NewName | Field::NewValue)
}

pub fn refused(reason: String) -> Error {
    Error::Refused(reason)
}

#[cfg(test)]
mod tests {
    // No glob import here, because GPUI's own `test` would replace the usual
    // one.
    use super::{Key, Listed, Order, Played};

    #[test]
    fn programs_are_sorted_without_trading_places() {
        let listed = |name: &str, running, last, seconds| Listed {
            key: Key {
                chamber: "main".into(),
                name: name.into(),
            },
            running,
            played: Played { seconds, last },
        };
        let sorted = |order: Order| {
            let mut all = vec![
                listed("beta", true, 50, 90),
                listed("Alpha", true, 60, 7200),
                listed("delta", false, 0, 0),
                listed("Gamma", false, 70, 100),
            ];
            order.sort(&mut all);
            let names: Vec<_> = all.into_iter().map(|p| p.key.name).collect();
            names.join(" ")
        };
        assert_eq!(sorted(Order::Recent), "beta Alpha Gamma delta");
        assert_eq!(sorted(Order::Name), "Alpha beta delta Gamma");
        assert_eq!(sorted(Order::PlayTime), "Alpha beta Gamma delta");
    }
}
