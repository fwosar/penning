<div align="center">
  <img src="data/icons/hicolor/scalable/apps/io.github.fwosar.Penning.svg" width="96" alt="">
  <h1 align="center">Penning</h1>
  <p align="center">Run Windows programs on Linux in separate sandboxes</p>
</div>

<br/>

<div align="center">
  <a href="https://github.com/fwosar/penning/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/fwosar/penning/actions/workflows/ci.yml/badge.svg?branch=main"></a>
  <a href="LICENSE"><img alt="License: GPL-3.0-or-later" src="https://img.shields.io/badge/License-GPL--3.0--or--later-blue.svg"></a>
  <a href="flake.nix"><img alt="Nix flake" src="https://img.shields.io/badge/Nix-flake-5277C3.svg?logo=nixos&logoColor=white"></a>

  <hr />

  <a href="#installation">Installation</a> ·
  <a href="#gui">Usage</a> ·
  <a href="https://github.com/fwosar/penning/issues">Issues</a>
</div>

<br/>

![The favourites, with programs from several chambers as covers](docs/screenshots/favourites.webp)

| Overview | Settings |
| --- | --- |
| ![A program's artwork, play time and chamber](docs/screenshots/overview.webp) | ![The display settings of a chamber](docs/screenshots/settings.webp) |

Penning runs Windows programs with Proton and keeps them away from the rest of your system.
It does that with sandboxes, which it calls chambers.
Think of a chamber like a lightweight VM: it gets its own Wine prefix, Proton version, and settings.
You can install multiple programs in the same chamber and run them side by side.
They can see each other, but they can't touch other chambers or your home directory, apart from folders you share.

The name comes from the [Penning trap](https://en.wikipedia.org/wiki/Penning_trap), a device that uses electric and magnetic fields to hold charged particles inside a vacuum chamber.
One of the particles it can hold is the proton, and Proton is what this Penning keeps in its chambers.

Penning is still early and built primarily for my own NixOS setup (AMD GPU, Wayland).
Feel free to use it, just keep in mind that supporting other distros or hardware isn't a goal right now, which might change if there is interest.

## Installation

Penning is packaged as a Nix flake for `x86_64-linux`.
To try the GUI without installing:

```sh
nix run github:fwosar/penning#window
```

To install it on NixOS, add the flake to your inputs:

```nix
inputs.penning.url = "github:fwosar/penning";
```

Then add it to your packages (assuming `inputs` is passed via `specialArgs`):

```nix
environment.systemPackages = [
  inputs.penning.packages.x86_64-linux.default
];
```

This installs both `penning-ui` (the GUI) and `penning` (the CLI).
Penning shows up in your application launcher.
The programs you install in chambers don't, unless you turn that on in a program's settings.

## Features

* A GUI that shows the programs of all chambers as covers, plus a CLI
* Bubblewrap sandboxing with a seccomp filter (no unsandboxed fallback)
* Built-in GE-Proton downloads and updates, with each chamber either pinned to a version or following the latest
* Voices for Proton's text-to-speech, downloaded with one click
* Wayland by default, with X11 or gamescope for programs that need them
* FSR 4, XeSS, OptiScaler, MangoHud, vkBasalt, and GameMode, for a whole chamber or a single program
* Winetricks support
* Finds newly installed programs through their Start Menu and desktop shortcuts
* Covers, banners, and logos from [SteamGridDB](https://www.steamgriddb.com) (bring your own free API key) or local files; new programs get the first match automatically
* Play time tracking, including games started by a launcher

## GUI

1. Click **+** in the top bar and give your chamber a name.
2. If you don't have GE-Proton yet, click **Settings** on the Favourites page and install a version. That's also where you update it or remove old ones.
3. Click **Run file** on the chamber's page and select your installer.
   The chamber can read the installer's folder until it closes.
4. Once it finishes, add the program from the notification or via the **Add program** tile.

Click to select a program; double-click or hit Enter to launch it.
Closing the window leaves running programs alone.

## CLI

```sh
penning proton update
penning create games
penning run games -- ~/Downloads/setup.exe
penning find games
penning add games "My Game" 'C:\Program Files\My Game\game.exe'
penning run games "My Game"
```

When you run a file from outside the chamber, its folder is shared read-only until the chamber closes.
If the chamber is already running, close its programs first.

To share a folder permanently, use `--share`.
It's read-only as well; append `:rw` if the chamber needs write access.
Run `penning set games --unshare ~/Mods` to revoke it later.

You can tweak settings for an entire chamber or override them for a single program:

```sh
penning set games --network off --share ~/Mods:rw
penning override games "My Game" --mangohud on
```

Run `penning help` for the rest.

## Sandbox boundaries

A chamber has access to its own prefix, any folders you share, the folder of a file you run from outside (read-only, until the chamber closes), graphics, audio, gamepads, and the network (which you can turn off).
System paths like `/nix/store` and `/etc` are mounted read-only.

A few caveats:

* Programs inside the same chamber aren't isolated from each other.
* Audio access includes the microphone.
* X11 chambers can see your other X11 windows (Wayland and gamescope don't have this issue).
* On kernels older than 6.12, that can also apply to Wayland and gamescope chambers with network access, depending on your desktop's X server.
* If your desktop doesn't support the `security-context-v1` Wayland protocol, chambers get the same Wayland access as any other program, which can include recording the screen and reading the clipboard.
* With "Paste from desktop" turned on for gamescope, programs in the chamber can read text you copied at any time, not only when you paste. It's off by default.
* Controllers need to be plugged in before starting the chamber.

## Files

Chambers live in `~/.local/share/penning` (or `$XDG_DATA_HOME/penning`).
Each one has a human-readable `chamber.toml` storing its settings and programs.
A chamber's folder keeps the name it was created with (minus spaces and symbols), even if you rename the chamber later.

## Building

```sh
nix develop
cargo run -p penning-ui
cargo test --workspace
```

If you use `direnv`, `direnv allow` will load the dev shell automatically.
Some tests spin up real sandboxes, so they need to run outside of a Nix build.

## License

[GPL-3.0-or-later](LICENSE)
