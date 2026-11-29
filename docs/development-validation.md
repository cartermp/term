# Developing and validating the daily TUI workflow

Use the existing checkout; each cloud task is already isolated. Do not create
a Git worktree unless requested. The application runs on macOS; its portable
state, input, rendering preparation, helper binaries and PTY tests run on Linux.

## Fast checks

```sh
cargo build --locked --all-targets
cargo test --locked --all-targets
cargo fmt --all -- --check
npm ci --prefix tools/terminal-reference --ignore-scripts
npm run --prefix tools/terminal-reference check
```

The reference check replays the same JSONL traces through term and pinned
xterm.js, then compares visible text and cursor coordinates at checkpoints. Style/mode
semantics and synchronized presentation have separate unit/native checks.
Fixtures in `tests/traces` are synthetic protocol regressions, including the
three reported right-margin failures and an agent-like redraw. They are **not**
captures of Claude Code or Copilot. Chunking/property tests exercise parser
state; synchronized presentation, keyboard negotiation, search and clipboard
policy have separate tests. A real PTY test round-trips 1 MiB of binary input.

On a Linux review machine, also type-check the native code when the target is
installed:

```sh
rustup target add aarch64-apple-darwin
cargo check --locked --target aarch64-apple-darwin --all-targets
```

This checks Rust and macOS API types. It does not link or execute the app,
exercise Cocoa behavior, or validate Metal pixels. macOS CI builds and runs
the complete test suite; native visual checks below are still necessary.

## Native release checks

Build on the Mac, run `cargo run --release`, then run
`python3 scripts/tui-smoke.py` inside term. The fixture uses an alternate
screen, synchronized output, cursor hiding, bracketed paste, focus and mouse
tracking, Kitty key negotiation, styled text, Unicode and OSC 8 links.

Check and record outcomes for:

| Scenario | Required result |
|---|---|
| Type, edit, Tab, Shift+Tab, Shift+Enter, Ctrl+C, modified arrows, F1/F12 | Correct key bytes; Shift+Enter is distinct after negotiation |
| Move/drag/click; hold Shift and select | TUI receives appropriate reports; Shift selects locally |
| Resize a streaming TUI; change 1x/2x displays; Cmd zoom | Aligned cells and PTY dimensions; no missing text or partial frames |
| Bold, italic, CJK, combining marks and emoji | Distinct styles; supported fallback glyphs or a visible replacement |
| Cursor hidden/steady/blinking | Correct visibility and cadence |
| Cmd+F, Cmd+G, Cmd+Shift+G | Find across soft wraps and history, highlight the selected match |
| Cmd+Shift+R; output in another pane | Saved pane name; unread activity indicator clears on activation |
| Scroll history while output continues; select and copy | Stable content/selection; header click or Cmd+Shift+L returns live |
| Exit one split with `exit` | Remaining PTY immediately fills the window |
| Close busy pane or Cmd+Q | Keep Open cancels; explicit close terminates the intended sessions |
| Update while an agent runs or prompt text is unsent | Staging finishes but restart waits for an idle prompt; a failed layout save cancels installation |

Capture screenshots with `screencapture -x <file.png>` on the Mac, including
the styled-text fixture, narrow split panes and mixed-DPI results. The current
glyph atlas is monochrome; a visible replacement is preferable to silently
omitting unsupported color-font glyphs. Full color-emoji rendering is not
claimed.

Run `./scripts/manual-smoke.sh` for the original shell/helper checklist. Then
test **both actual CLI versions you support** in a disposable, non-secret
workspace: launch, edit a multiline prompt, stream output, cancel, approve a
tool action, paste text and an image, resize, switch panes and exit to a usable
shell. Record CLI versions, macOS version, display scale, outcomes and failures.
Keep provider calls outside routine PR CI.

## Capture real agent regressions

Python 3 is required for the recorder and native fixture. From inside term:

```sh
mkdir -p traces-local
python3 scripts/record-tui.py --output traces-local/claude.jsonl --cli-version "$(claude --version)" -- claude
python3 scripts/record-tui.py --output traces-local/copilot.jsonl --cli-version "$(copilot --version)" -- copilot
cargo run --locked --example replay-trace -- traces-local/claude.jsonl
```

Output, dimensions and timing are recorded. Input bytes are recorded only
with `--record-input`; that option captures typed text. Logs are created with
mode 0600 and never overwrite an existing file. Output can itself contain
private information: inspect and sanitize a capture before committing it.
`traces-local/` is ignored. Add reviewed `checkpoint.expected` screen/cursor
values, reduce the failing sequence and place that regression in `tests/traces`.
The reference comparison then executes it automatically. Replay does not
validate GPU presentation or interact with a live provider.

## Session continuity and preferences

`term --tmux` requires tmux (on macOS, `brew install tmux`). Each pane gets a
separate named session. Layout saves retain the name, and
`term --restore-session` reattaches it. Closing the terminal disconnects the
client; the tmux server owns the running agent. Stop unwanted sessions with
`tmux kill-session -t <name>`. Plain sessions restore directories/layout only.
Verify a long-running job survives close and reattachment before relying on
this workflow.

Preferences live at `~/Library/Application Support/term/preferences.json`:

```json
{
  "font_size": 14.0,
  "background_rgb": [26, 26, 26],
  "background_alpha": 255,
  "use_tmux": false,
  "clipboard_read_policy": "paste"
}
```

Cmd+plus/minus/0 and Appearance → Background save changes. Clipboard policy
`paste` permits one OSC 52 read within one second of Ctrl+V in that pane;
focus changes revoke it. `deny` refuses reads, and `always` explicitly grants
programs access without a paste gesture. Cmd+V remains deliberate native text
or image-path paste. Payloads over 8 MiB are not returned through OSC 52.

## Performance evidence

```sh
cargo run --locked --release --example terminal-bench
```

This reports parsing chunk p50/p95, full-history reflow and search timings.
It is a CPU benchmark, not a native input-to-paint measurement. For the latter,
run three panes on the Mac: one streaming a million short lines, one coding
agent, and one interactive shell. Type, paste, scroll, resize and cancel the
stream while watching frame times and input response in Instruments. Repeat
with an idle and minimized window. The PTY input queue is capped at 16 MiB;
a saturated queue rejects an entire input operation and shows an error in
the pane header, keeping other panes responsive.

Initial acceptance targets on the daily-use Mac: input-to-paint p95 below
50 ms during output, no recurring frames above 33 ms, idle CPU below 1%, and
resident memory stabilizing once the 10,000-row history limit is reached.
Record hardware, workload and measurements; these are targets, not results
established by the portable suite.
