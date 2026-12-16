# Changelog

## 1.1.2 — 2026-12-16

### Startup
- Any entry can now be deleted, not only the ones Radon added: registry Run values, Startup folder shortcuts (moved to the Recycle Bin) and scheduled tasks. What was deleted is written to `%LOCALAPPDATA%\Radon\startup-deleted.log`; a deleted task's XML is kept next to it, so it can be imported back.
- Services in the list can now be disabled too: Disable sets the start type to Manual (the service no longer starts with Windows, but whatever needs it can still start it). The change is recorded in the services undo log.

## 1.1.1 — 2026-12-15

### Added
- **Apps** columns can now be chosen (right-click a column header), moved by dragging the header and resized, including Name; the layout is saved.
- Settings → Graphics names the GPU Radon draws on, e.g. "OpenGL · Intel(R) UHD Graphics". On a laptop with two GPUs Windows gives Radon the power-saving one.
- The Apps right-click menus got the same look as in Processes.

### Fixed
- Numbers in the monospace font sat about 2 px above the words next to them (memory legend, status bar, tables); they now share the baseline.

## 1.1.0 — 2026-12-15

### System page, reworked
- An overview strip with every component, its load and a one-minute sparkline; click a tile to jump to its card.
- Each component has its own color (CPU blue, memory violet, GPU teal, disk green, network orange, battery yellow) in graphs, meters and card accents.
- Customize every card: the pencil in its header shows or hides individual graphs, figures and rows, or the whole card. Your choice is saved.
- Graphs keep collecting while Radon is open, even on other pages, and use real time: a period when the window was minimized shows as a gap instead of being glued together.
- Lighter sampling in the background (about 0.1% of one core).

### Processes and Apps
- Machine totals above the columns: CPU, GPU, memory, disk and network.
- A new right-click menu with icons, groups and a check mark for the current priority; **Copy name**.
- An action bar in the details panel: end, end tree, suspend/resume, priority, open location, properties, copy path, search online.
- Right-click on selected text keeps the selection and offers **Copy**.

### Starts on any Windows
- Without a working OpenGL driver (a virtual machine without 3D, Basic Display Adapter, Safe Mode, some RDP sessions) Radon starts on Direct3D 12, or on the software WARP device. If that fails too, it explains why instead of not starting. OpenGL stays the default; the check is cached per graphics driver, so a normal start is not slower.
- Settings show which renderer is in use. Startup problems are logged to `%LOCALAPPDATA%\Radon\radon.log`.

### Fixed
- Column borders turned into a dark line while hovered or dragged.
- Columns in Apps could be stretched under the details panel.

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
