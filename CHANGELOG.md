# Changelog

## 1.0.2 — 2026-12-15

### Fixed
- Copying did not work anywhere: **Copy all**, the right-click **Copy value / Copy row** menus, <kbd>Ctrl</kbd>+<kbd>C</kbd> on selected text and the **Copy** buttons next to paths. Clipboard support was left out of the build.
- Some headings (the summary on the **Origin** tab, **CPU and memory**, **Traffic**, **Connections**) were white on a light background in the Instrument palette.

### Added
- Right-click a card title or subtitle on the **System** page (a disk, a GPU, a network adapter…) to copy it.

## 1.0.1 — 2026-12-15

First public release.

### Sections
- **Apps** — programs with windows and programs running in the background or in the tray, each with its process tree and totals. Switch to, end task, end the whole tree.
- **Processes** — list or tree (sorted by branch totals), search by name, PID or path. Details: path, command line, working folder, version, signature, user, elevation, parent and origin, loaded modules, network connections and traffic.
- **Services** — every service with a plain-language explanation (360+ services), importance, dependencies both ways, files and signatures. Start, stop, restart and start-type changes with confirmation and undo.
- **Startup** — registry Run keys, Startup folders, logon/boot scheduled tasks and auto-start services. Enable/disable the way Windows does; add your own entries with arguments, a delay or administrator rights.
- **System** — CPU per core, memory and its modules, graphics cards per engine, disks, network adapters, battery wear and system info, with 1/5/15-minute graphs.

### Features
- Replaces Windows Task Manager on Ctrl+Shift+Esc (optional, reversible).
- Process rows tinted by kind: services, Windows and system accounts, Store apps, elevated (when UAC is on), suspended.
- Copy any property with a right-click; **Copy all** on the System page.
- Light and dark themes, two palettes (Instrument and Graphite), English and Russian.
- The title bar follows the theme.
- Installer: Program Files, Start menu, Task Manager replacement, clean uninstall.

### Safety
- Process actions check that the process is still the same one (PID and start time) before acting.
- Ending a tree confirms the exact list of processes and asks again if it changes.
- Settings are saved atomically; a damaged settings file is kept as a backup.

### Performance
- One system call per update for the whole process list; expensive details only for the selected process.
- Input is drawn immediately; idle repaints are capped at 60 frames per second; nothing is drawn when nothing changes.
- No memory growth while minimized.
