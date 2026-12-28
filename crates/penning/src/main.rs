use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::str::FromStr;

use clap::{Args, Parser, Subcommand, ValueEnum};
use penning_core::config::{Config, Display, Shortcut, chambers, find, title};
use penning_core::gamescope::{Filter, Size};
use penning_core::launch::{Launch, Program, parse_share, program_path};
use penning_core::options::{Direct3d, Options};
use penning_core::paths::Paths;
use penning_core::sandbox::Share;
use penning_core::{Error, Result, chamber, found, played, proton, supervisor, winetricks};

/// Run Windows programs on Linux in separate sandboxes.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Action,
}

#[derive(Subcommand)]
enum Action {
    /// List chambers and their programs.
    List,
    /// Create a chamber.
    Create {
        chamber: String,
        #[command(flatten)]
        settings: Settings,
    },
    /// Change a chamber's settings. A running chamber keeps its old ones until
    /// it is closed.
    Set {
        chamber: String,
        #[command(flatten)]
        settings: Settings,
    },
    /// Change what a saved program does differently from its chamber.
    Override {
        chamber: String,
        name: String,
        /// Whether it is one of the favourites.
        #[arg(long)]
        favourite: Option<Switch>,
        /// Whether the desktop's application launcher shows it.
        #[arg(long)]
        launcher: Option<Switch>,
        #[command(flatten)]
        options: Overrides,
    },
    /// Save a program of a chamber under a name.
    Add {
        chamber: String,
        name: String,
        /// Its path, e.g. 'C:\Program Files\Game\game.exe'.
        path: OsString,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        arguments: Vec<String>,
    },
    /// List installed programs that are not saved yet.
    Find { chamber: String },
    /// Forget a saved program. Its files stay.
    Remove { chamber: String, name: String },
    /// Run a saved program, or after “--” any other, such as an installer.
    Run {
        chamber: String,
        /// The saved program; optional if there is only one.
        #[arg(conflicts_with = "program")]
        name: Option<String>,
        /// Return once the program runs, and let it go on.
        #[arg(long)]
        detach: bool,
        /// The program and its arguments.
        #[arg(last = true)]
        program: Vec<OsString>,
    },
    /// Install components with Winetricks, or list what there is.
    Winetricks { chamber: String, verbs: Vec<String> },
    /// Run a Linux program in a chamber, e.g. bash, to look around in it.
    Exec {
        chamber: String,
        /// The program and its arguments.
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        program: Vec<OsString>,
    },
    /// List the installed Proton versions, or change them.
    Proton {
        #[command(subcommand)]
        action: Option<ProtonAction>,
    },
    /// Delete a chamber with everything in it, after asking.
    Delete { chamber: String },
    /// Stop everything in a chamber, or one of its saved programs.
    Stop {
        chamber: String,
        name: Option<String>,
    },
}

impl Action {
    /// The chamber this is about. It has to exist.
    fn chamber(&mut self) -> Option<&mut String> {
        match self {
            Self::List | Self::Create { .. } | Self::Proton { .. } => None,
            Self::Set { chamber, .. }
            | Self::Override { chamber, .. }
            | Self::Add { chamber, .. }
            | Self::Find { chamber }
            | Self::Remove { chamber, .. }
            | Self::Run { chamber, .. }
            | Self::Winetricks { chamber, .. }
            | Self::Exec { chamber, .. }
            | Self::Delete { chamber }
            | Self::Stop { chamber, .. } => Some(chamber),
        }
    }
}

#[derive(Subcommand)]
enum ProtonAction {
    /// Install the newest GE-Proton.
    Update,
    /// Install a certain version, such as GE-Proton11-20.
    Install { version: String },
    /// Remove a version that no chamber uses.
    Remove { version: String },
}

/// Everything left out keeps its value.
#[derive(Args)]
struct Settings {
    /// Proton version, or “latest” for the newest one installed.
    #[arg(long)]
    proton: Option<String>,
    /// Whether the chamber can use the network.
    #[arg(long)]
    network: Option<Switch>,
    /// Show programs directly on Wayland; this is the default.
    #[arg(long, group = "display")]
    wayland: bool,
    /// Use the session's X server, for programs that need it. The chamber can
    /// then watch other X11 windows.
    #[arg(long, group = "display")]
    x11: bool,
    /// Show everything in one gamescope window, which has its own X server.
    #[arg(long)]
    gamescope: Option<Switch>,
    /// Make gamescope fullscreen.
    #[arg(long)]
    fullscreen: Option<Switch>,
    /// Let gamescope use adaptive sync.
    #[arg(long)]
    adaptive_sync: Option<Switch>,
    /// Let programs in gamescope paste text you copied on the desktop. They can
    /// then read it at any time.
    #[arg(long)]
    paste: Option<Switch>,
    /// The size of gamescope's window, e.g. 2560x1440.
    #[arg(long, value_name = "SIZE", value_parser = or_default::<Size>)]
    output: Option<Choice<Size>>,
    /// The size programs see in gamescope.
    #[arg(long, value_name = "SIZE", value_parser = or_default::<Size>)]
    render: Option<Choice<Size>>,
    /// How gamescope scales: linear, nearest, fsr or nis.
    #[arg(long, value_parser = filter)]
    filter: Option<Choice<Filter>>,
    /// How much gamescope sharpens, from 0 (most) to 20.
    #[arg(long, value_parser = sharpness)]
    sharpness: Option<Choice<u8>>,
    /// The most frames per second in gamescope.
    #[arg(long, value_name = "FRAMES", value_parser = or_default::<u32>)]
    frame_limit: Option<Choice<u32>>,
    /// Share a folder, read-only unless it ends in “:rw”.
    #[arg(long = "share", value_name = "FOLDER[:rw]")]
    shares: Vec<String>,
    /// Stop sharing a folder.
    #[arg(long = "unshare", value_name = "FOLDER")]
    unshares: Vec<PathBuf>,
    #[command(flatten)]
    options: Overrides,
}

/// “default” is what the chamber uses, and for a chamber what Proton does.
#[derive(Args)]
struct Overrides {
    #[arg(long, value_name = "on|off|default", value_parser = switch)]
    hdr: Option<Choice<bool>>,
    /// Use the low-latency layer.
    #[arg(long, value_name = "on|off|default", value_parser = switch)]
    low_latency: Option<Choice<bool>>,
    #[arg(long, value_name = "on|off|default", value_parser = switch)]
    vkbasalt: Option<Choice<bool>>,
    /// What translates Direct3D.
    #[arg(long, value_name = "dxvk|wined3d|default", value_parser = direct3d)]
    direct3d: Option<Choice<Direct3d>>,
    /// Replace the FSR 3.1 a game comes with by FSR 4.
    #[arg(long, value_name = "on|off|default", value_parser = switch)]
    fsr4: Option<Choice<bool>>,
    /// Replace the XeSS a game comes with by the newest one.
    #[arg(long, value_name = "on|off|default", value_parser = switch)]
    xess: Option<Choice<bool>>,
    /// Put OptiScaler between a game and its upscaler.
    #[arg(long, value_name = "on|off|default", value_parser = switch)]
    optiscaler: Option<Choice<bool>>,
    /// Show frame rates and more on top of a game.
    #[arg(long, value_name = "on|off|default", value_parser = switch)]
    mangohud: Option<Choice<bool>>,
    /// Ask GameMode for more performance.
    #[arg(long, value_name = "on|off|default", value_parser = switch)]
    gamemode: Option<Choice<bool>>,
    #[arg(long, value_name = "on|off|default", value_parser = switch)]
    ntsync: Option<Choice<bool>>,
    /// Run 32-bit programs without 32-bit Linux libraries.
    #[arg(long, value_name = "on|off|default", value_parser = switch)]
    wow64: Option<Choice<bool>>,
    /// Read controllers through SDL.
    #[arg(long, value_name = "on|off|default", value_parser = switch)]
    sdl_input: Option<Choice<bool>>,
    /// Write Proton's log to the prefix.
    #[arg(long, value_name = "on|off|default", value_parser = switch)]
    log: Option<Choice<bool>>,
}

impl Overrides {
    fn apply(self, options: &mut Options) {
        set(&mut options.hdr, self.hdr);
        set(&mut options.low_latency, self.low_latency);
        set(&mut options.vkbasalt, self.vkbasalt);
        set(&mut options.direct3d, self.direct3d);
        set(&mut options.fsr4, self.fsr4);
        set(&mut options.xess, self.xess);
        set(&mut options.optiscaler, self.optiscaler);
        set(&mut options.mangohud, self.mangohud);
        set(&mut options.gamemode, self.gamemode);
        set(&mut options.ntsync, self.ntsync);
        set(&mut options.wow64, self.wow64);
        set(&mut options.sdl_input, self.sdl_input);
        set(&mut options.log, self.log);
    }
}

/// `None` means "default". This is its own type because clap treats `Option`
/// specially.
#[derive(Clone, Copy)]
struct Choice<T>(Option<T>);

fn set<T>(value: &mut Option<T>, choice: Option<Choice<T>>) {
    if let Some(Choice(choice)) = choice {
        *value = choice;
    }
}

type Parsed<T> = std::result::Result<Choice<T>, String>;

fn or_default<T: FromStr<Err: ToString>>(value: &str) -> Parsed<T> {
    if value == "default" {
        return Ok(Choice(None));
    }
    let value = value.parse().map_err(|e: T::Err| e.to_string())?;
    Ok(Choice(Some(value)))
}

fn one_of<T: Copy>(value: &str, known: &[(&str, T)]) -> Parsed<T> {
    if value == "default" {
        return Ok(Choice(None));
    }
    let found = known.iter().find(|(name, _)| *name == value);
    found.map(|(_, known)| Choice(Some(*known))).ok_or_else(|| {
        let names: Vec<_> = known.iter().map(|(name, _)| *name).collect();
        format!("expected {} or default", names.join(", "))
    })
}

fn switch(value: &str) -> Parsed<bool> {
    one_of(value, &[("on", true), ("off", false)])
}

fn direct3d(value: &str) -> Parsed<Direct3d> {
    one_of(
        value,
        &[("dxvk", Direct3d::Dxvk), ("wined3d", Direct3d::Wined3d)],
    )
}

fn filter(value: &str) -> Parsed<Filter> {
    one_of(
        value,
        &[
            ("linear", Filter::Linear),
            ("nearest", Filter::Nearest),
            ("fsr", Filter::Fsr),
            ("nis", Filter::Nis),
        ],
    )
}

fn sharpness(value: &str) -> Parsed<u8> {
    match or_default(value)? {
        Choice(Some(21..)) => Err("expected a number from 0 to 20".into()),
        choice => Ok(choice),
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum Switch {
    On,
    Off,
}

impl Switch {
    fn is_on(self) -> bool {
        matches!(self, Self::On)
    }
}

fn absolute(path: &Path) -> Result<PathBuf> {
    std::path::absolute(path).map_err(|source| Error::Io {
        context: format!("resolving {}", path.display()),
        source,
    })
}

impl Settings {
    fn apply(self, config: &mut Config, paths: &Paths) -> Result<()> {
        if let Some(proton) = self.proton {
            paths.proton(&proton)?;
            config.proton = proton;
        }
        if let Some(network) = self.network {
            config.network = network.is_on();
        }
        if self.wayland {
            config.display = Display::Wayland;
        } else if self.x11 {
            config.display = Display::X11;
        }
        let gamescope = &mut config.gamescope;
        for (value, switch) in [
            (&mut gamescope.enabled, self.gamescope),
            (&mut gamescope.fullscreen, self.fullscreen),
            (&mut gamescope.adaptive_sync, self.adaptive_sync),
            (&mut gamescope.paste, self.paste),
        ] {
            if let Some(switch) = switch {
                *value = switch.is_on();
            }
        }
        set(&mut gamescope.output, self.output);
        set(&mut gamescope.render, self.render);
        set(&mut gamescope.filter, self.filter);
        set(&mut gamescope.sharpness, self.sharpness);
        set(&mut gamescope.frame_limit, self.frame_limit);
        self.options.apply(&mut config.options);
        for folder in self.unshares {
            if !config.unshare(&absolute(&folder)?) {
                let folder = folder.display();
                return Err(Error::Refused(format!("{folder} is not shared")));
            }
        }
        for share in self.shares {
            let Share { path, writable } = parse_share(&share);
            let path = absolute(&path)?;
            if !path.is_dir() {
                return Err(Error::Share(path));
            }
            config.share(Share { path, writable });
        }
        Ok(())
    }
}

fn list(paths: &Paths) -> Result<()> {
    for name in chambers(paths)? {
        let state = if chamber::is_running(paths, &name)? {
            " (running)"
        } else {
            ""
        };
        println!("{}{state}", title(paths, &name));
        let running = chamber::running(paths, &name).unwrap_or_default().programs;
        let record = played::read(paths, &name).unwrap_or_default();
        match Config::load(paths, &name) {
            Ok(config) => {
                for program in &config.programs {
                    let state = if running.contains(&program.name) {
                        " (running)"
                    } else {
                        ""
                    };
                    let time = record
                        .of(program, &config.programs)
                        .map(|played| {
                            let minutes = played.seconds / 60;
                            format!(", {} h {} min", minutes / 60, minutes % 60)
                        })
                        .unwrap_or_default();
                    println!("  {}{state}: {}{time}", program.name, program.path);
                }
            }
            // One broken file shouldn't hide the other chambers.
            Err(error) => println!("  {error}"),
        }
    }
    Ok(())
}

fn add(
    paths: &Paths,
    chamber: &str,
    name: String,
    path: OsString,
    arguments: Vec<String>,
) -> Result<()> {
    let mut config = Config::load(paths, chamber)?;
    let prefix = paths.chamber(chamber)?.join("prefix");
    let path = program_path(&path_argument(path)?, &prefix)?;
    config.add(Shortcut {
        arguments,
        ..Shortcut::new(name, path)
    })?;
    config.save(paths, chamber)
}

/// Makes a relative Unix path absolute. Everything else stays as it is.
fn path_argument(path: OsString) -> Result<OsString> {
    let relative = path.to_string_lossy();
    if relative.contains('/') && !relative.contains(':') {
        return Ok(absolute(Path::new(&path))?.into());
    }
    Ok(path)
}

fn launch(
    paths: &Paths,
    chamber: String,
    config: Config,
    program: Program,
    detached: bool,
) -> Result<i32> {
    let launch = Launch {
        chamber,
        config,
        program,
        detached,
    };
    chamber::run(paths, &launch)
}

fn change_proton(paths: &Paths, action: Option<ProtonAction>) -> Result<()> {
    let progress = |done: f32| eprint!("\r{:3.0} %", done * 100.);
    match action {
        None => {
            for version in paths.proton_versions()? {
                println!("{version}");
            }
        }
        Some(ProtonAction::Update) => match proton::update(paths, &progress)? {
            Some(version) => eprintln!("\r{version} is installed"),
            None => eprintln!("the newest version is already installed"),
        },
        Some(ProtonAction::Install { version }) => {
            proton::install(paths, &proton::release(Some(&version))?, &progress)?;
            eprintln!("\r{version} is installed");
        }
        Some(ProtonAction::Remove { version }) => proton::remove(paths, &version)?,
    }
    Ok(())
}

fn delete(paths: &Paths, chamber: &str) -> Result<()> {
    Config::load(paths, chamber)?;
    let name = title(paths, chamber);
    eprintln!("This deletes {name} with all programs and saved games in it.");
    eprint!("Type its name to go on: ");
    let mut answer = String::new();
    std::io::stdin()
        .read_line(&mut answer)
        .map_err(|source| Error::Io {
            context: "reading the answer".into(),
            source,
        })?;
    if answer.trim() != name {
        return Err(Error::Refused("nothing was deleted".into()));
    }
    chamber::delete(paths, chamber)
}

fn run(mut command: Action) -> Result<i32> {
    let paths = Paths::from_env()?;
    if let Some(chamber) = command.chamber() {
        *chamber = find(&paths, chamber)?;
    }
    match command {
        Action::List => list(&paths)?,
        Action::Create { chamber, settings } => {
            let mut config = Config::default();
            settings.apply(&mut config, &paths)?;
            config.create(&paths, &chamber)?;
        }
        Action::Set { chamber, settings } => {
            let mut config = Config::load(&paths, &chamber)?;
            settings.apply(&mut config, &paths)?;
            config.save(&paths, &chamber)?;
        }
        Action::Override {
            chamber,
            name,
            favourite,
            launcher,
            options,
        } => {
            let mut config = Config::load(&paths, &chamber)?;
            let program = config.program_mut(&name)?;
            if let Some(favourite) = favourite {
                program.favourite = favourite.is_on();
            }
            if let Some(launcher) = launcher {
                program.launcher = launcher.is_on();
            }
            options.apply(&mut program.options);
            config.save(&paths, &chamber)?;
        }
        Action::Add {
            chamber,
            name,
            path,
            arguments,
        } => add(&paths, &chamber, name, path, arguments)?,
        Action::Remove { chamber, name } => {
            let mut config = Config::load(&paths, &chamber)?;
            config.remove(&name)?;
            config.save(&paths, &chamber)?;
        }
        Action::Run {
            chamber,
            name,
            detach,
            mut program,
        } => {
            let config = Config::load(&paths, &chamber)?;
            let program = if program.is_empty() {
                Program::Saved(config.program(name.as_deref())?.clone())
            } else {
                program[0] = path_argument(std::mem::take(&mut program[0]))?;
                Program::Windows(program)
            };
            return launch(&paths, chamber, config, program, detach);
        }
        Action::Winetricks { chamber, verbs } => {
            let config = Config::load(&paths, &chamber)?;
            if !verbs.is_empty() {
                let program = Program::Winetricks(verbs);
                return launch(&paths, chamber, config, program, false);
            }
            let installed = winetricks::installed(&paths, &chamber)?;
            for verb in winetricks::verbs(&paths, &config.proton)? {
                let mark = if installed.contains(&verb.name) {
                    "*"
                } else {
                    " "
                };
                println!("{mark} {:<24} {}", verb.name, verb.title);
            }
        }
        Action::Exec { chamber, program } => {
            let config = Config::load(&paths, &chamber)?;
            return launch(&paths, chamber, config, Program::Host(program), false);
        }
        Action::Find { chamber } => {
            let config = Config::load(&paths, &chamber)?;
            for program in found::programs(&paths, &chamber, &config)? {
                let arguments = program.arguments.join(" ");
                println!("{}: {} {arguments}", program.name, program.path);
            }
        }
        Action::Proton { action } => change_proton(&paths, action)?,
        Action::Delete { chamber } => delete(&paths, &chamber)?,
        Action::Stop {
            chamber,
            name: None,
        } => chamber::stop(&paths, &chamber)?,
        Action::Stop {
            chamber,
            name: Some(name),
        } => {
            let config = Config::load(&paths, &chamber)?;
            let name = &config.program(Some(&name))?.name;
            if !chamber::running(&paths, &chamber)?.programs.contains(name) {
                return Err(Error::Refused(format!("{name} is not running")));
            }
            chamber::stop_program(&paths, &chamber, name)?;
        }
    }
    Ok(0)
}

fn main() -> ExitCode {
    let result = match supervisor::intercept() {
        Some(result) => result.map(|()| 0),
        None => run(Cli::parse().command),
    };
    match result {
        Ok(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        Err(error) => {
            eprintln!("penning: {error}");
            ExitCode::FAILURE
        }
    }
}
