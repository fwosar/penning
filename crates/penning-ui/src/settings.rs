use std::collections::BTreeMap;

use gpui_kit::component::input::Input;
use gpui_kit::component::slider::Slider;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use penning_core::config::{Config, Display, LATEST};
use penning_core::gamescope::{Filter, Size};
use penning_core::launch::program_path;
use penning_core::options::{Direct3d, Options};
use penning_core::sandbox::Share;

use crate::icons::Icon;
use crate::state::{Key, Penning, Target, refused};
use crate::text;
use crate::theme::Colors;
use crate::widgets::{Action, button, menu, press};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Field {
    Name,
    Path,
    Arguments,
    Variable(String),
    NewName,
    NewValue,
    OutputWidth,
    OutputHeight,
    RenderWidth,
    RenderHeight,
    FrameLimit,
}

impl Field {
    pub fn accepts(&self, text: &str) -> bool {
        match self {
            Self::OutputWidth | Self::OutputHeight | Self::RenderWidth | Self::RenderHeight => {
                digits(text, 4)
            }
            Self::FrameLimit => digits(text, 4),
            // "NAME=value" can be pasted and is split up later.
            Self::NewName => {
                let name = text.split_once('=').map_or(text, |(name, _)| name);
                let is_part = |c: char| c.is_ascii_alphanumeric() || c == '_';
                name.chars().all(is_part) && !name.starts_with(|c: char| c.is_ascii_digit())
            }
            _ => true,
        }
    }
}

fn digits(text: &str, most: usize) -> bool {
    text.len() <= most && text.bytes().all(|b| b.is_ascii_digit())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Custom {
    Output,
    Render,
    FrameLimit,
}

const RESOLUTIONS: &[(u32, u32)] = &[
    (1280, 720),
    (1280, 800),
    (1600, 900),
    (1920, 1080),
    (1920, 1200),
    (2560, 1080),
    (2560, 1440),
    (2560, 1600),
    (3440, 1440),
    (3840, 1600),
    (3840, 2160),
    (5120, 1440),
    (5120, 2160),
];
const FRAME_LIMITS: &[u32] = &[30, 40, 60, 90, 120, 144, 165, 240];
const SIDE_RANGE: (u32, u32) = (160, 8192);
const FRAME_LIMIT_RANGE: (u32, u32) = (1, 1000);
pub const SOFTEST_SHARPNESS: u8 = 20;
const DEFAULT_SHARPNESS: u8 = 2;

const LIST_WIDTH: f32 = 230.;

type Choices = Vec<(SharedString, Action)>;

pub enum Control {
    Switch(bool, Action),
    /// A few options next to each other, and which one is selected.
    Choice(usize, Choices),
    Select(SharedString, Choices),
    Text(Field, String),
    /// Number fields, with text between or after them.
    Numbers(Vec<(Field, &'static str, u32)>, &'static str),
    Sharpness(u8),
    NewVariable,
    Button(Icon, &'static str, Action),
    Status(SharedString),
}

pub struct Row {
    label: SharedString,
    control: Control,
    /// Goes back to the chamber's value, if this one differs.
    reset: Option<Action>,
    extra: Option<(Icon, &'static str, Action)>,
}

impl Row {
    pub fn new(label: impl Into<SharedString>, control: Control) -> Self {
        Self {
            label: label.into(),
            control,
            reset: None,
            extra: None,
        }
    }

    pub fn with(mut self, icon: Icon, label: &'static str, action: Action) -> Self {
        self.extra = Some((icon, label, action));
        self
    }
}

type Access = fn(&mut Options) -> &mut Option<bool>;

/// The last value is what Proton does if the option isn't set.
const GRAPHICS: &[(&str, Access, bool)] = &[
    ("Low latency", |options| &mut options.low_latency, false),
    ("vkBasalt effects", |options| &mut options.vkbasalt, false),
    ("MangoHud overlay", |options| &mut options.mangohud, false),
    ("Upgrade FSR to FSR 4", |options| &mut options.fsr4, false),
    ("Upgrade XeSS", |options| &mut options.xess, false),
    ("OptiScaler", |options| &mut options.optiscaler, false),
];
const SYSTEM: &[(&str, Access, bool)] = &[
    ("GameMode", |options| &mut options.gamemode, false),
    ("NTSync", |options| &mut options.ntsync, true),
    ("WoW64 mode", |options| &mut options.wow64, false),
    (
        "Controllers through SDL",
        |options| &mut options.sdl_input,
        false,
    ),
    ("Proton log", |options| &mut options.log, false),
];

fn change(
    chamber: &str,
    change: impl Fn(&mut Config) -> penning_core::Result<()> + 'static,
) -> Action {
    let chamber = chamber.to_string();
    Box::new(move |this, _, cx| {
        this.edit(&chamber, &change, cx);
    })
}

fn change_options(target: &Target, change: impl Fn(&mut Options) + 'static) -> Action {
    let target = target.clone();
    let chamber = target.chamber().to_string();
    self::change(&chamber, move |config| {
        change(match &target {
            Target::Global | Target::Chamber(_) => &mut config.options,
            Target::Program(key) => &mut config.program_mut(&key.name)?.options,
        });
        Ok(())
    })
}

/// `current` has to be one of the options.
fn choice<T: Copy + PartialEq + 'static>(
    current: T,
    choices: &[(&'static str, T)],
    choose: impl Fn(T) -> Action,
) -> Control {
    let index = choices.iter().position(|(_, value)| *value == current);
    let choices = choices
        .iter()
        .map(|&(label, value)| (label.into(), choose(value)))
        .collect();
    Control::Choice(index.unwrap_or_default(), choices)
}

fn select<T: Copy + PartialEq + 'static>(
    current: T,
    choices: &[(SharedString, T)],
    choose: impl Fn(T) -> Action,
) -> Control {
    let shown = choices.iter().find(|(_, value)| *value == current);
    let shown = shown.map(|(label, _)| label.clone()).unwrap_or_default();
    let choices = choices
        .iter()
        .map(|(label, value)| (label.clone(), choose(*value)))
        .collect();
    Control::Select(shown, choices)
}

pub fn variables<'a>(
    config: &'a mut Config,
    target: &Target,
) -> penning_core::Result<&'a mut BTreeMap<String, String>> {
    Ok(match target {
        Target::Global => return Err(refused("this is no chamber".into())),
        Target::Chamber(_) => &mut config.variables,
        Target::Program(key) => &mut config.program_mut(&key.name)?.variables,
    })
}

fn size_label(size: Size) -> String {
    format!("{} × {}", size.width, size.height)
}

impl Penning {
    pub fn settings_page(
        &mut self,
        colors: &Colors,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let settings = self.settings.clone().expect("settings are open");
        let rows: Vec<_> = match (&settings.target, settings.category) {
            (Target::Program(key), "Artwork") => {
                vec![
                    self.artwork_page(key, colors, window, cx)
                        .into_any_element(),
                ]
            }
            (Target::Chamber(name), "Winetricks") => {
                vec![
                    self.winetricks_page(name, colors, window, cx)
                        .into_any_element(),
                ]
            }
            (Target::Global, "Artwork") => {
                vec![self.key_page(colors, window, cx).into_any_element()]
            }
            (Target::Global, category) => self
                .global_rows(category)
                .into_iter()
                .map(|row| self.row(row, colors, window, cx).into_any_element())
                .collect(),
            (target, category) => self
                .rows(target, category, display_size(window, cx))
                .into_iter()
                .map(|row| self.row(row, colors, window, cx).into_any_element())
                .collect(),
        };
        div()
            .w_full()
            .px(px(22.))
            .pt(px(10.))
            .pb(px(20.))
            .children(rows)
    }

    fn rows(&self, target: &Target, category: &str, display: Option<Size>) -> Vec<Row> {
        let Some(chamber) = self.chamber(target.chamber()) else {
            return Vec::new();
        };
        let (name, config) = (&chamber.name, &chamber.config);
        match (category, target) {
            ("General", Target::Chamber(_)) => self.chamber_rows(name, config),
            ("General", Target::Program(key)) => self.program_rows(key),
            ("Display", _) => self.display_rows(name, config, display),
            ("Access", _) => access_rows(name, config),
            ("Graphics", _) => {
                let mut rows = vec![hdr_row(target, config)];
                rows.extend(
                    GRAPHICS
                        .iter()
                        .map(|option| switch_row(target, config, option)),
                );
                rows.push(direct3d_row(target, config));
                rows
            }
            ("Environment", _) => {
                let mut config = config.clone();
                let variables = variables(&mut config, target).map(std::mem::take);
                variable_rows(target, variables.unwrap_or_default())
            }
            _ => SYSTEM
                .iter()
                .map(|option| switch_row(target, config, option))
                .collect(),
        }
    }

    pub fn add_variable(&mut self, cx: &mut Context<Self>) {
        let Some(settings) = self.settings.clone() else {
            return;
        };
        let typed = |field| {
            let entry = self.fields.get(&field);
            entry.map_or(String::new(), |entry| {
                entry.input.read(cx).value().to_string()
            })
        };
        let (mut name, mut value) = (typed(Field::NewName), typed(Field::NewValue));
        if let Some((before, after)) = name.split_once('=') {
            value = format!("{after}{value}");
            name = before.to_string();
        }
        if name.is_empty() {
            return;
        }
        let add = |variables: &mut BTreeMap<String, String>| {
            if variables.contains_key(&name) {
                return Err(refused(format!("there already is a “{name}”")));
            }
            variables.insert(name, value.trim().to_string());
            Ok(())
        };
        if self.edit_variables(&settings.target, add, cx) {
            self.fields.remove(&Field::NewName);
            self.fields.remove(&Field::NewValue);
        }
    }

    fn chamber_rows(&self, name: &str, config: &Config) -> Vec<Row> {
        let mut versions = vec![LATEST.to_string()];
        versions.extend(self.paths.proton_versions().unwrap_or_default());
        let show = |version: &str| match version {
            LATEST => SharedString::from("Latest"),
            version => version.to_string().into(),
        };
        let choices = versions
            .into_iter()
            .map(|version| {
                let label = show(&version);
                let action = change(name, move |config| {
                    config.proton = version.clone();
                    Ok(())
                });
                (label, action)
            })
            .collect();
        let mut rows = vec![
            Row::new(
                "Name",
                Control::Text(Field::Name, config.title(name).into()),
            ),
            Row::new("Proton", Control::Select(show(&config.proton), choices)).with(
                Icon::Download,
                "Get other versions",
                Box::new(|this, _, cx| this.open_settings(Target::Global, "Proton", cx)),
            ),
        ];
        let name = name.to_string();
        rows.push(Row::new(
            "Delete chamber",
            Control::Button(
                Icon::Trash,
                "Delete",
                Box::new(move |this, window, cx| this.ask_to_delete(&name, window, cx)),
            ),
        ));
        rows
    }

    fn program_rows(&self, key: &Key) -> Vec<Row> {
        let Some(program) = self.program(key) else {
            return Vec::new();
        };
        let arguments = text::join(program.arguments.iter().map(String::as_str));
        let (name, favourite) = (key.name.clone(), program.favourite);
        let (same, launcher) = (key.name.clone(), program.launcher);
        let mut rows = vec![
            Row::new("Name", Control::Text(Field::Name, key.name.clone())),
            Row::new("Path", Control::Text(Field::Path, program.path.clone())).with(
                Icon::Folder,
                "Choose file",
                Box::new({
                    let key = key.clone();
                    move |this, _, cx| this.pick_program(key.clone(), cx)
                }),
            ),
            Row::new("Arguments", Control::Text(Field::Arguments, arguments)),
            Row::new(
                "Favourite",
                Control::Switch(
                    favourite,
                    change(&key.chamber, move |config| {
                        config.program_mut(&name)?.favourite = !favourite;
                        Ok(())
                    }),
                ),
            ),
            Row::new(
                "In application launcher",
                Control::Switch(
                    launcher,
                    change(&key.chamber, move |config| {
                        config.program_mut(&same)?.launcher = !launcher;
                        Ok(())
                    }),
                ),
            ),
        ];
        let key = key.clone();
        rows.push(Row::new(
            "Remove from Penning",
            Control::Button(
                Icon::Clear,
                "Remove",
                Box::new(move |this, _, cx| this.remove_program(key.clone(), cx)),
            ),
        ));
        rows
    }

    pub fn save_text(
        &mut self,
        target: &Target,
        field: &Field,
        text: &str,
        cx: &mut Context<Self>,
    ) {
        // These can't be empty, so the old value comes back.
        let number = |(least, most): (u32, u32)| {
            let number = text.parse::<u32>().ok();
            number.map(|number| number.clamp(least, most))
        };
        let prefix = self.paths.chamber(target.chamber());
        match (field, target) {
            (Field::Name | Field::Path, _) if text.is_empty() => return,
            (Field::Name, Target::Chamber(name)) => {
                self.rename_chamber(name, text, cx);
                return;
            }
            (Field::Name, Target::Program(key)) => {
                self.rename_program(key, text, cx);
                return;
            }
            (Field::Variable(name), _) => {
                let change = |variables: &mut BTreeMap<String, String>| {
                    if let Some(value) = variables.get_mut(name) {
                        *value = text.into();
                    }
                    Ok(())
                };
                self.edit_variables(target, change, cx);
                return;
            }
            _ => {}
        }
        let change = |config: &mut Config| {
            let gamescope = &mut config.gamescope;
            match (field, target) {
                (Field::Path, Target::Program(key)) => {
                    let path = program_path(text.as_ref(), &prefix?.join("prefix"))?;
                    config.program_mut(&key.name)?.path = path;
                }
                (Field::Arguments, Target::Program(key)) => {
                    config.program_mut(&key.name)?.arguments =
                        text::split(text).map_err(refused)?;
                }
                (Field::OutputWidth, _) => {
                    set_side(&mut gamescope.output, number(SIDE_RANGE), None)
                }
                (Field::OutputHeight, _) => {
                    set_side(&mut gamescope.output, None, number(SIDE_RANGE))
                }
                (Field::RenderWidth, _) => {
                    set_side(&mut gamescope.render, number(SIDE_RANGE), None)
                }
                (Field::RenderHeight, _) => {
                    set_side(&mut gamescope.render, None, number(SIDE_RANGE))
                }
                (Field::FrameLimit, _) => {
                    gamescope.frame_limit = number(FRAME_LIMIT_RANGE).or(gamescope.frame_limit);
                }
                _ => {}
            }
            Ok(())
        };
        self.edit(target.chamber(), change, cx);
    }

    pub fn save_sharpness(&mut self, sharpness: u8, cx: &mut Context<Self>) {
        if let Some(settings) = self.settings.clone() {
            let change = |config: &mut Config| {
                config.gamescope.sharpness = Some(sharpness);
                Ok(())
            };
            self.edit(settings.target.chamber(), change, cx);
        }
    }

    fn text_box(
        &mut self,
        field: Field,
        label: impl Into<SharedString>,
        value: &str,
        colors: &Colors,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let hint = match field {
            Field::NewName => "Name",
            Field::NewValue => "Value",
            _ => "",
        };
        let input = self.field(field, value, hint, window, cx);
        div()
            .h(px(36.))
            .flex()
            .items_center()
            .rounded(px(6.))
            .border_1()
            .border_color(colors.edge)
            .bg(colors.field)
            .child(
                Input::new(&input)
                    .appearance(false)
                    .aria_label(label.into()),
            )
    }

    pub fn row(
        &mut self,
        row: Row,
        colors: &Colors,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let label = row.label.clone();
        let id = |part: &str| SharedString::from(format!("{part}-{label}"));
        let overridden = row.reset.is_some();
        let reset = row.reset.map(|reset| {
            small(
                id("reset"),
                "Use the chamber's setting",
                Icon::Reset,
                colors.accent,
            )
            .on_click(cx.listener(move |this, _, window, cx| reset(this, window, cx)))
        });
        let control =
            match row.control {
                Control::Switch(on, flip) => {
                    let (track, knob) = if on {
                        (colors.accent, colors.on_accent)
                    } else {
                        (colors.switch_off, colors.background)
                    };
                    press(id("switch"), label.clone())
                        .role(Role::Switch)
                        .aria_toggled(if on { Toggled::True } else { Toggled::False })
                        .w(px(44.))
                        .h(px(26.))
                        .p(px(4.))
                        .rounded_full()
                        .bg(track)
                        .when(on, |track| track.justify_end())
                        .child(div().size(px(18.)).rounded_full().bg(knob))
                        .on_click(cx.listener(move |this, _, window, cx| flip(this, window, cx)))
                        .into_any_element()
                }
                Control::Choice(current, choices) => div()
                    .id(id("choices"))
                    .role(Role::RadioGroup)
                    .aria_label(label.clone())
                    .flex_none()
                    .flex()
                    .gap(px(2.))
                    .p(px(3.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(colors.edge)
                    .bg(colors.field)
                    .children(
                        choices
                            .into_iter()
                            .enumerate()
                            .map(|(index, (name, choose))| {
                                let chosen = index == current;
                                press((id("choice"), index), name.clone())
                                    .role(Role::RadioButton)
                                    .aria_toggled(if chosen {
                                        Toggled::True
                                    } else {
                                        Toggled::False
                                    })
                                    .h(px(28.))
                                    .px(px(12.))
                                    .rounded(px(5.))
                                    .text_color(if chosen { colors.accent } else { colors.muted })
                                    .when(chosen, |choice| {
                                        choice.bg(colors.selected).font_weight(FontWeight::SEMIBOLD)
                                    })
                                    .child(name)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        choose(this, window, cx)
                                    }))
                            }),
                    )
                    .into_any_element(),
                Control::Select(value, choices) => {
                    let name = id("select");
                    let open = self.menu.as_ref() == Some(&name);
                    let list = open.then(|| {
                        menu(id("choice"), choices, LIST_WIDTH, 36., colors, cx).into_any_element()
                    });
                    div()
                        .relative()
                        .flex_none()
                        .child(
                            press(name.clone(), label.clone())
                                .role(Role::ComboBox)
                                .aria_value(value.clone())
                                .aria_expanded(open)
                                .justify_between()
                                .gap(px(8.))
                                .w(px(LIST_WIDTH))
                                .h(px(36.))
                                .px(px(10.))
                                .rounded(px(6.))
                                .border_1()
                                .border_color(colors.edge)
                                .bg(colors.field)
                                .child(div().min_w_0().truncate().child(value))
                                .child(Icon::Down.draw(14., colors.muted))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.menu = Some(name.clone());
                                    cx.notify();
                                })),
                        )
                        .children(list)
                        .into_any_element()
                }
                Control::Text(field, value) => self
                    .text_box(field, label.clone(), &value, colors, window, cx)
                    .w(px(380.))
                    .min_w(px(120.))
                    .into_any_element(),
                Control::Numbers(numbers, unit) => {
                    let several = numbers.len() > 1;
                    let mut line = div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(8.))
                        .text_color(colors.muted);
                    for (index, (field, name, value)) in numbers.into_iter().enumerate() {
                        if several && index > 0 {
                            line = line.child(unit);
                        }
                        let number = self
                            .text_box(field, name, &value.to_string(), colors, window, cx)
                            .w(px(90.))
                            .text_color(colors.text);
                        line = line.child(number);
                    }
                    line.when(!several, |line| line.child(unit))
                        .into_any_element()
                }
                Control::Sharpness(value) => {
                    let slider = self.sharpness_slider(value, window, cx);
                    let shown = slider.read(cx).value().end();
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(12.))
                        .w(px(LIST_WIDTH))
                        .child(
                            Slider::new(&slider)
                                .flex_1()
                                .accessibility_label(label.clone())
                                .bg(colors.accent)
                                .text_color(colors.text),
                        )
                        .child(div().w(px(44.)).text_right().child(format!(
                            "{:.0} %",
                            shown * 100. / f32::from(SOFTEST_SHARPNESS)
                        )))
                        .into_any_element()
                }
                Control::NewVariable => {
                    let name = self
                        .text_box(Field::NewName, "Name", "", colors, window, cx)
                        .w(px(170.))
                        .min_w(px(80.));
                    let value = self
                        .text_box(Field::NewValue, "Value", "", colors, window, cx)
                        .w(px(170.))
                        .min_w(px(80.));
                    div()
                        .flex()
                        .min_w_0()
                        .items_center()
                        .gap(px(8.))
                        .child(name)
                        .child(value)
                        .child(
                            button("add-variable", "Add", Icon::Plus, colors)
                                .h(px(36.))
                                .on_click(cx.listener(|this, _, _, cx| this.add_variable(cx))),
                        )
                        .into_any_element()
                }
                Control::Status(text) => div()
                    .min_w_0()
                    .truncate()
                    .text_color(colors.muted)
                    .child(text)
                    .into_any_element(),
                Control::Button(icon, name, action) => button(id(name), name, icon, colors)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        // The row may be gone afterwards, and the keyboard focus
                        // with it.
                        this.focus.focus(window, cx);
                        action(this, window, cx);
                    }))
                    .into_any_element(),
            };
        let extra = row.extra.map(|(icon, name, action)| {
            small(id(name), name, icon, colors.text)
                .bg(colors.button)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.focus.focus(window, cx);
                    action(this, window, cx);
                }))
        });
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .min_h(px(48.))
            .border_b_1()
            .border_color(colors.line)
            .child(
                div()
                    .flex_1()
                    .min_w(px(88.))
                    .truncate()
                    .when(overridden, |label| {
                        label
                            .font_weight(FontWeight::BOLD)
                            .text_color(colors.accent)
                    })
                    .child(row.label),
            )
            .children(reset)
            .child(control)
            .children(extra)
    }
}

pub fn variable_rows(target: &Target, variables: BTreeMap<String, String>) -> Vec<Row> {
    let mut rows: Vec<_> = variables
        .into_iter()
        .map(|(name, value)| {
            let control = Control::Text(Field::Variable(name.clone()), value);
            let target = target.clone();
            Row::new(name.clone(), control).with(
                Icon::Clear,
                "Remove variable",
                Box::new(move |this, _, cx| {
                    this.fields.remove(&Field::Variable(name.clone()));
                    let remove = |variables: &mut BTreeMap<String, String>| {
                        variables.remove(&name);
                        Ok(())
                    };
                    this.edit_variables(&target, remove, cx);
                }),
            )
        })
        .collect();
    rows.push(Row::new("New variable", Control::NewVariable));
    rows
}

pub fn small(
    id: impl Into<ElementId>,
    label: &'static str,
    icon: Icon,
    color: Hsla,
) -> Stateful<Div> {
    press(id, label)
        .justify_center()
        .w(px(44.))
        .h(px(36.))
        .rounded(px(8.))
        .child(icon.draw(15., color))
        .tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(label).build(window, cx)
        })
}

/// The options the target sets itself, and the ones that apply in the end.
fn options(target: &Target, config: &Config) -> (Options, Options) {
    match target {
        Target::Global | Target::Chamber(_) => (config.options.clone(), config.options.clone()),
        Target::Program(key) => {
            let own = config.program(Some(&key.name)).map(|p| p.options.clone());
            let own = own.unwrap_or_default();
            let all = own.or(&config.options);
            (own, all)
        }
    }
}

/// A chamber's options are the defaults, so there's nothing to reset them to.
fn reset<T: 'static>(
    target: &Target,
    own: Option<T>,
    clear: impl Fn(&mut Options) + 'static,
) -> Option<Action> {
    let overridden = matches!(target, Target::Program(_)) && own.is_some();
    overridden.then(|| change_options(target, clear))
}

fn switch_row(target: &Target, config: &Config, option: &(&'static str, Access, bool)) -> Row {
    let &(label, access, default) = option;
    let (mut own, mut all) = options(target, config);
    let on = access(&mut all).unwrap_or(default);
    let flip = change_options(target, move |options| *access(options) = Some(!on));
    Row {
        label: label.into(),
        control: Control::Switch(on, flip),
        extra: None,
        reset: reset(target, *access(&mut own), move |options| {
            *access(options) = None;
        }),
    }
}

/// Proton enables HDR by itself where it can, so there's a third state.
fn hdr_row(target: &Target, config: &Config) -> Row {
    let (own, all) = options(target, config);
    let mut choices = vec![("On", Some(true)), ("Off", Some(false))];
    if matches!(target, Target::Chamber(_)) || all.hdr.is_none() {
        choices.insert(0, ("Automatic", None));
    }
    Row {
        label: "HDR".into(),
        extra: None,
        control: choice(all.hdr, &choices, |hdr| {
            change_options(target, move |options| options.hdr = hdr)
        }),
        reset: reset(target, own.hdr, |options| options.hdr = None),
    }
}

fn direct3d_row(target: &Target, config: &Config) -> Row {
    let (own, all) = options(target, config);
    let choices = [("DXVK", Direct3d::Dxvk), ("WineD3D", Direct3d::Wined3d)];
    Row {
        label: "Direct3D".into(),
        extra: None,
        control: choice(
            all.direct3d.unwrap_or(Direct3d::Dxvk),
            &choices,
            |direct3d| change_options(target, move |options| options.direct3d = Some(direct3d)),
        ),
        reset: reset(target, own.direct3d, |options| options.direct3d = None),
    }
}

fn set_side(size: &mut Option<Size>, width: Option<u32>, height: Option<u32>) {
    if let Some(size) = size {
        size.width = width.unwrap_or(size.width);
        size.height = height.unwrap_or(size.height);
    }
}

fn display_size(window: &Window, cx: &App) -> Option<Size> {
    let bounds = window.display(cx)?.bounds();
    let pixels = |length: Pixels| {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let pixels = (f32::from(length) * window.scale_factor()).round() as u32;
        pixels
    };
    let size = Size {
        width: pixels(bounds.size.width),
        height: pixels(bounds.size.height),
    };
    (size.width > 0 && size.height > 0).then_some(size)
}

#[derive(Clone, Copy, PartialEq)]
enum Driver {
    Wayland,
    X11,
    Gamescope,
}

impl Penning {
    fn display_rows(&self, name: &str, config: &Config, display: Option<Size>) -> Vec<Row> {
        let gamescope = &config.gamescope;
        let driver = match config.display {
            _ if gamescope.enabled => Driver::Gamescope,
            Display::Wayland => Driver::Wayland,
            Display::X11 => Driver::X11,
        };
        let drivers = [
            ("Wayland", Driver::Wayland),
            ("X11", Driver::X11),
            ("Gamescope", Driver::Gamescope),
        ];
        let driver = choice(driver, &drivers, |driver| {
            change(name, move |config| {
                config.gamescope.enabled = driver == Driver::Gamescope;
                // By default, gamescope shows games in 1280x720.
                if config.gamescope.enabled && config.gamescope.output.is_none() {
                    config.gamescope.output = display;
                }
                match driver {
                    Driver::Wayland => config.display = Display::Wayland,
                    Driver::X11 => config.display = Display::X11,
                    // It has its own X server.
                    Driver::Gamescope => {}
                }
                Ok(())
            })
        });
        let mut rows = vec![Row::new("Show programs with", driver)];
        if !gamescope.enabled {
            return rows;
        }
        let flip = |label: &'static str, on: bool, access: fn(&mut Config) -> &mut bool| {
            let flip = change(name, move |config| {
                *access(config) = !on;
                Ok(())
            });
            Row::new(label, Control::Switch(on, flip))
        };
        rows.push(flip("Fullscreen", gamescope.fullscreen, |c| {
            &mut c.gamescope.fullscreen
        }));
        rows.extend(self.size_rows(
            name,
            Custom::Output,
            "Output resolution",
            "Default (1280 × 720)",
            gamescope.output,
            display,
        ));
        rows.extend(self.size_rows(
            name,
            Custom::Render,
            "Render resolution",
            "Same as output",
            gamescope.render,
            gamescope.output.or(display),
        ));
        let filters = [
            ("Automatic".into(), None),
            ("AMD FSR".into(), Some(Filter::Fsr)),
            ("NVIDIA NIS".into(), Some(Filter::Nis)),
            ("Linear (smooth)".into(), Some(Filter::Linear)),
            ("Nearest (pixelated)".into(), Some(Filter::Nearest)),
        ];
        let filter = select(gamescope.filter, &filters, |filter| {
            change(name, move |config| {
                config.gamescope.filter = filter;
                Ok(())
            })
        });
        rows.push(Row::new("Upscaler", filter));
        // The other filters don't sharpen.
        if matches!(gamescope.filter, Some(Filter::Fsr | Filter::Nis)) {
            let value = gamescope.sharpness.unwrap_or(DEFAULT_SHARPNESS);
            rows.push(Row::new("Sharpness", Control::Sharpness(value)));
        }
        rows.extend(self.frame_limit_rows(name, gamescope.frame_limit));
        rows.push(flip("Adaptive sync", gamescope.adaptive_sync, |c| {
            &mut c.gamescope.adaptive_sync
        }));
        rows.push(flip("Paste from desktop", gamescope.paste, |c| {
            &mut c.gamescope.paste
        }));
        rows
    }

    /// `reference` is the largest size that makes sense. For the output that's
    /// the display, and for the render size it's the output.
    fn size_rows(
        &self,
        chamber: &str,
        custom: Custom,
        label: &'static str,
        unset: &'static str,
        current: Option<Size>,
        reference: Option<Size>,
    ) -> Vec<Row> {
        let is_output = custom == Custom::Output;
        let set = |size: Option<Size>| {
            change(chamber, move |config| {
                let gamescope = &mut config.gamescope;
                *(if is_output {
                    &mut gamescope.output
                } else {
                    &mut gamescope.render
                }) = size;
                Ok(())
            })
        };
        let mut sizes: Vec<(SharedString, Option<Size>)> = vec![(unset.into(), None)];
        if let Some(display) = reference.filter(|_| is_output) {
            let label = format!("{} (this display)", size_label(display));
            sizes.push((label.into(), Some(display)));
        }
        for &(width, height) in RESOLUTIONS {
            let size = Size { width, height };
            // There's no point in showing more than the display has, or
            // rendering more than is shown.
            let fits = reference.is_none_or(|most| width <= most.width && height <= most.height);
            if fits && sizes.iter().all(|(_, other)| *other != Some(size)) {
                sizes.push((size_label(size).into(), Some(size)));
            }
        }
        let known = sizes.iter().any(|(_, size)| *size == current);
        let start = current.or(reference).unwrap_or(Size {
            width: 1920,
            height: 1080,
        });
        let list = select(current, &sizes, set);
        let control = self.with_custom(custom, list, known, set(Some(start)));
        let mut rows = vec![Row::new(label, control)];
        if let Some(size) = current.filter(|_| !known || self.custom.contains(&custom)) {
            let (width, height, label) = if is_output {
                (
                    Field::OutputWidth,
                    Field::OutputHeight,
                    "Output width × height",
                )
            } else {
                (
                    Field::RenderWidth,
                    Field::RenderHeight,
                    "Render width × height",
                )
            };
            let numbers = vec![
                (width, "Width", size.width),
                (height, "Height", size.height),
            ];
            rows.push(Row::new(label, Control::Numbers(numbers, "×")));
        }
        rows
    }

    fn frame_limit_rows(&self, chamber: &str, current: Option<u32>) -> Vec<Row> {
        let set = |limit: Option<u32>| {
            change(chamber, move |config| {
                config.gamescope.frame_limit = limit;
                Ok(())
            })
        };
        let mut limits: Vec<(SharedString, Option<u32>)> = vec![("No limit".into(), None)];
        let common = FRAME_LIMITS.iter();
        limits.extend(common.map(|&n| (format!("{n} FPS").into(), Some(n))));
        let known = limits.iter().any(|(_, limit)| *limit == current);
        let list = select(current, &limits, set);
        let start = set(current.or(Some(60)));
        let control = self.with_custom(Custom::FrameLimit, list, known, start);
        let mut rows = vec![Row::new("Frame limit", control)];
        let shown = !known || self.custom.contains(&Custom::FrameLimit);
        if let Some(limit) = current.filter(|_| shown) {
            let numbers = vec![(Field::FrameLimit, "Frames per second", limit)];
            rows.push(Row::new(
                "Frames per second",
                Control::Numbers(numbers, "FPS"),
            ));
        }
        rows
    }

    /// `start` sets an initial value, so there always is one.
    fn with_custom(&self, custom: Custom, list: Control, known: bool, start: Action) -> Control {
        let Control::Select(shown, choices) = list else {
            return list;
        };
        let mut choices: Choices = choices
            .into_iter()
            .map(|(label, choose)| {
                let choose: Action = Box::new(move |this, window, cx| {
                    this.custom.remove(&custom);
                    choose(this, window, cx);
                });
                (label, choose)
            })
            .collect();
        choices.push((
            "Custom".into(),
            Box::new(move |this, window, cx| {
                this.custom.insert(custom);
                start(this, window, cx);
            }),
        ));
        let shown = if !known || self.custom.contains(&custom) {
            "Custom".into()
        } else {
            shown
        };
        Control::Select(shown, choices)
    }
}

fn access_rows(name: &str, config: &Config) -> Vec<Row> {
    let network = config.network;
    let mut rows = vec![Row::new(
        "Network",
        Control::Switch(
            network,
            change(name, move |config| {
                config.network = !network;
                Ok(())
            }),
        ),
    )];
    for share in &config.shares {
        let path = share.path.clone();
        let choices = [("Read only", false), ("Read and write", true)];
        let control = choice(share.writable, &choices, |writable| {
            let path = path.clone();
            change(name, move |config| {
                config.share(Share {
                    path: path.clone(),
                    writable,
                });
                Ok(())
            })
        });
        let stop = change(name, move |config| {
            config.unshare(&path);
            Ok(())
        });
        let label = share.path.display().to_string();
        rows.push(Row::new(label, control).with(Icon::Clear, "Stop sharing", stop));
    }
    let name = name.to_string();
    rows.push(Row::new(
        "Share a folder",
        Control::Button(
            Icon::Folder,
            "Choose folder",
            Box::new(move |this, _, cx| this.share_folder(name.clone(), cx)),
        ),
    ));
    rows
}

#[cfg(test)]
mod tests {
    // No glob import here, because GPUI's own `test` would replace the usual
    // one.
    use super::{Field, Size, set_side};

    #[test]
    fn what_cannot_be_right_cannot_be_typed() {
        let accepts = |field: Field, text| field.accepts(text);
        assert!(accepts(Field::Name, "Battle.net"));
        assert!(accepts(Field::OutputWidth, "2560"));
        for wrong in ["2560x", "-1", "1.5", "12345"] {
            assert!(!accepts(Field::OutputWidth, wrong), "{wrong}");
        }
        assert!(accepts(Field::NewName, "DXVK_HUD"));
        assert!(accepts(Field::NewName, "DXVK_HUD=fps, memory"));
        for wrong in ["DXVK HUD", "1A", "A-B=c"] {
            assert!(!accepts(Field::NewName, wrong), "{wrong}");
        }
    }

    #[test]
    fn sides_are_set_one_by_one() {
        let size = |width, height| Some(Size { width, height });
        let mut set = size(1920, 1080);
        set_side(&mut set, Some(2560), None);
        assert_eq!(set, size(2560, 1080));
        set_side(&mut set, None, Some(1440));
        assert_eq!(set, size(2560, 1440));
        // An empty field.
        set_side(&mut set, None, None);
        assert_eq!(set, size(2560, 1440));
    }
}
