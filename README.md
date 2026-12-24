# term

<img src="assets/icon.svg" width="96" align="right" alt="term icon">

A personal Mac terminal emulator built for terminal-based AI work. Written in Rust, GPU-accelerated via Metal (wgpu), with just enough features to get the job done and nothing more.

## Install

### Pre-built (recommended)

```sh
curl -fsSL https://github.com/cartermp/term/releases/latest/download/install.sh | bash
```

Downloads the latest `Term.app` from GitHub Releases, installs it to `/Applications`, and symlinks `term`, `tcat`, `tdiff`, and `tjson` into `/usr/local/bin`. Pin a version with `TERM_VERSION=v1.0.0 curl ...`.

### From source

Requires Rust (install via [rustup](https://rustup.rs)):

```sh
git clone https://github.com/cartermp/term
cd term
./install.sh
```

Builds a release binary, assembles `Term.app` (including generating `AppIcon.icns` from `assets/icon.svg`), installs it to `/Applications`, and symlinks `term` into `/usr/local/bin`.

## Build

```sh
cargo build --release
cargo run --release
```

Builds four binaries: `term`, `tcat`, `tdiff`, `tjson`. No external tools or scripts needed.

## Testing

```sh
cargo build --all-targets
cargo test
./scripts/manual-smoke.sh
```

See [development and validation](docs/development-validation.md) for portable CI, independent reference checks, real TUI recording, native smoke tests, and performance targets.

Automated coverage includes inline unit tests, subprocess integration tests for `tcat` / `tdiff` / `tjson`, and property-style terminal tests that stress arbitrary byte streams plus mixed write/resize/scroll action sequences.

`./scripts/manual-smoke.sh` creates a temporary fixture workspace with a sample Rust file, JSON fixture, URL fixture, and git diff, prints a macOS smoke checklist, then launches `term` in that workspace. Set `TERM_SMOKE_NO_LAUNCH=1` if you only want the workspace and checklist.

## Features

- **GPU-accelerated rendering** — wgpu/Metal pipeline with batched instancing, static-frame reuse, and a multi-layer glyph atlas
- **JetBrains Mono** — bundled font, no system font dependency
- **Neutral dark** terminal palette with saved background controls
- **True-color support** — ANSI 8/16, 256-color, and 24-bit RGB
- **Multiple tabs** — Cmd+T/W to open/close, Cmd+[/] or Cmd+1–9 to navigate, drag to reorder
- **Native self-updates** — `Term -> Check for Updates...` verifies the release SHA-256, bundle identity/version, and code-signature structure before a staged install with rollback
- **Native background controls** — `Appearance -> Background...` opens the macOS color panel with an alpha slider for live background color/opacity changes
- **Scrollback** — 10,000-line buffer; scroll with mouse wheel, Cmd+Up/Down, Cmd+Home/End
- **Resize reflow** — soft-wrapped logical lines reflow when the terminal width changes, and a full screen that grows shows earlier lines again; copied text preserves hard line breaks
- **Clipboard** — Cmd+C copies selection (text), Cmd+V pastes (text or image path); OSC 52 reads and writes supported
- **Safe paste** — pasted text has escape sequences and control characters stripped (a pasted `ESC[201~` cannot end a bracketed paste early) and multi-line pastes into programs without bracketed paste (zsh and vim have it) ask first
- **Smart selection** — double-click selects a word, URL, path or e-mail; triple-click a whole (soft-wrapped) line; Shift+click extends; Alt+drag selects a rectangle; optional copy-on-select; middle-click pastes
- **Links and paths** — hold Cmd to underline URLs and existing file paths (quote names that contain spaces); Cmd+click opens URLs in the browser and `path:line:col` in your editor, Cmd+Shift+click reveals in Finder; a status line shows the target
- **Alt+click** moves the shell cursor to the clicked cell on the prompt line
- **Trackpad gestures** — pinch to zoom the font, two-finger double-tap to zoom a pane, twist to rotate a split, horizontal scroll reaches mouse-aware programs, drag the scrollbar thumb or click its track
- **Drag and drop** — drop files onto the window to paste their shell-quoted paths
- **Command awareness** — with the bundled zsh hooks each prompt is marked: a gutter bar shows running/succeeded/failed, the pane header shows the running command and elapsed time or the last exit status, Cmd+Shift+Up/Down jumps between prompts, Cmd+Shift+A selects and Cmd+Shift+C copies the last command's output, and failed commands appear on the scrollbar
- **Notifications** — long commands (default 10 s), OSC 9 / OSC 777 requests and bells notify when the window is unfocused (desktop notification, Dock bounce); in-app toasts and a bell flash otherwise; OSC 9;4 progress shows as a bar on the pane
- **Search** — Cmd+F highlights every match, smart-case, and marks them on the scrollbar
- **Splits** — arbitrary nested splits with draggable dividers (double-click to equalize), directional focus, keyboard resize, swap, rotate, zoom a pane (Cmd+Shift+Enter), broadcast input to all panes, dimmed inactive panes; layouts persist across restarts
- **Command palette** (Cmd+Shift+P), **history picker** (Cmd+Shift+H), **quick select** hints for URLs/paths/hashes/IPs/UUIDs/e-mails (Cmd+Shift+E) and a right-click **context menu**
- **Custom key bindings** — rebind or unbind any action, or bind a chord to literal text, in `preferences.json`
- **Reopen closed tab** (Cmd+Shift+T); new tabs and splits start in the current directory
- **URL detection** — hold Cmd to underline URLs; Cmd+click opens in browser
- **Inline history** — ghost-text completion from this session and `~/.zsh_history`; accept with Cmd+Right or →
- **Alternate screen buffer** — vim, htop, etc. work correctly with `?1049h`
- **Block characters** — 40+ Unicode block/Braille chars rendered as precise fill rectangles
- **Syntax-highlighted `cat`** — `cat` is aliased to `tcat`, which highlights files via `syntect`
- **Syntax-highlighted diffs** — `tdiff` is set as `GIT_PAGER`, so `git diff`, `git show`, and `git log -p` all render with color and line-level highlights
- **JSON prettifier** — `json pnpm dev` (or any command) runs it in a PTY so it sees a real terminal, then pretty-prints any JSON log lines while passing everything else through
- **Shell integration** — ZLE hooks report the input buffer and cursor position live; `chpwd` reports the working directory for dynamic tab titles; mistyped commands show the top 3 likely matches
- **Blinking cursor** — narrow 2px vertical bar, blinks at ~530 ms, resets on input
- **zsh** with your real `~/.zshrc` and `~/.zshenv` sourced automatically

## Keyboard shortcuts

Every binding below can be changed (see [Custom key bindings](#custom-key-bindings)); the command palette (Cmd+Shift+P) lists all actions with their current shortcut.

| Shortcut | Action |
|----------|--------|
| Cmd+T / Cmd+Shift+T | New tab / reopen closed tab |
| Cmd+W | Close pane (or tab) |
| Cmd+[ / Cmd+] | Previous / next tab |
| Cmd+1…9 | Jump to tab N |
| Cmd+D / Cmd+Shift+D | Split right / split down |
| Cmd+Opt+arrows | Focus the pane in that direction |
| Cmd+Ctrl+arrows | Resize the focused pane |
| Cmd+Opt+Shift+arrows | Swap the focused pane with its neighbour |
| Cmd+Shift+Enter | Zoom / unzoom the focused pane |
| Cmd+Ctrl+= | Equalize pane sizes |
| Cmd+Opt+R | Rotate the split direction of the focused pane |
| Cmd+Opt+I | Broadcast input to all panes (toggle) |
| Cmd+C / Cmd+V | Copy selection / paste |
| Cmd+F, Cmd+G, Cmd+Shift+G | Find, next match, previous match |
| Cmd+Shift+R | Rename pane |
| Cmd+plus / Cmd+minus / Cmd+0 | Font size larger / smaller / reset |
| Cmd+Up / Cmd+Down | Scroll one page |
| Cmd+Home / Cmd+End, Cmd+Shift+L | Scroll to top / bottom |
| Cmd+Shift+Up / Cmd+Shift+Down | Previous / next prompt |
| Cmd+Shift+A / Cmd+Shift+C | Select / copy the last command's output |
| Cmd+Opt+K | Clear scrollback |
| Cmd+Shift+P | Command palette |
| Cmd+Shift+H | Search command history (inserts the command, multi-line ones included; Enter to run) |
| Cmd+Shift+E | Quick select: type a label to copy, hold Shift to paste instead |
| Cmd+Ctrl+F | Full screen |
| Cmd+Left / Cmd+Right | Move to start / end of line |
| Cmd+A / Cmd+E | Move to start / end of line |
| Cmd+Backspace, Cmd+K | Kill line backward / forward |
| Alt+Left / Alt+Right | Previous / next word |
| Alt+Backspace / Alt+Delete | Kill word backward / forward |

### Mouse and trackpad

| Gesture | Action |
|---------|--------|
| Double-click / triple-click | Select word, URL or path / whole line |
| Shift+click | Extend the selection |
| Alt+drag | Rectangular selection |
| Alt+click | Move the shell cursor to the clicked cell |
| Cmd+click | Open URL, or open `path:line:col` in your editor |
| Cmd+Shift+click | Reveal a path in Finder |
| Middle-click | Paste |
| Right-click | Context menu (Shift+right-click inside mouse-aware programs) |
| Drag a divider / double-click it | Resize panes / equalize |
| Drag the scrollbar | Scroll history |
| Pinch | Font size |
| Two-finger double-tap | Zoom pane |
| Twist | Rotate the split |
| Drop files | Paste quoted paths |

## Utility tools

### `tcat` — syntax-highlighted file viewer

```sh
tcat src/main.rs          # whole file
tcat src/main.rs:40-70    # lines 40–70
tcat src/main.rs:42       # single line
```

Shows a header with file name, language, and directory. The `cat` alias in `term`'s shell uses `tcat` automatically for single-file invocations.

### `tdiff` — syntax-highlighted diff

```sh
git diff          # uses tdiff automatically via GIT_PAGER
git show HEAD
git log -p
```

Highlights added/removed lines with green/red tints and syntax-colors the code content.

### `tjson` — streaming JSON prettifier

```sh
json pnpm dev             # PTY mode: pnpm dev sees a real terminal
json node server.js       # any command that emits JSON log lines
some-cmd | json           # filter mode: reads stdin
```

Lines that parse as JSON objects or arrays are pretty-printed with syntax color. All other output passes through unchanged. PTY mode is preferred for servers (like Next.js) that suppress their startup output when stdout is not a terminal.

## Daily workflow controls

- Cmd+F searches scrollback (lower-case queries ignore case, a capital makes the
  search exact), starting from the match nearest the view. Enter / Shift+Enter
  step to older / newer matches; Cmd+G / Cmd+Shift+G work without the prompt.
- Cmd+Shift+R names the current pane; Enter saves and Esc cancels.
- Pane headers show background activity, the running command with its elapsed
  time, the last exit status, zoom/broadcast state and history mode. Click a
  header, Cmd+End, or Cmd+Shift+L to return to live output.
- Cmd+plus/minus/0 changes or resets font size; font and background choices persist.
- `term --tmux` starts persistent sessions when tmux is installed. Layout restore
  reattaches them; ordinary sessions restore layout and directories only.
- Busy close/quit actions can be cancelled. Updates wait for foreground commands
  to finish before saving layout and restarting.
- OSC 52 clipboard reads require a recent Ctrl+V by default; explicit Cmd+V text
  and image-path paste remain available. OSC 52 writes set the clipboard and show
  a toast (turn off with `"clipboard_write": false`).
- Prompt marks, command durations and notifications rely on the shell hooks that
  `term` injects into zsh; programs that do not emit OSC 133 simply have no marks.

### Custom key bindings

`~/Library/Application Support/term/preferences.json` accepts a `keybindings`
map from chord to action. Chords combine `cmd`, `shift`, `opt`/`alt` and `ctrl`
with a key (`a`, `=`, `left`, `enter`, `pageup`, `f5`, …). Keys that type a
character need `cmd`, `ctrl` or `opt`; others, such as `f5`, work alone. Values are action
names from the command palette (`split_right`, `copy_last_output`, `zoom_pane`,
…), `none` to unbind, `tab:N` to jump to a tab, or `text:` followed by text to
send (`\n`, `\r`, `\t`, `\e`, `\\` and `\xNN` are understood):

```json
{
  "keybindings": {
    "cmd+shift+x": "text:git status\\r",
    "cmd+k": "clear_scrollback",
    "cmd+e": "none"
  },
  "editor_command": "code -g {path}:{line}:{col}"
}
```

Other options: `copy_on_select`, `notifications`, `notify_after_secs`,
`clipboard_write`, `confirm_multiline_paste`, `prompt_marks`, `dim_inactive`
and `visual_bell`. Mistakes are shown when `term` starts: a bad value or key
binding is ignored on its own, and a file with bad values is copied to
`preferences.json.bad` before anything is saved over it.

## Known gaps

- No sixel or kitty image protocols
- Glyph rendering is monochrome; unsupported color-font glyphs use a visible replacement
- Key bindings are configurable, but there is no theme or font-family config file
- No publisher-identity guarantee for self-updates until release builds use a private Apple signing identity (release digests and signature structure are still verified)
- Grapheme handling covers combining marks, emoji modifiers, flags, and double-width cells, but is not yet a full Unicode grapheme-break implementation
