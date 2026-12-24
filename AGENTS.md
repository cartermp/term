# AGENTS.md

## Project

`term` — a Mac-native terminal emulator in Rust. Runs zsh inside a PTY (optionally attached through tmux), parses VT/ANSI escape codes, and renders to a GPU-accelerated Metal surface (wgpu) with a neutral dark palette.

Four binaries are built by `cargo build`:
- `term` — the terminal emulator
- `tcat` — syntax-highlighted file viewer
- `tdiff` — syntax-highlighted diff pager
- `tjson` — streaming JSON prettifier (filter or PTY mode)

## Build

```sh
cargo build           # debug build
cargo build --release # release build (use for performance work)
cargo test            # run all tests
```

Dependencies are fetched automatically by cargo. The app requires macOS; portable tests and helper tools also compile on Linux. Optional persistent sessions require tmux. See docs/development-validation.md for trace recording, independent reference checks and native validation.

## Testing

After any change:

1. `cargo build` must succeed with zero errors and zero warnings.
2. `cargo test` must pass.
3. `cargo run --release` must open a window and display a working zsh prompt.
4. `./scripts/manual-smoke.sh` should prepare a smoke workspace and checklist; walk through the listed `tcat`/`tdiff`/`tjson`, tab, URL, clipboard, color, scrollback, and full-screen-app checks.
5. Manually verify at least: type commands, run `vim`, run `htop` (or `top`), check colors with `echo -e "\e[31mred\e[0m"`.

Unit tests live inline in each source file. Run a specific module with e.g. `cargo test --lib terminal`.

## Code map

```
src/
  config.rs         Color constants (Catppuccin Mocha), ansi_256_color(), FONT_SIZE_PT
  terminal.rs       VT state machine (vte::Perform impl), Cell/Attrs types, TerminalState,
                    Terminal wrapper, scrollback (VecDeque), alternate screen buffer
  renderer.rs       wgpu pipelines (rect + glyph), 1024×1024 glyph atlas, block-char rendering,
                    tab bar, URL underlines, selection highlight, cursor bar
  main.rs           winit event loop, wgpu surface init, PTY spawn per tab, keyboard routing,
                    tabs (Vec<Tab>), clipboard (pbcopy/pbpaste/OSC52), URL detection,
                    ghost text (zsh_history), ZDOTDIR shell injection, mouse handling
  winui.rs          window-level UI wiring: modals (palette/history/hints/menu/paste confirm),
                    mouse + trackpad gestures, overlay building, run_action, terminal-event handling
  layout.rs         pure N-pane split tree (geometry, focus, resize, swap, zoom, session nodes)
  selection.rs      grid-coordinate selections, click granularity, block mode, text extraction
  keymap.rs         Action catalog, chord parsing, default bindings + preferences overrides
  paste.rs          paste sanitising/confirmation policy, dropped-path quoting
  semantic.rs       OSC 133 prompt/command marks (rows are absolute: lines_scrolled + row)
  shell.rs          zsh hook script generation (marks, cwd, ZLE buffer; newlines sent as U+2028, `;` as U+2029)
  textscan.rs       word/URL/path/`path:line:col` scanning; hints.rs quick-select; links.rs openers
  notify.rs         notification policy and injection-safe osascript invocation
  picker.rs, ui.rs, scrollbar.rs, viewdata.rs   pure overlay/picker/scrollbar/mark view models
  bin/tcat.rs       standalone syntax-highlighting cat (syntect, base16-ocean.dark)
  bin/tdiff.rs      unified diff processor; used as GIT_PAGER
  bin/tjson.rs      JSON prettifier; filter mode (stdin) and PTY mode (spawns command)
assets/
  JetBrainsMono-Regular.ttf   bundled font (loaded via include_bytes!)
```

## Key types

| Type | File | Purpose |
|------|------|---------|
| `Color` | config.rs | RGB triple; theme constants |
| `Attrs` | terminal.rs | Per-cell style: fg/bg colors + bold/italic/underline/inverse |
| `Cell` | terminal.rs | Single terminal cell: `char` + `Attrs` |
| `TerminalState` | terminal.rs | Grid, scrollback, cursor, scroll region, alt screen, VT performer |
| `Terminal` | terminal.rs | Wraps `vte::Parser` + `TerminalState`; exposes `process(&[u8])` |
| `Renderer` | renderer.rs | wgpu device/queue, two render pipelines, glyph atlas, `render()` |
| `Tab` | main.rs | PTY pair + `Terminal` instance; one per tab |
| `App` | main.rs | winit `ApplicationHandler`; owns Vec<Tab>, Renderer, selection, ghost text |
| `AppEvent` | main.rs | `PtyData { tab_id, data }` / `PtyExit { tab_id }` sent via `EventLoopProxy` |

## Threading model

- **Main thread**: winit event loop, terminal parsing, rendering and keyboard input.
- **Writer thread** (one per pane): consumes the bounded input queue in pty_input.rs; blocking OS writes must never run in the event loop.
- **Reader thread** (one per tab): blocking `Read` on PTY master; sends `AppEvent::PtyData` via `EventLoopProxy`. Never touches the terminal grid directly.

Do not add shared mutable state across threads. Route all PTY output through `AppEvent`.

## Renderer architecture

Two wgpu pipelines, both using instanced drawing:

**Rect pipeline** (`RectInst { pos, sz, color }`)
- Used for: cell backgrounds, selection highlight, cursor bar, block characters, URL underlines, tab bar backgrounds.

**Glyph pipeline** (`GlyphInst { pos, sz, uv_pos, uv_sz, fg }`)
- Glyph bitmaps are rasterized by fontdue and packed into a 1024×1024 R8 atlas texture.
- Atlas keys include font identity and glyph ID; bold/italic have distinct bundled faces.
- Four stable atlas pages preserve cached UVs. System fallback is lazy; missing/full-atlas glyphs use a reserved visible replacement.

Block/Braille characters (U+2580–U+259F and U+2800–U+28FF) are rendered as fill rects, not atlas lookups.

Each `render()` call fills `Vec<RectInst>` and `Vec<GlyphInst>`, uploads them to GPU vertex buffers (grown on demand), and issues two draw calls.

## Adding escape sequences

Implement in `TerminalState`'s `Perform` methods in `src/terminal.rs`:

- Printable characters → `fn print`
- C0 controls (BS, LF, CR, TAB) → `fn execute`
- CSI sequences → `fn csi_dispatch` — dispatch on `(intermediates.first().copied().unwrap_or(0), action as u8)`
- OSC sequences → `fn osc_dispatch` — params are `&[&[u8]]`
- ESC sequences → `fn esc_dispatch`

Because `TERM=xterm-256color` promises them, REP, CBT/CHT, HTS/TBC tab stops and DEC
line drawing are implemented; check `infocmp xterm-256color` before dropping one.

To send a response back to the PTY (e.g. cursor position report, OSC 52 reply), push to `self.pending_responses`; `main.rs` drains and writes them after each `process()` call.

## Tabs and panes

Native macOS tabs are windows in `App.windows: HashMap<WindowId, TerminalWindow>`.
Each window owns up to 12 `Pane` instances arranged by a `layout::Layout` tree
(`TerminalWindow.panes` is kept in layout reading order so rect index == pane index;
zoomed-away panes get zero rects). Interaction logic lives in `winui.rs`; keep new
behaviour in pure modules with tests and only wire it there. Key chords go through
`keymap::Keymap` (`KeyAction::Do(Action)`), never hard-coded in `handle_key`.
Each pane owns its terminal, bounded PTY output/input queues, child process,
selection, search state, label and optional tmux session name. Removing a pane
must resize the remaining terminal **and** PTY. Native tab labels reflect pane
names and unread activity; session saves retain layout, CWD, labels and tmux IDs.

## Safety contracts for the interaction layer

- All pasted/dropped text goes through `paste::sanitize`; never write raw clipboard
  data to a PTY. Only http(s) URLs are opened; paths open via `open -t`/`open -R`
  and are never executed. Editor templates and `osascript` take argv items, not
  shell strings.
- Selection coordinates are grid rows (negative = scrollback); shift them with
  `Selection::scrolled` when output scrolls.
- New static pane visuals must be added to the renderer's `StaticPaneKey`.
- Native gestures (pinch, double-tap, rotation, drag-and-drop, notifications) are
  compile-checked on Linux only: `cargo check --locked --target aarch64-apple-darwin --all-targets`.

## Scrollback

`TerminalState.scrollback: VecDeque<Vec<Cell>>`, capped at `SCROLLBACK_MAX = 10_000`. Lines are pushed there when they scroll off the top of the live grid (normal screen only; alternate screen is excluded). `viewport_offset` (0 = live) shifts `visual_cell()` lookups into scrollback. The renderer and selection code both use `visual_cell()` so they automatically reflect the scrolled view.

## Shell environment

`setup_shell_env(&mut CommandBuilder)` in `main.rs`:
1. Creates a temp `ZDOTDIR` (`/tmp/term_zsh_{pid}/`) with `.zshenv` and `.zshrc`.
2. `.zshrc` sources the user's real config, then defines `cat` → `tcat`, `json` → `tjson "$@"`, sets `GIT_PAGER=tdiff`, installs ZLE + chpwd + precmd/preexec hooks.
3. Sets `TERM=xterm-256color`, `COLORTERM=truecolor`, `TERM_PROGRAM=term`. Advertise only supported protocol features; never impersonate another terminal.
4. Sets `LANG=en_US.UTF-8` and `LC_ALL=en_US.UTF-8` if not already in the environment. This is required when `term` is launched from Finder/launchd (no inherited locale); without it, macOS defaults to Mac Roman and zsh re-encodes UTF-8 bytes as Mac Roman–decoded Unicode, producing garbled multi-byte characters.

## `tjson` PTY mode

`tjson` (and the `json` shell alias) accepts an optional command as arguments:

```sh
json pnpm dev        # PTY mode: spawns pnpm dev in a PTY
pnpm dev | json      # filter mode: reads from stdin
```

PTY mode is necessary for commands like Next.js dev servers that detect whether stdout is a terminal and suppress their formatted startup output if it isn't. `portable_pty` is reused here (same dependency as the main terminal).

`run_pty` inherits `COLUMNS`/`LINES` from the environment for PTY sizing (defaults to 220×50). The child inherits the full shell environment, including `LANG`.

## Changing the color theme

All colors live in `src/config.rs`:
- `DEFAULT_FG` / `DEFAULT_BG` — base foreground/background
- `CURSOR_COLOR` — cursor bar color
- `ANSI_COLORS: [Color; 16]` — standard 16-color palette
- `ansi_256_color(index)` — 256-color + grayscale ramp

## Changing font size

Cmd+plus/minus/0 updates persisted font size. `FONT_SIZE_PT` in src/config.rs is the default; the renderer scales it by DPI and resizes the PTY after zoom/display changes.

## Common pitfalls

- **Scroll region**: `scroll_up`/`scroll_down` operate on the live `grid` vec using index arithmetic. After `remove(scroll_top)`, insert at `scroll_bottom` (not `scroll_bottom - 1`) — the removal already shifted indices.
- **Glyph baseline**: `gy0 = py + baseline - (ymin + height)`. `ymin` in fontdue is the bottom of the bounding box relative to baseline. Getting this wrong causes glyphs to float or clip.
- **DPI**: `Renderer` stores physical-pixel sizes. Window resize events from winit give physical pixels. `LogicalSize` is only used for the initial window creation.
- **PTY slave lifetime**: drop `pair.slave` after `spawn_command` — keeping it open prevents the reader thread from ever seeing EOF when the shell exits.
- **Alternate screen**: `alt_grid` and `alt_saved_cursor` are separate from the normal grid. Operations on the live grid (scrollback push, viewport snap) must check `alt_screen` and skip when true.
- **tjson cwd**: `CommandBuilder::new()` defaults to the process's home directory, not `current_dir()`. Always call `cmd.cwd(std::env::current_dir()?)` so the spawned command runs in the same directory as the shell invoking `tjson`.
- **UTF-8 in tjson**: `BufReader::lines()` requires valid UTF-8. If the PTY output contains raw C1 bytes (0x80–0x9F) that aren't part of a multi-byte sequence, `lines()` will error and the loop will break. Be aware of this if expanding `run_pty`.
- **GPU buffer growth**: `rect_buf` and `glyph_buf` are grown on demand by reallocating. The capacity is tracked in `rect_buf_cap` / `glyph_buf_cap`. Don't assume a fixed size.


<!-- github-knowledge-base-start -->
## Knowledge Base

### Purpose

This repository uses the Knowledge Base at [https://github.com/cartermp/term](https://github.com/cartermp/term) on branch `main`.

### Required behavior

1. Before changing code, read `docs/index.md` from that branch.
2. Use the index to open only the knowledge files relevant to the task.
3. If the index is unavailable, stop and report that the Knowledge Base could not be loaded.

### Source of truth

Generated knowledge tracks the code. When the knowledge and code disagree, trust the code.
<!-- github-knowledge-base-end -->

## Current reliability contracts

- Synchronized output uses Terminal::display_state() for every redraw source,
  with a one-second recovery timeout. Do not render live partial frames.
- Input encoders in input.rs are pure and tested. Extended keys require negotiation.
- Clipboard reads use clipboard.rs policy and a one-shot user paste gesture.
- Closing busy plain sessions requires confirmation; the updater never kills a
  live app and waits for a saved layout plus graceful-exit permission.
- Fonts use bundled regular/bold/italic faces, lazy system fallback and a visible
  replacement. Atlas keys include font identity.
- Capture actual CLI versions before claiming Claude/Copilot compatibility.
  Portable tests or macOS cross-checks do not prove native pixels or UI behavior.
