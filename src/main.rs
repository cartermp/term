#[cfg(target_os = "macos")]
mod platform;
mod winui;
use term::{
    clipboard, command_suggest, completion, config, input, keymap, layout, notify, paste, picker,
    preferences, pty_input, renderer, scrollbar, search, selection, semantic, session,
    shell::setup_shell_env, terminal, textscan, ui, updater,
};

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, MouseScrollDelta, TouchPhase, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};
use winit::window::{CursorIcon, Window, WindowAttributes, WindowId};

use completion::Engine;
use config::{BackgroundAppearance, FONT_SIZE_PT, WINDOW_HEIGHT, WINDOW_WIDTH};
use keymap::Action;
use renderer::{PaneView, Renderer, RendererShared};
use terminal::Terminal;
use updater::UpdateCheck;

#[derive(Debug)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
enum AppEvent {
    PtyReady { pane_id: u64 },
    PtyExit { pane_id: u64 },
    NewTab,
    QuitRequested,
    CheckForUpdates,
    UpdateCheckFinished(Result<UpdateCheck, String>),
    ShowBackgroundAppearancePanel,
    BackgroundAppearanceChanged(BackgroundAppearance),
}

const PTY_OUTPUT_MAX_BYTES: usize = 256 * 1024;

#[derive(Default)]
struct PtyOutputState {
    bytes: Vec<u8>,
    wake_pending: bool,
    closed: bool,
}

#[derive(Default)]
struct PtyOutput {
    state: Mutex<PtyOutputState>,
    space_available: Condvar,
}

impl PtyOutput {
    /// Append bytes from the blocking PTY reader. The bounded buffer applies
    /// backpressure instead of allowing user events to grow without limit.
    /// Returns true when the reader must wake the event loop.
    fn push(&self, data: &[u8]) -> bool {
        let mut state = self.state.lock().unwrap();
        while !state.closed && state.bytes.len() + data.len() > PTY_OUTPUT_MAX_BYTES {
            state = self.space_available.wait(state).unwrap();
        }
        if state.closed {
            return false;
        }
        state.bytes.extend_from_slice(data);
        if state.wake_pending {
            false
        } else {
            state.wake_pending = true;
            true
        }
    }

    /// Swap all pending bytes into a reusable main-thread scratch buffer.
    fn drain_into(&self, scratch: &mut Vec<u8>) {
        let mut state = self.state.lock().unwrap();
        scratch.clear();
        std::mem::swap(scratch, &mut state.bytes);
        state.wake_pending = false;
        self.space_available.notify_all();
    }

    fn close(&self) {
        let mut state = self.state.lock().unwrap();
        state.closed = true;
        state.bytes.clear();
        state.wake_pending = false;
        self.space_available.notify_all();
    }
}

use layout::SplitDir;

fn terminal_window_attributes(saved: Option<&session::SavedWindow>) -> WindowAttributes {
    let mut attrs = WindowAttributes::default()
        .with_title("term")
        .with_transparent(true)
        .with_inner_size(winit::dpi::LogicalSize::new(WINDOW_WIDTH, WINDOW_HEIGHT));
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::WindowAttributesExtMacOS;
        attrs = attrs
            .with_fullsize_content_view(true)
            .with_titlebar_transparent(true);
    }
    if let Some(saved) = saved {
        attrs = attrs.with_inner_size(winit::dpi::PhysicalSize::new(
            saved.inner_w.max(1),
            saved.inner_h.max(1),
        ));
        if let (Some(x), Some(y)) = (saved.outer_x, saved.outer_y) {
            attrs = attrs.with_position(winit::dpi::PhysicalPosition::new(x, y));
        }
    }
    attrs
}

use selection::Selection;

// ── Pane ──────────────────────────────────────────────────────────────────────

struct Pane {
    id: u64,
    terminal: Terminal,
    pty_master: Box<dyn MasterPty>,
    pty_writer: pty_input::Input,
    input_error: Option<String>,
    last_input: Instant,
    child_killer: Box<dyn ChildKiller + Send + Sync>,
    shell_pid: Option<u32>,
    tmux_session: Option<String>,
    clipboard_access: clipboard::Access,
    notify_limit: notify::Limiter,
    label: Option<String>,
    activity: bool,
    /// When the PTY last changed size: the redraw it causes is not news.
    resized_at: Instant,
    search: search::Search,
    pty_output: Arc<PtyOutput>,
    pty_scratch: Vec<u8>,
    ghost_text: Option<String>,
    engine: Arc<Engine>,
    selection: Option<Selection>,
    /// Cached URL scan result. Keyed on terminal generation, viewport offset,
    /// and visible dimensions so scrolling cannot reuse links from another
    /// section of scrollback.
    url_cache: Vec<(usize, usize, usize, String)>,
    url_cache_gen: u64,
    url_cache_viewport_offset: usize,
    url_cache_dims: (usize, usize),
}

/// Output this soon after a resize is taken for the program redrawing itself.
const RESIZE_REDRAW: Duration = Duration::from_millis(400);

impl Pane {
    fn is_busy(&self) -> bool {
        self.tmux_session.is_none()
            && (!self.terminal.state.input_buffer.is_empty()
                || self.terminal.state.command_running
                || session::foreground_is_busy(
                    self.shell_pid,
                    self.pty_master.process_group_leader(),
                ))
    }
    /// Return URL spans for the current view, using the cached result when
    /// the terminal generation and viewport dimensions haven't changed.
    fn urls_cached(
        &mut self,
        vis_rows: usize,
        vis_cols: usize,
    ) -> &[(usize, usize, usize, String)] {
        urls_with_cache(
            &mut self.url_cache,
            &mut self.url_cache_gen,
            &mut self.url_cache_viewport_offset,
            &mut self.url_cache_dims,
            self.terminal.display_state(),
            vis_rows,
            vis_cols,
        )
    }
    fn write(&mut self, data: &[u8]) {
        self.last_input = Instant::now();
        self.input_error = self
            .pty_writer
            .send(data)
            .err()
            .map(|error| error.to_string());
    }

    fn title(&self) -> &str {
        if let Some(label) = &self.label {
            return label;
        }
        let t = self.terminal.state.title.as_str();
        if t.is_empty() || t == "term" {
            let cwd = self.terminal.state.current_dir.as_str();
            let home = std::env::var("HOME").unwrap_or_default();
            if !cwd.is_empty() {
                return cwd
                    .strip_prefix(&home)
                    .map(|s| if s.is_empty() { "~" } else { s })
                    .unwrap_or(cwd);
            }
            "zsh"
        } else {
            t
        }
    }
}

impl Drop for Pane {
    fn drop(&mut self) {
        self.pty_output.close();
        self.pty_writer.close();
        #[cfg(unix)]
        if let Some(process_group) = self.pty_master.process_group_leader() {
            // The foreground job may be in a different process group from the
            // shell. Hang it up before terminating the shell itself.
            unsafe {
                libc::kill(-process_group, libc::SIGHUP);
            }
        }
        let _ = self.child_killer.kill();
    }
}

// ── URL detection ─────────────────────────────────────────────────────────────

/// Map a physical key code to its base ASCII byte (unshifted, no modifiers).
/// Used to recover the intended letter when Alt/Option produces a Unicode character (macOS).
fn is_paste_modifier(key: &Key) -> bool {
    matches!(
        key,
        Key::Named(NamedKey::Shift | NamedKey::Control | NamedKey::Alt | NamedKey::Super)
    )
}

fn physical_key_to_ascii(kc: KeyCode) -> Option<u8> {
    match kc {
        KeyCode::KeyA => Some(b'a'),
        KeyCode::KeyB => Some(b'b'),
        KeyCode::KeyC => Some(b'c'),
        KeyCode::KeyD => Some(b'd'),
        KeyCode::KeyE => Some(b'e'),
        KeyCode::KeyF => Some(b'f'),
        KeyCode::KeyG => Some(b'g'),
        KeyCode::KeyH => Some(b'h'),
        KeyCode::KeyI => Some(b'i'),
        KeyCode::KeyJ => Some(b'j'),
        KeyCode::KeyK => Some(b'k'),
        KeyCode::KeyL => Some(b'l'),
        KeyCode::KeyM => Some(b'm'),
        KeyCode::KeyN => Some(b'n'),
        KeyCode::KeyO => Some(b'o'),
        KeyCode::KeyP => Some(b'p'),
        KeyCode::KeyQ => Some(b'q'),
        KeyCode::KeyR => Some(b'r'),
        KeyCode::KeyS => Some(b's'),
        KeyCode::KeyT => Some(b't'),
        KeyCode::KeyU => Some(b'u'),
        KeyCode::KeyV => Some(b'v'),
        KeyCode::KeyW => Some(b'w'),
        KeyCode::KeyX => Some(b'x'),
        KeyCode::KeyY => Some(b'y'),
        KeyCode::KeyZ => Some(b'z'),
        KeyCode::Digit0 => Some(b'0'),
        KeyCode::Digit1 => Some(b'1'),
        KeyCode::Digit2 => Some(b'2'),
        KeyCode::Digit3 => Some(b'3'),
        KeyCode::Digit4 => Some(b'4'),
        KeyCode::Digit5 => Some(b'5'),
        KeyCode::Digit6 => Some(b'6'),
        KeyCode::Digit7 => Some(b'7'),
        KeyCode::Digit8 => Some(b'8'),
        KeyCode::Digit9 => Some(b'9'),
        KeyCode::Minus => Some(b'-'),
        KeyCode::Equal => Some(b'='),
        KeyCode::BracketLeft => Some(b'['),
        KeyCode::BracketRight => Some(b']'),
        KeyCode::Backslash => Some(b'\\'),
        KeyCode::Semicolon => Some(b';'),
        KeyCode::Quote => Some(b'\''),
        KeyCode::Backquote => Some(b'`'),
        KeyCode::Comma => Some(b','),
        KeyCode::Period => Some(b'.'),
        KeyCode::Slash => Some(b'/'),
        _ => None,
    }
}

/// Core URL-cache logic extracted as a free function for testability.
///
/// Checks whether the cache key matches the current terminal generation,
/// viewport position, and size. On a miss the cache is repopulated via
/// `find_urls`; on a hit it is returned as-is.
fn urls_with_cache<'a>(
    cache: &'a mut Vec<(usize, usize, usize, String)>,
    cache_gen: &mut u64,
    cache_viewport_offset: &mut usize,
    cache_dims: &mut (usize, usize),
    state: &terminal::TerminalState,
    vis_rows: usize,
    vis_cols: usize,
) -> &'a [(usize, usize, usize, String)] {
    let cur_gen = state.generation;
    let cur_viewport_offset = state.viewport_offset;
    if *cache_gen != cur_gen
        || *cache_viewport_offset != cur_viewport_offset
        || *cache_dims != (vis_rows, vis_cols)
    {
        *cache = find_urls(state, vis_rows, vis_cols);
        *cache_gen = cur_gen;
        *cache_viewport_offset = cur_viewport_offset;
        *cache_dims = (vis_rows, vis_cols);
    }
    cache
}

fn find_urls(
    state: &terminal::TerminalState,
    vis_rows: usize,
    vis_cols: usize,
) -> Vec<(usize, usize, usize, String)> {
    let mut out = Vec::new();
    if vis_cols == 0 {
        return out;
    }

    let (visible_start, visible_end, total_rows, scan_scrollback) = if state.is_alt_screen() {
        let total_rows = state.grid.len();
        (0, vis_rows.min(total_rows), total_rows, false)
    } else {
        let vo = state.viewport_offset.min(state.scrollback.len());
        let viewport_top = state.scrollback.len().saturating_sub(vo);
        let total_rows = state.scrollback.len() + state.grid.len();
        (
            viewport_top,
            viewport_top.saturating_add(vis_rows).min(total_rows),
            total_rows,
            true,
        )
    };
    if visible_start >= visible_end {
        return out;
    }

    let mut line_start = visible_start;
    while line_start > 0 && row_wrapped(state, line_start - 1, scan_scrollback) {
        line_start -= 1;
    }

    while line_start < visible_end {
        let mut line_end = line_start + 1;
        while line_end < total_rows && row_wrapped(state, line_end - 1, scan_scrollback) {
            line_end += 1;
        }

        let mut line = Vec::with_capacity((line_end - line_start) * vis_cols);
        for row in line_start..line_end {
            for col in 0..vis_cols {
                line.push(cell_char(state, row, col, scan_scrollback));
            }
        }
        find_urls_in_line(
            &line,
            &mut out,
            visible_start,
            visible_end,
            line_start,
            vis_cols,
        );

        line_start = line_end;
    }
    out
}

fn cell_char(
    state: &terminal::TerminalState,
    row: usize,
    col: usize,
    scan_scrollback: bool,
) -> char {
    if scan_scrollback && row < state.scrollback.len() {
        state
            .scrollback
            .get(row)
            .and_then(|r| r.get(col))
            .map(|cell| cell.c)
            .unwrap_or('\0')
    } else {
        let grid_row = if scan_scrollback {
            row.saturating_sub(state.scrollback.len())
        } else {
            row
        };
        state
            .grid
            .get(grid_row)
            .and_then(|r| r.get(col))
            .map(|cell| cell.c)
            .unwrap_or('\0')
    }
}

fn row_wrapped(state: &terminal::TerminalState, row: usize, scan_scrollback: bool) -> bool {
    if scan_scrollback && row < state.scrollback.len() {
        state.scrollback_wrapped.get(row).copied().unwrap_or(false)
    } else {
        let grid_row = if scan_scrollback {
            row.saturating_sub(state.scrollback.len())
        } else {
            row
        };
        state.grid_wrapped.get(grid_row).copied().unwrap_or(false)
    }
}

fn find_urls_in_line(
    line: &[char],
    out: &mut Vec<(usize, usize, usize, String)>,
    visible_start: usize,
    visible_end: usize,
    line_start: usize,
    vis_cols: usize,
) {
    let mut start = 0;
    while start < line.len() {
        let https = start + 8 <= line.len()
            && line[start..start + 8] == ['h', 't', 't', 'p', 's', ':', '/', '/'];
        let http = !https
            && start + 7 <= line.len()
            && line[start..start + 7] == ['h', 't', 't', 'p', ':', '/', '/'];
        if https || http {
            let url_start = start;
            let mut end = start + if https { 8 } else { 7 };
            while end < line.len() {
                match line[end] {
                    ' ' | '\0' | '"' | '\'' | '`' | '<' | '>' | '\t' => break,
                    _ => end += 1,
                }
            }
            while end > url_start {
                match line[end - 1] {
                    '.' | ',' | ')' | ';' | ':' => end -= 1,
                    _ => break,
                }
            }
            let url: String = line[url_start..end].iter().collect();

            let mut segment_start = url_start;
            while segment_start < end {
                let row_offset = segment_start / vis_cols;
                let abs_row = line_start + row_offset;
                let c0 = segment_start % vis_cols;
                let row_end = (row_offset + 1) * vis_cols;
                let segment_end = end.min(row_end);
                if abs_row >= visible_start && abs_row < visible_end {
                    let c1 = c0 + (segment_end - segment_start);
                    out.push((abs_row - visible_start, c0, c1, url.clone()));
                }
                segment_start = segment_end;
            }
            start = end;
        } else {
            start += 1;
        }
    }
}

fn should_open_url(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

#[derive(Debug, PartialEq, Eq)]
enum MouseWheelAction {
    None,
    LocalViewport(i32),
    PtyWrites(Vec<Vec<u8>>),
}

#[cfg(test)]
fn mouse_button_report(
    state: &terminal::TerminalState,
    button: u32,
    pressed: bool,
    cell: Option<(usize, usize)>,
) -> Option<Vec<u8>> {
    mouse_button_report_mods(state, button, pressed, cell, input::Modifiers::default())
}

fn mouse_button_report_mods(
    state: &terminal::TerminalState,
    button: u32,
    pressed: bool,
    cell: Option<(usize, usize)>,
    mods: input::Modifiers,
) -> Option<Vec<u8>> {
    if !state.mouse_tracking {
        return None;
    }
    let (row, col) = cell?;
    Some(input::mouse_report(
        state.mouse_sgr,
        button,
        pressed,
        row,
        col,
        mods,
    ))
}

fn mouse_modifiers(mods: ModifiersState) -> input::Modifiers {
    input::Modifiers {
        shift: mods.shift_key(),
        alt: mods.alt_key(),
        ctrl: mods.control_key(),
    }
}

fn mouse_wheel_lines(delta: &MouseScrollDelta, cell_height: usize, scroll_frac: &mut f64) -> i32 {
    match delta {
        MouseScrollDelta::LineDelta(_, y) => {
            *scroll_frac = 0.0;
            (y * 4.5) as i32
        }
        MouseScrollDelta::PixelDelta(pos) => {
            let ch = cell_height.max(1) as f64;
            *scroll_frac += pos.y / ch * 3.0;
            let whole = scroll_frac.trunc() as i32;
            *scroll_frac -= whole as f64;
            whole
        }
    }
}

fn wheel_reports(
    state: &terminal::TerminalState,
    button: u32,
    count: usize,
    (row, col): (usize, usize),
) -> Vec<Vec<u8>> {
    let col1 = col + 1;
    let row1 = row + 1;
    let seq = if state.mouse_sgr {
        format!("\x1b[<{button};{col1};{row1}M").into_bytes()
    } else {
        let cb = (32 + button).min(255) as u8;
        let cx = (32 + col1).min(255) as u8;
        let cy = (32 + row1).min(255) as u8;
        vec![0x1b, b'[', b'M', cb, cx, cy]
    };
    std::iter::repeat_n(seq, count).collect()
}

fn mouse_wheel_action(
    state: &terminal::TerminalState,
    lines: i32,
    cell: Option<(usize, usize)>,
) -> MouseWheelAction {
    if lines == 0 {
        return MouseWheelAction::None;
    }

    if state.mouse_tracking {
        let Some(cell) = cell else {
            return MouseWheelAction::None;
        };
        let button = if lines > 0 { 64u32 } else { 65u32 };
        return MouseWheelAction::PtyWrites(wheel_reports(
            state,
            button,
            lines.unsigned_abs() as usize,
            cell,
        ));
    }

    if state.is_alt_screen() {
        let seq = match (lines > 0, state.cursor_keys_app_mode) {
            (true, true) => b"\x1bOA".to_vec(),
            (false, true) => b"\x1bOB".to_vec(),
            (true, false) => b"\x1b[A".to_vec(),
            (false, false) => b"\x1b[B".to_vec(),
        };
        return MouseWheelAction::PtyWrites(
            std::iter::repeat_n(seq, lines.unsigned_abs() as usize).collect(),
        );
    }

    MouseWheelAction::LocalViewport(lines)
}

/// Horizontal trackpad scrolling in whole cells (positive = content moves right).
fn mouse_wheel_cols(delta: &MouseScrollDelta, cell_width: usize, scroll_frac: &mut f64) -> i32 {
    match delta {
        MouseScrollDelta::LineDelta(x, _) => {
            *scroll_frac = 0.0;
            (x * 3.0) as i32
        }
        MouseScrollDelta::PixelDelta(pos) => {
            *scroll_frac += pos.x / cell_width.max(1) as f64;
            let whole = scroll_frac.trunc() as i32;
            *scroll_frac -= whole as f64;
            whole
        }
    }
}

/// Wheel-left (66) / wheel-right (67) reports for programs that track the
/// mouse; local scrolling has no horizontal direction.
fn mouse_horizontal_action(
    state: &terminal::TerminalState,
    columns: i32,
    cell: Option<(usize, usize)>,
) -> MouseWheelAction {
    if columns == 0 || !state.mouse_tracking {
        return MouseWheelAction::None;
    }
    let Some(cell) = cell else {
        return MouseWheelAction::None;
    };
    let button = if columns > 0 { 66u32 } else { 67u32 };
    MouseWheelAction::PtyWrites(wheel_reports(
        state,
        button,
        columns.unsigned_abs() as usize,
        cell,
    ))
}

fn update_cursor_blink(
    cursor_visible: &mut bool,
    last_blink: &mut Instant,
    now: Instant,
    period: Duration,
) -> bool {
    if now.duration_since(*last_blink) < period {
        return false;
    }
    *cursor_visible = !*cursor_visible;
    *last_blink = now;
    true
}

fn osc52_response(payload: &str) -> Vec<u8> {
    format!("\x1b]52;c;{payload}\x07").into_bytes()
}

fn drain_terminal_host_responses(
    state: &mut terminal::TerminalState,
    clipboard_payload: &str,
) -> Vec<Vec<u8>> {
    let mut responses: Vec<Vec<u8>> = state.pending_responses.drain(..).collect();
    if state.osc_52_query {
        state.osc_52_query = false;
        responses.push(osc52_response(clipboard_payload));
    }
    responses
}

// ── ns_view helper ────────────────────────────────────────────────────────────

#[cfg(target_os = "macos")]
fn ns_view_ptr(window: &winit::window::Window) -> Option<*mut std::ffi::c_void> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::AppKit(h) => Some(h.ns_view.as_ptr()),
        _ => None,
    }
}

fn terminal_content_top_inset(window: &Window) -> f32 {
    #[cfg(target_os = "macos")]
    {
        return ns_view_ptr(window)
            .map(platform::window_content_top_inset)
            .unwrap_or(0.0);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = window;
        0.0
    }
}

// ── WgpuShared ────────────────────────────────────────────────────────────────

struct WgpuShared {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
    surface_format: wgpu::TextureFormat,
}

fn choose_surface_alpha_mode(modes: &[wgpu::CompositeAlphaMode]) -> wgpu::CompositeAlphaMode {
    [
        wgpu::CompositeAlphaMode::PreMultiplied,
        wgpu::CompositeAlphaMode::PostMultiplied,
        wgpu::CompositeAlphaMode::Auto,
    ]
    .into_iter()
    .find(|mode| modes.contains(mode))
    .or_else(|| modes.first().copied())
    .unwrap_or(wgpu::CompositeAlphaMode::Auto)
}

fn should_bootstrap_resize(current: (usize, usize), desired: (usize, usize)) -> bool {
    (desired.0 > current.0 || desired.1 > current.1) && desired.0 > 1 && desired.1 > 1
}

// ── TerminalWindow ────────────────────────────────────────────────────────────

struct TerminalWindow {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    surface_config: wgpu::SurfaceConfiguration,
    renderer: Renderer,

    /// Always in layout (reading) order; see `sync_pane_order`.
    panes: Vec<Pane>,
    active_pane: usize,
    layout: layout::Layout,

    modifiers: ModifiersState,
    cursor_pos: (f64, f64),
    pressed_mouse: Option<u32>,
    ime_preedit: String,
    prompt: Option<Prompt>,

    // Selection drag state (mirrors old App fields, now per-window)
    sel_anchor: Option<selection::Pos>,
    /// Pane id and grid cell of the last plain click, for Shift+click.
    last_click: Option<(u64, selection::Pos)>,
    selecting: bool,
    sel_scroll: i32,
    sel_granularity: selection::Granularity,
    sel_block: bool,
    /// Cell of an Alt+press that may turn out to be a plain click (move cursor).
    alt_click: Option<(u64, usize, usize)>,
    clicks: selection::ClickTracker,

    // Transient UI (see winui.rs)
    modal: Option<winui::Modal>,
    modal_geometry: Option<ui::ListGeometry>,
    toasts: picker::Toasts,
    hover_link: Option<winui::HoverLink>,
    scrollbar_drag: Option<winui::ScrollbarDrag>,
    scrollbar_hover: Option<usize>,
    divider_drag: Option<layout::DividerId>,
    divider_hover: Option<layout::DividerId>,
    bell_flash_until: Option<Instant>,
    /// Files being dragged over the window.
    drop_hover: usize,
    pinch: f32,
    rotation: f32,
    focused: bool,
    broadcast: bool,
    always_on_top: bool,
    opts: winui::WindowOptions,
    last_search_refresh: Instant,

    // Accumulated sub-line scroll from smooth touchpad events
    scroll_frac: f64,
    scroll_frac_x: f64,
    last_label_tick: Instant,

    // Cursor blink
    cursor_visible: bool,
    last_blink: Instant,
    content_top_inset: f32,
}

enum Prompt {
    Find(String),
    Rename(String),
}

impl TerminalWindow {
    fn new(
        window: Arc<Window>,
        surface: wgpu::Surface<'static>,
        surface_config: wgpu::SurfaceConfiguration,
        renderer: Renderer,
        first_pane: Pane,
        content_top_inset: f32,
        opts: winui::WindowOptions,
    ) -> Self {
        let first_id = first_pane.id;
        Self {
            window,
            surface,
            surface_config,
            renderer,
            panes: vec![first_pane],
            active_pane: 0,
            layout: layout::Layout::new(first_id),
            modifiers: ModifiersState::empty(),
            cursor_pos: (-1., -1.),
            pressed_mouse: None,
            ime_preedit: String::new(),
            prompt: None,
            sel_anchor: None,
            last_click: None,
            selecting: false,
            sel_scroll: 0,
            sel_granularity: selection::Granularity::Cell,
            sel_block: false,
            alt_click: None,
            clicks: selection::ClickTracker::default(),
            modal: None,
            modal_geometry: None,
            toasts: picker::Toasts::new(),
            hover_link: None,
            scrollbar_drag: None,
            scrollbar_hover: None,
            divider_drag: None,
            divider_hover: None,
            bell_flash_until: None,
            drop_hover: 0,
            pinch: 0.0,
            rotation: 0.0,
            focused: true,
            broadcast: false,
            always_on_top: false,
            opts,
            last_search_refresh: Instant::now(),
            scroll_frac: 0.0,
            scroll_frac_x: 0.0,
            last_label_tick: Instant::now(),
            cursor_visible: true,
            last_blink: Instant::now(),
            content_top_inset,
        }
    }

    fn content_area(&self) -> layout::Rect {
        let sz = self.window.inner_size();
        let top = self.content_top_inset.min(sz.height as f32);
        layout::Rect::new(0., top, sz.width as f32, sz.height as f32 - top)
    }

    /// Frames aligned with `self.panes`; panes hidden by zoom are all zeros.
    fn pane_frames(&self) -> Vec<(f32, f32, f32, f32)> {
        let frames = self.layout.frames(self.content_area());
        self.panes
            .iter()
            .map(|pane| {
                frames
                    .iter()
                    .find(|(id, _)| *id == pane.id)
                    .and_then(|(_, rect)| *rect)
                    .map_or((0., 0., 0., 0.), |r| (r.x, r.y, r.w, r.h))
            })
            .collect()
    }

    fn pane_rects(&self) -> Vec<(f32, f32, f32, f32)> {
        let header = self.renderer.cell_height as f32;
        self.pane_frames()
            .into_iter()
            .map(|(x, y, w, h)| {
                if w <= 0. || h <= 0. {
                    (0., 0., 0., 0.)
                } else {
                    (x, y + header, w, (h - header).max(1.))
                }
            })
            .collect()
    }

    fn dividers(&self) -> Vec<layout::Divider> {
        if self.layout.zoomed().is_some() {
            return Vec::new();
        }
        self.layout.dividers(self.content_area())
    }

    fn divider_rects(&self) -> Vec<(f32, f32, f32, f32)> {
        self.dividers()
            .into_iter()
            .map(|d| (d.rect.x, d.rect.y, d.rect.w, d.rect.h))
            .collect()
    }

    /// Re-order `panes` to match the layout tree, keeping the same pane active.
    fn sync_pane_order(&mut self) {
        let active_id = self.panes.get(self.active_pane).map(|p| p.id);
        let order = self.layout.panes();
        self.panes.sort_by_key(|pane| {
            order
                .iter()
                .position(|id| *id == pane.id)
                .unwrap_or(usize::MAX)
        });
        self.active_pane = active_id
            .and_then(|id| self.panes.iter().position(|p| p.id == id))
            .unwrap_or(0);
    }

    /// Fit every visible pane's terminal and PTY to its frame.
    fn resize_panes(&mut self) {
        let rects = self.pane_rects();
        let cw = self.renderer.cell_width;
        let ch = self.renderer.cell_height;
        let size = self.window.inner_size();
        for (pane, &(_, _, pw, ph)) in self.panes.iter_mut().zip(&rects) {
            if pw <= 0. || ph <= 0. {
                continue;
            }
            let cols = (pw as usize / cw).max(1);
            let rows = (ph as usize / ch).max(1);
            if (cols, rows) == (pane.terminal.state.cols, pane.terminal.state.rows) {
                continue;
            }
            pane.selection = None;
            pane.terminal.resize(cols, rows);
            pane.resized_at = Instant::now();
            let _ = pane.pty_master.resize(PtySize {
                rows: rows as u16,
                cols: cols as u16,
                pixel_width: size.width as u16,
                pixel_height: size.height as u16,
            });
        }
    }

    fn pane_index(&self, id: u64) -> Option<usize> {
        self.panes.iter().position(|pane| pane.id == id)
    }

    fn active(&self) -> &Pane {
        let idx = self.active_pane.min(self.panes.len().saturating_sub(1));
        &self.panes[idx]
    }

    fn active_mut(&mut self) -> &mut Pane {
        let idx = self.active_pane.min(self.panes.len().saturating_sub(1));
        &mut self.panes[idx]
    }

    fn set_active_pane(&mut self, index: usize) {
        let index = index.min(self.panes.len().saturating_sub(1));
        self.panes[index].activity = false;
        if index == self.active_pane {
            return;
        }
        self.active_mut().clipboard_access.revoke();
        self.active_pane = index;
        self.update_ghost();
        self.sync_title();
        self.update_cursor_icon();
        self.window.request_redraw();
    }

    /// Keyboard-style input: the active pane, or every pane while broadcasting.
    fn pty_write(&mut self, data: &[u8]) {
        if self.broadcast {
            for pane in &mut self.panes {
                pane.write(data);
            }
            return;
        }
        let idx = self.active_pane.min(self.panes.len().saturating_sub(1));
        self.panes[idx].write(data);
    }

    fn reset_blink(&mut self) {
        self.cursor_visible = true;
        self.last_blink = Instant::now();
    }

    fn update_ghost(&mut self) {
        let buf = self.active().terminal.state.input_buffer.clone();
        let cur = self.active().terminal.state.input_cursor;
        let ghost = self.panes[self.active_pane]
            .engine
            .ghost(
                self.panes[self.active_pane]
                    .terminal
                    .state
                    .recent_commands
                    .iter()
                    .rev(),
                &buf,
                cur >= buf.chars().count(),
            )
            .map(|s| s.to_string());
        self.panes[self.active_pane].ghost_text = ghost;
    }

    fn sync_title(&self) {
        let title = format!(
            "{}{}",
            if self.panes.iter().any(|p| p.activity) {
                "• "
            } else {
                ""
            },
            self.active().title()
        );
        #[cfg(target_os = "macos")]
        if let Some(ns_view) = ns_view_ptr(&self.window) {
            let (idx, count) = platform::tab_index_and_count(ns_view);
            let labeled = if count > 1 {
                format!("{idx} · {title}")
            } else {
                title.to_string()
            };
            self.window.set_title(&labeled);
            platform::set_tab_title(ns_view, &labeled);
            return;
        }
        self.window.set_title(&title);
    }

    fn accept_ghost(&mut self) {
        let g = self.panes[self.active_pane].ghost_text.take();
        if let Some(g) = g {
            self.panes[self.active_pane].write(g.as_bytes());
        }
    }

    fn selection_text(&self) -> String {
        let pane = &self.panes[self.active_pane];
        match &pane.selection {
            Some(sel) => selection::text(pane.terminal.display_state(), sel),
            None => String::new(),
        }
    }

    /// Convert pixel coordinate to (pane_idx, row, col). Returns None if out of bounds.
    fn pixel_to_pane_cell(&self, mx: f64, my: f64) -> Option<(usize, usize, usize)> {
        let rects = self.pane_rects();
        let cw = self.renderer.cell_width as f64;
        let ch = self.renderer.cell_height as f64;
        for (i, &(ox, oy, pw, ph)) in rects.iter().enumerate() {
            if mx >= ox as f64 && mx < (ox + pw) as f64 && my >= oy as f64 && my < (oy + ph) as f64
            {
                let col = ((mx - ox as f64) / cw) as usize;
                let row = ((my - oy as f64) / ch) as usize;
                let cols = (pw as usize / self.renderer.cell_width).max(1);
                let rows = (ph as usize / self.renderer.cell_height).max(1);
                return Some((
                    i,
                    row.min(rows.saturating_sub(1)),
                    col.min(cols.saturating_sub(1)),
                ));
            }
        }
        None
    }

    fn pane_at_pixel(&self, mx: f64, my: f64) -> Option<usize> {
        self.pane_frames().iter().position(|&(x, y, w, h)| {
            mx >= x as f64 && mx < (x + w) as f64 && my >= y as f64 && my < (y + h) as f64
        })
    }

    /// Convert pixel to grid-relative (pane_idx, grid_row, col).
    fn pixel_to_grid_cell(&self, mx: f64, my: f64) -> Option<(usize, i64, usize)> {
        let (pi, vrow, col) = self.pixel_to_pane_cell(mx, my)?;
        let vo = self.panes[pi].terminal.state.viewport_offset as i64;
        Some((pi, vrow as i64 - vo, col))
    }

    fn update_cursor_icon(&mut self) {
        self.refresh_hover();
    }

    fn maybe_bootstrap_resize(&mut self) {
        let size = self.window.inner_size();
        let content_top_inset = terminal_content_top_inset(&self.window);
        if (content_top_inset - self.content_top_inset).abs() >= 0.5 {
            self.content_top_inset = content_top_inset;
            self.on_resize(size.width, size.height);
            return;
        }
        if size.width <= self.surface_config.width && size.height <= self.surface_config.height {
            return;
        }

        let rects = self.pane_rects();
        let cw = self.renderer.cell_width.max(1);
        let ch = self.renderer.cell_height.max(1);
        let should_resize = self.panes.iter().enumerate().any(|(i, pane)| {
            let (_, _, pw, ph) =
                rects
                    .get(i)
                    .copied()
                    .unwrap_or((0.0, 0.0, size.width as f32, size.height as f32));
            if pw <= 0. || ph <= 0. {
                return false;
            }
            let desired = ((pw as usize / cw).max(1), (ph as usize / ch).max(1));
            let current = (pane.terminal.state.cols, pane.terminal.state.rows);
            should_bootstrap_resize(current, desired)
        });

        if should_resize {
            self.on_resize(size.width, size.height);
        }
    }

    fn redraw(&mut self) {
        self.maybe_bootstrap_resize();
        let window = self.window.clone();
        let sz = window.inner_size();
        let (w, h) = (sz.width, sz.height);
        if w == 0 || h == 0 {
            return;
        }
        let now = Instant::now();
        self.toasts.prune(now);
        if self.bell_flash_until.is_some_and(|until| until <= now) {
            self.bell_flash_until = None;
        }
        self.refresh_stale_search(now);

        let rects = self.pane_rects();
        let dividers = self.divider_rects();
        let cw = self.renderer.cell_width;
        let ch = self.renderer.cell_height;
        let mods_super = self.modifiers.super_key();

        // Build URL underlines per pane (uses cached scan when content unchanged)
        let hovered_link = self.hover_link.clone();
        let url_ulines: Vec<Vec<(usize, usize, usize)>> = {
            let mut result = Vec::with_capacity(self.panes.len());
            for i in 0..self.panes.len() {
                if i < rects.len() && rects[i].2 > 0. && mods_super {
                    let (_, _, pw, ph) = rects[i];
                    let vis_rows = (ph as usize / ch).max(1);
                    let vis_cols = (pw as usize / cw).max(1);
                    let mut spans: Vec<(usize, usize, usize)> = self.panes[i]
                        .urls_cached(vis_rows, vis_cols)
                        .iter()
                        .map(|(r, c0, c1, _)| (*r, *c0, *c1))
                        .collect();
                    if let Some(link) = hovered_link.as_ref().filter(|link| link.pane == i) {
                        spans.extend(&link.spans);
                    }
                    result.push(spans);
                } else {
                    result.push(vec![]);
                }
            }
            result
        };

        let labels: Vec<String> = (0..self.panes.len())
            .map(|i| self.pane_label(i, now))
            .collect();

        let vis_rows_of = |i: usize, state: &terminal::TerminalState| {
            ((rects[i].3 / ch as f32) as usize).min(state.rows)
        };
        let marks: Vec<Vec<renderer::MarkView>> = self
            .panes
            .iter()
            .enumerate()
            .map(|(i, pane)| {
                let state = pane.terminal.display_state();
                if self.opts.prompt_marks && rects[i].2 > 0. {
                    term::viewdata::mark_views(state, vis_rows_of(i, state))
                } else {
                    Vec::new()
                }
            })
            .collect();
        let highlights: Vec<Vec<renderer::Highlight>> = self
            .panes
            .iter()
            .enumerate()
            .map(|(i, pane)| {
                let state = pane.terminal.display_state();
                if rects[i].2 > 0. && !pane.search.matches.is_empty() {
                    term::viewdata::search_highlights(
                        &pane.search,
                        state.viewport_offset,
                        vis_rows_of(i, state),
                        state.cols,
                    )
                } else {
                    Vec::new()
                }
            })
            .collect();
        let ticks: Vec<Vec<renderer::ScrollTick>> = self
            .panes
            .iter()
            .enumerate()
            .map(|(i, pane)| {
                if rects[i].2 > 0. && !pane.terminal.display_state().is_alt_screen() {
                    term::viewdata::scroll_ticks(pane.terminal.display_state(), &pane.search)
                } else {
                    Vec::new()
                }
            })
            .collect();

        let overlay = self.build_overlay(now);

        // Build PaneView slice
        let mut pane_views: Vec<PaneView<'_>> = Vec::new();
        for (i, pane) in self.panes.iter().enumerate() {
            if i >= rects.len() || rects[i].2 <= 0. {
                continue;
            }
            let (ox, oy, pw, ph) = rects[i];
            let state = pane.terminal.display_state();
            let focused_pane = i == self.active_pane && self.focused;
            let vis_rows = vis_rows_of(i, state);
            pane_views.push(PaneView {
                x: ox,
                y: oy,
                width: pw,
                height: ph,
                state,
                show_cursor: focused_pane && (self.cursor_visible || !state.cursor_blinks()),
                hollow_cursor: !focused_pane,
                ghost: if i == self.active_pane && !self.ime_preedit.is_empty() {
                    Some(self.ime_preedit.as_str())
                } else {
                    pane.ghost_text.as_deref()
                },
                selection: pane
                    .selection
                    .and_then(|sel| sel.to_view(state.viewport_offset, vis_rows)),
                url_underlines: &url_ulines[i],
                label: Some(&labels[i]),
                highlights: &highlights[i],
                marks: &marks[i],
                ticks: &ticks[i],
                scrollbar_active: self.scrollbar_hover == Some(i)
                    || self
                        .scrollbar_drag
                        .is_some_and(|drag| drag.pane_id == pane.id),
            });
        }

        let active = self.active();
        let (ox, oy, _, _) = rects[self.active_pane];
        self.window.set_ime_cursor_area(
            winit::dpi::PhysicalPosition::new(
                ox as f64 + active.terminal.state.cursor_col as f64 * cw as f64,
                oy as f64 + active.terminal.state.cursor_row as f64 * ch as f64,
            ),
            winit::dpi::PhysicalSize::new(cw as u32, ch as u32),
        );

        let output = match self.surface.get_current_texture() {
            Ok(o) => o,
            Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                self.surface
                    .configure(&self.renderer.device, &self.surface_config);
                return;
            }
            Err(e) => {
                eprintln!("surface error: {e}");
                return;
            }
        };
        let view = output
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        self.renderer
            .render(&view, w, h, &pane_views, &dividers, &overlay);
        output.present();
    }

    fn on_resize(&mut self, width: u32, height: u32) {
        self.selecting = false;
        self.sel_anchor = None;
        self.surface_config.width = width.max(1);
        self.surface_config.height = height.max(1);
        self.surface
            .configure(&self.renderer.device, &self.surface_config);
        self.resize_panes();
    }

    fn refresh_search(&mut self, advance: Option<bool>) {
        let pane = self.active_mut();
        pane.search.refresh(&pane.terminal.state);
        match advance {
            Some(reverse) => pane.search.next(reverse),
            None => pane.search.select_nearest(&pane.terminal.state),
        }
        if let Some(found) = pane.search.current() {
            let state = &mut pane.terminal.state;
            let top = -(state.viewport_offset as i64);
            if !(top..top + state.rows as i64).contains(&found.start.0) {
                let context = state.rows as i64 / 3;
                state.viewport_offset =
                    ((context - found.start.0).max(0) as usize).min(state.scrollback.len());
            }
            pane.selection = Some(Selection::new(found.start, found.end, false));
        } else {
            pane.selection = None;
        }
        self.window.request_redraw();
    }

    fn change_prompt_text(&mut self, text: Option<&str>, backspace: bool) {
        let query = match self.prompt.as_mut() {
            Some(Prompt::Find(value)) | Some(Prompt::Rename(value)) => {
                if backspace {
                    value.pop();
                }
                if let Some(text) = text {
                    value.extend(
                        text.chars()
                            .filter(|c| !c.is_control())
                            .take(256usize.saturating_sub(value.chars().count())),
                    );
                }
                value.clone()
            }
            None => return,
        };
        if matches!(self.prompt, Some(Prompt::Find(_))) {
            self.active_mut().search.query = query;
            self.refresh_search(None);
        }
        self.window.request_redraw();
    }

    /// Returns true if the key event was consumed at the window level (tab navigation etc.)
    /// Returns false if the key should be forwarded to PTY.
    fn handle_key(&mut self, event: winit::event::KeyEvent, keymap: &keymap::Keymap) -> KeyAction {
        if event.state != ElementState::Pressed {
            return KeyAction::None;
        }
        self.reset_blink();

        let ctrl = self.modifiers.control_key();
        let alt = self.modifiers.alt_key();
        let sup = self.modifiers.super_key();
        let shift = self.modifiers.shift_key();
        if self.modal.is_some() {
            return self.modal_key(&event, keymap);
        }
        if self.prompt.is_some() && !sup {
            match &event.logical_key {
                Key::Named(NamedKey::Escape) => {
                    if matches!(self.prompt.take(), Some(Prompt::Find(_))) {
                        self.active_mut().search = search::Search::default();
                        self.active_mut().selection = None;
                    }
                }
                Key::Named(NamedKey::Enter) if matches!(self.prompt, Some(Prompt::Find(_))) => {
                    self.refresh_search(Some(!shift));
                }
                Key::Named(NamedKey::Enter) => {
                    if let Some(Prompt::Rename(text)) = self.prompt.take() {
                        let text = text.trim().chars().take(80).collect::<String>();
                        self.active_mut().label = (!text.is_empty()).then_some(text);
                        self.sync_title();
                        return KeyAction::SaveSession;
                    }
                }
                Key::Named(NamedKey::Backspace) => self.change_prompt_text(None, true),
                _ if !ctrl && !alt => {
                    if let Some(text) = &event.text {
                        self.change_prompt_text(Some(text.as_str()), false);
                    }
                }
                _ => {}
            }
            return KeyAction::None;
        }

        let action = winui::lookup_action(&event, self.modifiers, keymap);

        if ctrl
            && !sup
            && matches!(&event.logical_key, Key::Character(c) if c.eq_ignore_ascii_case("v"))
        {
            self.active_mut().clipboard_access.arm_paste(Instant::now());
        } else if !is_paste_modifier(&event.logical_key) {
            self.active_mut().clipboard_access.revoke();
        }

        // Clear selection on any keypress (except Copy and bare modifiers)
        let is_copy = matches!(action, Some(Action::Copy));
        let is_modifier_only = matches!(
            &event.logical_key,
            Key::Named(
                NamedKey::Shift
                    | NamedKey::Control
                    | NamedKey::Alt
                    | NamedKey::Super
                    | NamedKey::Hyper
                    | NamedKey::Meta
                    | NamedKey::CapsLock
            )
        );
        if !is_copy && !is_modifier_only && self.panes[self.active_pane].selection.is_some() {
            self.panes[self.active_pane].selection = None;
            self.window.request_redraw();
        }

        if let Some(action) = action {
            return KeyAction::Do(action);
        }
        // Unbound Cmd chords are never sent to the program.
        if sup {
            return KeyAction::None;
        }

        let terminal_key = match &event.logical_key {
            Key::Named(key) => match key {
                NamedKey::Enter => Some(input::Key::Enter),
                NamedKey::Tab => Some(input::Key::Tab),
                NamedKey::Space => Some(input::Key::Text(" ".into())),
                NamedKey::Backspace => Some(input::Key::Backspace),
                NamedKey::Escape => Some(input::Key::Escape),
                NamedKey::ArrowUp => Some(input::Key::Up),
                NamedKey::ArrowDown => Some(input::Key::Down),
                NamedKey::ArrowLeft => Some(input::Key::Left),
                NamedKey::ArrowRight => Some(input::Key::Right),
                NamedKey::Home => Some(input::Key::Home),
                NamedKey::End => Some(input::Key::End),
                NamedKey::PageUp => Some(input::Key::PageUp),
                NamedKey::PageDown => Some(input::Key::PageDown),
                NamedKey::Insert => Some(input::Key::Insert),
                NamedKey::Delete => Some(input::Key::Delete),
                NamedKey::F1 => Some(input::Key::Function(1)),
                NamedKey::F2 => Some(input::Key::Function(2)),
                NamedKey::F3 => Some(input::Key::Function(3)),
                NamedKey::F4 => Some(input::Key::Function(4)),
                NamedKey::F5 => Some(input::Key::Function(5)),
                NamedKey::F6 => Some(input::Key::Function(6)),
                NamedKey::F7 => Some(input::Key::Function(7)),
                NamedKey::F8 => Some(input::Key::Function(8)),
                NamedKey::F9 => Some(input::Key::Function(9)),
                NamedKey::F10 => Some(input::Key::Function(10)),
                NamedKey::F11 => Some(input::Key::Function(11)),
                NamedKey::F12 => Some(input::Key::Function(12)),
                _ => None,
            },
            Key::Character(c) => {
                let text = if alt
                    && let PhysicalKey::Code(kc) = event.physical_key
                    && let Some(ascii) = physical_key_to_ascii(kc)
                {
                    char::from(if shift {
                        ascii.to_ascii_uppercase()
                    } else {
                        ascii
                    })
                    .to_string()
                } else if !ctrl && !alt {
                    event
                        .text
                        .as_ref()
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| c.to_string())
                } else {
                    c.to_string()
                };
                Some(input::Key::Text(text))
            }
            _ => None,
        };
        if let Some(key) = terminal_key {
            if key == input::Key::Right
                && !ctrl
                && !alt
                && !shift
                && self.active().ghost_text.is_some()
            {
                self.accept_ghost();
            } else {
                let state = &self.active().terminal.state;
                let bytes = input::encode(
                    &key,
                    input::Modifiers { shift, alt, ctrl },
                    state.cursor_keys_app_mode,
                    state.keyboard_flags,
                );
                if !bytes.is_empty() {
                    self.active_mut().ghost_text = None;
                    self.active_mut().terminal.state.snap_to_bottom();
                    self.pty_write(&bytes);
                }
            }
        }

        KeyAction::None
    }
}

// ── KeyAction ─────────────────────────────────────────────────────────────────

enum KeyAction {
    None,
    SaveSession,
    Do(Action),
}

// ── App ───────────────────────────────────────────────────────────────────────

struct App {
    wgpu: Option<WgpuShared>,
    windows: HashMap<WindowId, TerminalWindow>,
    pane_to_window: HashMap<u64, WindowId>,
    next_pane_id: u64,
    proxy: EventLoopProxy<AppEvent>,
    #[cfg(target_os = "macos")]
    tabbing_id: String,
    background: BackgroundAppearance,
    preferences: preferences::Preferences,
    checking_for_updates: bool,
    pending_update: Option<updater::UpdateJob>,
    /// Ghost-text completion engine, shared across every pane. Loaded once at
    /// startup — new commands in the current session won't be reflected until
    /// `term` is restarted (zsh only flushes history on shell exit anyway).
    engine: Arc<Engine>,
    /// Heavy GPU/font resources, shared across every `Renderer` at the same
    /// DPI scale. Keyed by `scale_factor.to_bits()` — most users only have
    /// one entry; mixed-DPI setups grow to one entry per unique scale.
    renderer_shareds: HashMap<u64, Arc<RendererShared>>,
    /// Session restore payload — set from `--restore-session` at process
    /// start, consumed once by `resumed()` to recreate the saved tabs.
    pending_restore: Option<session::SavedSession>,
    /// Most recently focused native window, used to preserve the active tab
    /// across update-driven session restores.
    focused_window: Option<WindowId>,
    /// Last successful session-file write. Used to throttle the periodic
    /// save inside `about_to_wait()`.
    last_session_save: Instant,
    keymap: keymap::Keymap,
    /// Clipboard writes requested by programs (OSC 52).
    program_clipboard: clipboard::Writer,
    /// Preference mistakes to show once the first window exists.
    startup_problems: Vec<String>,
    /// Recently closed tabs for Cmd+Shift+T, newest last.
    closed_tabs: std::collections::VecDeque<session::SavedWindow>,
}

impl App {
    fn new(
        proxy: EventLoopProxy<AppEvent>,
        pending_restore: Option<session::SavedSession>,
    ) -> Self {
        let (mut preferences, mut startup_problems) = preferences::Preferences::load();
        if std::env::args().any(|arg| arg == "--tmux") {
            preferences.use_tmux = true;
        }
        let (keymap, problems) = keymap::Keymap::with_overrides(&preferences.keybindings);
        startup_problems.extend(problems.iter().map(|p| format!("Key bindings: {p}")));
        for problem in &startup_problems {
            eprintln!("term: {problem}");
        }
        Self {
            keymap,
            program_clipboard: clipboard::Writer::new(copy_to_clipboard),
            startup_problems,
            closed_tabs: std::collections::VecDeque::new(),
            wgpu: None,
            windows: HashMap::new(),
            pane_to_window: HashMap::new(),
            next_pane_id: 0,
            proxy,
            #[cfg(target_os = "macos")]
            tabbing_id: format!("term-{}", std::process::id()),
            background: preferences.background(),
            preferences,
            checking_for_updates: false,
            pending_update: None,
            engine: Arc::new(Engine::new()),
            renderer_shareds: HashMap::new(),
            pending_restore,
            focused_window: None,
            last_session_save: Instant::now(),
        }
    }

    /// Snapshot the current window/tab layout for persistence. Per-pane CWD
    /// is read from `terminal.state.current_dir` (kept up to date by OSC 7);
    /// title from `Pane::title()` (which falls back to CWD).
    fn snapshot(&self) -> session::SavedSession {
        let mut windows = Vec::with_capacity(self.windows.len());
        // HashMap order is non-deterministic. On macOS, preserve the native
        // tab-bar order so restore recreates tabs in the same sequence.
        let mut ids: Vec<WindowId> = self.windows.keys().copied().collect();
        #[cfg(target_os = "macos")]
        ids.sort_by_key(|id| {
            let tab_index = self
                .windows
                .get(id)
                .and_then(|tw| ns_view_ptr(&tw.window))
                .map(|view| platform::tab_index_and_count(view).0)
                .unwrap_or(usize::MAX);
            (tab_index, format!("{id:?}"))
        });
        #[cfg(not(target_os = "macos"))]
        ids.sort_by_key(|id| format!("{id:?}"));
        for id in &ids {
            let tw = match self.windows.get(id) {
                Some(w) => w,
                None => continue,
            };
            windows.push(tw.saved_window());
        }
        session::SavedSession {
            schema: session::SCHEMA_VERSION,
            term_version: env!("CARGO_PKG_VERSION").to_string(),
            saved_at_ms: session::now_ms(),
            focused_window: self
                .focused_window
                .and_then(|focused| ids.iter().position(|id| *id == focused)),
            windows,
        }
    }

    /// Persist `snapshot()` to disk. Failures are logged and otherwise
    /// ignored — losing a session save shouldn't take the app down.
    fn save_session_now(&mut self) -> bool {
        let snap = self.snapshot();
        if let Err(e) = session::save(&snap) {
            eprintln!("term: failed to save session: {e}");
            return false;
        }
        self.last_session_save = Instant::now();
        true
    }

    /// Return a shared renderer for `scale_factor`, building one if this is
    /// the first window at that scale.
    fn shared_renderer_for(&mut self, scale_factor: f64) -> Arc<RendererShared> {
        let key = scale_factor.to_bits();
        if let Some(shared) = self.renderer_shareds.get(&key) {
            return Arc::clone(shared);
        }
        let wgpu = self
            .wgpu
            .as_ref()
            .expect("wgpu must be initialised before constructing a renderer");
        let shared = Arc::new(RendererShared::new(
            wgpu.device.clone(),
            wgpu.queue.clone(),
            wgpu.surface_format,
            scale_factor,
            self.preferences.font_size,
        ));
        self.renderer_shareds.insert(key, Arc::clone(&shared));
        shared
    }

    fn apply_background_appearance(&mut self, background: BackgroundAppearance) {
        self.background = background;
        self.preferences.set_background(background);
        if let Err(e) = self.preferences.save() {
            eprintln!("term: cannot save appearance: {e}");
        }
        for tw in self.windows.values_mut() {
            tw.renderer.set_background(background);
            tw.window.request_redraw();
        }
    }

    fn set_font_size(&mut self, size: f32) {
        self.preferences.font_size = size.clamp(8., 48.);
        if let Err(e) = self.preferences.save() {
            eprintln!("term: cannot save font size: {e}");
        }
        self.renderer_shareds.clear();
        let windows: Vec<_> = self
            .windows
            .iter()
            .map(|(id, tw)| (*id, tw.window.scale_factor()))
            .collect();
        for (id, scale) in windows {
            let shared = self.shared_renderer_for(scale);
            if let Some(tw) = self.windows.get_mut(&id) {
                tw.renderer = Renderer::new(shared, self.background);
                let size = tw.window.inner_size();
                tw.on_resize(size.width, size.height);
                tw.window.request_redraw();
            }
        }
    }

    fn alloc_pane_id(&mut self) -> u64 {
        let id = self.next_pane_id;
        self.next_pane_id += 1;
        id
    }

    fn begin_update_check(&mut self) {
        if self.checking_for_updates || self.pending_update.is_some() {
            return;
        }
        self.checking_for_updates = true;
        #[cfg(target_os = "macos")]
        platform::set_update_menu_checking(true);

        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let _ = proxy.send_event(AppEvent::UpdateCheckFinished(updater::check_for_updates()));
        });
    }

    fn finish_update_check(&mut self, _result: Result<UpdateCheck, String>) {
        self.checking_for_updates = false;
        #[cfg(target_os = "macos")]
        platform::set_update_menu_checking(false);

        #[cfg(target_os = "macos")]
        match _result {
            Ok(UpdateCheck::NoUpdateNeeded {
                current_version,
                latest_version,
                comparison,
            }) => {
                let current = updater::display_version(&current_version);
                let latest = updater::display_version(&latest_version);
                let message = if comparison.is_gt() {
                    format!("{current} is newer than the latest GitHub release ({latest}).")
                } else {
                    format!("Term {current} is already up to date.")
                };
                platform::show_info_alert("You're Up to Date", &message);
            }
            Ok(UpdateCheck::UpdateAvailable {
                current_version,
                release,
            }) => {
                let current = updater::display_version(&current_version);
                let latest = updater::display_version(&release.version);
                if platform::confirm_update_install(&current, &latest) {
                    match updater::spawn_background_update(&release) {
                        Ok(job) => {
                            self.pending_update = Some(job);
                            platform::show_info_alert(
                                "Updating Term",
                                &format!(
                                    "Downloading {latest} now. Term will save its layout and relaunch after foreground commands finish. Running tmux sessions will remain available."
                                ),
                            );
                        }
                        Err(err) => platform::show_error_alert("Update Failed", &err),
                    }
                }
            }
            Err(err) => platform::show_error_alert("Update Failed", &err),
        }
    }

    fn create_pane_in(
        &mut self,
        window_id: WindowId,
        proxy: &EventLoopProxy<AppEvent>,
        cols: usize,
        rows: usize,
        cwd: Option<&str>,
        saved_tmux: Option<&str>,
    ) -> Option<Pane> {
        let pane_id = self.alloc_pane_id();

        let pty_system = native_pty_system();
        let pair = match pty_system.openpty(PtySize {
            rows: rows as u16,
            cols: cols as u16,
            pixel_width: 0,
            pixel_height: 0,
        }) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("openpty: {e}");
                return None;
            }
        };

        let mut reader = match pair.master.try_clone_reader() {
            Ok(r) => r,
            Err(e) => {
                eprintln!("pty clone reader: {e}");
                return None;
            }
        };
        let writer = match pair.master.take_writer() {
            Ok(w) => w,
            Err(e) => {
                eprintln!("pty take writer: {e}");
                return None;
            }
        };

        let tmux_session = saved_tmux
            .filter(|name| session::valid_tmux_session(name))
            .map(str::to_owned)
            .or_else(|| {
                self.preferences.use_tmux.then(|| {
                    format!(
                        "term-{}-{pane_id}-{}",
                        std::process::id(),
                        session::now_ms()
                    )
                })
            });
        let program = if tmux_session.is_some() {
            ["/opt/homebrew/bin/tmux", "/usr/local/bin/tmux"]
                .into_iter()
                .find(|path| Path::new(path).is_file())
                .unwrap_or("tmux")
        } else {
            "zsh"
        };
        let mut cmd = CommandBuilder::new(program);
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        // Honour a saved CWD when present and the directory still exists.
        // CommandBuilder defaults to the parent process's CWD otherwise.
        if let Some(dir) = cwd
            && !dir.is_empty()
            && std::path::Path::new(dir).is_dir()
        {
            cmd.cwd(dir);
        }
        let shell_env = setup_shell_env(&mut cmd);
        if let Some(name) = &tmux_session {
            cmd.args(["new-session", "-A", "-s", name]);
            if let Some(dir) = cwd.filter(|dir| Path::new(dir).is_dir()) {
                cmd.args(["-c", dir]);
            }
            for (key, value) in shell_env {
                cmd.arg("-e");
                cmd.arg(format!("{key}={value}"));
            }
            cmd.args(["zsh", "-l"]);
        } else {
            cmd.arg("-l");
        }

        let mut child = match pair.slave.spawn_command(cmd) {
            Ok(child) => child,
            Err(e) => {
                eprintln!("start session: {e}");
                #[cfg(target_os = "macos")]
                platform::show_error_alert(
                    "Cannot Start Session",
                    &format!(
                        "{e}\n\nIf --tmux is enabled, install tmux first (brew install tmux)."
                    ),
                );
                return None;
            }
        };
        let shell_pid = child.process_id();
        let child_killer = child.clone_killer();
        drop(pair.slave);

        self.pane_to_window.insert(pane_id, window_id);
        let pty_output = Arc::new(PtyOutput::default());
        let reader_output = Arc::clone(&pty_output);
        let reader_proxy = proxy.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 16 * 1024];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if reader_output.push(&buf[..n])
                            && reader_proxy
                                .send_event(AppEvent::PtyReady { pane_id })
                                .is_err()
                        {
                            reader_output.close();
                            break;
                        }
                    }
                }
            }
            // Reap only after the PTY reaches EOF. This keeps all PtyReady
            // notifications ordered before PtyExit so final shell output
            // cannot be discarded during pane removal.
            let _ = child.wait();
            let _ = reader_proxy.send_event(AppEvent::PtyExit { pane_id });
        });

        let mut terminal = Terminal::new(cols, rows);
        // Until the shell reports its own (OSC 7), so an immediate split or
        // session save still knows the directory.
        if let Some(dir) = cwd.filter(|dir| Path::new(dir).is_dir()) {
            terminal.state.current_dir = dir.to_string();
        }
        Some(Pane {
            id: pane_id,
            terminal,
            pty_master: pair.master,
            pty_writer: pty_input::Input::spawn(writer),
            input_error: None,
            last_input: Instant::now(),
            child_killer,
            shell_pid,
            tmux_session,
            clipboard_access: clipboard::Access::default(),
            notify_limit: notify::Limiter::default(),
            label: None,
            activity: false,
            resized_at: Instant::now(),
            search: search::Search::default(),
            pty_output,
            pty_scratch: Vec::new(),
            ghost_text: None,
            engine: Arc::clone(&self.engine),
            selection: None,
            url_cache: Vec::new(),
            url_cache_gen: u64::MAX, // sentinel: force first-use recompute
            url_cache_viewport_offset: usize::MAX,
            url_cache_dims: (0, 0),
        })
    }

    /// New tab starting in the working directory of the focused pane.
    fn open_tab(&mut self, event_loop: &ActiveEventLoop) {
        let cwd = self
            .focused_window
            .and_then(|id| self.windows.get(&id))
            .map(|tw| tw.active().terminal.state.current_dir.clone())
            .filter(|dir| !dir.is_empty());
        let _ = self.open_tab_with_saved(event_loop, None, cwd.as_deref());
    }

    fn open_tab_with_saved(
        &mut self,
        event_loop: &ActiveEventLoop,
        saved: Option<&session::SavedWindow>,
        cwd_hint: Option<&str>,
    ) -> Option<(WindowId, bool)> {
        let wgpu = match &self.wgpu {
            Some(w) => w,
            None => return None,
        };

        // Find an existing window to group with
        let _existing_ns_view: Option<*mut std::ffi::c_void> = {
            #[cfg(target_os = "macos")]
            {
                self.windows
                    .values()
                    .next()
                    .and_then(|tw| ns_view_ptr(&tw.window))
            }
            #[cfg(not(target_os = "macos"))]
            {
                None
            }
        };

        #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
        let mut attrs = terminal_window_attributes(saved);

        #[cfg(target_os = "macos")]
        {
            use winit::platform::macos::WindowAttributesExtMacOS;
            attrs = attrs.with_tabbing_identifier(&self.tabbing_id);
        }

        let window = Arc::new(event_loop.create_window(attrs).unwrap());
        window.set_ime_allowed(true);
        let window_id = window.id();

        // Set NSWindowTabbingModePreferred so tab bar always shows
        #[cfg(target_os = "macos")]
        if let Some(ns_view) = ns_view_ptr(&window) {
            platform::configure_window_background(ns_view);
            use objc2::{msg_send, runtime::AnyObject};
            unsafe {
                let view = ns_view as *mut AnyObject;
                let win: *mut AnyObject = msg_send![view, window];
                if !win.is_null() {
                    let _: () = msg_send![win, setTabbingMode: 1i64];
                }
            }
        }

        // Add as native tab to existing window group
        #[cfg(target_os = "macos")]
        if let (Some(existing), Some(ns_view)) = (_existing_ns_view, ns_view_ptr(&window)) {
            platform::add_window_as_tab(existing, ns_view);
        }

        // Create wgpu surface
        let surface: wgpu::Surface<'static> = wgpu
            .instance
            .create_surface(window.clone())
            .expect("create surface");

        let caps = surface.get_capabilities(&wgpu.adapter);
        let surface_format = wgpu.surface_format;
        let size = window.inner_size();
        let surface_config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: surface_format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::AutoVsync,
            alpha_mode: choose_surface_alpha_mode(&caps.alpha_modes),
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&wgpu.device, &surface_config);

        let scale = window.scale_factor();
        let shared = self.shared_renderer_for(scale);
        let renderer = Renderer::new(shared, self.background);
        let content_top_inset = terminal_content_top_inset(&window);

        let (cols, rows) = {
            let cw = renderer.cell_width;
            let ch = renderer.cell_height;
            let content_height =
                (size.height as f32 - content_top_inset - renderer.cell_height as f32).max(1.0)
                    as usize;
            (
                (size.width as usize / cw).max(1),
                (content_height / ch).max(1),
            )
        };

        let proxy = self.proxy.clone();
        let cwd = saved
            .and_then(|window| window.panes.first())
            .map(|pane| pane.cwd.as_str())
            .or(cwd_hint);
        let first_pane = self.create_pane_in(
            window_id,
            &proxy,
            cols,
            rows,
            cwd,
            saved
                .and_then(|w| w.panes.first())
                .and_then(|p| p.tmux_session.as_deref()),
        )?;

        let tw = TerminalWindow::new(
            window,
            surface,
            surface_config,
            renderer,
            first_pane,
            content_top_inset,
            winui::WindowOptions::from_preferences(&self.preferences),
        );
        tw.sync_title();
        self.windows.insert(window_id, tw);
        let layout_complete = saved
            .map(|saved| self.restore_window_layout(window_id, saved))
            .unwrap_or(true);

        // Wire the "+" button after the window is fully set up.
        #[cfg(target_os = "macos")]
        if let Some(ns_view) = self
            .windows
            .get(&window_id)
            .and_then(|tw| ns_view_ptr(&tw.window))
        {
            platform::setup_add_tab_button(ns_view);
        }

        // Re-number all tab labels now that a new tab has been added.
        self.sync_all_titles();
        Some((window_id, layout_complete))
    }

    /// Split the active pane; the new shell starts in the same directory.
    fn add_split(&mut self, window_id: WindowId, dir: SplitDir) {
        let cwd = self
            .windows
            .get(&window_id)
            .map(|tw| tw.active().terminal.state.current_dir.clone())
            .filter(|dir| !dir.is_empty());
        if let Some(tw) = self.windows.get_mut(&window_id)
            && !tw.can_split_active(dir)
        {
            tw.toast(picker::ToastKind::Warning, "No room for another pane here");
            return;
        }
        let _ = self.add_split_in(window_id, dir, cwd.as_deref(), None);
    }

    fn add_split_in(
        &mut self,
        window_id: WindowId,
        dir: SplitDir,
        cwd: Option<&str>,
        saved_tmux: Option<&str>,
    ) -> bool {
        const MAX_PANES: usize = 12;
        let tw = match self.windows.get_mut(&window_id) {
            Some(w) => w,
            None => return false,
        };
        if tw.panes.len() >= MAX_PANES {
            tw.toast(picker::ToastKind::Warning, "Too many panes in this tab");
            return false;
        }
        let cw = tw.renderer.cell_width;
        let ch = tw.renderer.cell_height;
        // The new pane starts at half of the pane being split; the layout
        // pass below settles the final sizes.
        let (_, _, width, height) = tw.pane_rects()[tw.active_pane];
        let area = tw.content_area();
        let (width, height) = if width > 0. {
            (width, height)
        } else {
            (area.w, area.h)
        };
        let (cols, rows) = match dir {
            SplitDir::Vertical => (
                ((width / 2.) as usize / cw).max(1),
                (height as usize / ch).max(1),
            ),
            SplitDir::Horizontal => (
                (width as usize / cw).max(1),
                ((height / 2.) as usize / ch).max(1),
            ),
        };

        let proxy = self.proxy.clone();
        let new_pane = match self.create_pane_in(window_id, &proxy, cols, rows, cwd, saved_tmux) {
            Some(p) => p,
            None => return false,
        };
        let tw = self.windows.get_mut(&window_id).unwrap();
        let target = tw.active().id;
        let new_id = new_pane.id;
        if !tw.layout.split(target, dir, new_id) {
            self.pane_to_window.remove(&new_id);
            return false;
        }
        tw.panes.push(new_pane);
        tw.sync_pane_order();
        tw.active_pane = tw.pane_index(new_id).unwrap_or(0);
        tw.resize_panes();
        tw.update_ghost();
        tw.sync_title();
        true
    }

    /// Apply the portion of a saved window that depends on live panes. The
    /// native window's size and position are applied before creation.
    fn restore_window_layout(&mut self, window_id: WindowId, saved: &session::SavedWindow) -> bool {
        let mut complete = true;
        if let (Some(node), true) = (&saved.layout, saved.panes.len() >= 2) {
            let proxy = self.proxy.clone();
            let (cols, rows) = match self.windows.get(&window_id) {
                Some(tw) => {
                    let state = &tw.active().terminal.state;
                    ((state.cols / 2).max(1), state.rows)
                }
                None => return false,
            };
            let mut ids = vec![self.windows[&window_id].panes[0].id];
            for saved_pane in &saved.panes[1..] {
                match self.create_pane_in(
                    window_id,
                    &proxy,
                    cols,
                    rows,
                    Some(saved_pane.cwd.as_str()),
                    saved_pane.tmux_session.as_deref(),
                ) {
                    Some(pane) => {
                        ids.push(pane.id);
                        if let Some(tw) = self.windows.get_mut(&window_id) {
                            tw.panes.push(pane);
                        }
                    }
                    None => complete = false,
                }
            }
            if let Some(tw) = self.windows.get_mut(&window_id) {
                tw.layout = layout::Layout::from_saved(node, &ids).unwrap_or_else(|| {
                    // Unreadable tree: fall back to a row of equal panes.
                    complete = false;
                    let mut fallback = layout::Layout::new(ids[0]);
                    for pair in ids.windows(2) {
                        fallback.split(pair[0], SplitDir::Vertical, pair[1]);
                    }
                    fallback
                });
                tw.sync_pane_order();
            }
        } else {
            match (saved.split, saved.panes.get(1)) {
                (Some(saved_split), Some(second)) => {
                    let split = match saved_split {
                        session::SavedSplit::Vertical => SplitDir::Vertical,
                        session::SavedSplit::Horizontal => SplitDir::Horizontal,
                    };
                    complete = self.add_split_in(
                        window_id,
                        split,
                        Some(second.cwd.as_str()),
                        second.tmux_session.as_deref(),
                    );
                }
                (None, None) => {}
                _ => complete = false,
            }
        }

        if let Some(tw) = self.windows.get_mut(&window_id) {
            // `panes` is in layout order, which is the order they were saved in.
            for (pane, saved_pane) in tw.panes.iter_mut().zip(&saved.panes) {
                pane.terminal.state.title = saved_pane.title.clone();
                pane.label = saved_pane.label.clone();
            }
            tw.active_pane = saved.active_pane.min(tw.panes.len().saturating_sub(1));
            tw.resize_panes();
            tw.sync_title();
            tw.window.request_redraw();
            complete &= tw.panes.len() == saved.panes.len().max(1);
        } else {
            complete = false;
        }
        complete
    }

    fn confirm_busy_close(&self, count: usize) -> bool {
        if count == 0 {
            return true;
        }
        #[cfg(target_os = "macos")]
        {
            platform::confirm_busy_close(count)
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    fn busy_count(&self) -> usize {
        self.windows
            .values()
            .flat_map(|tw| &tw.panes)
            .filter(|pane| pane.is_busy())
            .count()
    }

    fn close_pane_or_window(&mut self, window_id: WindowId, event_loop: &ActiveEventLoop) {
        let busy = self
            .windows
            .get(&window_id)
            .is_some_and(|tw| tw.active().is_busy());
        if !self.confirm_busy_close(usize::from(busy)) {
            return;
        }
        let tw = match self.windows.get_mut(&window_id) {
            Some(w) => w,
            None => return,
        };
        if tw.panes.len() <= 1 {
            self.close_window(window_id, event_loop);
        } else {
            let removed_id = tw.active().id;
            tw.remove_pane(removed_id);
            self.pane_to_window.remove(&removed_id);
        }
    }

    fn close_window(&mut self, window_id: WindowId, event_loop: &ActiveEventLoop) {
        if let Some(tw) = self.windows.remove(&window_id) {
            for pane in &tw.panes {
                self.pane_to_window.remove(&pane.id);
            }
            // Only worth reopening if more than a bare, never-used shell.
            self.closed_tabs.push_back(tw.saved_window());
            while self.closed_tabs.len() > 10 {
                self.closed_tabs.pop_front();
            }
        }
        if self.focused_window == Some(window_id) {
            self.focused_window = None;
        }
        if self.windows.is_empty() {
            event_loop.exit();
        } else {
            self.sync_all_titles();
        }
    }

    /// Re-sync every window's tab label.  Call this whenever the tab count
    /// changes so that all index prefixes stay accurate.
    fn sync_all_titles(&self) {
        for tw in self.windows.values() {
            tw.sync_title();
            tw.window.request_redraw();
        }
    }
}

// ── winit ApplicationHandler ──────────────────────────────────────────────────

impl ApplicationHandler<AppEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        // Init wgpu
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::PRIMARY,
            ..Default::default()
        });
        let first_saved = self
            .pending_restore
            .as_ref()
            .and_then(|saved| saved.windows.first())
            .cloned();

        #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
        let mut attrs = terminal_window_attributes(first_saved.as_ref());

        #[cfg(target_os = "macos")]
        {
            use winit::platform::macos::WindowAttributesExtMacOS;
            let tid = self.tabbing_id.clone();
            attrs = attrs.with_tabbing_identifier(&tid);
        }

        let window = Arc::new(event_loop.create_window(attrs).unwrap());
        window.set_ime_allowed(true);
        let window_id = window.id();

        let surface: wgpu::Surface<'static> = instance
            .create_surface(window.clone())
            .expect("create wgpu surface");

        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
        }))
        .expect("no suitable GPU adapter");

        let (device, queue) = pollster::block_on(adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: Some("term"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::default(),
            },
            None,
        ))
        .expect("request_device");

        let device = Arc::new(device);
        let queue = Arc::new(queue);

        let size = window.inner_size();
        let caps = surface.get_capabilities(&adapter);
        let surface_format = caps
            .formats
            .iter()
            .copied()
            .find(|f| !f.is_srgb())
            .unwrap_or_else(|| {
                caps.formats
                    .first()
                    .copied()
                    .unwrap_or(wgpu::TextureFormat::Bgra8Unorm)
            });
        let surface_config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: surface_format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::AutoVsync,
            alpha_mode: choose_surface_alpha_mode(&caps.alpha_modes),
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &surface_config);

        // Set NSWindowTabbingModePreferred
        #[cfg(target_os = "macos")]
        if let Some(ns_view) = ns_view_ptr(&window) {
            platform::configure_window_background(ns_view);
            use objc2::{msg_send, runtime::AnyObject};
            unsafe {
                let view = ns_view as *mut AnyObject;
                let win: *mut AnyObject = msg_send![view, window];
                if !win.is_null() {
                    let _: () = msg_send![win, setTabbingMode: 1i64];
                }
            }
        }

        // Register the new-tab callback (only fires once since OnceLock).
        #[cfg(target_os = "macos")]
        {
            let proxy = self.proxy.clone();
            let quit_proxy = self.proxy.clone();
            platform::set_quit_callback(move || {
                let _ = quit_proxy.send_event(AppEvent::QuitRequested);
            });
            platform::install_quit_handler();
            platform::set_new_tab_callback(move || {
                let _ = proxy.send_event(AppEvent::NewTab);
            });
            let proxy = self.proxy.clone();
            platform::set_check_for_updates_callback(move || {
                let _ = proxy.send_event(AppEvent::CheckForUpdates);
            });
            let proxy = self.proxy.clone();
            platform::set_show_background_panel_callback(move || {
                let _ = proxy.send_event(AppEvent::ShowBackgroundAppearancePanel);
            });
            let proxy = self.proxy.clone();
            platform::set_background_changed_callback(move |background| {
                let _ = proxy.send_event(AppEvent::BackgroundAppearanceChanged(background));
            });
            platform::install_update_menu_item();
            platform::install_background_menu_item();
        }

        self.wgpu = Some(WgpuShared {
            instance,
            adapter,
            device,
            queue,
            surface_format,
        });

        let scale = window.scale_factor();
        let shared = self.shared_renderer_for(scale);
        let renderer = Renderer::new(shared, self.background);
        let content_top_inset = terminal_content_top_inset(&window);

        let (cols, rows) = {
            let cw = renderer.cell_width;
            let ch = renderer.cell_height;
            let content_height =
                (size.height as f32 - content_top_inset - renderer.cell_height as f32).max(1.0)
                    as usize;
            (
                (size.width as usize / cw).max(1),
                (content_height / ch).max(1),
            )
        };

        let cwd = first_saved
            .as_ref()
            .and_then(|saved| saved.panes.first())
            .map(|pane| pane.cwd.as_str());

        let proxy = self.proxy.clone();
        let first_pane = match self.create_pane_in(
            window_id,
            &proxy,
            cols,
            rows,
            cwd,
            first_saved
                .as_ref()
                .and_then(|w| w.panes.first())
                .and_then(|p| p.tmux_session.as_deref()),
        ) {
            Some(p) => p,
            None => return,
        };

        let tw = TerminalWindow::new(
            window,
            surface,
            surface_config,
            renderer,
            first_pane,
            content_top_inset,
            winui::WindowOptions::from_preferences(&self.preferences),
        );
        tw.sync_title();
        self.windows.insert(window_id, tw);
        let first_layout_complete = first_saved
            .as_ref()
            .is_none_or(|saved| self.restore_window_layout(window_id, saved));

        // Wire the "+" button after the window is fully set up.
        #[cfg(target_os = "macos")]
        if let Some(ns_view) = self
            .windows
            .get(&window_id)
            .and_then(|tw| ns_view_ptr(&tw.window))
        {
            platform::setup_add_tab_button(ns_view);
        }

        if let Some(tw) = self.windows.get_mut(&window_id) {
            for problem in self.startup_problems.drain(..) {
                tw.toasts.push(
                    problem,
                    picker::ToastKind::Warning,
                    Instant::now(),
                    Duration::from_secs(12),
                );
            }
        }

        // Re-number all tab labels now that a new tab has been added.
        self.sync_all_titles();

        // Restore additional tabs from a `--restore-session` payload. Keep
        // window ids aligned with the saved array so the focused tab can be
        // reactivated after every pane has been created.
        if let Some(saved) = self.pending_restore.take() {
            let mut restored_ids = Vec::with_capacity(saved.windows.len());
            if !saved.windows.is_empty() {
                restored_ids.push(Some(window_id));
            }
            let mut restore_complete = first_layout_complete;
            for saved_window in saved.windows.iter().skip(1) {
                let restored = self.open_tab_with_saved(event_loop, Some(saved_window), None);
                restore_complete &= restored
                    .as_ref()
                    .is_some_and(|(_, layout_complete)| *layout_complete);
                restored_ids.push(restored.map(|(id, _)| id));
            }
            if let Some(focused) = saved
                .focused_window
                .and_then(|index| restored_ids.get(index))
                .copied()
                .flatten()
            {
                if let Some(tw) = self.windows.get(&focused) {
                    tw.window.focus_window();
                }
                self.focused_window = Some(focused);
            }
            // Drop the file only after all recorded panes were recreated. A
            // partial failure leaves it available for a later retry.
            if restore_complete {
                session::clear();
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::CloseRequested => {
                let busy = self
                    .windows
                    .get(&window_id)
                    .map_or(0, |tw| tw.panes.iter().filter(|p| p.is_busy()).count());
                if self.confirm_busy_close(busy) {
                    self.close_window(window_id, event_loop);
                }
            }

            // Re-sync all tab numbers when a window gains focus — this fires
            // after a drag-reorder because macOS activates the moved tab.
            WindowEvent::Focused(focused) => {
                if let Some(tw) = self.windows.get_mut(&window_id) {
                    tw.focused = focused;
                    tw.drop_hover = 0;
                    tw.window.request_redraw();
                }
                if focused {
                    self.focused_window = Some(window_id);
                    if let Some(tw) = self.windows.get_mut(&window_id) {
                        tw.active_mut().activity = false;
                    }
                    self.sync_all_titles();
                } else if self.focused_window == Some(window_id) {
                    self.focused_window = None;
                }
                // Send focus-in / focus-out to the active pane if ?1004h is on.
                if let Some(tw) = self.windows.get_mut(&window_id) {
                    if !focused {
                        for pane in &mut tw.panes {
                            pane.clipboard_access.revoke();
                        }
                    }
                    let seq: &[u8] = if focused { b"\x1b[I" } else { b"\x1b[O" };
                    if tw.active().terminal.state.focus_tracking {
                        tw.active_mut().write(seq);
                    }
                }
            }

            WindowEvent::RedrawRequested => {
                if let Some(tw) = self.windows.get_mut(&window_id) {
                    tw.redraw();
                }
            }

            WindowEvent::Resized(s) => {
                if let Some(tw) = self.windows.get_mut(&window_id) {
                    tw.on_resize(s.width, s.height);
                    tw.window.request_redraw();
                }
            }

            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                if self.windows.contains_key(&window_id) {
                    let shared = self.shared_renderer_for(scale_factor);
                    if let Some(tw) = self.windows.get_mut(&window_id) {
                        tw.renderer = Renderer::new(shared, self.background);
                        let size = tw.window.inner_size();
                        tw.on_resize(size.width, size.height);
                        tw.window.request_redraw();
                    }
                }
            }

            WindowEvent::ModifiersChanged(state) => {
                if let Some(tw) = self.windows.get_mut(&window_id) {
                    tw.modifiers = state.state();
                    tw.update_cursor_icon();
                    tw.window.request_redraw();
                }
            }

            WindowEvent::Ime(event) => {
                if let Some(tw) = self.windows.get_mut(&window_id) {
                    match event {
                        winit::event::Ime::Commit(text) => {
                            tw.ime_preedit.clear();
                            if tw.modal.is_some() {
                                tw.modal_text(&text);
                            } else if tw.prompt.is_some() {
                                tw.change_prompt_text(Some(&text), false);
                            } else {
                                tw.pty_write(text.as_bytes());
                            }
                        }
                        winit::event::Ime::Preedit(text, _) => tw.ime_preedit = text,
                        winit::event::Ime::Disabled => tw.ime_preedit.clear(),
                        _ => {}
                    }
                    tw.window.request_redraw();
                }
            }

            WindowEvent::KeyboardInput { event, .. } => {
                let action = if let Some(tw) = self.windows.get_mut(&window_id) {
                    let a = tw.handle_key(event, &self.keymap);
                    tw.window.request_redraw();
                    a
                } else {
                    KeyAction::None
                };
                match action {
                    KeyAction::None => {}
                    KeyAction::SaveSession => {
                        self.save_session_now();
                    }
                    KeyAction::Do(action) => self.run_action(event_loop, window_id, action),
                }
            }

            WindowEvent::CursorMoved { position, .. } => {
                if let Some(tw) = self.windows.get_mut(&window_id) {
                    tw.cursor_moved(position.x, position.y);
                }
            }

            WindowEvent::CursorLeft { .. } => {
                if let Some(tw) = self.windows.get_mut(&window_id) {
                    tw.cursor_pos = (-1., -1.);
                    tw.hover_link = None;
                    tw.scrollbar_hover = None;
                    tw.divider_hover = None;
                    tw.window.request_redraw();
                }
            }

            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: winit::event::MouseButton::Left,
                ..
            } => {
                let action = self
                    .windows
                    .get_mut(&window_id)
                    .and_then(|tw| tw.mouse_left_pressed());
                if let Some(action) = action {
                    self.run_action(event_loop, window_id, action);
                }
            }

            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: winit::event::MouseButton::Left,
                ..
            } => {
                if let Some(tw) = self.windows.get_mut(&window_id) {
                    tw.mouse_left_released();
                }
            }

            WindowEvent::MouseInput { state, button, .. }
                if matches!(
                    button,
                    winit::event::MouseButton::Right | winit::event::MouseButton::Middle
                ) =>
            {
                let action = self.windows.get_mut(&window_id).and_then(|tw| {
                    tw.mouse_other(button, state == ElementState::Pressed, &self.keymap)
                });
                if let Some(action) = action {
                    self.run_action(event_loop, window_id, action);
                }
            }

            WindowEvent::MouseWheel { delta, .. } => {
                if let Some(tw) = self.windows.get_mut(&window_id) {
                    tw.mouse_wheel(delta);
                }
            }

            // Trackpad pinch → font size.
            WindowEvent::PinchGesture { delta, phase, .. } => {
                let action = self
                    .windows
                    .get_mut(&window_id)
                    .and_then(|tw| tw.pinch_gesture(delta, phase == TouchPhase::Started));
                if let Some(action) = action {
                    self.run_action(event_loop, window_id, action);
                }
            }

            // Smart-zoom (two-finger double tap) → zoom the pane under the pointer.
            WindowEvent::DoubleTapGesture { .. } => {
                if let Some(tw) = self.windows.get_mut(&window_id) {
                    tw.focus_pane_under_pointer();
                }
                self.run_action(event_loop, window_id, Action::ToggleZoomPane);
            }

            WindowEvent::RotationGesture { delta, phase, .. } => {
                let action = self
                    .windows
                    .get_mut(&window_id)
                    .and_then(|tw| tw.rotation_gesture(delta, phase == TouchPhase::Started));
                if let Some(action) = action {
                    self.run_action(event_loop, window_id, action);
                }
            }

            WindowEvent::HoveredFile(_) => {
                if let Some(tw) = self.windows.get_mut(&window_id) {
                    tw.drop_hover += 1;
                    tw.window.request_redraw();
                }
            }
            WindowEvent::HoveredFileCancelled => {
                if let Some(tw) = self.windows.get_mut(&window_id) {
                    tw.drop_hover = 0;
                    tw.window.request_redraw();
                }
            }
            WindowEvent::DroppedFile(path) => {
                if let Some(tw) = self.windows.get_mut(&window_id) {
                    tw.drop_file(&path);
                }
            }

            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        const BLINK_PERIOD: Duration = Duration::from_millis(530);
        const SCROLL_PERIOD: Duration = Duration::from_millis(50);
        const SESSION_SAVE_PERIOD: Duration = Duration::from_secs(30);
        let now = Instant::now();
        if self.pending_update.as_ref().is_some_and(|job| job.failed()) {
            if let Some(job) = self.pending_update.take() {
                eprintln!("term: update failed; see {}", job.log_path.display());
            }
        } else if self.pending_update.as_ref().is_some_and(|job| job.ready())
            && self.busy_count() == 0
            && self.windows.values().flat_map(|tw| &tw.panes).all(|pane| {
                pane.tmux_session.is_some()
                    || now.duration_since(pane.last_input) >= Duration::from_secs(1)
            })
        {
            let saved = self.save_session_now();
            if let Some(job) = self.pending_update.take() {
                if !saved {
                    let _ = job.cancel();
                    return;
                }
                match job.authorize_install() {
                    Ok(()) => {
                        event_loop.exit();
                        return;
                    }
                    Err(e) => eprintln!("term: cannot authorize update: {e}"),
                }
            }
        }

        // Cheap periodic snapshot of the layout so a sudden SIGTERM from the
        // updater never loses more than ~30 s of state changes. Heavy lifting
        // is in save_session_now(); here we just gate on the interval.
        if !self.windows.is_empty()
            && now.duration_since(self.last_session_save) >= SESSION_SAVE_PERIOD
        {
            self.save_session_now();
        }

        let mut earliest_deadline = now + BLINK_PERIOD;

        for tw in self.windows.values_mut() {
            for pane in &mut tw.panes {
                if pane.terminal.expire_sync(now) {
                    tw.window.request_redraw();
                }
                if let Some(deadline) = pane.terminal.sync_deadline() {
                    earliest_deadline = earliest_deadline.min(deadline);
                }
            }
            // Cursor blink
            if update_cursor_blink(
                &mut tw.cursor_visible,
                &mut tw.last_blink,
                now,
                BLINK_PERIOD,
            ) {
                tw.window.request_redraw();
            }

            // Auto-scroll while selection drag extends beyond terminal area
            if tw.autoscroll_selection() {
                tw.window.request_redraw();
                earliest_deadline = earliest_deadline.min(now + SCROLL_PERIOD);
            }
            if let Some(deadline) = tw.ui_tick(now) {
                earliest_deadline = earliest_deadline.min(deadline);
            }

            let next_blink = tw.last_blink + BLINK_PERIOD;
            earliest_deadline = earliest_deadline.min(next_blink);
        }

        event_loop.set_control_flow(ControlFlow::WaitUntil(earliest_deadline));
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: AppEvent) {
        match event {
            AppEvent::PtyReady { pane_id } => {
                let clipboard_policy = self.preferences.clipboard_read_policy;
                let window_id = match self.pane_to_window.get(&pane_id).copied() {
                    Some(w) => w,
                    None => return,
                };
                let tw = match self.windows.get_mut(&window_id) {
                    Some(w) => w,
                    None => return,
                };
                let is_focused = self.focused_window == Some(window_id);
                let active_pane_id = tw.active().id;
                let mut input_changed = false;
                let mut title_changed = false;
                let mut events = Vec::new();
                if let Some(pane) = tw.panes.iter_mut().find(|p| p.id == pane_id) {
                    pane.pty_output.drain_into(&mut pane.pty_scratch);
                    if pane.pty_scratch.is_empty() {
                        return;
                    }
                    if !pane.terminal.state.is_scrolled_back() {
                        pane.terminal.state.snap_to_bottom();
                    }
                    let scrolled_before = pane.terminal.state.lines_scrolled;
                    let sync_before = pane.terminal.state.sync_output;
                    pane.terminal.process(&pane.pty_scratch);
                    let scrolled = pane
                        .terminal
                        .state
                        .lines_scrolled
                        .wrapping_sub(scrolled_before);
                    if scrolled > 0 {
                        if scrolled > 10_000 {
                            pane.selection = None;
                        } else if let Some(selection) = pane.selection {
                            let shifted = selection.scrolled(scrolled as i64);
                            let oldest = -(pane.terminal.state.scrollback.len() as i64);
                            pane.selection = (shifted.top_row() >= oldest).then_some(shifted);
                        }
                        if active_pane_id == pane_id
                            && let Some(anchor) = &mut tw.sel_anchor
                        {
                            anchor.0 -= scrolled.min(10_001) as i64;
                        }
                        if let Some((id, cell)) = &mut tw.last_click
                            && *id == pane_id
                        {
                            cell.0 -= scrolled.min(10_001) as i64;
                        }
                    }
                    if (!is_focused || active_pane_id != pane_id)
                        && !tw.broadcast
                        && pane.resized_at.elapsed() >= RESIZE_REDRAW
                    {
                        pane.activity = true;
                    }
                    let sync_after = pane.terminal.state.sync_output;
                    // If ?2026l just cleared sync mode, force a redraw now.
                    if sync_before && !sync_after {
                        tw.window.request_redraw();
                    }
                    let clipboard_payload = (pane.terminal.state.osc_52_query
                        && pane
                            .clipboard_access
                            .consume_read(clipboard_policy, Instant::now()))
                    .then(osc52_clipboard_payload);
                    let responses = drain_terminal_host_responses(
                        &mut pane.terminal.state,
                        clipboard_payload.as_deref().unwrap_or(""),
                    );
                    (input_changed, title_changed) = pane.terminal.state.take_ui_changes();
                    events = pane.terminal.state.take_events();
                    for response in responses {
                        pane.write(&response);
                    }
                }
                // Shell metadata changes are sparse compared with PTY output.
                if tw.panes.get(tw.active_pane).map(|p| p.id) == Some(pane_id) {
                    if input_changed {
                        tw.update_ghost();
                    }
                    if title_changed {
                        tw.sync_title();
                    }
                }
                if !is_focused || active_pane_id != pane_id {
                    tw.sync_title();
                }
                tw.reset_blink();
                // Only redraw immediately if synchronized-output mode is off.
                // When ?2026h is active the application will clear it (?2026l)
                // once it has finished writing, which triggers the redraw then.
                if !tw
                    .panes
                    .iter()
                    .find(|p| p.id == pane_id)
                    .map(|p| p.terminal.state.sync_output)
                    .unwrap_or(false)
                {
                    tw.window.request_redraw();
                }
                if !events.is_empty() {
                    self.handle_terminal_events(window_id, pane_id, events);
                }
            }
            AppEvent::PtyExit { pane_id } => {
                let window_id = match self.pane_to_window.get(&pane_id).copied() {
                    Some(w) => w,
                    None => return,
                };
                self.pane_to_window.remove(&pane_id);
                let should_close_window = {
                    let tw = match self.windows.get_mut(&window_id) {
                        Some(w) => w,
                        None => return,
                    };
                    if tw.panes.iter().any(|p| p.id == pane_id) {
                        if tw.panes.len() == 1 {
                            true
                        } else {
                            tw.remove_pane(pane_id);
                            false
                        }
                    } else {
                        false
                    }
                };
                if should_close_window {
                    self.close_window(window_id, event_loop);
                }
            }
            AppEvent::NewTab => {
                self.open_tab(event_loop);
            }
            AppEvent::QuitRequested => {
                if self.confirm_busy_close(self.busy_count()) {
                    event_loop.exit();
                }
            }
            AppEvent::CheckForUpdates => {
                self.begin_update_check();
            }
            AppEvent::UpdateCheckFinished(result) => {
                self.finish_update_check(result);
            }
            AppEvent::ShowBackgroundAppearancePanel => {
                #[cfg(target_os = "macos")]
                platform::show_background_panel(self.background);
            }
            AppEvent::BackgroundAppearanceChanged(background) => {
                self.apply_background_appearance(background);
            }
        }
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        // Final flush so the most recent layout is on disk by the time the
        // process actually exits (covers Cmd+Q and close-last-window;
        // SIGTERM from the updater is covered by the periodic save).
        if !self.windows.is_empty() {
            self.save_session_now();
        }
    }
}

// ── Clipboard ─────────────────────────────────────────────────────────────────

fn osc52_clipboard_payload() -> String {
    #[cfg(target_os = "macos")]
    {
        if let Some(png) = platform::clipboard_png() {
            return if png.len() <= clipboard::MAX_CLIPBOARD_BYTES {
                base64_encode(&png)
            } else {
                String::new()
            };
        }
        if let Some(text) = platform::clipboard_text()
            && !text.is_empty()
        {
            return if text.len() <= clipboard::MAX_CLIPBOARD_BYTES {
                base64_encode(text.as_bytes())
            } else {
                String::new()
            };
        }
        String::new()
    }
    #[cfg(not(target_os = "macos"))]
    {
        let text = paste_from_clipboard();
        if text.is_empty() {
            return String::new();
        }
        if text.len() <= clipboard::MAX_CLIPBOARD_BYTES {
            base64_encode(text.as_bytes())
        } else {
            String::new()
        }
    }
}

fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0];
        let b1 = if chunk.len() > 1 { chunk[1] } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] } else { 0 };
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[((b0 & 3) << 4 | b1 >> 4) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((b1 & 15) << 2 | b2 >> 6) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(b2 & 63) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn copy_to_clipboard(text: &str) {
    use std::io::Write;
    use std::process::{Command, Stdio};
    if let Ok(mut child) = Command::new("pbcopy")
        .stdin(Stdio::piped())
        .env("LANG", "en_US.UTF-8")
        .env("LC_ALL", "en_US.UTF-8")
        .spawn()
    {
        if let Some(stdin) = child.stdin.as_mut() {
            let _ = stdin.write_all(text.as_bytes());
        }
        let _ = child.wait();
    }
}

/// Strip tcat's line-number gutter from copied text.
fn strip_tcat_gutter(text: &str) -> String {
    const SEP: char = '\u{2502}'; // │
    text.lines()
        .map(|line| {
            let chars: Vec<char> = line.chars().collect();
            for i in 1..chars.len().saturating_sub(1) {
                if chars[i] != SEP || chars[i - 1] != ' ' || chars[i + 1] != ' ' {
                    continue;
                }
                let prefix = &chars[..i - 1];
                if prefix
                    .iter()
                    .all(|&c| c == ' ' || c == '\0' || c.is_ascii_digit())
                    && prefix.iter().any(|c| c.is_ascii_digit())
                {
                    return chars[i + 2..].iter().collect::<String>();
                }
            }
            line.to_string()
        })
        .collect::<Vec<String>>()
        .join("\n")
}

#[cfg(not(target_os = "macos"))]
fn paste_from_clipboard() -> String {
    use std::process::Command;
    Command::new("pbpaste")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

fn maybe_run_helper_mode() -> Option<i32> {
    let mut args = std::env::args();
    let _exe = args.next();
    match args.next().as_deref() {
        Some("--help" | "-h") => {
            println!(
                "term [--tmux] [--restore-session]\n\n--tmux: keep pane jobs in persistent tmux sessions (requires tmux).\n--restore-session: restore the saved layout and reattach saved tmux sessions."
            );
            Some(0)
        }
        Some("--version") => {
            println!("term {}", updater::current_version());
            Some(0)
        }

        Some("__suggest_command") => {
            let Some(query) = args.next() else {
                eprintln!("term: missing command name for __suggest_command");
                return Some(2);
            };
            if args.next().is_some() {
                eprintln!("term: too many arguments for __suggest_command");
                return Some(2);
            }

            let mut candidates = String::new();
            if std::io::stdin().read_to_string(&mut candidates).is_err() {
                eprintln!("term: failed to read command candidates");
                return Some(1);
            }

            for suggestion in command_suggest::suggest_commands(&query, candidates.lines(), 3) {
                println!("{suggestion}");
            }
            Some(0)
        }
        _ => None,
    }
}

// ── Entry point ───────────────────────────────────────────────────────────────

fn main() {
    if let Some(code) = maybe_run_helper_mode() {
        std::process::exit(code);
    }

    // `--restore-session` is the flag the updater script (and anyone who
    // wants a manual replay) passes via `open --args` to load the saved
    // tab layout. Without the flag we always start fresh, even if the
    // file exists — keeps the natural Cmd+Q → relaunch flow predictable.
    let restore = std::env::args().any(|a| a == "--restore-session");
    let pending_restore = if restore { session::load() } else { None };

    let event_loop = EventLoop::<AppEvent>::with_user_event()
        .build()
        .expect("event loop");
    event_loop.set_control_flow(ControlFlow::Wait);
    let proxy = event_loop.create_proxy();

    let mut app = App::new(proxy, pending_restore);
    event_loop.run_app(&mut app).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::{Terminal, TerminalState};
    use std::sync::mpsc;

    #[test]
    fn pty_output_coalesces_wakes_until_drained() {
        let output = PtyOutput::default();
        assert!(output.push(b"one"));
        assert!(!output.push(b"two"));

        let mut drained = Vec::new();
        output.drain_into(&mut drained);
        assert_eq!(drained, b"onetwo");
        assert!(output.push(b"three"));
    }

    #[test]
    fn pty_output_applies_backpressure_and_unblocks_after_drain() {
        let output = Arc::new(PtyOutput::default());
        assert!(output.push(&vec![b'x'; PTY_OUTPUT_MAX_BYTES]));

        let (sent, received) = mpsc::channel();
        let writer_output = output.clone();
        let writer = std::thread::spawn(move || {
            let wake = writer_output.push(b"y");
            sent.send(wake).unwrap();
        });
        assert!(
            received.recv_timeout(Duration::from_millis(25)).is_err(),
            "writer should wait while the bounded buffer is full"
        );

        let mut drained = Vec::new();
        output.drain_into(&mut drained);
        assert_eq!(drained.len(), PTY_OUTPUT_MAX_BYTES);
        assert!(received.recv_timeout(Duration::from_secs(1)).unwrap());
        writer.join().unwrap();
    }

    /// Write `text` into row 0 of a freshly-created state.
    fn make_state(text: &str) -> TerminalState {
        let cols = text.chars().count().max(1);
        let mut s = TerminalState::new(cols, 1);
        for (i, c) in text.chars().enumerate() {
            s.grid[0][i].c = c;
        }
        s
    }

    fn row_with_text(cols: usize, text: &str) -> Vec<terminal::Cell> {
        let mut row = vec![terminal::Cell::default(); cols];
        for (i, c) in text.chars().take(cols).enumerate() {
            row[i].c = c;
        }
        row
    }

    /// Convenience: collect just the URL strings from a single-row state.
    fn urls(text: &str) -> Vec<String> {
        let s = make_state(text);
        let cols = s.cols;
        find_urls(&s, 1, cols)
            .into_iter()
            .map(|(_, _, _, u)| u)
            .collect()
    }

    // ── happy-path detection ──────────────────────────────────────────────────

    #[test]
    fn detects_https() {
        assert_eq!(urls("https://example.com"), vec!["https://example.com"]);
    }

    #[test]
    fn detects_http() {
        assert_eq!(urls("http://example.com"), vec!["http://example.com"]);
    }

    #[test]
    fn url_embedded_in_prose() {
        assert_eq!(
            urls("see https://example.com for details"),
            vec!["https://example.com"]
        );
    }

    // ── column span accuracy ──────────────────────────────────────────────────

    #[test]
    fn col_span_is_accurate() {
        let text = "go to https://x.com now";
        let s = make_state(text);
        let cols = s.cols;
        let spans = find_urls(&s, 1, cols);
        assert_eq!(spans.len(), 1);
        let (row, c0, c1, url) = &spans[0];
        assert_eq!(*row, 0);
        assert_eq!(*c0, 6); // "go to " is 6 chars
        assert_eq!(*c1, 6 + url.len());
        assert_eq!(url, "https://x.com");
    }

    // ── trailing punctuation stripping ────────────────────────────────────────

    #[test]
    fn strips_trailing_dot() {
        assert_eq!(urls("https://example.com."), vec!["https://example.com"]);
    }

    #[test]
    fn strips_trailing_comma() {
        assert_eq!(urls("https://example.com,"), vec!["https://example.com"]);
    }

    #[test]
    fn strips_trailing_paren() {
        assert_eq!(urls("(https://example.com)"), vec!["https://example.com"]);
    }

    #[test]
    fn strips_trailing_semicolon() {
        assert_eq!(urls("https://example.com;"), vec!["https://example.com"]);
    }

    #[test]
    fn strips_trailing_colon() {
        assert_eq!(urls("https://example.com:"), vec!["https://example.com"]);
    }

    // ── termination at delimiters ─────────────────────────────────────────────

    #[test]
    fn stops_at_space() {
        assert_eq!(
            urls("https://a.com https://b.com"),
            vec!["https://a.com", "https://b.com"]
        );
    }

    #[test]
    fn stops_at_double_quote() {
        assert_eq!(urls("\"https://a.com\""), vec!["https://a.com"]);
    }

    #[test]
    fn stops_at_angle_bracket() {
        assert_eq!(urls("<https://a.com>"), vec!["https://a.com"]);
    }

    // ── multi-row scanning ────────────────────────────────────────────────────

    #[test]
    fn finds_url_on_second_row() {
        let cols = 20;
        let mut s = TerminalState::new(cols, 2);
        for (i, c) in "plain text".chars().enumerate() {
            s.grid[0][i].c = c;
        }
        for (i, c) in "https://row2.io".chars().enumerate() {
            s.grid[1][i].c = c;
        }
        let spans = find_urls(&s, 2, cols);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].0, 1); // row 1
        assert_eq!(spans[0].3, "https://row2.io");
    }

    #[test]
    fn preserves_url_across_soft_wrapped_rows() {
        let url = "https://overflow.test/path";
        let mut terminal = Terminal::new(10, 3);
        terminal.process(url.as_bytes());

        let spans = find_urls(&terminal.state, 3, 10);
        assert_eq!(spans.len(), 3);
        assert!(spans.iter().all(|(_, _, _, found)| found == url));
        assert_eq!(
            spans
                .iter()
                .map(|(row, c0, c1, _)| (*row, *c0, *c1))
                .collect::<Vec<_>>(),
            vec![(0, 0, 10), (1, 0, 10), (2, 0, 6)]
        );
    }

    #[test]
    fn detects_wrapped_url_when_viewport_starts_mid_url() {
        let url = "https://overflow.test/path";
        let cols = 10;
        let mut state = TerminalState::new(cols, 3);
        state.scrollback.push_back(row_with_text(cols, &url[..10]));
        state.scrollback_wrapped.push_back(true);
        state
            .scrollback
            .push_back(row_with_text(cols, &url[10..20]));
        state.scrollback_wrapped.push_back(true);
        state.grid[0] = row_with_text(cols, &url[20..]);
        state.viewport_offset = 1;

        let spans = find_urls(&state, 2, cols);
        assert_eq!(spans.len(), 2);
        assert!(spans.iter().all(|(_, _, _, found)| found == url));
        assert_eq!(
            spans
                .iter()
                .map(|(row, c0, c1, _)| (*row, *c0, *c1))
                .collect::<Vec<_>>(),
            vec![(0, 0, 10), (1, 0, 6)]
        );
    }

    #[test]
    fn detects_full_wrapped_url_when_viewport_ends_mid_url() {
        let url = "https://overflow.test/path";
        let mut terminal = Terminal::new(10, 3);
        terminal.process(url.as_bytes());

        let spans = find_urls(&terminal.state, 2, 10);
        assert_eq!(spans.len(), 2);
        assert!(spans.iter().all(|(_, _, _, found)| found == url));
        assert_eq!(
            spans
                .iter()
                .map(|(row, c0, c1, _)| (*row, *c0, *c1))
                .collect::<Vec<_>>(),
            vec![(0, 0, 10), (1, 0, 10)]
        );
    }

    #[test]
    fn alt_screen_url_scan_ignores_normal_scrollback() {
        let cols = 10;
        let mut terminal = Terminal::new(cols, 3);
        terminal.process(b"\x1b[?1049h");
        assert!(terminal.state.is_alt_screen());

        terminal
            .state
            .scrollback
            .push_back(row_with_text(cols, "https://hid"));
        terminal.state.scrollback_wrapped.push_back(true);
        terminal
            .state
            .scrollback
            .push_back(row_with_text(cols, "den.test/a"));
        terminal.state.scrollback_wrapped.push_back(true);

        terminal.state.grid[0] = row_with_text(cols, "https://al");
        terminal.state.grid[1] = row_with_text(cols, "t.test");
        terminal.state.grid_wrapped[0] = true;

        let spans = find_urls(&terminal.state, 2, cols);
        assert_eq!(spans.len(), 2);
        assert!(
            spans
                .iter()
                .all(|(_, _, _, found)| found == "https://alt.test")
        );
        assert_eq!(
            spans
                .iter()
                .map(|(row, c0, c1, _)| (*row, *c0, *c1))
                .collect::<Vec<_>>(),
            vec![(0, 0, 10), (1, 0, 6)]
        );
    }

    // ── non-matches ───────────────────────────────────────────────────────────

    #[test]
    fn no_urls_in_plain_text() {
        assert!(urls("just some text").is_empty());
    }

    #[test]
    fn partial_scheme_not_matched() {
        assert!(urls("http:/only-one-slash").is_empty());
    }

    #[test]
    fn empty_row_not_matched() {
        assert!(urls(" ").is_empty());
    }

    // ── path and query preservation ───────────────────────────────────────────

    #[test]
    fn preserves_path_and_query() {
        let u = "https://example.com/path?q=1&r=2#frag";
        assert_eq!(urls(u), vec![u]);
    }

    // ── base64_encode ─────────────────────────────────────────────────────────

    #[test]
    fn base64_empty() {
        assert_eq!(base64_encode(b""), "");
    }

    #[test]
    fn base64_well_known_vectors() {
        // RFC 4648 test vectors
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
        assert_eq!(base64_encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn base64_hello() {
        assert_eq!(base64_encode(b"hello"), "aGVsbG8=");
    }

    #[test]
    fn base64_all_zeros() {
        assert_eq!(base64_encode(&[0u8; 3]), "AAAA");
    }

    #[test]
    fn base64_output_length_always_multiple_of_four() {
        for len in 0..=9 {
            let data = vec![0xffu8; len];
            let encoded = base64_encode(&data);
            assert_eq!(
                encoded.len() % 4,
                0,
                "length {len} → encoded len {}",
                encoded.len()
            );
        }
    }

    #[test]
    fn base64_padding_one_equals() {
        // 2-byte input → 3 output chars + 1 '='
        let enc = base64_encode(b"ab");
        assert!(enc.ends_with('=') && !enc.ends_with("=="), "got: {enc}");
    }

    #[test]
    fn base64_padding_two_equals() {
        // 1-byte input → 2 output chars + "=="
        let enc = base64_encode(b"a");
        assert!(enc.ends_with("=="), "got: {enc}");
    }

    #[test]
    fn saved_window_geometry_uses_physical_size_and_position() {
        let saved = session::SavedWindow {
            outer_x: Some(120),
            outer_y: Some(240),
            inner_w: 960,
            inner_h: 640,
            split: None,
            panes: Vec::new(),
            active_pane: 0,
            layout: None,
        };
        let attrs = terminal_window_attributes(Some(&saved));
        assert_eq!(
            attrs.inner_size,
            Some(winit::dpi::Size::Physical(winit::dpi::PhysicalSize::new(
                960, 640
            )))
        );
        assert_eq!(
            attrs.position,
            Some(winit::dpi::Position::Physical(
                winit::dpi::PhysicalPosition::new(120, 240)
            ))
        );
    }

    #[test]
    fn saved_window_geometry_ignores_partial_position_and_clamps_zero_size() {
        let saved = session::SavedWindow {
            outer_x: Some(120),
            outer_y: None,
            inner_w: 0,
            inner_h: 0,
            split: None,
            panes: Vec::new(),
            active_pane: 0,
            layout: None,
        };
        let attrs = terminal_window_attributes(Some(&saved));
        assert_eq!(
            attrs.inner_size,
            Some(winit::dpi::Size::Physical(winit::dpi::PhysicalSize::new(
                1, 1
            )))
        );
        assert_eq!(attrs.position, None);
    }

    // ── URL cache (urls_with_cache) ───────────────────────────────────────────

    fn make_state_with_url(url: &str) -> TerminalState {
        let cols = url.len() + 4;
        let mut s = TerminalState::new(cols, 5);
        for (i, c) in url.chars().enumerate() {
            s.grid[0][i].c = c;
        }
        s
    }

    #[test]
    fn url_cache_populated_on_first_call() {
        let mut state = make_state_with_url("https://example.com");
        state.generation = 1;
        let mut cache = Vec::new();
        let mut cache_gen = u64::MAX; // sentinel — forces initial miss
        let mut cache_viewport_offset = usize::MAX;
        let mut cache_dims = (0usize, 0usize);
        let result = urls_with_cache(
            &mut cache,
            &mut cache_gen,
            &mut cache_viewport_offset,
            &mut cache_dims,
            &state,
            1,
            30,
        );
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].3, "https://example.com");
        assert_eq!(cache_gen, 1);
        assert_eq!(cache_viewport_offset, 0);
        assert_eq!(cache_dims, (1, 30));
    }

    #[test]
    fn url_cache_hit_returns_same_result_without_rescan() {
        let mut state = make_state_with_url("https://example.com");
        state.generation = 5;
        let mut cache = Vec::new();
        let mut cache_gen = u64::MAX;
        let mut cache_viewport_offset = usize::MAX;
        let mut cache_dims = (0, 0);
        // First call — populates cache.
        urls_with_cache(
            &mut cache,
            &mut cache_gen,
            &mut cache_viewport_offset,
            &mut cache_dims,
            &state,
            1,
            30,
        );
        // Corrupt the state grid so a fresh scan would return nothing.
        for cell in &mut state.grid[0] {
            cell.c = ' ';
        }
        // Second call with same generation + dims — must return cached value.
        let result = urls_with_cache(
            &mut cache,
            &mut cache_gen,
            &mut cache_viewport_offset,
            &mut cache_dims,
            &state,
            1,
            30,
        );
        assert_eq!(
            result.len(),
            1,
            "cache hit must return previously scanned URL"
        );
    }

    #[test]
    fn url_cache_miss_on_generation_change() {
        let mut state = make_state_with_url("https://example.com");
        state.generation = 1;
        let mut cache = Vec::new();
        let mut cache_gen = u64::MAX;
        let mut cache_viewport_offset = usize::MAX;
        let mut cache_dims = (0, 0);
        urls_with_cache(
            &mut cache,
            &mut cache_gen,
            &mut cache_viewport_offset,
            &mut cache_dims,
            &state,
            1,
            30,
        );
        assert_eq!(cache.len(), 1);
        // Bump generation and clear the grid — rescan should return empty.
        state.generation = 2;
        for cell in &mut state.grid[0] {
            cell.c = ' ';
        }
        let result = urls_with_cache(
            &mut cache,
            &mut cache_gen,
            &mut cache_viewport_offset,
            &mut cache_dims,
            &state,
            1,
            30,
        );
        assert_eq!(result.len(), 0, "stale generation must trigger rescan");
        assert_eq!(cache_gen, 2);
    }

    #[test]
    fn url_cache_miss_on_vis_rows_change() {
        let mut state = make_state_with_url("https://example.com");
        state.generation = 1;
        let mut cache = Vec::new();
        let mut cache_gen = u64::MAX;
        let mut cache_viewport_offset = usize::MAX;
        let mut cache_dims = (0, 0);
        urls_with_cache(
            &mut cache,
            &mut cache_gen,
            &mut cache_viewport_offset,
            &mut cache_dims,
            &state,
            1,
            30,
        );
        // Same generation, different vis_rows — must rescan.
        let result = urls_with_cache(
            &mut cache,
            &mut cache_gen,
            &mut cache_viewport_offset,
            &mut cache_dims,
            &state,
            2,
            30,
        );
        assert_eq!(cache_dims, (2, 30), "dims must update after miss");
        let _ = result; // result correctness verified elsewhere
    }

    #[test]
    fn url_cache_miss_on_vis_cols_change() {
        let mut state = make_state_with_url("https://example.com");
        state.generation = 1;
        let mut cache = Vec::new();
        let mut cache_gen = u64::MAX;
        let mut cache_viewport_offset = usize::MAX;
        let mut cache_dims = (0, 0);
        urls_with_cache(
            &mut cache,
            &mut cache_gen,
            &mut cache_viewport_offset,
            &mut cache_dims,
            &state,
            1,
            30,
        );
        urls_with_cache(
            &mut cache,
            &mut cache_gen,
            &mut cache_viewport_offset,
            &mut cache_dims,
            &state,
            1,
            40,
        );
        assert_eq!(cache_dims, (1, 40));
    }

    #[test]
    fn url_cache_miss_on_viewport_offset_change() {
        let mut state = make_state_with_url("https://live.example");
        let mut scrollback_row = vec![terminal::Cell::default(); state.cols];
        for (i, c) in "https://history.test".chars().enumerate() {
            scrollback_row[i].c = c;
        }
        state.scrollback.push_back(scrollback_row);
        state.generation = 7;

        let mut cache = Vec::new();
        let mut cache_gen = u64::MAX;
        let mut cache_viewport_offset = usize::MAX;
        let mut cache_dims = (0, 0);
        let live = urls_with_cache(
            &mut cache,
            &mut cache_gen,
            &mut cache_viewport_offset,
            &mut cache_dims,
            &state,
            1,
            state.cols,
        );
        assert_eq!(live[0].3, "https://live.example");

        state.viewport_offset = 1;
        let history = urls_with_cache(
            &mut cache,
            &mut cache_gen,
            &mut cache_viewport_offset,
            &mut cache_dims,
            &state,
            1,
            state.cols,
        );
        assert_eq!(history[0].3, "https://history.test");
        assert_eq!(cache_viewport_offset, 1);
    }

    #[test]
    fn url_cache_sentinel_u64_max_always_misses_on_zero_generation() {
        // Terminal starts with generation 0; sentinel is u64::MAX — always a miss.
        let state = make_state_with_url("https://initial.com");
        // state.generation == 0 (default)
        let mut cache = Vec::new();
        let mut cache_gen = u64::MAX;
        let mut cache_viewport_offset = usize::MAX;
        let mut cache_dims = (0, 0);
        let result = urls_with_cache(
            &mut cache,
            &mut cache_gen,
            &mut cache_viewport_offset,
            &mut cache_dims,
            &state,
            1,
            30,
        );
        assert_eq!(cache_gen, 0, "sentinel must be replaced after first call");
        let _ = result;
    }

    // ── URL scheme guard ─────────────────────────────────────────────────────

    #[test]
    fn find_urls_never_returns_file_scheme() {
        // file:// must not be detectable — it isn't in the HTTP prefix list.
        let url = "file:///etc/passwd";
        let cols = url.len() + 2;
        let mut s = TerminalState::new(cols, 1);
        for (i, c) in url.chars().enumerate() {
            s.grid[0][i].c = c;
        }
        let urls: Vec<_> = find_urls(&s, 1, cols)
            .into_iter()
            .map(|(_, _, _, u)| u)
            .collect();
        assert!(
            urls.is_empty(),
            "file:// must not be detected as a URL: {urls:?}"
        );
    }

    #[test]
    fn find_urls_never_returns_custom_scheme() {
        for scheme in &["ftp://", "javascript:", "data:", "x-custom://"] {
            let url = format!("{scheme}evil");
            let cols = url.len() + 2;
            let mut s = TerminalState::new(cols, 1);
            for (i, c) in url.chars().enumerate() {
                s.grid[0][i].c = c;
            }
            let urls: Vec<_> = find_urls(&s, 1, cols)
                .into_iter()
                .map(|(_, _, _, u)| u)
                .collect();
            assert!(
                urls.is_empty(),
                "scheme '{scheme}' must not be detected: {urls:?}"
            );
        }
    }

    #[test]
    fn find_urls_detects_http_and_https_only() {
        let mut s = TerminalState::new(80, 1);
        let line = "http://a.com https://b.com ftp://c.com";
        for (i, c) in line.chars().enumerate() {
            s.grid[0][i].c = c;
        }
        let urls: Vec<_> = find_urls(&s, 1, 80)
            .into_iter()
            .map(|(_, _, _, u)| u)
            .collect();
        assert_eq!(urls.len(), 2, "only http and https should be detected");
        assert!(urls[0].starts_with("http://"));
        assert!(urls[1].starts_with("https://"));
    }

    // ── Bracketed paste ────────────────────────────────────────────────────────

    #[test]
    fn should_open_url_allows_only_http_and_https() {
        assert!(should_open_url("http://example.com"));
        assert!(should_open_url("https://example.com"));
        assert!(!should_open_url("file:///etc/passwd"));
        assert!(!should_open_url("javascript:alert(1)"));
    }

    // ── Mouse wheel helpers ────────────────────────────────────────────────────

    #[test]
    fn mouse_wheel_lines_accumulates_pixel_delta() {
        let mut frac = 0.0;
        let first = mouse_wheel_lines(
            &MouseScrollDelta::PixelDelta(winit::dpi::PhysicalPosition::new(0.0, 8.0)),
            16,
            &mut frac,
        );
        let second = mouse_wheel_lines(
            &MouseScrollDelta::PixelDelta(winit::dpi::PhysicalPosition::new(0.0, 8.0)),
            16,
            &mut frac,
        );
        assert_eq!(first, 1);
        assert_eq!(second, 2);
        assert_eq!(frac, 0.0);
    }

    #[test]
    fn mouse_button_report_is_disabled_without_tracking() {
        let term = Terminal::new(80, 24);
        assert_eq!(
            mouse_button_report(&term.state, 0, true, Some((3, 4))),
            None
        );
    }

    #[test]
    fn mouse_button_report_sgr_encodes_press_and_release() {
        let mut term = Terminal::new(80, 24);
        term.process(b"\x1b[?1002h\x1b[?1006h");
        assert_eq!(
            mouse_button_report(&term.state, 0, true, Some((3, 4))),
            Some(b"\x1b[<0;5;4M".to_vec())
        );
        assert_eq!(
            mouse_button_report(&term.state, 0, false, Some((3, 4))),
            Some(b"\x1b[<0;5;4m".to_vec())
        );
    }

    #[test]
    fn mouse_button_report_x10_encodes_press_and_release() {
        let mut term = Terminal::new(80, 24);
        term.process(b"\x1b[?1000h");
        assert_eq!(
            mouse_button_report(&term.state, 0, true, Some((3, 4))),
            Some(vec![0x1b, b'[', b'M', 32, 37, 36])
        );
        assert_eq!(
            mouse_button_report(&term.state, 0, false, Some((3, 4))),
            Some(vec![0x1b, b'[', b'M', 35, 37, 36])
        );
    }

    #[test]
    fn mouse_wheel_action_local_viewport_scrolls_normal_screen() {
        let term = Terminal::new(80, 24);
        assert_eq!(
            mouse_wheel_action(&term.state, 3, None),
            MouseWheelAction::LocalViewport(3)
        );
    }

    #[test]
    fn horizontal_wheel_reports_only_reach_mouse_tracking_programs() {
        let mut state = TerminalState::new(80, 24);
        assert_eq!(
            mouse_horizontal_action(&state, 2, Some((3, 4))),
            MouseWheelAction::None
        );
        state.mouse_tracking = true;
        state.mouse_sgr = true;
        assert_eq!(
            mouse_horizontal_action(&state, 2, Some((3, 4))),
            MouseWheelAction::PtyWrites(vec![b"\x1b[<66;5;4M".to_vec(); 2])
        );
        assert_eq!(
            mouse_horizontal_action(&state, -1, Some((0, 0))),
            MouseWheelAction::PtyWrites(vec![b"\x1b[<67;1;1M".to_vec()])
        );
        assert_eq!(
            mouse_horizontal_action(&state, 0, Some((0, 0))),
            MouseWheelAction::None
        );
    }

    #[test]
    fn horizontal_pixel_scrolling_accumulates_whole_cells() {
        let mut frac = 0.0;
        let delta = MouseScrollDelta::PixelDelta(winit::dpi::PhysicalPosition::new(6.0, 0.0));
        assert_eq!(mouse_wheel_cols(&delta, 10, &mut frac), 0);
        assert_eq!(mouse_wheel_cols(&delta, 10, &mut frac), 1);
        assert!((frac - 0.2).abs() < 1e-9);
    }

    #[test]
    fn mouse_wheel_action_alt_screen_uses_application_cursor_keys() {
        let mut term = Terminal::new(80, 24);
        term.process(b"\x1b[?1049h\x1b[?1h");
        assert_eq!(
            mouse_wheel_action(&term.state, -2, None),
            MouseWheelAction::PtyWrites(vec![b"\x1bOB".to_vec(), b"\x1bOB".to_vec()])
        );
        term.process(b"\x1b[?1l");
        assert_eq!(
            mouse_wheel_action(&term.state, 1, None),
            MouseWheelAction::PtyWrites(vec![b"\x1b[A".to_vec()])
        );
    }

    #[test]
    fn mouse_wheel_action_mouse_tracking_sgr_encodes_scroll_reports() {
        let mut term = Terminal::new(80, 24);
        term.process(b"\x1b[?1000h\x1b[?1006h");
        assert_eq!(
            mouse_wheel_action(&term.state, -2, Some((3, 4))),
            MouseWheelAction::PtyWrites(
                vec![b"\x1b[<65;5;4M".to_vec(), b"\x1b[<65;5;4M".to_vec(),]
            )
        );
    }

    #[test]
    fn mouse_wheel_action_mouse_tracking_x10_caps_coordinates() {
        let mut term = Terminal::new(80, 24);
        term.process(b"\x1b[?1000h");
        assert_eq!(
            mouse_wheel_action(&term.state, 1, Some((500, 500))),
            MouseWheelAction::PtyWrites(vec![vec![0x1b, b'[', b'M', 96, 255, 255]])
        );
    }

    // ── Blink helpers ──────────────────────────────────────────────────────────

    #[test]
    fn update_cursor_blink_toggles_only_after_period() {
        let now = Instant::now();
        let mut cursor_visible = true;
        let mut last_blink = now;
        assert!(!update_cursor_blink(
            &mut cursor_visible,
            &mut last_blink,
            now + Duration::from_millis(100),
            Duration::from_millis(530),
        ));
        assert!(cursor_visible);
        assert!(update_cursor_blink(
            &mut cursor_visible,
            &mut last_blink,
            now + Duration::from_millis(600),
            Duration::from_millis(530),
        ));
        assert!(!cursor_visible);
    }

    // ── Host response helpers ──────────────────────────────────────────────────

    #[test]
    fn drain_terminal_host_responses_merges_pending_and_osc52() {
        let mut state = TerminalState::new(80, 24);
        state.pending_responses.push(b"\x1b[5;10R".to_vec());
        state.osc_52_query = true;

        let responses = drain_terminal_host_responses(&mut state, "aGVsbG8=");
        assert_eq!(
            responses,
            vec![b"\x1b[5;10R".to_vec(), b"\x1b]52;c;aGVsbG8=\x07".to_vec()]
        );
        assert!(state.pending_responses.is_empty());
        assert!(!state.osc_52_query);
    }

    #[test]
    fn choose_surface_alpha_mode_prefers_premultiplied() {
        let chosen = choose_surface_alpha_mode(&[
            wgpu::CompositeAlphaMode::Opaque,
            wgpu::CompositeAlphaMode::PreMultiplied,
            wgpu::CompositeAlphaMode::Auto,
        ]);
        assert_eq!(chosen, wgpu::CompositeAlphaMode::PreMultiplied);
    }

    #[test]
    fn choose_surface_alpha_mode_falls_back_to_first_supported_mode() {
        let chosen = choose_surface_alpha_mode(&[wgpu::CompositeAlphaMode::Opaque]);
        assert_eq!(chosen, wgpu::CompositeAlphaMode::Opaque);
    }

    #[test]
    fn bootstrap_resize_triggers_for_real_growth() {
        assert!(should_bootstrap_resize((80, 24), (120, 32)));
    }

    #[test]
    fn bootstrap_resize_ignores_suspicious_one_cell_target() {
        assert!(!should_bootstrap_resize((80, 24), (1, 1)));
    }
}
