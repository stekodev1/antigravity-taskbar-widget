<div align="center">

# Antigravity Taskbar Usage Widget

**Ultra-lightweight native Windows taskbar widget to monitor your Antigravity AI quota in real time.**

[![Platform](https://img.shields.io/badge/Windows-10%20%2F%2011%20(x64)-0078D6?style=flat-square&logo=windows&logoColor=white)](https://github.com/stekodev1/antigravity-taskbar-widget/releases)
[![Rust](https://img.shields.io/badge/Rust-Win32%20%2F%20GDI%2B-orange?style=flat-square&logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![Release](https://img.shields.io/github/v/release/stekodev1/antigravity-taskbar-widget?style=flat-square&color=4ADE80)](https://github.com/stekodev1/antigravity-taskbar-widget/releases/latest)
[![License](https://img.shields.io/badge/License-MIT-blue?style=flat-square)](LICENSE)

<br />

```text
╭──────────────────────────────────────────────────────────────────╮
│  ◔ 5h  83% (3h 22m)      │      ◕ SEM  71% (6d 17h)             │
╰──────────────────────────────────────────────────────────────────╯
```

*Sits cleanly to the left of your Windows system tray — zero Electron, zero WebView, zero background bloat (~386 KB native executable).*

[Download Latest Release](https://github.com/stekodev1/antigravity-taskbar-widget/releases/latest) · [Features](#features) · [Configuration](#configuration) · [Build from Source](#build-from-source)

</div>

---

## Highlights

Built with **Rust + `windows-rs` + Win32/GDI+**, this widget renders a compact frosted-glass pill directly beside `TrayNotifyWnd` with ClearType text and anti-aliased progress rings — no animation loops, no GPU frameworks, and no runtime dependencies.

### Features

- **Native topmost tool window** — no Alt+Tab entry, no taskbar button, no focus stealing.
- **Smart taskbar tracking** — automatically docks to the left of `TrayNotifyWnd` and adapts to tray, taskbar, and DPI changes.
- **Model group switching** — displays either **Gemini Models** or **Claude & GPT Models**; left-click to toggle and persist.
- **At-a-glance status rings** — circular progress rings + two-line readouts for both 5-hour and weekly quota windows:
  - 🟢 **> 50%**: Green (`#4ADE80`)
  - 🟡 **20% – 50%**: Amber (`#FACC15`)
  - 🔴 **< 20%**: Red (`#F87171`)
- **Adaptive taskbar tint** — samples the taskbar pixel when `background_color` is set to `auto`, with a matte dark fallback.
- **Fullscreen aware** — automatically hides and pauses polling when a fullscreen app or game is active.
- **Process-aware polling** — polls on a background thread (never during paint) and, by default, only while an Antigravity process is running.
- **Zero-token safety checks** — verifies `agy --version` is `1.1.11+` and refuses any response where `command.name != "usage"`, `num_turns != 0`, or token usage is non-zero.

---

## Quick Install

Download from the [Latest Release](https://github.com/stekodev1/antigravity-taskbar-widget/releases/latest):

| File | Description |
| --- | --- |
| `AntigravityTaskbarUsage-Setup.exe` | Native per-user installer (no admin rights required) |
| `AntigravityTaskbarUsage.exe` | Portable standalone executable |

### Installer behavior

`AntigravityTaskbarUsage-Setup.exe` installs cleanly for the current user:

1. Copies the widget to `%LOCALAPPDATA%\AntigravityTaskbarUsage`.
2. Creates Start Menu shortcuts for the widget and uninstaller.
3. Registers the app in Windows **Apps > Installed apps**.
4. Optionally enables **Start with Windows**.
5. Optionally launches the widget right after installation.

```powershell
# Interactive install
.\AntigravityTaskbarUsage-Setup.exe

# Silent install (enables startup, does not launch)
.\AntigravityTaskbarUsage-Setup.exe --silent

# Silent uninstall
"%LOCALAPPDATA%\AntigravityTaskbarUsage\Uninstall.exe" --uninstall --silent
```

> [!NOTE]
> The binaries are not code-signed, so Windows SmartScreen may show an unknown-publisher prompt on first run.

---

## Interactions

| Action | Result |
| --- | --- |
| **Left-click** | Toggle **Gemini** / **Claude & GPT** and persist selection |
| **Middle-click** | Refresh quota immediately |
| **Double-click** | Refresh quota immediately |
| **Right-click** | Open settings menu |

**Right-click menu:**
- Switch to Gemini / Claude & GPT
- Refresh Now
- Offset X / Y (`1 px` nudges or reset)
- Start with Windows
- Open `config.json`
- Exit

---

## Configuration

A writable `config.json` is generated next to the executable on first launch (see [`config.example.json`](config.example.json)).

| Option | Default | Description |
| --- | :---: | --- |
| `active_group` | `"gemini"` | `"gemini"` or `"claude_gpt"` |
| `poll_interval_seconds` | `60` | Automatic quota refresh interval |
| `query_timeout_seconds` | `30` | Maximum wait time per `agy` query |
| `always_poll` | `false` | Poll even when no Antigravity process is detected |
| `hide_in_fullscreen` | `true` | Hide and pause polling during fullscreen apps/games |
| `offset_x` | `0` | Horizontal nudge in logical pixels (positive = right) |
| `offset_y` | `0` | Vertical nudge in logical pixels (positive = down) |
| `label_5h` | `"5h"` | Label for the 5-hour window |
| `label_weekly` | `"SEM"` | Label for the weekly window (`"WK"` for compact English) |
| `background_color` | `"auto"` | `"auto"` (taskbar sample) or hex color like `"#1C1C1C"` |
| `antigravity_process_names` | *see example* | Process names checked by smart polling |
| `debug_logging` | `true` | Write fetch/parse errors to `antigravity-taskbar-debug.log` |

*Restart the widget after manually editing `config.json`.*

---

## Mock Mode

Test the UI and color states without the Antigravity CLI installed:

```powershell
.\AntigravityTaskbarUsage.exe --mock
.\AntigravityTaskbarUsage.exe --mock-scenario mixed     # default (green, amber & red)
.\AntigravityTaskbarUsage.exe --mock-scenario normal
.\AntigravityTaskbarUsage.exe --mock-scenario warning
.\AntigravityTaskbarUsage.exe --mock-scenario critical
```

---

## Data Source & Safety

The widget invokes the Antigravity CLI directly without a console window or shell:

```text
agy.exe -p /usage --output-format json
```

- Direct process invocation avoids Git Bash/MSYS `/usage` path mangling.
- Sets `AGY_CLI_DISABLE_AUTO_UPDATE=true` on the child process.
- Requires `agy` **1.1.11+** so `/usage` is never treated as a billable prompt.
- Refuses any response where `command.name != "usage"`, `num_turns != 0`, or token usage is greater than `0`.
- Reads `command.data.groups[].buckets[]` and supports common `snake_case`/`camelCase` field variants.

---

## Build from Source

### Requirements

- Windows 10/11 (x64)
- Rust MSVC toolchain (`x86_64-pc-windows-msvc`) via [rustup](https://rustup.rs/)

### Build & Test

```powershell
# Verify formatting, tests, and compilation
cargo fmt --check
cargo test
cargo check

# Build self-contained widget + native installer (LTO + strip + static CRT)
powershell -ExecutionPolicy Bypass -File .\build.ps1
```

Outputs:
- `dist\AntigravityTaskbarUsage.exe`
- `dist\AntigravityTaskbarUsage-Setup.exe`

---

## Troubleshooting

<details>
<summary><strong>Widget shows <code>AGY error</code></strong></summary>

Check `antigravity-taskbar-debug.log` next to the executable. Common causes:

1. `agy.exe` is not installed or not found in `PATH`, `%LOCALAPPDATA%\agy\bin\agy.exe`, or `%USERPROFILE%\.gemini\bin\agy.exe`. Install the Antigravity CLI:
   ```powershell
   irm https://antigravity.google/cli/install.ps1 | iex
   ```
2. Your `agy` CLI is older than `1.1.11`.
3. You are signed out or the CLI returned an auth/quota error.
4. The CLI JSON schema changed (the raw output is logged when parsing fails).

</details>

<details>
<summary><strong>Widget does not refresh when Antigravity is closed</strong></summary>

Expected when `always_poll` is `false`. Open Antigravity or set `"always_poll": true` in `config.json`.

</details>

<details>
<summary><strong>Widget disappears in games or fullscreen apps</strong></summary>

Expected when `hide_in_fullscreen` is `true`. Set it to `false` if you want it visible over borderless fullscreen windows.

</details>

<details>
<summary><strong>Position is a few pixels off / widget does not appear</strong></summary>

- Right-click the widget → **Offset X / Y**, or adjust `offset_x` / `offset_y` in `config.json`.
- Confirm the process is running in Task Manager and test with `--mock` to separate rendering from CLI polling.
- Targets the native Windows primary taskbar (`Shell_TrayWnd`); third-party taskbar replacements are not supported.

</details>

---

## License

Released under the [MIT License](LICENSE).
