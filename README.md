<div align="center">

<img src="docs/logo.png" width="96" alt="Radon logo">

# Radon

**A fast, lightweight Task Manager for Windows that tells you what you're looking at**

Processes, apps, services and startup items — with plain-language explanations, in one small program.

[![Latest release](https://img.shields.io/github/v/release/kxtfn/radon?style=flat-square&color=17666E&label=release)](https://github.com/kxtfn/radon/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/kxtfn/radon/total?style=flat-square&color=17666E&label=downloads)](https://github.com/kxtfn/radon/releases)
![Windows 10 · 11](https://img.shields.io/badge/Windows-10%20%C2%B7%2011-0078D4?style=flat-square)
![Rust](https://img.shields.io/badge/Rust-stable-B7410E?style=flat-square&logo=rust&logoColor=white)
![egui](https://img.shields.io/badge/UI-egui-5A6B7D?style=flat-square)
![No telemetry](https://img.shields.io/badge/telemetry-none-2E7D32?style=flat-square)

**[⬇ Download](https://github.com/kxtfn/radon/releases/latest)** &nbsp;·&nbsp; [What's new](CHANGELOG.md) &nbsp;·&nbsp; [Features](#what-you-get) &nbsp;·&nbsp; [Install](#install) &nbsp;·&nbsp; [Build](#building-from-source)

<img src="docs/processes.png" alt="Radon: the process list with the details panel" width="900">

</div>

Windows Task Manager shows you *that* something is running. Radon also tells you *what it is*, *who started it*,
and *whether it's safe to turn off* — for processes, services and startup items alike.
It's a single program with no background services and no telemetry, and it can open on
<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>Esc</kbd> instead of the built-in one.

---

## What you get

**Apps** — everything you have running, including programs that sit in the tray with no window
(Discord, Steam, ShareX…). Each app shows its whole process tree and how much it uses in total;
columns can be chosen, moved and resized.

![Apps](docs/apps.png)

**Processes** — a list or a tree, with machine totals (CPU, GPU, memory, disk, network) above the columns.
Click a process to see where it lives, how it was started (command line, parent), whether its file is signed,
what it has loaded, and where it connects to; end, suspend, change priority or open its folder right from the panel
or the right-click menu. Rows are tinted by kind — services, Windows, Store apps, suspended — so you can tell them apart at a glance.

**Services** — every Windows service with a plain-language explanation: what it does,
what stops working if you disable it, and how risky that is. Start, stop or change the start type;
every change can be undone in one click.

![Services](docs/services.png)

**Startup** — all the places programs start from, in one list: registry, Startup folders,
scheduled tasks and services. Turn entries off the same way Windows does, delete the ones you don't need
(with a log to restore them), or add your own (with arguments, a delay, or administrator rights).

![Startup](docs/startup.png)

**System** — CPU (each core), memory modules, graphics cards, disks, network and battery,
with 1, 5 and 15-minute graphs that keep recording while Radon is open. Every component has its own color,
and every card can be trimmed to what you care about. **Copy all** puts the page on the clipboard as text.

![System](docs/system.png)

Also: light and dark themes, two palettes, English and Russian; right-click any property — or any text you selected — to copy it.

## Radon vs. Windows Task Manager

| | Task Manager | Radon |
|---|:---:|:---:|
| Processes, CPU / memory / disk / GPU load and totals | ✓ | ✓ |
| Tray apps listed with your other apps | — | ✓ |
| Process tree with totals for each branch | — | ✓ |
| Who started a process, and with what command line | — | ✓ |
| Digital signature check | — | ✓ |
| Network connections and traffic per process | — | ✓ |
| Suspend / resume a process | — | ✓ |
| What each service does and what breaks without it | — | ✓ |
| Undo a service change | — | ✓ |
| Startup: scheduled tasks and services, not only the registry | — | ✓ |
| Add your own startup entry | — | ✓ |
| Delete any startup entry, disable startup services | — | ✓ |
| Memory modules, battery wear | partial | ✓ |

## Install

1. Download `Radon-Setup-<version>.exe` from [Releases](https://github.com/kxtfn/radon/releases/latest) and run it.
2. Leave **Open Radon instead of Task Manager** ticked if you want <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>Esc</kbd> to open Radon.

That's it. Updating is the same: run the newer installer, your settings stay.
Uninstalling (Settings → Apps) brings the Windows Task Manager back.

Prefer no installer? Download `radon.exe` — it's portable and runs from anywhere.
To make it open on <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>Esc</kbd>, start it as administrator and tick the option in **Settings**.

Radon runs on any Windows 10 or 11 PC: if the graphics driver has no OpenGL (a virtual machine without 3D,
a fresh install with the basic display driver) it switches to Direct3D 12 on its own.

> Windows may warn about an unknown publisher: the installer isn't code-signed yet.
> Click **More info → Run anyway**.

## Keyboard

| Key | Action |
|---|---|
| <kbd>Ctrl</kbd>+<kbd>F</kbd> | search |
| <kbd>↑</kbd> <kbd>↓</kbd> | move through processes |
| <kbd>Del</kbd> | end the selected process (asks first) |
| <kbd>Space</kbd> | pause updates |
| <kbd>F5</kbd> | refresh once, even while paused |
| <kbd>Esc</kbd> | clear the search or close the details |

## Why it's light

Radon reads the whole process list with one system call per update, remembers things that don't change
(paths, icons, signatures), and only collects the expensive details — command lines, modules, connections —
for the process you're looking at. It draws a new frame only when something changes, so when you aren't
touching it, it uses almost no CPU.

## Building from source

You need [Rust](https://rustup.rs) (stable).

```powershell
cargo build --release          # target\release\radon.exe
cargo test
```

For the installer, install [Inno Setup 6](https://jrsoftware.org/isinfo.php) (`winget install JRSoftware.InnoSetup`) and run `.\installer\build.ps1`.

The code is split in two: `crates/radon-core` collects the data, `crates/radon-app` is the interface.

## License

Not chosen yet.
