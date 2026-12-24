//! Window-level interaction: transient UI (command palette, history picker,
//! quick select, context menu, paste confirmation, toasts), mouse gestures
//! and the actions that drive them. Everything pure lives in the library
//! crate; this file only wires it to winit and the panes.
use super::*;

use semantic::TerminalEvent;
use term::hints;
use term::links;
use ui::{HintBadge, Metrics, Overlay, RowView, Tone};
use winit::window::{Fullscreen, UserAttentionType, WindowLevel};

#[derive(Clone, Debug)]
pub(crate) struct WindowOptions {
    pub copy_on_select: bool,
    pub confirm_paste: bool,
    pub dim_inactive: bool,
    pub prompt_marks: bool,
    pub editor_command: String,
}

impl WindowOptions {
    pub fn from_preferences(prefs: &preferences::Preferences) -> Self {
        Self {
            copy_on_select: prefs.copy_on_select,
            confirm_paste: prefs.confirm_multiline_paste,
            dim_inactive: prefs.dim_inactive,
            prompt_marks: prefs.prompt_marks,
            editor_command: prefs.editor_command.clone(),
        }
    }
}

/// What Cmd-hover found under the pointer, for the status line.
#[derive(Clone, Debug)]
pub(crate) struct HoverLink {
    pub pane: usize,
    pub text: String,
    /// (row, col0, col1) pieces to underline in `pane`.
    pub spans: Vec<(usize, usize, usize)>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ScrollbarDrag {
    pub pane_id: u64,
    /// Pointer offset inside the thumb when the drag began.
    pub grab: f32,
}

pub(crate) struct HintsModal {
    pub pane: usize,
    pub targets: Vec<hints::Target>,
    pub typed: String,
}

pub(crate) struct MenuItem {
    pub label: String,
    pub detail: String,
    pub action: Option<Action>,
    pub enabled: bool,
    pub separator: bool,
}

pub(crate) struct MenuModal {
    pub anchor: (f32, f32),
    pub items: Vec<MenuItem>,
    pub selected: usize,
}

pub(crate) enum Modal {
    Palette(picker::Picker<Action>),
    History(picker::Picker<String>),
    Hints(HintsModal),
    Menu(MenuModal),
    ConfirmPaste(paste::Paste),
}

enum PickerKey {
    Close,
    Accept,
    Handled,
}

/// Name of a key as used in key-map chords.
pub(crate) fn key_name(key: &Key) -> Option<String> {
    match key {
        Key::Character(c) => Some(c.to_lowercase()),
        Key::Named(NamedKey::Space) => Some("space".to_string()),
        Key::Named(named) => Some(format!("{named:?}").to_lowercase()),
        _ => None,
    }
}

/// Resolve a key event to a bound action. The logical key is tried first
/// (so Shift+= gives `+`), then the key ignoring modifiers (so Cmd+Opt+K is
/// `k` even though Option types a different character).
pub(crate) fn lookup_action(
    event: &winit::event::KeyEvent,
    modifiers: ModifiersState,
    keymap: &keymap::Keymap,
) -> Option<Action> {
    use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
    let mods = keymap::Mods {
        cmd: modifiers.super_key(),
        shift: modifiers.shift_key(),
        alt: modifiers.alt_key(),
        ctrl: modifiers.control_key(),
    };
    [
        key_name(&event.logical_key),
        key_name(&event.key_without_modifiers()),
    ]
    .into_iter()
    .flatten()
    .find_map(|name| keymap.lookup(&keymap::Chord::new(&name, mods)).cloned())
}

fn clipboard_now() -> String {
    #[cfg(target_os = "macos")]
    {
        platform::clipboard_text().unwrap_or_default()
    }
    #[cfg(not(target_os = "macos"))]
    {
        paste_from_clipboard()
    }
}

fn picker_key<T>(
    picker: &mut picker::Picker<T>,
    event: &winit::event::KeyEvent,
    modifiers: ModifiersState,
) -> PickerKey {
    let (ctrl, sup, alt) = (
        modifiers.control_key(),
        modifiers.super_key(),
        modifiers.alt_key(),
    );
    match &event.logical_key {
        Key::Named(NamedKey::Escape) => return PickerKey::Close,
        Key::Named(NamedKey::Enter) => return PickerKey::Accept,
        Key::Named(NamedKey::ArrowDown | NamedKey::Tab) => picker.move_selection(1),
        Key::Named(NamedKey::ArrowUp) => picker.move_selection(-1),
        Key::Named(NamedKey::PageDown) => picker.page(1),
        Key::Named(NamedKey::PageUp) => picker.page(-1),
        Key::Named(NamedKey::Home) => picker.select_first(),
        Key::Named(NamedKey::End) => picker.select_last(),
        Key::Named(NamedKey::Backspace) => {
            if alt || sup {
                picker.delete_word();
            } else {
                picker.pop_char();
            }
        }
        Key::Character(c) if ctrl => match c.to_ascii_lowercase().as_str() {
            "n" | "j" => picker.move_selection(1),
            "p" | "k" => picker.move_selection(-1),
            "w" => picker.delete_word(),
            "u" => picker.clear_query(),
            "c" | "g" => return PickerKey::Close,
            _ => {}
        },
        _ if !ctrl && !sup => {
            if let Some(text) = &event.text {
                picker.push_str(text);
            }
        }
        _ => {}
    }
    PickerKey::Handled
}

impl TerminalWindow {
    pub(crate) fn toast(&mut self, kind: picker::ToastKind, text: impl Into<String>) {
        let seconds = match kind {
            picker::ToastKind::Error | picker::ToastKind::Warning => 4,
            _ => 2,
        };
        self.toasts.push(
            text,
            kind,
            Instant::now(),
            Duration::from_secs(seconds) + Duration::from_millis(500),
        );
        self.window.request_redraw();
    }

    pub(crate) fn saved_window(&self) -> session::SavedWindow {
        let inner = self.window.inner_size();
        let outer = self.window.outer_position().ok();
        let ids: Vec<u64> = self.panes.iter().map(|pane| pane.id).collect();
        let node = self.layout.to_saved(&ids);
        let split = match (&node, self.panes.len()) {
            (layout::SavedNode::Split { dir, .. }, 2) => Some(match dir {
                SplitDir::Vertical => session::SavedSplit::Vertical,
                SplitDir::Horizontal => session::SavedSplit::Horizontal,
            }),
            _ => None,
        };
        session::SavedWindow {
            outer_x: outer.map(|p| p.x),
            outer_y: outer.map(|p| p.y),
            inner_w: inner.width,
            inner_h: inner.height,
            split,
            active_pane: self.active_pane,
            panes: self
                .panes
                .iter()
                .map(|p| session::SavedPane {
                    cwd: p.terminal.state.current_dir.clone(),
                    title: p.title().to_string(),
                    tmux_session: p.tmux_session.clone(),
                    label: p.label.clone(),
                })
                .collect(),
            layout: (self.panes.len() >= 2).then_some(node),
        }
    }

    /// Whether both halves of the active pane would still be usable.
    pub(crate) fn can_split_active(&mut self, dir: SplitDir) -> bool {
        const MIN_COLS: f32 = 10.0;
        const MIN_ROWS: f32 = 2.0;
        let id = self.active().id;
        let zoomed = self.layout.zoomed().is_some();
        if zoomed {
            self.layout.toggle_zoom(id);
        }
        let (_, _, width, height) = self.pane_rects()[self.active_pane];
        if zoomed {
            self.layout.toggle_zoom(id);
        }
        let (cw, ch) = (
            self.renderer.cell_width as f32,
            self.renderer.cell_height as f32,
        );
        match dir {
            SplitDir::Vertical => width >= 2.0 * MIN_COLS * cw,
            // Each half also carries a header row.
            SplitDir::Horizontal => height + ch >= 2.0 * (MIN_ROWS + 1.0) * ch,
        }
    }

    pub(crate) fn remove_pane(&mut self, id: u64) {
        let Some(index) = self.pane_index(id) else {
            return;
        };
        let was_active = index == self.active_pane;
        self.layout.remove(id);
        self.panes.remove(index);
        if self.panes.is_empty() {
            return;
        }
        self.active_pane = if was_active {
            index.saturating_sub(1)
        } else if self.active_pane > index {
            self.active_pane - 1
        } else {
            self.active_pane
        }
        .min(self.panes.len() - 1);
        self.panes[self.active_pane].activity = false;
        // Never carry broadcasting over to panes opened later.
        self.broadcast &= self.panes.len() > 1;
        // The palette and history picker survive another pane exiting.
        if was_active || matches!(self.modal, Some(Modal::Hints(_) | Modal::Menu(_))) {
            self.modal = None;
        }
        self.selecting = false;
        self.sel_anchor = None;
        self.divider_drag = None;
        self.resize_panes();
        self.update_ghost();
        self.sync_title();
        self.window.request_redraw();
    }

    pub(crate) fn focus_direction(&mut self, direction: layout::Direction) {
        if self.panes.len() < 2 {
            return;
        }
        if self.layout.zoomed().is_some() {
            self.layout.set_zoom(None);
            self.resize_panes();
        }
        let id = self.active().id;
        if let Some(next) = self.layout.neighbor(self.content_area(), id, direction)
            && let Some(index) = self.pane_index(next)
        {
            self.set_active_pane(index);
        }
        self.window.request_redraw();
    }

    // ── Labels, overlay ────────────────────────────────────────────────────

    pub(crate) fn pane_label(&self, index: usize, now: Instant) -> String {
        let pane = &self.panes[index];
        if let Some(error) = &pane.input_error {
            return format!("Input not sent: {error}");
        }
        if index == self.active_pane
            && let Some(prompt) = &self.prompt
        {
            return match prompt {
                Prompt::Find(text) => format!(
                    "Find: {text} | {}/{}",
                    if pane.search.matches.is_empty() {
                        0
                    } else {
                        pane.search.index + 1
                    },
                    pane.search.matches.len()
                ),
                Prompt::Rename(text) => format!("Name: {text} | Enter to save, Esc to cancel"),
            };
        }
        let state = &pane.terminal.state;
        let mut label = format!(
            "{}{}{}",
            if index == self.active_pane {
                "› "
            } else {
                "  "
            },
            if pane.activity { "• " } else { "" },
            pane.title(),
        );
        if self.layout.zoomed() == Some(pane.id) {
            label.push_str("  ⤢ zoomed");
        }
        if self.broadcast {
            label.push_str("  ⚑ broadcast");
        }
        if let Some((command, started)) = state.running_command() {
            let elapsed = now.saturating_duration_since(started);
            if elapsed >= Duration::from_secs(2) {
                label.push_str(&format!(
                    "  ▶ {} {}",
                    ui::fit_text(&command.replace('\n', " "), 32),
                    semantic::format_duration(Duration::from_secs(elapsed.as_secs()))
                ));
            }
        } else if let Some(status) = state.last_result.and_then(semantic::result_label) {
            label.push_str("  ");
            label.push_str(&status);
        }
        if state.is_scrolled_back() {
            label.push_str("  [history · click here for live]");
        }
        label
    }

    pub(crate) fn refresh_stale_search(&mut self, now: Instant) {
        if !matches!(self.prompt, Some(Prompt::Find(_)))
            || now.duration_since(self.last_search_refresh) < Duration::from_millis(200)
        {
            return;
        }
        let pane = self.active_mut();
        if pane.search.stale(&pane.terminal.state) {
            pane.search.refresh(&pane.terminal.state);
            self.last_search_refresh = now;
        }
    }

    pub(crate) fn build_overlay(&mut self, now: Instant) -> Overlay {
        let size = self.window.inner_size();
        let metrics = Metrics {
            cell_w: self.renderer.cell_width as f32,
            cell_h: self.renderer.cell_height as f32,
            width: size.width as f32,
            height: size.height as f32,
        };
        let mut overlay = Overlay::default();
        let frames = self.pane_frames();
        let rects = self.pane_rects();
        let rect_of = |r: (f32, f32, f32, f32)| layout::Rect::new(r.0, r.1, r.2, r.3);

        if self.opts.dim_inactive && self.panes.len() > 1 {
            for (i, frame) in frames.iter().enumerate() {
                if i != self.active_pane && frame.2 > 0. {
                    overlay.fill(rect_of(*frame), [0.0, 0.0, 0.0, 0.30]);
                }
            }
        }

        let active_divider = self.divider_drag.or(self.divider_hover);
        if let Some(id) = active_divider {
            for divider in self.dividers() {
                if divider.id == id {
                    let pad = 1.0;
                    overlay.fill(
                        layout::Rect::new(
                            divider.rect.x - pad,
                            divider.rect.y - pad,
                            divider.rect.w + 2. * pad,
                            divider.rect.h + 2. * pad,
                        ),
                        [ui::ACCENT[0], ui::ACCENT[1], ui::ACCENT[2], 0.85],
                    );
                }
            }
        }

        let phase = {
            let millis = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis());
            (millis % 1600) as f32 / 1600.0
        };
        for (i, pane) in self.panes.iter().enumerate() {
            if frames[i].2 <= 0. {
                continue;
            }
            if let Some(progress) = pane.terminal.state.progress {
                ui::draw_progress(
                    &mut overlay,
                    layout::Rect::new(frames[i].0, frames[i].1, frames[i].2, 3.0),
                    progress,
                    phase,
                );
            }
        }

        if let Some(link) = &self.hover_link
            && let Some(rect) = rects.get(link.pane)
        {
            ui::draw_status_line(&mut overlay, &metrics, rect_of(*rect), &link.text);
        }

        let mut geometry = None;
        match &self.modal {
            Some(Modal::Palette(picker)) => {
                let rows = picker_rows(picker);
                geometry = Some(ui::draw_picker(
                    &mut overlay,
                    &metrics,
                    "Command Palette",
                    picker.query(),
                    "Type a command…",
                    &rows,
                    picker.hidden_above(),
                    picker.hidden_below(),
                ));
            }
            Some(Modal::History(picker)) => {
                let rows = picker_rows(picker);
                geometry = Some(ui::draw_picker(
                    &mut overlay,
                    &metrics,
                    "Command History",
                    picker.query(),
                    "Search commands…",
                    &rows,
                    picker.hidden_above(),
                    picker.hidden_below(),
                ));
            }
            Some(Modal::Menu(menu)) => {
                let rows: Vec<RowView<'_>> = menu
                    .items
                    .iter()
                    .enumerate()
                    .map(|(i, item)| RowView {
                        label: &item.label,
                        detail: &item.detail,
                        matches: &[],
                        selected: i == menu.selected && item.enabled,
                        enabled: item.enabled,
                        separator_before: item.separator,
                    })
                    .collect();
                geometry = Some(ui::draw_menu(&mut overlay, &metrics, menu.anchor, &rows));
            }
            Some(Modal::Hints(hints)) => {
                if let Some(rect) = rects.get(hints.pane) {
                    let badges: Vec<HintBadge> = hints
                        .targets
                        .iter()
                        .filter(|t| t.label.starts_with(&hints.typed))
                        .map(|t| HintBadge {
                            row: t.row,
                            col0: t.col0,
                            col1: t.col1,
                            label: t.label.clone(),
                            typed: hints.typed.chars().count(),
                        })
                        .collect();
                    let pane_rect = rect_of(*rect);
                    ui::draw_hint_badges(&mut overlay, &metrics, pane_rect, &badges);
                    let help = if hints.targets.is_empty() {
                        "Nothing to select here · Esc to cancel"
                    } else {
                        "Quick select: type a label to copy · Shift to paste · Esc to cancel"
                    };
                    ui::draw_status_line(&mut overlay, &metrics, pane_rect, help);
                }
            }
            Some(Modal::ConfirmPaste(paste)) => {
                let panel = draw_confirm_paste(&mut overlay, &metrics, paste);
                geometry = Some(ui::ListGeometry {
                    panel,
                    rows: Vec::new(),
                });
            }
            None => {}
        }
        self.modal_geometry = geometry;

        let toasts = self.toasts.visible(now);
        if !toasts.is_empty() {
            let list: Vec<(&str, Tone)> = toasts
                .iter()
                .map(|toast| {
                    (
                        toast.text.as_str(),
                        match toast.kind {
                            picker::ToastKind::Info => Tone::Info,
                            picker::ToastKind::Success => Tone::Success,
                            picker::ToastKind::Warning => Tone::Warning,
                            picker::ToastKind::Error => Tone::Error,
                        },
                    )
                })
                .collect();
            ui::draw_toasts(&mut overlay, &metrics, &list);
        }
        if self.bell_flash_until.is_some() {
            overlay.fill_over(
                layout::Rect::new(0., 0., metrics.width, metrics.height),
                [1.0, 1.0, 1.0, 0.08],
            );
        }
        if self.drop_hover > 0 {
            ui::draw_drop_hint(&mut overlay, &metrics, self.drop_hover);
        }
        overlay
    }

    /// Redraw timers for animations; returns when the next one is due.
    pub(crate) fn ui_tick(&mut self, now: Instant) -> Option<Instant> {
        let mut next: Option<Instant> = None;
        let due = |deadline: Instant, next: &mut Option<Instant>| {
            *next = Some(next.map_or(deadline, |n| n.min(deadline)));
            deadline <= now
        };
        let mut redraw = false;
        if let Some(deadline) = self.toasts.next_deadline() {
            redraw |= due(deadline, &mut next);
        }
        if let Some(deadline) = self.bell_flash_until {
            redraw |= due(deadline, &mut next);
        }
        let animating = self.panes.iter().any(|p| {
            p.terminal
                .state
                .progress
                .is_some_and(|pr| pr.kind == semantic::ProgressKind::Indeterminate)
        });
        if animating {
            redraw = true;
            next = Some(next.map_or(now + Duration::from_millis(50), |n| {
                n.min(now + Duration::from_millis(50))
            }));
        }
        if self
            .panes
            .iter()
            .any(|p| p.terminal.state.running_command().is_some())
        {
            let tick = self.last_label_tick + Duration::from_secs(1);
            if tick <= now {
                self.last_label_tick = now;
                redraw = true;
            }
            next = Some(
                next.map_or(self.last_label_tick + Duration::from_secs(1), |n| {
                    n.min(self.last_label_tick + Duration::from_secs(1))
                }),
            );
        }
        if redraw {
            self.window.request_redraw();
        }
        next
    }

    // ── Clipboard ──────────────────────────────────────────────────────────

    pub(crate) fn do_paste(&mut self) {
        if self.prompt.is_some() {
            let text = clipboard_now();
            self.change_prompt_text(Some(&text), false);
            return;
        }
        #[cfg(target_os = "macos")]
        if let Some(png) = platform::clipboard_png() {
            let path = std::env::temp_dir().join(format!(
                "term_paste_{}.png",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis())
                    .unwrap_or(0)
            ));
            if std::fs::write(&path, &png).is_ok() {
                let quoted = textscan::shell_quote(&path.to_string_lossy());
                self.send_paste(&paste::sanitize(&quoted));
            }
            return;
        }
        let text = clipboard_now();
        self.paste_text(&text);
    }

    pub(crate) fn paste_text(&mut self, text: &str) {
        let pasted = paste::sanitize(text);
        if pasted.text.is_empty() {
            return;
        }
        let bracketed = if self.broadcast {
            self.panes.iter().all(|p| p.terminal.state.bracketed_paste)
        } else {
            self.active().terminal.state.bracketed_paste
        };
        if self.opts.confirm_paste && pasted.needs_confirmation(bracketed) {
            self.modal = Some(Modal::ConfirmPaste(pasted));
            self.modal_geometry = None;
            self.window.request_redraw();
            return;
        }
        if pasted.removed_controls > 0 {
            self.toast(
                picker::ToastKind::Info,
                format!(
                    "Control characters removed from paste: {}",
                    pasted.removed_controls
                ),
            );
        }
        self.send_paste(&pasted);
    }

    pub(crate) fn send_paste(&mut self, pasted: &paste::Paste) {
        self.active_mut().terminal.state.snap_to_bottom();
        self.write_each(|bracketed| pasted.encode(bracketed));
        self.window.request_redraw();
    }

    /// Write to every pane that receives input, encoded for that pane's
    /// bracketed-paste mode (they can differ while broadcasting).
    fn write_each(&mut self, encode: impl Fn(bool) -> Vec<u8>) {
        let active = self.active_pane;
        for (index, pane) in self.panes.iter_mut().enumerate() {
            if self.broadcast || index == active {
                let bytes = encode(pane.terminal.state.bracketed_paste);
                pane.write(&bytes);
            }
        }
    }

    pub(crate) fn drop_file(&mut self, path: &Path) {
        self.drop_hover = 0;
        if let Some(path) = path.to_str() {
            let text = format!("{} ", textscan::shell_quote(path));
            self.send_paste(&paste::sanitize(&text));
        }
        self.window.request_redraw();
    }

    pub(crate) fn copy_text(&mut self, text: &str, message: &str) {
        if text.is_empty() {
            return;
        }
        copy_to_clipboard(text);
        self.toast(picker::ToastKind::Success, message);
    }

    // ── Modals ─────────────────────────────────────────────────────────────

    pub(crate) fn open_palette(&mut self, keymap: &keymap::Keymap) {
        let multi = self.panes.len() > 1;
        let items = keymap::CATALOG
            .iter()
            .map(|(_, title, action)| {
                let mut item = picker::Item::new(*title, action.clone());
                if let Some(chord) = keymap.chord_for(action) {
                    item = item.with_detail(chord.display());
                }
                let pane_only = matches!(
                    action,
                    Action::FocusPane(_)
                        | Action::ResizePane(_)
                        | Action::SwapPane(_)
                        | Action::ToggleZoomPane
                        | Action::EqualizePanes
                        | Action::RotatePanes
                        | Action::ToggleBroadcast
                );
                if pane_only && !multi {
                    item = item.disabled();
                }
                item
            })
            .collect();
        self.prompt = None;
        self.modal = Some(Modal::Palette(
            picker::Picker::new(items).with_max_visible(12),
        ));
        self.window.request_redraw();
    }

    pub(crate) fn open_history(&mut self) {
        let mut seen = std::collections::HashSet::new();
        let mut commands: Vec<String> = Vec::new();
        // Commands from this session first: zsh only writes its history file on exit.
        for pane in self.panes.iter().rev() {
            for command in pane.terminal.state.recent_commands.iter().rev() {
                if seen.insert(command.clone()) {
                    commands.push(command.clone());
                }
            }
        }
        for command in self.active().engine.history().iter().take(5000) {
            if seen.insert(command.clone()) {
                commands.push(command.clone());
            }
        }
        let items = commands
            .into_iter()
            .map(|command| picker::Item::new(command.replace('\n', " ↩ "), command))
            .collect();
        let mut picker = picker::Picker::new(items).with_max_visible(12);
        let buffer = self.active().terminal.state.input_buffer.clone();
        if !buffer.is_empty() && !buffer.contains('\n') {
            picker.set_query(&buffer);
        }
        self.prompt = None;
        self.modal = Some(Modal::History(picker));
        self.window.request_redraw();
    }

    pub(crate) fn open_hints(&mut self) {
        let index = self.active_pane;
        let rects = self.pane_rects();
        let (_, _, _, ph) = rects[index];
        let vis_rows = (ph as usize / self.renderer.cell_height).max(1);
        let state = self.panes[index].terminal.display_state();
        let cwd = state.current_dir.clone();
        let home = std::env::var("HOME").unwrap_or_default();
        let targets = hints::collect(state, vis_rows, |name| {
            links::resolve_path(name, &cwd, &home).is_some_and(|path| path.exists())
        });
        self.prompt = None;
        self.modal = Some(Modal::Hints(HintsModal {
            pane: index,
            targets,
            typed: String::new(),
        }));
        self.window.request_redraw();
    }

    fn open_context_menu(&mut self, pane: usize, row: usize, col: usize, keymap: &keymap::Keymap) {
        let has_selection = self.panes[pane].selection.is_some();
        let has_output = self.panes[pane].terminal.state.last_output_mark().is_some();
        let multi = self.panes.len() > 1;
        let mut items: Vec<MenuItem> = Vec::new();
        let item = |label: &str, action: Action, enabled: bool, separator: bool| MenuItem {
            label: label.to_string(),
            detail: keymap
                .chord_for(&action)
                .map(|chord| chord.display())
                .unwrap_or_default(),
            action: Some(action),
            enabled,
            separator,
        };
        if let Some(target) = self.link_at(pane, row, col) {
            match target {
                LinkTarget::Url { url, .. } => {
                    items.push(item(
                        "Open Link",
                        Action::OpenLink(url.clone()),
                        true,
                        false,
                    ));
                    items.push(item("Copy Link", Action::CopyText(url), true, false));
                }
                LinkTarget::Path {
                    resolved,
                    is_dir,
                    line,
                    col,
                    text,
                    ..
                } => {
                    let open = |reveal| Action::OpenPath {
                        path: resolved.clone(),
                        line,
                        col,
                        reveal,
                    };
                    if !is_dir {
                        items.push(item("Open File", open(false), true, false));
                    }
                    items.push(item("Reveal in Finder", open(true), true, false));
                    items.push(item("Copy Path", Action::CopyText(text), true, false));
                }
            }
        }
        let first_separator = !items.is_empty();
        items.push(item("Copy", Action::Copy, has_selection, first_separator));
        items.push(item("Paste", Action::Paste, true, false));
        items.push(item("Select All", Action::SelectAll, true, false));
        items.push(item(
            "Select Last Output",
            Action::SelectLastOutput,
            has_output,
            true,
        ));
        items.push(item(
            "Copy Last Output",
            Action::CopyLastOutput,
            has_output,
            false,
        ));
        items.push(item("Find…", Action::Find, true, true));
        items.push(item("Quick Select…", Action::QuickSelect, true, false));
        items.push(item(
            "Command Palette…",
            Action::CommandPalette,
            true,
            false,
        ));
        items.push(item("Split Right", Action::SplitRight, true, true));
        items.push(item("Split Down", Action::SplitDown, true, false));
        if multi {
            let zoomed = self.layout.zoomed().is_some();
            items.push(item(
                if zoomed { "Unzoom Pane" } else { "Zoom Pane" },
                Action::ToggleZoomPane,
                true,
                false,
            ));
        }
        items.push(item("Close Pane", Action::ClosePane, true, false));
        let selected = items.iter().position(|i| i.enabled).unwrap_or(0);
        self.prompt = None;
        self.modal = Some(Modal::Menu(MenuModal {
            anchor: (self.cursor_pos.0 as f32, self.cursor_pos.1 as f32),
            items,
            selected,
        }));
        self.modal_geometry = None;
        self.window.request_redraw();
    }

    /// Keys while a modal is open. Returns an action to run once it closes.
    pub(crate) fn modal_key(
        &mut self,
        event: &winit::event::KeyEvent,
        keymap: &keymap::Keymap,
    ) -> KeyAction {
        self.window.request_redraw();
        let modifiers = self.modifiers;
        let Some(modal) = self.modal.take() else {
            return KeyAction::None;
        };
        let wants_paste = modifiers.super_key()
            && matches!(&event.logical_key, Key::Character(c) if c.eq_ignore_ascii_case("v"));
        match modal {
            Modal::Palette(mut picker) => {
                if wants_paste {
                    let text = clipboard_now();
                    picker.push_str(text.lines().next().unwrap_or(""));
                    self.modal = Some(Modal::Palette(picker));
                    return KeyAction::None;
                }
                if lookup_action(event, modifiers, keymap) == Some(Action::CommandPalette) {
                    return KeyAction::None;
                }
                match picker_key(&mut picker, event, modifiers) {
                    PickerKey::Close => KeyAction::None,
                    PickerKey::Accept => match picker.selected_value().cloned() {
                        Some(action) => KeyAction::Do(action),
                        None => {
                            self.modal = Some(Modal::Palette(picker));
                            KeyAction::None
                        }
                    },
                    PickerKey::Handled => {
                        self.modal = Some(Modal::Palette(picker));
                        KeyAction::None
                    }
                }
            }
            Modal::History(mut picker) => {
                if wants_paste {
                    let text = clipboard_now();
                    picker.push_str(text.lines().next().unwrap_or(""));
                    self.modal = Some(Modal::History(picker));
                    return KeyAction::None;
                }
                if lookup_action(event, modifiers, keymap) == Some(Action::HistoryPicker) {
                    return KeyAction::None;
                }
                match picker_key(&mut picker, event, modifiers) {
                    PickerKey::Close => KeyAction::None,
                    PickerKey::Accept => match picker.selected_value().cloned() {
                        Some(command) => KeyAction::Do(Action::InsertCommand(command)),
                        None => {
                            self.modal = Some(Modal::History(picker));
                            KeyAction::None
                        }
                    },
                    PickerKey::Handled => {
                        self.modal = Some(Modal::History(picker));
                        KeyAction::None
                    }
                }
            }
            Modal::Hints(mut hints_modal) => {
                match &event.logical_key {
                    Key::Named(NamedKey::Escape) => return KeyAction::None,
                    Key::Named(NamedKey::Backspace) => {
                        hints_modal.typed.pop();
                    }
                    Key::Character(c) if !modifiers.super_key() && !modifiers.control_key() => {
                        let insert = modifiers.shift_key() || c.chars().any(|ch| ch.is_uppercase());
                        let mut candidate = hints_modal.typed.clone();
                        candidate.extend(c.chars().map(|ch| ch.to_ascii_lowercase()));
                        match hints::match_typed(&hints_modal.targets, &candidate) {
                            hints::Typed::None => {}
                            hints::Typed::Partial(_) => hints_modal.typed = candidate,
                            hints::Typed::Exact(index) => {
                                let target = &hints_modal.targets[index];
                                return KeyAction::Do(if insert {
                                    let text = if target.kind == textscan::HintKind::Path {
                                        textscan::shell_quote(
                                            &textscan::parse_path_ref(&target.text).path,
                                        )
                                    } else {
                                        textscan::shell_quote(&target.text)
                                    };
                                    Action::SendText(format!("{text} "))
                                } else {
                                    Action::CopyText(target.text.clone())
                                });
                            }
                        }
                    }
                    _ => {}
                }
                self.modal = Some(Modal::Hints(hints_modal));
                KeyAction::None
            }
            Modal::Menu(mut menu) => {
                let step = |menu: &mut MenuModal, delta: isize| {
                    let count = menu.items.len() as isize;
                    for _ in 0..count {
                        menu.selected =
                            ((menu.selected as isize + delta).rem_euclid(count)) as usize;
                        if menu.items[menu.selected].enabled {
                            break;
                        }
                    }
                };
                match &event.logical_key {
                    Key::Named(NamedKey::Escape) => KeyAction::None,
                    Key::Named(NamedKey::Enter) => {
                        match menu.items.get(menu.selected).filter(|i| i.enabled) {
                            Some(MenuItem {
                                action: Some(action),
                                ..
                            }) => KeyAction::Do(action.clone()),
                            _ => {
                                self.modal = Some(Modal::Menu(menu));
                                KeyAction::None
                            }
                        }
                    }
                    Key::Named(NamedKey::ArrowDown) => {
                        step(&mut menu, 1);
                        self.modal = Some(Modal::Menu(menu));
                        KeyAction::None
                    }
                    Key::Named(NamedKey::ArrowUp) => {
                        step(&mut menu, -1);
                        self.modal = Some(Modal::Menu(menu));
                        KeyAction::None
                    }
                    _ => {
                        self.modal = Some(Modal::Menu(menu));
                        KeyAction::None
                    }
                }
            }
            Modal::ConfirmPaste(pasted) => {
                let confirm = matches!(&event.logical_key, Key::Named(NamedKey::Enter))
                    || matches!(&event.logical_key, Key::Character(c) if c.eq_ignore_ascii_case("y"));
                let cancel = matches!(&event.logical_key, Key::Named(NamedKey::Escape))
                    || matches!(&event.logical_key, Key::Character(c) if c.eq_ignore_ascii_case("n"));
                if confirm {
                    self.send_paste(&pasted);
                } else if !cancel {
                    self.modal = Some(Modal::ConfirmPaste(pasted));
                }
                KeyAction::None
            }
        }
    }

    /// Committed IME text while a modal is open goes to its query, never the shell.
    pub(crate) fn modal_text(&mut self, text: &str) {
        match &mut self.modal {
            Some(Modal::Palette(picker)) => picker.push_str(text),
            Some(Modal::History(picker)) => picker.push_str(text),
            _ => {}
        }
    }

    fn modal_hover(&mut self, x: f64, y: f64) {
        let Some(geometry) = &self.modal_geometry else {
            return;
        };
        let row = geometry.row_at(x, y);
        match (&mut self.modal, row) {
            (Some(Modal::Palette(picker)), Some(row)) => {
                picker.select_row(row);
            }
            (Some(Modal::History(picker)), Some(row)) => {
                picker.select_row(row);
            }
            (Some(Modal::Menu(menu)), Some(row))
                if menu.items.get(row).is_some_and(|i| i.enabled) =>
            {
                menu.selected = row;
            }
            _ => {}
        }
    }

    fn modal_click(&mut self, x: f64, y: f64) -> Option<Action> {
        let geometry = self.modal_geometry.clone();
        let inside = geometry.as_ref().is_some_and(|g| g.panel.contains(x, y));
        let row = geometry.as_ref().and_then(|g| g.row_at(x, y));
        let modal = self.modal.take()?;
        match modal {
            Modal::Palette(mut picker) => {
                if let Some(row) = row
                    && picker.select_row(row)
                    && let Some(action) = picker.selected_value().cloned()
                {
                    return Some(action);
                }
                if inside {
                    self.modal = Some(Modal::Palette(picker));
                }
                None
            }
            Modal::History(mut picker) => {
                if let Some(row) = row
                    && picker.select_row(row)
                    && let Some(command) = picker.selected_value().cloned()
                {
                    return Some(Action::InsertCommand(command));
                }
                if inside {
                    self.modal = Some(Modal::History(picker));
                }
                None
            }
            Modal::Menu(menu) => {
                if let Some(row) = row
                    && let Some(MenuItem {
                        action: Some(action),
                        enabled: true,
                        ..
                    }) = menu.items.get(row)
                {
                    return Some(action.clone());
                }
                if inside {
                    self.modal = Some(Modal::Menu(menu));
                }
                None
            }
            Modal::ConfirmPaste(pasted) => {
                if inside {
                    self.modal = Some(Modal::ConfirmPaste(pasted));
                }
                None
            }
            Modal::Hints(_) => None,
        }
    }

    // ── Links ──────────────────────────────────────────────────────────────

    /// The clickable thing at a viewport cell: OSC 8 link, http(s) URL or an
    /// existing file path (optionally with `:line:col`).
    fn link_at(&mut self, pane: usize, row: usize, col: usize) -> Option<LinkTarget> {
        let rects = self.pane_rects();
        let (_, _, pw, ph) = *rects.get(pane)?;
        let vis_cols = (pw as usize / self.renderer.cell_width).max(1);
        let vis_rows = (ph as usize / self.renderer.cell_height).max(1);
        {
            let state = self.panes[pane].terminal.display_state();
            let cell = state.visual_cell(row, col);
            if cell.link_id != 0
                && let Some(url) = state.links.get((cell.link_id as usize).saturating_sub(1))
                && should_open_url(url)
            {
                let same = |c: &usize| state.visual_cell(row, *c).link_id == cell.link_id;
                let c0 = (0..col).rev().take_while(same).last().unwrap_or(col);
                let c1 = (col..state.cols).take_while(same).last().unwrap_or(col) + 1;
                return Some(LinkTarget::Url {
                    url: url.clone(),
                    spans: vec![(row, c0, c1)],
                });
            }
        }
        if let Some((_, _, _, url)) = self.panes[pane]
            .urls_cached(vis_rows, vis_cols)
            .iter()
            .find(|(r, c0, c1, _)| *r == row && col >= *c0 && col < *c1)
            .cloned()
        {
            // Every visible URL is underlined while Cmd is held.
            return Some(LinkTarget::Url {
                url,
                spans: Vec::new(),
            });
        }
        let state = self.panes[pane].terminal.display_state();
        let cols = state.cols.max(1);
        let rows = vis_rows.min(state.rows);
        let mut first = row.min(rows.saturating_sub(1));
        while first > 0 && state.visual_row_wrapped(first - 1) {
            first -= 1;
        }
        let mut last = row.min(rows.saturating_sub(1));
        while last + 1 < rows && state.visual_row_wrapped(last) {
            last += 1;
        }
        let mut chars = Vec::with_capacity((last - first + 1) * cols);
        for r in first..=last {
            for c in 0..cols {
                chars.push(state.visual_cell(r, c).c);
            }
        }
        let index = (row - first) * cols + col.min(cols - 1);
        let cwd = state.current_dir.clone();
        let home = std::env::var("HOME").unwrap_or_default();
        // A quoted name wins over the path-looking piece inside it; a bare
        // word links only if it names an existing file.
        let (quoted, bare): (Vec<_>, Vec<_>) = textscan::file_candidates(&chars, index)
            .into_iter()
            .partition(|(_, _, text)| text.contains(' '));
        let paths = textscan::scan_hints(&chars)
            .into_iter()
            .filter(|h| h.kind == textscan::HintKind::Path)
            .filter(|h| h.start <= index && index < h.end)
            .map(|h| (h.start, h.end, h.text));
        let mut candidates = quoted.into_iter().chain(paths).chain(bare);
        candidates.find_map(|(start, end, text)| {
            let reference = textscan::parse_path_ref(&text);
            let resolved = links::resolve_path(&reference.path, &cwd, &home)?;
            let meta = std::fs::metadata(&resolved).ok()?;
            Some(LinkTarget::Path {
                resolved,
                is_dir: meta.is_dir(),
                line: reference.line,
                col: reference.col,
                text,
                spans: textscan::row_spans(first, start, end, cols),
            })
        })
    }

    fn open_link(&mut self, target: LinkTarget, reveal: bool) {
        match target {
            LinkTarget::Url { url, .. } => open_url(&url),
            LinkTarget::Path {
                resolved,
                line,
                col,
                ..
            } => self.open_path(&resolved, line, col, reveal),
        }
    }

    fn open_path(&mut self, path: &Path, line: Option<u32>, col: Option<u32>, reveal: bool) {
        let command = links::command_for(
            &self.opts.editor_command,
            path,
            path.is_dir(),
            line,
            col,
            reveal,
        );
        if let Err(error) = links::launch(&command.program, &command.args) {
            self.toast(
                picker::ToastKind::Error,
                format!("Cannot run {}: {error}", command.program),
            );
        }
    }

    /// Hover state and cursor shape for the current pointer position.
    pub(crate) fn refresh_hover(&mut self) {
        let (x, y) = self.cursor_pos;
        let mut icon = CursorIcon::Default;
        self.scrollbar_hover = self.scrollbar_pane_at(x, y);
        self.divider_hover = self.divider_at(x, y);
        if let Some(id) = self.divider_hover
            && let Some(divider) = self.dividers().into_iter().find(|d| d.id == id)
        {
            icon = match divider.dir {
                SplitDir::Vertical => CursorIcon::ColResize,
                SplitDir::Horizontal => CursorIcon::RowResize,
            };
        }
        let mut hover = None;
        if self.modifiers.super_key()
            && self.modal.is_none()
            && let Some((pane, row, col)) = self.pixel_to_pane_cell(x, y)
            && let Some(target) = self.link_at(pane, row, col)
        {
            icon = CursorIcon::Pointer;
            hover = Some(match target {
                LinkTarget::Url { url, spans } => HoverLink {
                    pane,
                    text: url,
                    spans,
                },
                LinkTarget::Path {
                    resolved,
                    line,
                    spans,
                    is_dir,
                    ..
                } => {
                    let place = line.map_or(String::new(), |l| format!(":{l}"));
                    let verb = if is_dir { "reveal" } else { "open" };
                    HoverLink {
                        pane,
                        text: format!(
                            "{}{place}  ⌘-click to {verb} · ⇧⌘-click to reveal",
                            resolved.display()
                        ),
                        spans,
                    }
                }
            });
        }
        self.hover_link = hover;
        if self.modal.is_some() {
            icon = CursorIcon::Default;
        }
        self.window.set_cursor(icon);
    }

    // ── Pointer ────────────────────────────────────────────────────────────

    fn divider_at(&self, x: f64, y: f64) -> Option<layout::DividerId> {
        if self.panes.len() < 2 || self.layout.zoomed().is_some() {
            return None;
        }
        self.layout
            .hit_divider(self.content_area(), x as f32, y as f32, 3.0)
    }

    fn scrollbar_geometry(&self, pane: usize) -> Option<(scrollbar::Scrollbar, f32)> {
        let rects = self.pane_rects();
        let (_, oy, _, ph) = *rects.get(pane)?;
        let state = self.panes[pane].terminal.display_state();
        if ph <= 0. || state.is_alt_screen() || state.mouse_tracking || state.scrollback.is_empty()
        {
            return None;
        }
        let vis_rows = ((ph / self.renderer.cell_height as f32) as usize).min(state.rows);
        Some((
            scrollbar::Scrollbar::new(ph, vis_rows, state.scrollback.len(), state.viewport_offset),
            oy,
        ))
    }

    fn scrollbar_pane_at(&self, x: f64, y: f64) -> Option<usize> {
        if self.modal.is_some() {
            return None;
        }
        let rects = self.pane_rects();
        rects.iter().enumerate().find_map(|(i, &(ox, oy, pw, ph))| {
            (pw > 0.
                && y >= f64::from(oy)
                && y < f64::from(oy + ph)
                && scrollbar::in_hot_zone(x, ox, pw)
                && self.scrollbar_geometry(i).is_some())
            .then_some(i)
        })
    }

    fn drag_scrollbar_to(&mut self, drag: ScrollbarDrag, y: f64) {
        // The pane can exit or move while the button is held.
        let Some(pane) = self.pane_index(drag.pane_id) else {
            return;
        };
        let Some((bar, oy)) = self.scrollbar_geometry(pane) else {
            return;
        };
        let local = y as f32 - oy;
        let offset = bar.offset_for_thumb_top(local - drag.grab);
        self.panes[pane].terminal.state.viewport_offset = offset;
    }

    fn drag_cell(&self, x: f64, y: f64) -> Option<selection::Pos> {
        let index = self.active_pane;
        let (ox, oy, pw, ph) = *self.pane_rects().get(index)?;
        if pw <= 0. {
            return None;
        }
        let cw = self.renderer.cell_width as f64;
        let ch = self.renderer.cell_height as f64;
        let cols = (pw as usize / self.renderer.cell_width).max(1);
        let rows = (ph as usize / self.renderer.cell_height).max(1);
        let col = (((x - f64::from(ox)) / cw).floor().max(0.0) as usize).min(cols - 1);
        let row = (((y - f64::from(oy)) / ch).floor().max(0.0) as usize).min(rows - 1);
        let offset = self.panes[index].terminal.state.viewport_offset as i64;
        Some((row as i64 - offset, col))
    }

    fn update_drag_selection(&mut self, x: f64, y: f64) {
        let Some(anchor) = self.sel_anchor else {
            return;
        };
        let Some(pos) = self.drag_cell(x, y) else {
            return;
        };
        let index = self.active_pane;
        let granularity = self.sel_granularity;
        let selected = selection::drag(
            self.panes[index].terminal.display_state(),
            anchor,
            pos,
            granularity,
            self.sel_block,
        );
        self.panes[index].selection =
            if selected.start == selected.end && granularity == selection::Granularity::Cell {
                None
            } else {
                Some(selected)
            };
        let (_, oy, _, ph) = self.pane_rects()[index];
        let bottom = f64::from(oy)
            + ((ph as usize / self.renderer.cell_height) * self.renderer.cell_height) as f64;
        self.sel_scroll = if y < f64::from(oy) {
            1
        } else if y >= bottom {
            -1
        } else {
            0
        };
    }

    pub(crate) fn autoscroll_selection(&mut self) -> bool {
        if !self.selecting || self.sel_scroll == 0 {
            return false;
        }
        let direction = self.sel_scroll;
        self.panes[self.active_pane]
            .terminal
            .state
            .scroll_viewport(direction);
        let (x, y) = self.cursor_pos;
        self.update_drag_selection(x, y);
        true
    }

    pub(crate) fn cursor_moved(&mut self, x: f64, y: f64) {
        self.cursor_pos = (x, y);
        self.window.request_redraw();
        if self.modal.is_some() {
            self.modal_hover(x, y);
            return;
        }
        if let Some(id) = self.divider_drag {
            if self
                .layout
                .drag_divider(self.content_area(), id, x as f32, y as f32)
            {
                self.resize_panes();
            }
            return;
        }
        if let Some(drag) = self.scrollbar_drag {
            self.drag_scrollbar_to(drag, y);
            return;
        }
        self.refresh_hover();
        if !self.selecting
            && !self.modifiers.shift_key()
            && let Some((pane, row, col)) = self.pixel_to_pane_cell(x, y)
            && pane == self.active_pane
        {
            let state = &self.panes[pane].terminal.state;
            if let Some(report) = input::mouse_motion(
                state.mouse_mode,
                state.mouse_sgr,
                self.pressed_mouse,
                row,
                col,
                mouse_modifiers(self.modifiers),
            ) {
                self.panes[pane].write(&report);
            }
        }
        if self.selecting {
            self.update_drag_selection(x, y);
            // Jitter inside the pressed cell is still a click.
            if self.active().selection.is_some() {
                self.alt_click = None;
            }
        }
    }

    pub(crate) fn mouse_left_pressed(&mut self) -> Option<Action> {
        let (mx, my) = self.cursor_pos;
        self.window.request_redraw();
        if self.modal.is_some() {
            return self.modal_click(mx, my);
        }
        let (sup, shift, alt) = (
            self.modifiers.super_key(),
            self.modifiers.shift_key(),
            self.modifiers.alt_key(),
        );
        if let Some(id) = self.divider_at(mx, my) {
            // Double-click a divider to even out all splits.
            let clicks = self
                .clicks
                .register(Instant::now(), (-1_000_000 - id.0 as i64, 0));
            if clicks == 2 {
                self.layout.equalize();
                self.resize_panes();
            } else {
                self.divider_drag = Some(id);
            }
            return None;
        }
        if let Some(pane) = self.scrollbar_pane_at(mx, my) {
            self.set_active_pane(pane);
            if let Some((bar, oy)) = self.scrollbar_geometry(pane) {
                let local = my as f32 - oy;
                let grab = if bar.thumb_contains(local) {
                    local - bar.thumb_top()
                } else {
                    bar.thumb_height() / 2.0
                };
                let drag = ScrollbarDrag {
                    pane_id: self.panes[pane].id,
                    grab,
                };
                self.scrollbar_drag = Some(drag);
                self.drag_scrollbar_to(drag, my);
            }
            return None;
        }
        if self.pixel_to_pane_cell(mx, my).is_none()
            && let Some(pane) = self.pane_at_pixel(mx, my)
        {
            self.set_active_pane(pane);
            self.active_mut().terminal.state.snap_to_bottom();
            return None;
        }

        if sup
            && let Some((pane, row, col)) = self.pixel_to_pane_cell(mx, my)
            && let Some(target) = self.link_at(pane, row, col)
        {
            self.open_link(target, shift);
            return None;
        }

        let pane_cell = self.pixel_to_pane_cell(mx, my);
        let report = pane_cell.filter(|_| !shift).and_then(|(pane, row, col)| {
            mouse_button_report_mods(
                &self.panes[pane].terminal.state,
                0,
                true,
                Some((row, col)),
                mouse_modifiers(self.modifiers),
            )
            .map(|report| (pane, report))
        });
        if let Some((pane, report)) = report {
            self.set_active_pane(pane);
            self.pressed_mouse = Some(0);
            self.selecting = false;
            self.sel_anchor = None;
            self.sel_scroll = 0;
            self.panes[pane].selection = None;
            self.panes[pane].write(&report);
            return None;
        }

        if let Some(pane) = self.pane_at_pixel(mx, my) {
            self.set_active_pane(pane);
        }
        let Some((_, grid_row, col)) = self.pixel_to_grid_cell(mx, my) else {
            self.sel_anchor = None;
            self.selecting = true;
            return None;
        };
        let pos = (grid_row, col);
        let index = self.active_pane;
        let clicks = self.clicks.register(Instant::now(), pos);
        self.sel_block = alt && !shift;
        self.sel_granularity = if self.sel_block {
            selection::Granularity::Cell
        } else {
            selection::Granularity::from_clicks(clicks)
        };
        self.alt_click = (alt && !shift)
            .then(|| self.pixel_to_pane_cell(mx, my))
            .flatten()
            .map(|(pane, row, col)| (self.panes[pane].id, row, col));
        self.selecting = true;
        // Without a selection, Shift+click extends from the last plain click.
        let clicked = self
            .last_click
            .filter(|(id, _)| *id == self.panes[index].id);
        if !shift {
            self.last_click = Some((self.panes[index].id, pos));
        }
        if shift
            && clicks == 1
            && let Some(existing) = self.panes[index].selection.or_else(|| {
                clicked.map(|(_, start)| selection::Selection {
                    start,
                    end: start,
                    block: false,
                })
            })
        {
            let extended = selection::extend(existing, pos);
            self.sel_anchor = Some(if extended.start == pos {
                extended.end
            } else {
                extended.start
            });
            self.panes[index].selection = Some(extended);
            return None;
        }
        self.sel_anchor = Some(pos);
        self.panes[index].selection = if self.sel_granularity == selection::Granularity::Cell {
            None
        } else {
            Some(selection::drag(
                self.panes[index].terminal.display_state(),
                pos,
                pos,
                self.sel_granularity,
                false,
            ))
        };
        None
    }

    pub(crate) fn mouse_left_released(&mut self) {
        let (mx, my) = self.cursor_pos;
        self.window.request_redraw();
        if self.divider_drag.take().is_some() || self.scrollbar_drag.take().is_some() {
            return;
        }
        if self.modal.is_some() {
            self.selecting = false;
            self.sel_scroll = 0;
            return;
        }
        let was_pressed = self.pressed_mouse.take();
        let fallback = was_pressed.map(|_| {
            let (x, y, w, h) = self.pane_rects()[self.active_pane];
            let col = (((mx - f64::from(x)).max(0.)) / self.renderer.cell_width as f64) as usize;
            let row = (((my - f64::from(y)).max(0.)) / self.renderer.cell_height as f64) as usize;
            (
                self.active_pane,
                row.min((h as usize / self.renderer.cell_height).max(1) - 1),
                col.min((w as usize / self.renderer.cell_width).max(1) - 1),
            )
        });
        let report = self
            .pixel_to_pane_cell(mx, my)
            .filter(|(pane, _, _)| *pane == self.active_pane)
            .or(fallback)
            .filter(|_| was_pressed.is_some() || !self.modifiers.shift_key())
            .and_then(|(pane, row, col)| {
                mouse_button_report_mods(
                    &self.panes[pane].terminal.state,
                    0,
                    false,
                    Some((row, col)),
                    mouse_modifiers(self.modifiers),
                )
            });
        if let Some(report) = report {
            self.panes[self.active_pane].write(&report);
            return;
        }
        self.selecting = false;
        self.sel_scroll = 0;
        let index = self.active_pane;
        if let Some((id, row, col)) = self.alt_click.take()
            && let Some(pane) = self.pane_index(id)
            && self.panes[pane].selection.is_none()
        {
            self.move_cursor_to(pane, row, col);
        }
        match self.panes[index].selection {
            Some(_) if self.opts.copy_on_select => {
                let raw = self.selection_text();
                let text = strip_tcat_gutter(&raw);
                if !text.is_empty() {
                    copy_to_clipboard(&text);
                    self.toast(picker::ToastKind::Success, "Copied selection");
                }
            }
            Some(_) => {}
            None => self.sel_anchor = None,
        }
    }

    /// Alt+click: walk the shell's cursor to the clicked cell of its input.
    fn move_cursor_to(&mut self, pane: usize, row: usize, col: usize) {
        let state = &self.panes[pane].terminal.state;
        if state.is_alt_screen()
            || state.mouse_tracking
            || state.viewport_offset != 0
            || state.command_running
        {
            return;
        }
        let cells = (row as i64 - state.cursor_row as i64) * state.cols as i64 + col as i64
            - state.cursor_col as i64;
        // Shell integration reports the edited line, so steps can be counted
        // in characters and stop at its ends. Without it, stay on this row.
        let steps = if state.marks.is_empty() && state.input_buffer.is_empty() {
            if row == state.cursor_row { cells } else { 0 }
        } else {
            input::cursor_steps(&state.input_buffer, state.input_cursor, cells)
        };
        let key = match (steps > 0, state.cursor_keys_app_mode) {
            (true, true) => "\x1bOC",
            (true, false) => "\x1b[C",
            (false, true) => "\x1bOD",
            (false, false) => "\x1b[D",
        };
        if steps != 0 {
            let bytes = key.repeat(steps.unsigned_abs() as usize);
            self.panes[pane].write(bytes.as_bytes());
        }
    }

    pub(crate) fn mouse_other(
        &mut self,
        button: winit::event::MouseButton,
        pressed: bool,
        keymap: &keymap::Keymap,
    ) -> Option<Action> {
        let (mx, my) = self.cursor_pos;
        if pressed && self.modal.is_some() {
            self.modal = None;
            self.window.request_redraw();
            return None;
        }
        let (pane, row, col) = self.pixel_to_pane_cell(mx, my)?;
        let code = if button == winit::event::MouseButton::Middle {
            1
        } else {
            2
        };
        if !self.modifiers.shift_key()
            && let Some(report) = mouse_button_report_mods(
                &self.panes[pane].terminal.state,
                code,
                pressed,
                Some((row, col)),
                mouse_modifiers(self.modifiers),
            )
        {
            self.set_active_pane(pane);
            self.pressed_mouse = pressed.then_some(code);
            self.panes[pane].write(&report);
            return None;
        }
        if !pressed {
            return None;
        }
        self.set_active_pane(pane);
        if button == winit::event::MouseButton::Middle {
            self.do_paste();
        } else {
            self.open_context_menu(pane, row, col, keymap);
        }
        None
    }

    pub(crate) fn mouse_wheel(&mut self, delta: MouseScrollDelta) {
        if let Some(modal) = &mut self.modal {
            let lines = mouse_wheel_lines(&delta, self.renderer.cell_height, &mut self.scroll_frac);
            let step = -(lines.signum() as isize);
            match modal {
                Modal::Palette(picker) => picker.move_selection(step),
                Modal::History(picker) => picker.move_selection(step),
                _ => {}
            }
            self.window.request_redraw();
            return;
        }
        let lines = mouse_wheel_lines(&delta, self.renderer.cell_height, &mut self.scroll_frac);
        let columns = mouse_wheel_cols(&delta, self.renderer.cell_width, &mut self.scroll_frac_x);
        let (mx, my) = self.cursor_pos;
        let hovered = self.pixel_to_pane_cell(mx, my);
        let target = hovered.map_or(self.active_pane, |(pane, _, _)| pane);
        let cell = hovered.map(|(_, row, col)| (row, col));
        let action = mouse_wheel_action(&self.panes[target].terminal.state, lines, cell);
        match action {
            MouseWheelAction::None => {}
            MouseWheelAction::LocalViewport(lines) => {
                self.panes[target].terminal.state.scroll_viewport(lines);
                self.window.request_redraw();
            }
            MouseWheelAction::PtyWrites(writes) => {
                for seq in writes {
                    self.panes[target].write(&seq);
                }
            }
        }
        if let MouseWheelAction::PtyWrites(writes) =
            mouse_horizontal_action(&self.panes[target].terminal.state, columns, cell)
        {
            for seq in writes {
                self.panes[target].write(&seq);
            }
        }
    }

    pub(crate) fn pinch_gesture(&mut self, delta: f64, started: bool) -> Option<Action> {
        if started {
            self.pinch = 0.0;
        }
        self.pinch += delta as f32;
        // Keep the remainder so a fast pinch loses no steps.
        if self.pinch >= 0.2 {
            self.pinch -= 0.2;
            Some(Action::ZoomIn)
        } else if self.pinch <= -0.2 {
            self.pinch += 0.2;
            Some(Action::ZoomOut)
        } else {
            None
        }
    }

    pub(crate) fn rotation_gesture(&mut self, delta: f32, started: bool) -> Option<Action> {
        if started {
            self.rotation = 0.0;
        }
        self.rotation += delta;
        if self.rotation.abs() >= 45.0 {
            self.rotation = 0.0;
            (self.panes.len() > 1).then_some(Action::RotatePanes)
        } else {
            None
        }
    }

    /// Two-finger double tap: focus the pane under the pointer, then zoom it.
    pub(crate) fn focus_pane_under_pointer(&mut self) {
        let (x, y) = self.cursor_pos;
        if self.modal.is_none()
            && let Some(pane) = self.pane_at_pixel(x, y)
        {
            self.set_active_pane(pane);
        }
    }

    // ── Actions that only touch this window ───────────────────────────────

    fn jump_prompt(&mut self, forward: bool) {
        let state = &mut self.active_mut().terminal.state;
        let top = -(state.viewport_offset as i64);
        let target = if forward {
            state.next_mark_row(top)
        } else {
            state.prev_mark_row(top)
        };
        match target {
            Some(row) => {
                state.viewport_offset = if row >= 0 {
                    0
                } else {
                    ((-row) as usize).min(state.scrollback.len())
                };
            }
            None if forward => state.snap_to_bottom(),
            None => {
                let has_marks = !state.marks.is_empty();
                self.toast(
                    picker::ToastKind::Info,
                    if has_marks {
                        "No earlier prompt"
                    } else {
                        "No prompt marks yet — they need the zsh integration"
                    },
                );
            }
        }
        self.window.request_redraw();
    }

    fn last_output(&mut self) -> Option<Selection> {
        let state = &self.active().terminal.state;
        let found = state
            .last_output_mark()
            .and_then(|mark| state.output_range(mark))
            .map(|(start, end)| Selection::new(start, end, false));
        if found.is_none() {
            self.toast(picker::ToastKind::Info, "No command output found");
        }
        found
    }

    fn export_scrollback(&mut self, open_in_editor: bool) {
        let text = selection::scrollback_text(self.active().terminal.display_state());
        let directory = std::env::var_os("HOME")
            .map(|home| Path::new(&home).join("Downloads"))
            .filter(|dir| dir.is_dir())
            .unwrap_or_else(std::env::temp_dir);
        let path = directory.join(format!(
            "term-scrollback-{}.txt",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0)
        ));
        match write_private(&path, &text) {
            Ok(()) => {
                let command = links::open_command(&path, false, !open_in_editor);
                let _ = links::launch(&command.program, &command.args);
                self.toast(
                    picker::ToastKind::Success,
                    format!("Saved {}", path.display()),
                );
            }
            Err(error) => self.toast(
                picker::ToastKind::Error,
                format!("Cannot save scrollback: {error}"),
            ),
        }
    }

    /// Run an action that only needs this window. Returns false if it is not
    /// one of those (the caller handles it).
    pub(crate) fn perform(&mut self, action: &Action) -> bool {
        let area = self.content_area();
        // Rearranging hidden panes would look like nothing happened.
        if matches!(
            action,
            Action::ResizePane(_)
                | Action::SwapPane(_)
                | Action::EqualizePanes
                | Action::RotatePanes
        ) && self.layout.zoomed().is_some()
        {
            self.layout.toggle_zoom(self.active().id);
            self.resize_panes();
        }
        match action {
            Action::FocusPane(direction) => self.focus_direction(*direction),
            Action::ResizePane(direction) => {
                let id = self.active().id;
                let step = match direction {
                    layout::Direction::Left | layout::Direction::Right => {
                        self.renderer.cell_width as f32 * 4.0
                    }
                    _ => self.renderer.cell_height as f32 * 2.0,
                };
                if self.layout.resize_pane(area, id, *direction, step) {
                    self.resize_panes();
                }
            }
            Action::SwapPane(direction) => {
                let id = self.active().id;
                if let Some(other) = self.layout.neighbor(area, id, *direction)
                    && self.layout.swap(id, other)
                {
                    self.sync_pane_order();
                    self.resize_panes();
                }
            }
            Action::ToggleZoomPane => {
                let id = self.active().id;
                if self.panes.len() > 1 {
                    let zoomed = self.layout.toggle_zoom(id);
                    self.resize_panes();
                    self.toast(
                        picker::ToastKind::Info,
                        if zoomed {
                            "Pane zoomed"
                        } else {
                            "Pane restored"
                        },
                    );
                }
            }
            Action::EqualizePanes => {
                self.layout.equalize();
                self.resize_panes();
            }
            Action::RotatePanes => {
                let id = self.active().id;
                if self.layout.rotate_parent(id) {
                    self.resize_panes();
                }
            }
            Action::ToggleBroadcast => {
                self.broadcast = !self.broadcast && self.panes.len() > 1;
                if self.panes.len() < 2 {
                    self.toast(
                        picker::ToastKind::Info,
                        "Broadcast needs more than one pane",
                    );
                } else if self.broadcast {
                    self.toast(
                        picker::ToastKind::Warning,
                        "Broadcasting input to all panes",
                    );
                } else {
                    self.toast(picker::ToastKind::Info, "Broadcast off");
                }
            }
            Action::Copy => {
                if self.panes[self.active_pane].selection.is_some() {
                    let raw = self.selection_text();
                    if !raw.is_empty() {
                        copy_to_clipboard(&strip_tcat_gutter(&raw));
                    }
                    self.panes[self.active_pane].selection = None;
                }
            }
            Action::Paste => self.do_paste(),
            Action::SelectAll => {
                let state = self.active().terminal.display_state();
                let first = -(state.scrollback.len() as i64);
                let last = (state.rows as i64 - 1, state.cols.saturating_sub(1));
                self.active_mut().selection = Some(Selection::new((first, 0), last, false));
            }
            Action::ScrollPageUp => {
                let rows = self.active().terminal.state.rows as i32;
                self.active_mut().terminal.state.scroll_viewport(rows);
            }
            Action::ScrollPageDown => {
                let rows = self.active().terminal.state.rows as i32;
                self.active_mut().terminal.state.scroll_viewport(-rows);
            }
            Action::ScrollToTop => self.active_mut().terminal.state.scroll_viewport(i32::MAX),
            Action::ScrollToBottom => self.active_mut().terminal.state.snap_to_bottom(),
            Action::ClearScrollback => {
                let pane = self.active_mut();
                pane.terminal.state.clear_scrollback();
                pane.selection = None;
                pane.search = search::Search::default();
                self.toast(picker::ToastKind::Info, "Scrollback cleared");
            }
            Action::PrevPrompt => self.jump_prompt(false),
            Action::NextPrompt => self.jump_prompt(true),
            Action::SelectLastOutput => {
                if let Some(range) = self.last_output() {
                    let pane = self.active_mut();
                    let state = &mut pane.terminal.state;
                    let top = -(state.viewport_offset as i64);
                    if range.start.0 < top {
                        state.viewport_offset =
                            ((-range.start.0).max(0) as usize).min(state.scrollback.len());
                    }
                    pane.selection = Some(range);
                }
            }
            Action::CopyLastOutput => {
                if let Some(range) = self.last_output() {
                    let text = selection::text(self.active().terminal.display_state(), &range);
                    let lines = text.lines().count();
                    self.copy_text(
                        &strip_tcat_gutter(&text),
                        &format!("Copied last output ({lines} lines)"),
                    );
                }
            }
            Action::QuickSelect => self.open_hints(),
            Action::HistoryPicker => self.open_history(),
            Action::ToggleFullscreen => {
                let next = self
                    .window
                    .fullscreen()
                    .is_none()
                    .then_some(Fullscreen::Borderless(None));
                self.window.set_fullscreen(next);
            }
            Action::ToggleAlwaysOnTop => {
                self.always_on_top = !self.always_on_top;
                self.window.set_window_level(if self.always_on_top {
                    WindowLevel::AlwaysOnTop
                } else {
                    WindowLevel::Normal
                });
                self.toast(
                    picker::ToastKind::Info,
                    if self.always_on_top {
                        "Window stays on top"
                    } else {
                        "Window level normal"
                    },
                );
            }
            Action::ExportScrollback => self.export_scrollback(false),
            Action::OpenScrollback => self.export_scrollback(true),
            Action::Find => {
                self.modal = None;
                let pane = self.active_mut();
                pane.search.anchor(&pane.terminal.state);
                self.prompt = Some(Prompt::Find(self.active().search.query.clone()));
                self.refresh_search(None);
            }
            Action::FindNext => self.refresh_search(Some(false)),
            Action::FindPrevious => self.refresh_search(Some(true)),
            Action::RenamePane => {
                self.prompt = Some(Prompt::Rename(
                    self.active().label.clone().unwrap_or_default(),
                ));
            }
            Action::SendText(text) => {
                self.active_mut().ghost_text = None;
                self.active_mut().terminal.state.snap_to_bottom();
                self.pty_write(text.as_bytes());
            }
            Action::InsertCommand(command) => {
                self.active_mut().ghost_text = None;
                self.active_mut().terminal.state.snap_to_bottom();
                let pasted = paste::sanitize(&command);
                let typed = &self.active().terminal.state.input_buffer;
                // Ctrl-U clears one line of what is already typed; Backspace
                // then joins the next one.
                let mut clear = b"\x15".to_vec();
                clear.extend(b"\x08\x15".repeat(typed.matches('\n').count()));
                self.write_each(|bracketed| {
                    let mut bytes = clear.clone();
                    bytes.extend(pasted.encode_inserted(bracketed));
                    bytes
                });
            }
            Action::LineStart => self.pty_write(b"\x01"),
            Action::LineEnd => self.pty_write(b"\x05"),
            Action::ClearLine => self.pty_write(b"\x15"),
            Action::KillToEnd => self.pty_write(b"\x0b"),
            Action::CopyText(text) => self.copy_text(text, "Copied"),
            Action::OpenLink(url) => open_url(url),
            Action::OpenPath {
                path,
                line,
                col,
                reveal,
            } => self.open_path(path, *line, *col, *reveal),
            _ => return false,
        }
        self.window.request_redraw();
        true
    }
}

fn open_url(url: &str) {
    // Only http(s): defence in depth against file:// or custom-scheme links
    // injected through terminal output.
    if should_open_url(url) {
        let _ = links::launch("open", &[url.to_string()]);
    }
}

pub(crate) enum LinkTarget {
    Url {
        url: String,
        spans: Vec<(usize, usize, usize)>,
    },
    Path {
        resolved: PathBuf,
        is_dir: bool,
        line: Option<u32>,
        col: Option<u32>,
        text: String,
        spans: Vec<(usize, usize, usize)>,
    },
}

fn picker_rows<T>(picker: &picker::Picker<T>) -> Vec<RowView<'_>> {
    picker
        .visible()
        .into_iter()
        .map(|row| RowView {
            label: row.label,
            detail: row.detail,
            matches: row.matches,
            selected: row.selected,
            enabled: row.enabled,
            separator_before: row.separator_before,
        })
        .collect()
}

fn draw_confirm_paste(
    overlay: &mut Overlay,
    metrics: &Metrics,
    pasted: &paste::Paste,
) -> layout::Rect {
    let cols = ((metrics.width / metrics.cell_w) as usize)
        .saturating_sub(8)
        .clamp(20, 80);
    let mut lines = vec![pasted.summary()];
    for line in pasted.text.lines().take(4) {
        lines.push(format!("  {}", ui::fit_text(line, cols.saturating_sub(2))));
    }
    if pasted.lines > 4 {
        lines.push(format!("  … {} more lines", pasted.lines - 4));
    }
    lines.push("Enter to paste · Esc to cancel".to_string());
    let pad = 8.0;
    let width = (cols as f32 * metrics.cell_w + 2.0 * pad).min(metrics.width - 8.0);
    let text_cols = ((width - 2.0 * pad) / metrics.cell_w).max(0.0) as usize;
    let height = lines.len() as f32 * metrics.cell_h + 2.0 * pad;
    let rect = ui::clamp_into(
        layout::Rect::new(
            (metrics.width - width) / 2.0,
            (metrics.height - height) / 3.0,
            width,
            height,
        ),
        metrics.width,
        metrics.height,
        4.0,
    );
    overlay.panel(rect);
    let last = lines.len() - 1;
    for (i, line) in lines.into_iter().enumerate() {
        let color = if i == 0 {
            ui::TEXT
        } else if i == last {
            ui::TEXT_DIM
        } else {
            ui::ACCENT
        };
        overlay.text(
            rect.x + pad,
            rect.y + pad + i as f32 * metrics.cell_h,
            ui::fit_text(&line, text_cols),
            color,
        );
    }
    rect
}

impl App {
    pub(crate) fn apply_window_options(&mut self) {
        for tw in self.windows.values_mut() {
            tw.opts = WindowOptions::from_preferences(&self.preferences);
            tw.window.request_redraw();
        }
    }

    fn save_preferences(&mut self) {
        if let Err(error) = self.preferences.save() {
            eprintln!("term: cannot save preferences: {error}");
        }
        self.apply_window_options();
    }

    pub(crate) fn run_action(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        action: Action,
    ) {
        let toast = |app: &mut App, kind: picker::ToastKind, text: &str| {
            if let Some(tw) = app.windows.get_mut(&window_id) {
                tw.toast(kind, text);
            }
        };
        match action {
            Action::NewTab => self.open_tab(event_loop),
            Action::ReopenTab => match self.closed_tabs.pop_back() {
                Some(saved) => {
                    let _ = self.open_tab_with_saved(event_loop, Some(&saved), None);
                }
                None => toast(self, picker::ToastKind::Info, "No closed tab to reopen"),
            },
            Action::ClosePane => {
                self.close_pane_or_window(window_id, event_loop);
                if let Some(tw) = self.windows.get(&window_id) {
                    tw.sync_title();
                    tw.window.request_redraw();
                }
            }
            Action::PrevTab => {
                #[cfg(target_os = "macos")]
                if let Some(tw) = self.windows.get(&window_id)
                    && let Some(ns_view) = ns_view_ptr(&tw.window)
                {
                    platform::select_prev_tab(ns_view);
                }
            }
            Action::NextTab => {
                #[cfg(target_os = "macos")]
                if let Some(tw) = self.windows.get(&window_id)
                    && let Some(ns_view) = ns_view_ptr(&tw.window)
                {
                    platform::select_next_tab(ns_view);
                }
            }
            Action::SelectTab(_n) => {
                #[cfg(target_os = "macos")]
                if let Some(tw) = self.windows.get(&window_id)
                    && let Some(ns_view) = ns_view_ptr(&tw.window)
                {
                    platform::select_tab_at_index(ns_view, _n as usize);
                }
            }
            Action::SplitRight => {
                self.add_split(window_id, SplitDir::Vertical);
                if let Some(tw) = self.windows.get(&window_id) {
                    tw.window.request_redraw();
                }
            }
            Action::SplitDown => {
                self.add_split(window_id, SplitDir::Horizontal);
                if let Some(tw) = self.windows.get(&window_id) {
                    tw.window.request_redraw();
                }
            }
            Action::ZoomIn => self.set_font_size(self.preferences.font_size + 1.),
            Action::ZoomOut => self.set_font_size(self.preferences.font_size - 1.),
            Action::ResetZoom => self.set_font_size(FONT_SIZE_PT),
            Action::OpacityUp | Action::OpacityDown => {
                let mut background = self.background;
                let step: i16 = if action == Action::OpacityUp { 16 } else { -16 };
                background.alpha = (i16::from(background.alpha) + step).clamp(48, 255) as u8;
                self.apply_background_appearance(background);
                let percent = u32::from(background.alpha) * 100 / 255;
                toast(
                    self,
                    picker::ToastKind::Info,
                    &format!("Opacity {percent}%"),
                );
            }
            Action::ToggleDimInactive => {
                self.preferences.dim_inactive = !self.preferences.dim_inactive;
                self.save_preferences();
                let on = self.preferences.dim_inactive;
                toast(
                    self,
                    picker::ToastKind::Info,
                    if on {
                        "Dimming inactive panes"
                    } else {
                        "Inactive panes not dimmed"
                    },
                );
            }
            Action::ToggleCopyOnSelect => {
                self.preferences.copy_on_select = !self.preferences.copy_on_select;
                self.save_preferences();
                let on = self.preferences.copy_on_select;
                toast(
                    self,
                    picker::ToastKind::Info,
                    if on {
                        "Copy on select: on"
                    } else {
                        "Copy on select: off"
                    },
                );
            }
            Action::ToggleNotifications => {
                self.preferences.notifications = !self.preferences.notifications;
                self.save_preferences();
                let on = self.preferences.notifications;
                toast(
                    self,
                    picker::ToastKind::Info,
                    if on {
                        "Notifications: on"
                    } else {
                        "Notifications: off"
                    },
                );
            }
            Action::CommandPalette => {
                let keymap = &self.keymap;
                if let Some(tw) = self.windows.get_mut(&window_id) {
                    tw.open_palette(keymap);
                }
            }
            other => {
                if let Some(tw) = self.windows.get_mut(&window_id) {
                    tw.perform(&other);
                }
            }
        }
    }

    pub(crate) fn handle_terminal_events(
        &mut self,
        window_id: WindowId,
        pane_id: u64,
        events: Vec<TerminalEvent>,
    ) {
        let prefs = self.preferences.clone();
        let window_focused = self.focused_window == Some(window_id);
        let Some(tw) = self.windows.get_mut(&window_id) else {
            return;
        };
        let is_active = tw.panes.get(tw.active_pane).map(|p| p.id) == Some(pane_id);
        let policy = notify::Policy {
            enabled: prefs.notifications,
            after: Duration::from_secs(prefs.notify_after_secs),
        };
        // Only the newest clipboard write of a batch can matter.
        let last_write = events
            .iter()
            .rposition(|event| matches!(event, TerminalEvent::ClipboardWrite(_)));
        for (position, event) in events.into_iter().enumerate() {
            match event {
                TerminalEvent::ClipboardWrite(_) if Some(position) != last_write => {}
                TerminalEvent::Bell => {
                    if prefs.visual_bell {
                        tw.bell_flash_until = Some(Instant::now() + Duration::from_millis(140));
                    }
                    if !window_focused {
                        tw.window
                            .request_user_attention(Some(UserAttentionType::Informational));
                    }
                }
                TerminalEvent::Notify { title, body } => {
                    let note = notify::Notification::new(
                        if title.is_empty() { "Terminal" } else { &title },
                        &body,
                    );
                    if window_focused {
                        tw.toast(
                            picker::ToastKind::Info,
                            if body.is_empty() {
                                note.title.clone()
                            } else {
                                format!("{}: {}", note.title, note.body)
                            },
                        );
                    } else if prefs.notifications
                        && let Some(index) = tw.pane_index(pane_id)
                        && tw.panes[index].notify_limit.allow(Instant::now())
                    {
                        notify::send(&note);
                    }
                }
                TerminalEvent::ClipboardWrite(text) => {
                    if prefs.clipboard_write {
                        self.program_clipboard.send(text);
                        tw.toast(
                            picker::ToastKind::Info,
                            "A program copied text to the clipboard",
                        );
                    } else {
                        tw.toast(
                            picker::ToastKind::Warning,
                            "Blocked a program's clipboard write",
                        );
                    }
                }
                TerminalEvent::ClipboardTooLarge => tw.toast(
                    picker::ToastKind::Warning,
                    "Ignored an oversized clipboard write",
                ),
                TerminalEvent::CommandFinished {
                    command,
                    exit_code,
                    duration,
                } => {
                    if window_focused && is_active {
                        continue;
                    }
                    let Some(note) =
                        notify::command_finished(policy, &command, exit_code, Some(duration))
                    else {
                        continue;
                    };
                    if window_focused {
                        let kind = if matches!(exit_code, Some(code) if code != 0) {
                            picker::ToastKind::Error
                        } else {
                            picker::ToastKind::Success
                        };
                        tw.toast(kind, format!("{}: {}", note.title, note.body));
                    } else {
                        notify::send(&note);
                    }
                }
            }
        }
        tw.window.request_redraw();
    }
}

/// Create a file only this user can read: terminal output may hold secrets.
fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(text.as_bytes())
}
