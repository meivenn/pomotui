# Pomotui

Pomotui is a Linux-first Pomodoro timer with a polished Ratatui terminal interface, an independently reusable Rust timer core, local task and session storage, and an optional background daemon. The daemon owns the timer when active; TUI windows and CLI controls connect to it over a private Unix socket. With no daemon, the default command runs a standalone timer.

## Features

- Monotonic-clock countdowns, configurable work/short/long sessions, long-break scheduling, independently configurable automatic transitions and auto-start options, countdown warnings, pause/resume/reset/skip, and explicit session switching. With automatic transitions off, completed sessions remain at zero until the user advances or restarts them.
- Clock-injectable `pomotui` library core. The core has no terminal, desktop, audio, or compositor dependencies; commands are serialized through its public API and events are broadcast to consumers.
- Standalone operation or a daemon which continues when TUI clients close. Multiple TUI clients share one authoritative timer state, update each other through event broadcasts, and reconnect after a temporary IPC failure.
- An exclusive engine lock prevents two standalone TUIs, or a standalone TUI and a daemon, from running competing timers. CLI timer controls only talk to a daemon and never create a second engine.
- Restart recovery from local state. On Linux, the boot ID and `CLOCK_BOOTTIME` recover process restarts and system suspend independently of wall-clock changes. Across a system reboot, Pomotui preserves the checkpoint and asks the user to resume or discard rather than guessing elapsed time.
- A responsive TUI with a large block-digit countdown, progress gauge, cycle dots, current-task progress, daily focus cards, an icon navigation rail, a completion flash, and a distraction-free focus (zen) mode.
- Task manager with filtering, three sort modes, targets, completion state, and task focus summaries; session history with filters, detail panes, and a full-detail popup; daily, weekly, and 30-day focus analytics with task breakdowns and streaks.
- Twelve built-in palettes and a configurable custom hex palette. Nerd Font, Unicode, and ASCII icon sets cover every screen, so a missing patched font cannot break the interface.
- Optional Linux notifications (`notify-send`), separate work/short-break/long-break completion sounds (`paplay`), completion hooks, and idle pausing. X11 idle detection uses `xprintidle`; Wayland daemon idle detection uses `hypridle` on Hyprland and `swayidle` on other compositors when available.
- Completed work, short-break, and long-break counts are included in date-range analytics; skipped sessions do not count toward completed-session totals.
- TOML configuration, XDG storage, atomic state writes, private data/socket permissions, bounded JSON/CSV exports, and configuration import.

## Install

### Build from source

Install stable Rust using [rustup](https://rustup.rs/), then:

```sh
git clone <repository-url>
cd pomotui
cargo build --release
install -Dm755 target/release/pomotui "$HOME/.local/bin/pomotui"
```

Ensure `~/.local/bin` is on your `PATH`. Optional integrations are runtime-detected; they are not build dependencies. For desktop notifications install a compatible `notify-send`/notification service. For sound install `paplay` and configure sound files. For idle detection install `xprintidle` on X11, `hypridle` on Hyprland, or `swayidle` on other Wayland compositors.

### Prebuilt release binary

If a release archive is available, download `pomotui-vX.Y.Z-x86_64-unknown-linux-gnu.tar.gz` and its checksum from the repository's Releases page, verify the checksum if published, then:

```sh
tar -xzf pomotui-vX.Y.Z-x86_64-unknown-linux-gnu.tar.gz
install -Dm755 pomotui "$HOME/.local/bin/pomotui"
```

### Cargo

```sh
cargo install --path .
```

Uninstall the release binary with `rm ~/.local/bin/pomotui`. `cargo uninstall pomotui` removes a Cargo-installed binary. User data is retained; remove the Pomotui directories under `~/.config`, `~/.local/share`, and `~/.local/state` only if you also want to delete configuration and history.

## Run

```sh
pomotui                  # Attach to daemon if present, otherwise run standalone
pomotui --compact        # Start in the compact layout
pomotui --stats          # Print local-day, 7-day and month summaries
pomotui --version
pomotui --help
```

The standalone timer belongs to the TUI process and is saved as it runs. Exiting standalone mode saves state for later recovery. Only one authoritative engine may run at a time: Pomotui holds an exclusive lock in its state directory. A second standalone TUI, or `pomotui daemon start` while a standalone TUI is running, exits with a clear message instead of starting a competing timer. For a timer that continues after closing the TUI, or for several TUI windows, run the optional daemon:

```sh
pomotui daemon start     # Start the background daemon
pomotui daemon start --foreground # Run in foreground for systemd/supervisors
pomotui                  # Connect one or more TUI clients
pomotui daemon status
pomotui daemon stop
```

CLI timer controls require a running daemon and return an error if none is available; they never create a competing timer. The daemon is single-instance and listens on a mode-`0600` Unix socket inside a mode-`0700` state directory. An unreachable stale socket is removed before binding, while a live socket is left untouched. Idle integration settings are read when the daemon starts; restart it after changing them.

## TUI

The dashboard adapts to the terminal. On wide terminals it shows the timer beside today's goals, the current task, and a clickable navigation rail. Medium terminals stack the timer over a today strip and navigation bar; small terminals keep the timer, gauge, task, and essential shortcuts. `--compact` uses a minimal bordered card suitable for a floating compositor window.

- A large block-digit countdown is used when the terminal can fit it; smaller terminals fall back to a conventional `MM:SS` display without losing information.
- The gauge shows elapsed progress and remaining time. Cycle dots show progress toward the next long break. The cycle and its completed count start over each day (Settings → **Reset cycle each day**), and **Reset cycle now** starts it over immediately; neither touches your history or statistics.
- The terminal window title shows the remaining time, session, and task, so the timer stays visible from a tab or task bar.
- When a session ends and the next one starts automatically, a single desktop notification covers both.
- The header shows the active theme, the current time, and whether the timer is standalone or daemon-backed. If a daemon connection drops, the header reports it and event streams reconnect automatically.
- The completion flash highlights the panel and status line after a session completes.
- `F` toggles focus (zen) mode, which hides the dashboard chrome and shows only the timer, gauge, task, and essential controls.
- Mouse wheel scrolling works in task, history, and help lists; in Settings it moves the selected row. Clicking a navigation item switches screens; clicking a task, history, or settings row selects it. On the timer, clicking the digits starts or pauses, and clicking Focus, Short break, or Long break switches sessions.
- Settings uses `Up`/`Down` to select a row, `Left`/`Right` to adjust or cycle it, and `Enter` or `Space` to toggle, edit, or run it. The list follows the selection, with `PageUp`/`PageDown` and `Home`/`End` available. Help remains scrollable with `Up`/`Down` and `PageUp`/`PageDown`.

## Keyboard controls

On the dashboard:

| Key | Action |
| --- | --- |
| `Space` | Start, pause, or resume |
| `R` | Reset the current session |
| `S` | Skip the current session |
| `N` | Skip to the next session |
| `W`, `B`, `L` | Select work, short break, or long break |
| `T`, `H`, `D`, `C`, `?` | Tasks, history, statistics, settings, help |
| `F` | Toggle focus (zen) mode |
| `Tab` / `Shift+Tab` | Move to the next / previous section |
| `Esc` | Return to the dashboard, close a detail view, or leave zen |
| `Q` | Quit the current TUI client |

Tasks support `Up`/`Down`, `Left`/`Right` to switch subject folders (with notes sync), `Enter` to make the selected task active, `A` to add, `R` to rename, `D` twice to delete, `X` to mark complete/reopen, `G` to set a Pomodoro target, `F` to filter, and `O` to cycle sorting between creation order, name, and progress. `PageUp`/`PageDown` move through long lists.

In history, `Up`/`Down` browse, `PageUp`/`PageDown` page, `Enter` opens a full session-detail popup, and `F` filters by local date, session type, or task (for example `date=2026-11-15`, `session=work`, or `task=Study mathematics`); submit an empty filter to clear filters. `D` deletes the selected session: press it twice within four seconds to confirm. Statistics and streaks update to match. On wide terminals a detail pane follows the selection.

Settings use one selectable list instead of a shortcut per option: choose a row, then adjust a duration or goal, toggle a switch, cycle a theme/icon/urgency, edit a threshold, sound, palette, or hook, or run a notification/audio test. The compact layout keeps the timer visible in small terminal windows.

## CLI

```text
pomotui start | pause | resume | reset | skip | next
pomotui status [--json]
pomotui session work|short-break|long-break
pomotui task list
pomotui task add "Study mathematics"
pomotui task select "Study mathematics"
pomotui task rename "Old name" "New name"
pomotui task delete "Study mathematics"
pomotui task complete "Study mathematics"
pomotui task reopen "Study mathematics"
pomotui task target "Study mathematics" 10
pomotui history [--date YYYY-MM-DD] [--session work|short-break|long-break] [--task NAME]
pomotui theme list
pomotui theme set catppuccin-mocha
pomotui key list
pomotui key set toggle space
pomotui key set quit x
pomotui key reset
pomotui config --show
pomotui config --work-minutes 30 --auto-start-breaks true --auto-transition false --countdown-warning-seconds 600,120,30 --on-session-start-hook ~/.config/pomotui/session-start
pomotui export history --format csv --output sessions.csv
pomotui export tasks --format json
pomotui export config --format toml
pomotui import-config ./config.toml
pomotui test notifications
pomotui test sound --file ~/Music/chime.wav
pomotui idle pause | resume
pomotui daemon start | stop | status
```

`pomotui --config` prints the config path. `pomotui --reset-stats` asks before deleting session history. `pomotui --stats` uses actual stored records; it does not create sample data. If no daemon is running, timer control commands return an error instead of starting an independent engine; task creation and read-only reports still operate on local data.

## Configuration

The default file is `~/.config/pomotui/config.toml` (`$XDG_CONFIG_HOME` is respected). Missing or invalid configuration falls back to validated defaults and moves invalid files aside. Each update keeps a timestamped backup.

```toml
[timer]
work_minutes = 25
short_break_minutes = 5
long_break_minutes = 15
long_break_interval = 4
auto_start_breaks = false
auto_start_work = false
auto_transition = true
countdown_warning_seconds = [300, 60, 30]
reset_cycle_daily = true # start the cycle and completed count over each day

[appearance]
theme = "catppuccin-mocha"
icon_mode = "unicode" # nerd-font, unicode, ascii
compact_mode = false

[appearance.custom_theme]
background = "#1e1e2e"
foreground = "#cdd6f4"
accent = "#cba6f7"
border = "#585b70"
success = "#a6e3a1"
warning = "#f9e2af"
error = "#f38ba8"

[notifications]
enabled = true
countdown_warnings = true
urgency = "normal" # low, normal, critical
sound_enabled = false
terminal_bell = false # ring the bell from open TUI windows when a session completes

[audio]
volume = 80 # 0..=100
work_complete = "~/Music/focus-done.wav"
break_complete = "~/Music/break-done.wav"
long_break_complete = "~/Music/long-break-done.wav" # optional; falls back to break_complete

[goals]
daily_pomodoros = 8
daily_focus_minutes = 200
weekly_pomodoros = 40

[idle_detection]
enabled = false
pause_after_minutes = 10
resume_after_idle = false

[hooks]
# Each value is an executable path. It is launched directly without a shell.
on_session_start = "~/.config/pomotui/scripts/session-start"
on_work_complete = "~/.config/pomotui/scripts/work-complete"
on_break_complete = "~/.config/pomotui/scripts/break-complete"

[notes_sync]
enabled = false
path = "~/Obsidian/Tasks" # a folder (searched recursively) or a single Markdown file

# Dashboard keys are top-level fields; screen-specific and global extras live here.
[keybindings]
toggle = "space"
reset = "r"
skip = "s"
next = "n"
work = "w"
short_break = "b"
long_break = "l"
tasks = "t"
history = "h"
statistics = "d"
settings = "c"
help = "?"
quit = "q"

[keybindings.extra]
zen = "f"
```

Durations and goals are validated. Session-start and completion hooks run asynchronously with a timeout and receive `POMOTUI_SESSION_TYPE`, `POMOTUI_SESSION_ID`, duration, and task environment variables. Hooks are disabled when unset and are executed directly without a shell. Themes can also be selected immediately with `pomotui theme set NAME`; custom palette colors are configured in TOML. Dashboard, navigation, task, and history keys can be changed with `pomotui key set ACTION KEY` and inspected with `pomotui key list`. Settings are selected inside the Settings screen, so individual settings do not have their own shortcut bindings. Bindings accept one ASCII key or named keys such as `space`, `esc`, `tab`, `enter`, and arrow keys. Conflicts are rejected where actions share a screen or are global.

Additional action names include `nav_back`, `nav_next`, `nav_previous`, `zen`, `move_up`, `move_down`, `select`, `task_add`, `task_rename`, `task_delete`, `task_complete`, `task_target`, `task_filter`, `task_sort`, `task_switch`, `history_filter`, and `history_delete`. The same values can be stored in `[keybindings.extra]` in `config.toml`. Missing extra actions are filled with defaults when an older configuration is loaded, and obsolete per-setting shortcut entries are discarded.

## Notes sync (Obsidian and other Markdown apps)

Pomotui can use the tasks you keep in your notes. Every Markdown checkbox in a chosen folder, including its subfolders, becomes a Pomotui task:

```markdown
- [ ] Write report 🍅 4
- [ ] Refactor parser [pomodoros:: 6]
- [x] Send invoice
```

`[x]` means done. An optional `🍅 N` or `[pomodoros:: N]` sets the Pomodoro target, and a due date comes from the Obsidian Tasks plugin's `📅 2026-12-01` or Dataview's `[due:: 2026-12-01]`. The Tasks plugin's other fields (scheduled and start dates, priority, recurrence, done date) are understood as metadata, so changing them never changes the task. This works with Obsidian, Logseq in Markdown mode, and any app that stores tasks as Markdown checkboxes.

Turn it on in **Settings → Notes sync**: choose the folder (or a single `.md` file) under **Notes folder**, then switch on **Sync tasks from notes**. **Sync now** rescans immediately and reports what changed; otherwise Pomotui picks up changes every few seconds.

Sync is two-way:

- Ticking a box in your notes completes the task in Pomotui, and completing or reopening a task in Pomotui ticks or unticks the box in the note. Only that one checkbox character is rewritten; the rest of the note is untouched.
- Setting a target with `G` writes `🍅 N` into the checkbox, before any Tasks-plugin fields, so that plugin keeps reading its dates.
- Your notes own these tasks. Rename or delete them in the note; deleting the checkbox removes the task from Pomotui. Editing a checkbox's text in place keeps the task's Pomodoro history, and if the timer is on that task it follows the new name. Tasks you add in Pomotui stay local and are never written to your notes.
- Hidden folders (`.obsidian`, `.trash`) and fenced code blocks are ignored. Cancelled tasks (`- [-]`) are skipped. If two notes contain the same task text, the first one wins.

### Subjects

Each note is a subject, named after the note's title: `Math.md` becomes **Math**. With notes sync on, the Tasks screen shows a **Subjects** sidebar with every note in the folder and its number of open tasks. **All** lists everything, with a subject column, and **Other** holds tasks you created in Pomotui. Switch subjects with `←`/`→` or by clicking one.

Adding a task (`a`) while a subject is selected writes `- [ ] Task name` as the last line of that note, so it appears in your notes app too. This also works for an empty note, which is how you start a new subject. Tasks added under **All** stay local in **Other**.

The dashboard shows the current task's subject (`History › Essay draft`), and Statistics adds a **Focus by subject** breakdown once you have focus time on note tasks.

Each subject has its own color in the sidebar, the task list, the dashboard and Statistics. Tasks with a due date show it in a DUE column (`3d late` in red, `today` and `tomorrow` highlighted), the `O` sort includes **due**, and a subject's count turns red when it has overdue tasks.

### Switching tasks

Press `/` on the timer to open the task switcher: every open task, grouped by subject with the soonest due first. Type to search task and subject names, move with `↑`/`↓`, and press `Enter` to focus on the task. The key can be changed as `task_switch`.

## Data and recovery

- Config: `$XDG_CONFIG_HOME/pomotui/config.toml` (normally `~/.config/pomotui/config.toml`)
- Tasks and session history: `$XDG_DATA_HOME/pomotui/` (normally `~/.local/share/pomotui/`)
- Timer checkpoint, engine lock, and daemon socket: `$XDG_STATE_HOME/pomotui/` (normally `~/.local/state/pomotui/`)

JSON records are written atomically and protected with per-user permissions. Session history records session ID, type, start/end timestamps, actual/configured duration, outcome, and task name. Completed session IDs are deduplicated during recovery. Linux recovery uses boot ID plus `CLOCK_BOOTTIME`, which survives process restarts and includes suspend time. When the boot ID changes (or an older checkpoint lacks boot metadata), Pomotui preserves the saved remainder and pauses for review if elapsed time cannot be established safely. Timer countdowns themselves use monotonic time and are not based on TUI redraw frequency.

`engine.lock` is an advisory `flock` file. Ownership is determined by the kernel lock, not by the PID written inside it; the file is released automatically when its process exits, including after a crash. The PID is only used to make collision messages helpful.

## IPC protocol

The local socket is `pomotui.sock`. A client sends one newline-delimited JSON request and receives one JSON response. The protocol version is `3`:

```json
{"version":3,"command":{"action":"status"}}
```

Commands are tagged objects, for example:

```json
{"version":3,"command":{"action":"set_task","value":"Study mathematics"}}
```

Responses include `version`, `success`, `status`, `error`, and an optional `event`. The status payload includes session type, remaining and configured seconds, running state, completed work count, cycle position, active task, start timestamp, and session ID. For a long-lived stream, send a status request with `subscribe_events: true`:

```json
{"version":3,"command":{"action":"status"},"subscribe_events":true}
```

The first response is the initial status. Each following JSON line contains the latest status and the core event which changed it. If the event buffer overflows, a response with `event: null` carries a fresh status snapshot. TUI clients also request status snapshots for a smoothly updating countdown; neither path computes time independently. Remote clients reconnect their event stream if a daemon restarts.

Application requests use the same socket and protocol version. For example, a task add request uses `application: {"query":"tasks","value":{"action":"add","name":"Study mathematics"}}`; use `{"query":"configuration"}` and `{"query":"statistics"}` for the corresponding read-only queries. Application responses are returned in the response's `application` field. Task writes pass through the daemon coordinator and publish `TasksChanged` events to connected clients.

## systemd user service

The repository includes `contrib/pomotui.service`, which starts the daemon from `%h/.local/bin/pomotui`. If Pomotui is installed somewhere else (for example `~/.cargo/bin`), adjust `ExecStart` before enabling it:

```sh
mkdir -p ~/.config/systemd/user
cp contrib/pomotui.service ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now pomotui.service
systemctl --user status pomotui.service
systemctl --user disable --now pomotui.service
```

No root privileges are needed. With systemd user lingering disabled, the service normally runs only during the user's login session. Stop a standalone TUI before enabling the service; the engine lock intentionally prevents both from owning a timer.

## Linux integrations and troubleshooting

- **Notifications:** the daemon or standalone process invokes `notify-send`. Check that a notification service is available in the desktop session; `pomotui test notifications` tests the path.
- **Sound:** install `paplay`, configure audio files, enable `[notifications].sound_enabled`, and run `pomotui test sound`. Audio playback has a timeout and does not run in the timer engine.
- **X11 idle pause:** install `xprintidle`, set `[idle_detection].enabled = true`, and choose the threshold. Resume after idle is separately opt-in.
- **Wayland idle pause:** with daemon mode, Pomotui launches the native monitor for the detected compositor and sends pause/resume commands through IPC. `resume_after_idle` defaults to false. Restart the daemon after changing idle settings.
- **Hyprland:** install `hypridle`. Pomotui writes a private, generated listener config under its state directory and runs `hypridle --config` with pause/resume callbacks. The callbacks use the configured timeout; automatic resume is omitted unless opted in. To get a floating Pomotui window, launch a terminal with a dedicated class and add rules such as:

  ```conf
  # kitty --class pomotui -e pomotui --compact
  windowrulev2 = float, class:^(pomotui)$
  windowrulev2 = size 640 420, class:^(pomotui)$
  windowrulev2 = center, class:^(pomotui)$
  ```

  The class belongs to the terminal emulator; `pomotui` itself does not set window properties.
- **Sway and compatible Wayland compositors:** install `swayidle`. Pomotui uses its Wayland idle protocol support. A typical floating-window setup is:

  ```conf
  # foot --app-id=pomotui -e pomotui --compact
  for_window [app_id="pomotui"] floating enable
  for_window [app_id="pomotui"] resize set 640 420
  ```

- **Icons:** if private-use Nerd Font glyphs render as boxes, select **Icon mode** in Settings and change it to `unicode` or `ascii`, or set `icon_mode` in `config.toml`.
- **Mouse:** terminals add their own mouse-capture layer; Pomotui enables it while a TUI client is running and restores it on exit. If scrolling is captured by the terminal, use keyboard navigation.
- **Outdated daemon:** after updating Pomotui, restart a running daemon (`pomotui daemon stop`, then `pomotui daemon start`). The header shows **daemon outdated** while an older daemon is still running, because it cannot pass on newer task data such as subjects and due dates.
- **Logs:** set `RUST_LOG=info` or `RUST_LOG=debug` before running Pomotui. Foreground mode writes to stderr; detached daemon logs append to `$XDG_STATE_HOME/pomotui/pomotui.log` (normally `~/.local/state/pomotui/pomotui.log`).

## Current scope boundaries

The TUI renders only status snapshots from the authoritative engine; it never runs its own countdown. History and task persistence use atomic JSON files, which are suitable for a single-user local app but are less efficient for very large histories. Desktop notifications use the host's `notify-send` service. Wayland idle support uses `hypridle` on Hyprland and `swayidle` on other compatible compositors; these optional tools must be installed separately. Standalone mode has no IPC endpoint, so CLI timer control and task selection require the daemon; a second standalone TUI is intentionally refused. Recovery presents a resume/discard choice when a TUI attaches.
