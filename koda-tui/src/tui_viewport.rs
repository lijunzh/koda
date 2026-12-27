//! Fullscreen viewport drawing and terminal lifecycle.
//!
//! Three-panel layout: History (scrollable) + Input + Status bar + Menu.
//! The history panel renders from the `ScrollBuffer` render cache.
//!
//! See #472 for the fullscreen migration RFC.

use crate::scroll_buffer::ScrollBuffer;
use crate::tui_types::{MenuContent, PromptMode, Term, TuiState};
use crate::widgets::status_bar::McpStatusBarInfo;
use crate::widgets::status_bar::StatusBar;

use crate::composer::textarea::TextArea;
use anyhow::Result;
use koda_client::protocol::item::UserInputOption;
use koda_client::protocol::state::TrustMode;
use ratatui::{
    Terminal, TerminalOptions, Viewport,
    backend::CrosstermBackend,
    layout::{Constraint, Layout},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState, Wrap},
};

// ── Three-panel viewport drawing ────────────────────────────

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_viewport(
    frame: &mut ratatui::Frame,
    textarea: &TextArea,
    model: &str,
    mode: TrustMode,
    // Whether the host has a sandbox, from `state/read`.
    sandbox_available: bool,
    context_left: u32,
    state: TuiState,
    prompt_mode: &PromptMode,
    elapsed_secs: u64,
    menu: &MenuContent,
    scroll_buffer: &ScrollBuffer,
    selection: Option<&crate::mouse_select::Selection>,
    mcp_info: Option<McpStatusBarInfo>,
    project_root: &std::path::Path,
    // #1210: pre-built rows for the live bg-activity overlay rendered
    // above the status bar. Slice is already truncated to MAX_VISIBLE;
    // `child_activity_total` is the un-truncated count, used for the
    // "+ N more" overflow hint.
    child_activity_rows: &[crate::widgets::child_activity_overlay::ActivityRow],
    child_activity_total: usize,
    // What stops the rows shown, for the overlay's hint row.
    child_activity_hint: &str,
    // In a side conversation (`/side`) or a sub-agent's thread: what the
    // empty prompt says, with how to go back.
    side: Option<String>,
    // The working area while a turn runs: its status line, then the plan
    // (`widgets::working_area`). Empty at idle.
    working: &[Line<'static>],
) -> ratatui::layout::Rect {
    let area = frame.area();

    // Compute wrapped input height. composer::textarea owns its own wrapping;
    // ask it directly for the desired height at the available width. (Used to
    // be `crate::wrap_input::wrapped_height` against ratatui-textarea content;
    // that helper module became redundant once we ported codex's textarea and
    // was deleted in PR 2 of #1178.)
    let prompt_width_estimate = 4u16; // rough estimate for prompt chars
    let avail_input_width = area.width.saturating_sub(prompt_width_estimate);
    let input_height = textarea
        .desired_height(avail_input_width)
        .clamp(1, most_input_rows(area.height));

    // A question with choices takes the input box's place, as in Claude Code:
    // its last row is where another answer is typed.
    let question = match menu {
        MenuContent::Question(question) => Some(question),
        _ => None,
    };
    let box_rows = if question.is_some() { 0 } else { 1 };

    // Bg-activity overlay height (#1210): 0 when no live work, so the chrome
    // reflows automatically as fan-out agents come and go.
    let mut child_activity_height =
        crate::widgets::child_activity_overlay::ChildActivityOverlay::height_for(
            child_activity_total,
        );

    // Layout: History | TopSep | Input | BotSep | Status | Menu
    //
    // The bottom separator (#1194/#1195) mirrors the top one as a plain
    // horizontal rule — codex creates the same visual grouping with a
    // subtle background tint on the composer rect; we don't tint the
    // background, so a symmetric rule is what closes the visual region
    // around the prompt and gives it breathing room from the footer.
    //
    // Round 4 (#1194/#1195): the `? for shortcuts` hint moved to the
    // banner (shown on every thread start). The footer is now just
    // the status bar — saves 1 row of persistent chrome.
    // The working area sits right above the prompt, where Claude Code draws
    // its status line and task list. Never more than half the screen.
    let mut working_height = (working.len() as u16).min(area.height / 2);
    let menu_height = match question {
        Some(question) => {
            // It comes before all but a line of the conversation and the rule
            // above it: the working area and then the activity get what is left.
            let room = area.height.saturating_sub(2);
            let height = question.height(area.width, room);
            working_height = working_height.min(room - height);
            if child_activity_height > room - height - working_height {
                child_activity_height = 0;
            }
            height
        }
        None => menu_height(menu, area),
    };
    let [
        history_area,
        working_rows,
        top_sep_row,
        input_rows,
        bot_sep_row,
        child_activity_row,
        status_row,
        menu_area,
    ] = Layout::vertical([
        Constraint::Min(1),                          // history: fill remaining space
        Constraint::Length(working_height),          // working area (0 at idle)
        Constraint::Length(1),                       // top separator (─────)
        Constraint::Length(input_height * box_rows), // input textarea
        Constraint::Length(box_rows),                // bottom separator (─────)
        Constraint::Length(child_activity_height), // #1210 live bg-activity overlay (0 when empty)
        Constraint::Length(box_rows),              // status bar
        Constraint::Length(menu_height),           // dropdown menu (0 when inactive)
    ])
    .areas(area);

    // ── History panel (scrollable) ──────────────────────
    render_history(frame, scroll_buffer, history_area, selection, project_root);

    // ── Working area (while a turn runs) ─────────────────
    if working_height > 0 {
        frame.render_widget(Paragraph::new(working.to_vec()), working_rows);
    }

    // ── Top separator: plain full-width rule (#1194/#1195 cleanup) ────────────────
    // The bear emoji was dropped along with the bottom-spacer addition
    // — symmetry > signature here. If we want branding back we'd add
    // it as a banner-line element, not a viewport-chrome element.
    let separator_style = Style::default().fg(Color::Rgb(124, 111, 100));

    // ── Input textarea ──────────────────────────────────
    let (above, below) = match question {
        Some(question) => {
            question.draw(frame, menu_area);
            (0, 0)
        }
        None => render_input(
            frame,
            textarea,
            prompt_mode,
            (state, mode),
            side.as_deref(),
            input_rows,
        ),
    };
    let top_separator = Line::styled(rule('\u{2191}', above, top_sep_row.width), separator_style);
    frame.render_widget(top_separator, top_sep_row);

    // ── Bottom separator (#1194/#1195) ────────────────────────────
    // Plain horizontal rule mirroring the top separator, drawn ALWAYS
    // (not state-dependent) so the visual frame around the prompt
    // stays stable regardless of composer state. Codex creates the
    // same visual grouping with a subtle background tint on the
    // composer rect; we don't tint, so a symmetric rule does the same
    // job (closes #1195 at the visual-structure level).
    //
    // Round 4 (#1194/#1195): the `? for shortcuts` hint that used to
    // live below this separator moved to the welcome banner. The full
    // keybinding cheat-sheet still lives in the `?`-toggled
    // `MenuContent::ShortcutsOverlay` (`widgets::shortcuts_overlay`).
    let bot_separator = Line::styled(rule('\u{2193}', below, bot_sep_row.width), separator_style);
    frame.render_widget(bot_separator, bot_sep_row);

    // ── Bg-activity overlay (#1210, hidden when no live work) ───────────
    // Lives between the bottom separator and the status bar so the
    // user's eye finds it on the same vertical sweep used to read
    // "⏳" composer state → status. Codex stays silent here; field
    // study (#1210) showed claude_code/gemini-cli surface the
    // equivalent in the same band, and that's where users expect
    // it.
    if child_activity_height > 0 {
        frame.render_widget(
            crate::widgets::child_activity_overlay::ChildActivityOverlay::new(
                child_activity_rows,
                child_activity_total,
                child_activity_hint,
            ),
            child_activity_row,
        );
    }

    // ── Status bar ────────────────────────────────────────────────
    let sb = build_status_bar(
        textarea,
        (model, mode, sandbox_available),
        context_left,
        elapsed_secs,
        scroll_buffer,
        mcp_info,
    );
    frame.render_widget(sb, status_row);

    // ── Menu overlay (below status bar) ───────────────
    render_menu(frame, menu, menu_area);

    history_area
}

/// The most rows the input box takes of a screen `height` rows high: with the
/// rules and the status bar it stays in the lower half, as in Claude Code's
/// fullscreen view (15 rows of 40). A longer message scrolls.
fn most_input_rows(height: u16) -> u16 {
    (height / 2).saturating_sub(5).max(3)
}

/// The rule above or below the input box, which says how many lines of the
/// message are out of sight there, as Claude Code's does.
fn rule(arrow: char, hidden: usize, width: u16) -> String {
    let start = match hidden {
        0 => String::new(),
        _ => format!("\u{2500}\u{2500}\u{2500} {arrow} {hidden} more "),
    };
    let rest = usize::from(width).saturating_sub(start.chars().count());
    start + &"\u{2500}".repeat(rest)
}

/// The height of the active menu, in rows (0 when there is none).
fn menu_height(menu: &MenuContent, area: ratatui::layout::Rect) -> u16 {
    match menu {
        // A question's height is `QuestionMenu::height`.
        MenuContent::None | MenuContent::Question(_) => 0u16,
        MenuContent::Approval { .. } => {
            let most = area.height.saturating_sub(AROUND_APPROVAL);
            let rows = approval_rows(menu, area.width, most);
            u16::try_from(wrapped_height(&rows, area.width)).unwrap_or(u16::MAX)
        }
        MenuContent::LoopCap { .. } => 2,
        MenuContent::AskUser {
            question,
            options,
            form,
            ..
        } => ask_user_menu_height(
            question,
            options,
            ask_user_suffix(form.as_deref()),
            area.width,
            area.height,
        ),
        MenuContent::WizardTrail(trail) => (trail.len() as u16) + 1,
        MenuContent::Slash(dd) => dd.visible_count() as u16 + 1,
        MenuContent::Model(dd) => dd.visible_count() as u16 + 1,
        MenuContent::Provider(dd) => dd.visible_count() as u16 + 1,
        MenuContent::ProviderModels(dd, _) => dd.visible_count() as u16 + 1,
        MenuContent::Key(dd) => dd.visible_count() as u16 + 1,
        MenuContent::Feedback { dropdown, .. } => dropdown.visible_count() as u16 + 1,
        MenuContent::PlanImplement(dd) => dd.visible_count() as u16 + 1,
        MenuContent::ArchiveConfirm(dd) => dd.visible_count() as u16 + 1,
        MenuContent::Rewind(dd) => dd.visible_count() as u16 + 1,
        MenuContent::Thread(picker) => picker.dropdown.visible_count() as u16 + 1,
        MenuContent::File { dropdown: dd, .. } => dd.visible_count() as u16 + 1,
        MenuContent::HistorySearch { matches, .. } => {
            // 1 header + up to 6 match rows
            (matches.len().min(6) as u16) + 1
        }
        MenuContent::ShortcutsOverlay => {
            crate::widgets::shortcuts_overlay::overlay_height(area.width)
        }
    }
}

/// The prompt and the input textarea in the input rows: the prompt's glyph or
/// the wizard's label, then the text, or the hint when it is empty, and the
/// cursor at the caret. How many of the text's lines are out of sight above and
/// below.
fn render_input(
    frame: &mut ratatui::Frame,
    textarea: &TextArea,
    prompt_mode: &PromptMode,
    (state, mode): (TuiState, TrustMode),
    side: Option<&str>,
    input_rows: ratatui::layout::Rect,
) -> (usize, usize) {
    let area = frame.area();
    let (prompt_text, color) = match prompt_mode {
        PromptMode::WizardInput { label, .. } => (format!("{label}: "), Color::Cyan),
        PromptMode::Chat => {
            // **#1232 §8a**: keep prompt indicator colors in lock-step
            // with the status-bar mode badge so users see the SAME
            // color for the SAME mode in both surfaces.
            // Plan was DarkGray here, which actively HID the indicator
            // (DarkGray on the default dark terminal background blends
            // into nothing); now Cyan so users can see they're in a
            // read-only mode. Auto stays Green to match the bar's
            // green-background badge.
            let (icon, c) = match (state, mode) {
                (TuiState::Inferring, _) => ("\u{23f3}", Color::DarkGray),
                (_, TrustMode::Plan) => ("\u{1f4cb}", Color::Cyan),
                (_, TrustMode::Auto) => ("\u{26a1}", Color::Green),
            };
            (format!("{icon}> "), c)
        }
    };
    let max_prompt = match prompt_mode {
        PromptMode::WizardInput { .. } => 60,
        PromptMode::Chat => 30,
    };
    let prompt_width: u16 =
        (prompt_text.chars().count().min(max_prompt) as u16).min(area.width.saturating_sub(4));
    let [prompt_area, text_area] =
        Layout::horizontal([Constraint::Length(prompt_width), Constraint::Fill(1)])
            .areas(input_rows);

    frame.render_widget(
        Paragraph::new(prompt_text).style(Style::default().fg(color)),
        prompt_area,
    );

    // Render input via composer::textarea's Widget impl. The textarea owns
    // its wrapping; the rendering layer owns the *terminal* cursor —
    // ratatui's `Frame::set_cursor_position` parks the native hardware
    // cursor at the input caret after we render. Without this call the
    // cursor is hidden (ratatui's default), CJK/IME preedit composes at
    // the screen origin instead of the caret, and screen readers/
    // magnifiers can't track the input position. The empty-state hint
    // ("Type a message...") is rendered separately because codex's
    // textarea has no equivalent of ratatui-textarea's
    // `set_placeholder_text`.
    if textarea.is_empty() {
        // A wizard asks for a value (a key, an address), not a message.
        let hint = match prompt_mode {
            PromptMode::WizardInput { .. } => "Paste or type it, then Enter (Esc cancels)",
            PromptMode::Chat => side.unwrap_or("Type a message..."),
        };
        let placeholder = Paragraph::new(hint).style(Style::default().fg(Color::DarkGray));
        frame.render_widget(placeholder, text_area);
        // Still position the cursor so the caret sits on the placeholder.
    }
    // PR 6 of #1178: when the active wizard asked for masked input (API
    // key entry today; future password / token flows tomorrow), use
    // `render_ref_masked` so glyphs display as `*`. The buffer underneath
    // is unchanged — read-back via `textarea.text()` still yields the
    // cleartext secret for the wizard handler to persist.
    // The box scrolls so that the cursor shows.
    let mut state = textarea.view.get();
    if let PromptMode::WizardInput { mask: true, .. } = prompt_mode {
        textarea.render_ref_masked(
            text_area,
            frame.buffer_mut(),
            &mut state,
            '*',
            Style::default(),
        );
    } else {
        frame.render_stateful_widget(textarea, text_area, &mut state);
    }

    textarea.view.set(state);

    // Park the hardware cursor at the input caret (#1220). ratatui hides
    // the cursor by default; calling `set_cursor_position` shows it at
    // (x, y). Mirrors codex's pattern in `tui/src/app.rs`. Cursor *style*
    // (vim block vs. bar) is intentionally out of scope for this PR —
    // it needs crossterm `SetCursorStyle` plumbing we don't yet have.
    if let Some((x, y)) = textarea.cursor_pos_with_state(text_area, state) {
        frame.set_cursor_position((x, y));
    }
    let above = usize::from(state.scroll());
    let lines = usize::from(textarea.desired_height(text_area.width));
    (
        above,
        lines.saturating_sub(above + usize::from(text_area.height)),
    )
}

/// The status bar: model, trust mode, context left, and the segments that
/// show only when they have something to say.
fn build_status_bar<'a>(
    textarea: &TextArea,
    (model, mode, sandbox_available): (&'a str, TrustMode, bool),
    context_left: u32,
    elapsed_secs: u64,
    scroll_buffer: &ScrollBuffer,
    mcp_info: Option<McpStatusBarInfo>,
) -> StatusBar<'a> {
    // Status bar (#1194/#1195 follow-up): cwd dropped — banner already
    // shows it; static info doesn't earn its keep in the persistent
    // footer. `project_root` is still threaded through `draw_viewport`
    // because `render_history` uses it to resolve hyperlink paths.
    let mut sb = StatusBar::new(model, crate::mode::label(mode), context_left)
        // #860 visibility companion: surface the host's sandbox state
        // next to the trust badge so users on unsandboxed systems can see
        // at a glance why every change asks there.
        .with_sandbox_status(Some(sandbox_available));
    if elapsed_secs > 0 {
        sb = sb.with_elapsed(elapsed_secs);
    }
    // Show scroll position indicator when not at bottom
    if !scroll_buffer.is_sticky() {
        sb = sb.with_scroll_info(scroll_buffer.offset(), scroll_buffer.len());
    }
    if let Some(mcp) = mcp_info {
        sb = sb.with_mcp_info(mcp);
    }
    // Vim-mode pill (PR 3 of #1178). The textarea returns `None` when
    // vim editing is disabled, which makes `with_vim_label` a no-op —
    // non-vim users never see the segment.
    sb = sb.with_vim_label(textarea.vim_mode_label());
    sb
}

/// Render the history panel from the scroll buffer.
///
/// Passes **all** buffer lines to `Paragraph::wrap().scroll()` so ratatui
/// handles visual-line math for wrapped content. Scroll offset is in
/// visual lines (not logical lines), ensuring consistent behavior
/// regardless of line wrapping.
fn render_history(
    frame: &mut ratatui::Frame,
    buffer: &ScrollBuffer,
    area: ratatui::layout::Rect,
    selection: Option<&crate::mouse_select::Selection>,
    project_root: &std::path::Path,
) {
    let height = area.height as usize;
    let width = area.width as usize;

    // Collect all lines and let Paragraph handle wrapping + scrolling
    let mut lines: Vec<Line<'_>> = buffer.all_lines().cloned().collect();
    // Focus mode (F4): the focused item's first line is drawn reversed.
    if let Some(first) = buffer.focused_flags().position(|focused| focused)
        && let Some(line) = lines.get_mut(first)
    {
        for span in &mut line.spans {
            span.style = span.style.add_modifier(Modifier::REVERSED);
        }
    }
    let scroll_pos = buffer.paragraph_scroll(height, width);

    // The last column is the scroll bar's.
    let text_area = ratatui::layout::Rect {
        width: (crate::scroll_buffer::text_width(width) as u16).min(area.width),
        ..area
    };
    let selected = selection.map(|selection| {
        let gutters: Vec<u16> = buffer.gutter_widths().collect();
        crate::mouse_select::selected_rows(&lines, &gutters, text_area.width.into(), selection)
    });
    let paragraph = Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .scroll(scroll_pos);
    frame.render_widget(paragraph, text_area);
    if let Some(selected) = &selected {
        crate::mouse_select::highlight(frame.buffer_mut(), text_area, scroll_pos.0, selected);
    }

    // Post-render: turn cyan+underlined PATH cells into clickable OSC 8
    // hyperlinks. Pure cell-symbol mutation — zero impact on layout.
    // See `crate::hyperlink` for the why.
    // Not on a row that is being selected: a link is one cell to the terminal,
    // and part of it can't be marked.
    for y in 0..area.height {
        let is_selected = |rows: &Vec<crate::mouse_select::SelectedRow>| {
            rows.iter()
                .any(|row| row.row == scroll_pos.0.saturating_add(y))
        };
        if !selected.as_ref().is_some_and(is_selected) {
            let row = ratatui::layout::Rect::new(area.x, area.y + y, area.width, 1);
            crate::hyperlink::link_paths_in_buffer(frame.buffer_mut(), row, project_root);
        }
    }

    // Scrollbar — uses visual line counts for accurate thumb position
    let total_visual = buffer.total_visual_lines(width);
    if total_visual > height {
        let scrollable = total_visual.saturating_sub(height);
        let position = scrollable.saturating_sub(buffer.offset());
        let mut scrollbar_state = ScrollbarState::new(scrollable).position(position);
        frame.render_stateful_widget(
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .begin_symbol(None)
                .end_symbol(None)
                .track_symbol(Some("\u{2502}"))
                .thumb_symbol("\u{2588}"),
            area,
            &mut scrollbar_state,
        );
    }
}

/// Render the active menu content into the menu area.
fn render_menu(frame: &mut ratatui::Frame, menu: &MenuContent, menu_area: ratatui::layout::Rect) {
    match menu {
        MenuContent::Slash(dd) => draw_lines(
            frame,
            crate::composer::slash_popup::build_menu_lines(dd),
            menu_area,
        ),
        MenuContent::Model(dd) => draw_lines(
            frame,
            crate::widgets::dropdown::build_dropdown_lines(dd),
            menu_area,
        ),
        MenuContent::Provider(dd) => draw_lines(
            frame,
            crate::widgets::dropdown::build_dropdown_lines(dd),
            menu_area,
        ),
        MenuContent::ProviderModels(dd, _) => draw_lines(
            frame,
            crate::widgets::dropdown::build_dropdown_lines(dd),
            menu_area,
        ),
        MenuContent::Key(dd) => draw_lines(
            frame,
            crate::widgets::dropdown::build_dropdown_lines(dd),
            menu_area,
        ),
        MenuContent::Feedback { dropdown, .. } => draw_lines(
            frame,
            crate::widgets::dropdown::build_dropdown_lines(dropdown),
            menu_area,
        ),
        MenuContent::PlanImplement(dd) => draw_lines(
            frame,
            crate::widgets::dropdown::build_dropdown_lines(dd),
            menu_area,
        ),
        MenuContent::ArchiveConfirm(dd) => draw_lines(
            frame,
            crate::widgets::dropdown::build_dropdown_lines(dd),
            menu_area,
        ),
        MenuContent::Rewind(dd) => draw_lines(
            frame,
            crate::widgets::dropdown::build_dropdown_lines(dd),
            menu_area,
        ),
        MenuContent::Thread(picker) => draw_lines(
            frame,
            crate::widgets::dropdown::build_dropdown_lines(&picker.dropdown),
            menu_area,
        ),
        MenuContent::File { dropdown: dd, .. } => draw_lines(
            frame,
            crate::widgets::dropdown::build_dropdown_lines(dd),
            menu_area,
        ),
        MenuContent::WizardTrail(trail) => {
            draw_lines(frame, wizard_trail_lines(trail), menu_area);
        }
        // Wrapped, so that nothing Koda read in the command is cut off.
        MenuContent::Approval { .. } => frame.render_widget(
            Paragraph::new(approval_rows(menu, menu_area.width, menu_area.height))
                .wrap(Wrap { trim: false }),
            menu_area,
        ),
        MenuContent::LoopCap { .. } => draw_lines(frame, loop_cap_lines(), menu_area),
        MenuContent::AskUser {
            question,
            options,
            form,
            ..
        } => {
            let suffix = ask_user_suffix(form.as_deref());
            let lines = ask_user_lines(question, ask_user_hint(options), suffix);
            // `Wrap { trim: false }` mirrors the height calculation in
            // `ask_user_menu_height` so what we draw matches what we
            // reserved space for. See #1024.
            frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), menu_area);
        }
        MenuContent::HistorySearch {
            query,
            matches,
            selected,
            ..
        } => draw_lines(
            frame,
            history_search_lines(query, matches, *selected, menu_area.width),
            menu_area,
        ),
        MenuContent::ShortcutsOverlay => draw_lines(
            frame,
            crate::widgets::shortcuts_overlay::build_overlay_lines(menu_area.width),
            menu_area,
        ),
        // Drawn with the typed answer, in the input box's place.
        MenuContent::None | MenuContent::Question(_) => {}
    }
}

/// Lines drawn into the menu area.
fn draw_lines(frame: &mut ratatui::Frame, lines: Vec<Line<'_>>, menu_area: ratatui::layout::Rect) {
    frame.render_widget(Paragraph::new(lines), menu_area);
}

/// What the wizard has been told so far, one row each, and how to go on.
fn wizard_trail_lines(trail: &[(String, String)]) -> Vec<Line<'static>> {
    let mut lines: Vec<Line> = trail
        .iter()
        .map(|(label, value)| {
            Line::from(vec![
                Span::styled(
                    format!("  {label}: "),
                    Style::default().fg(Color::Rgb(124, 111, 100)),
                ),
                Span::styled(
                    value.clone(),
                    Style::default().fg(Color::Rgb(198, 165, 106)),
                ),
            ])
        })
        .collect();
    lines.push(Line::from(Span::styled(
        "  enter to confirm \u{00b7} esc to cancel",
        Style::default().fg(Color::Rgb(124, 111, 100)),
    )));
    lines
}

/// How many rows `lines` take once wrapped to `width`.
fn wrapped_height(lines: &[Line<'_>], width: u16) -> usize {
    lines
        .iter()
        .map(|line| crate::wrap_util::visual_line_count(&line.to_string(), width.into()))
        .sum()
}

/// The rows the screen keeps around an approval: a line of the conversation,
/// the prompt box with its rules, and the status bar.
const AROUND_APPROVAL: u16 = 6;

/// An approval's rows: what is asked, what a lasting yes covers, the keys.
/// With more than fit in `most` rows the last ones before the keys go, and a
/// line says so: the keys always show, and the dangers stand first.
fn approval_rows(menu: &MenuContent, width: u16, most: u16) -> Vec<Line<'static>> {
    let MenuContent::Approval {
        tool_name,
        detail,
        about,
        allow_for_session,
        thread_label,
        session_commands,
        always,
        agent,
        background,
        ..
    } = menu
    else {
        return Vec::new();
    };
    let request = |short, most_danger| {
        let limits = (short, most_danger);
        approval_request_lines(tool_name, detail, about.as_ref(), agent.as_deref(), limits)
    };
    let mut lines = request(false, usize::MAX);
    let mut keys: Vec<Line<'static>> = session_commands
        .iter()
        .map(|command| {
            Line::from(vec![
                Span::styled("  [s] ", Style::default().fg(Color::Green)),
                Span::styled(format!("`{command}`"), Style::default().fg(Color::DarkGray)),
            ])
        })
        .collect();
    keys.push(approval_keys_line(
        about.as_ref(),
        *allow_for_session,
        thread_label.as_deref(),
        always.as_ref(),
        agent.is_some(),
        *background,
    ));
    let room = usize::from(most).saturating_sub(wrapped_height(&keys, width));
    if let Some(about) = about
        && wrapped_height(&lines, width) > room
    {
        // Each danger keeps its place: a long one is cut, and never left out.
        let first = lines.len() - about.rows(false, usize::MAX).len();
        let keep = first + 1 + about.dangers();
        let mut most_danger = 2_000;
        lines = request(true, most_danger);
        while lines.len() > keep && wrapped_height(&lines, width) + 1 > room {
            lines.pop();
        }
        while most_danger > 40 && wrapped_height(&lines, width) + 1 > room {
            most_danger = most_danger * 3 / 4;
            let kept = lines.len();
            lines = request(true, most_danger);
            lines.truncate(kept);
        }
        lines.push(Line::from(Span::styled(
            "  \u{2026} [c] shows the whole command",
            Style::default().fg(Color::Yellow),
        )));
    } else if about.is_none() && wrapped_height(&lines, width) > room {
        // A message to another thread, or a job's instructions: never cut
        // without a word.
        while lines.len() > 1 && wrapped_height(&lines, width) + 1 > room {
            lines.pop();
        }
        lines.push(Line::from(Span::styled(
            "  \u{2026} there is more: [c] shows all of it",
            Style::default().fg(Color::Yellow),
        )));
    }
    lines.extend(keys);
    lines
}

/// All that an approval without a command asks about, for the scrollback.
pub(crate) fn whole_detail(tool_name: &str, detail: &str) -> Vec<Line<'static>> {
    approval_request_lines(tool_name, detail, None, None, (false, usize::MAX))
}

/// The rows saying what is asked: what a command does, or the tool and what
/// it would do, with the agent asking on top when it is a sub-agent.
fn approval_request_lines(
    tool_name: &str,
    detail: &str,
    about: Option<&crate::approval_menu::AboutCommand>,
    agent: Option<&str>,
    (short, most_danger): (bool, usize),
) -> Vec<Line<'static>> {
    // A request to leave the sandbox gets the warning and the
    // model's reason on lines of their own, so neither is cut off
    // behind a long command.
    let outside = outside_sandbox_request(detail);
    let mut lines = match (about, outside) {
        (Some(about), _) => about.rows(short, most_danger),
        (None, Some((command, reason))) => vec![
            Line::from(vec![
                Span::styled("  ", Style::default()),
                Span::styled(
                    tool_name.to_string(),
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    "  \u{26a0} outside the sandbox  ",
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(command.to_string(), Style::default().fg(Color::DarkGray)),
            ]),
            Line::from(vec![
                Span::styled("  why: ", Style::default().fg(Color::Yellow)),
                Span::styled(reason.to_string(), Style::default().fg(Color::DarkGray)),
            ]),
        ],
        (None, None) => {
            // The rest under it: a scheduled job's instructions.
            let mut rest = detail.lines();
            let first = rest.next().unwrap_or_default();
            let gray = Style::default().fg(Color::DarkGray);
            let mut lines = vec![Line::from(vec![
                Span::styled("  ", Style::default()),
                Span::styled(
                    tool_name.to_string(),
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!("  {first}"), gray),
            ])];
            lines.extend(rest.map(|line| Line::from(Span::styled(format!("    {line}"), gray))));
            lines
        }
    };
    // A sub-agent's request says which agent asks, as Codex heads
    // one with its thread.
    if let Some(agent) = agent {
        lines.insert(
            0,
            Line::from(vec![
                Span::styled("  \u{1f916} ", Style::default()),
                Span::styled(
                    format!("{agent} asks"),
                    Style::default()
                        .fg(Color::Magenta)
                        .add_modifier(Modifier::BOLD),
                ),
            ]),
        );
    }
    lines
}

/// The keys an approval offers.
fn approval_keys_line(
    about: Option<&crate::approval_menu::AboutCommand>,
    allow_for_session: bool,
    thread_label: Option<&str>,
    always: Option<&koda_client::protocol::item::NetworkPolicyAmendment>,
    from_agent: bool,
    background: bool,
) -> Line<'static> {
    let mut keys = vec![
        Span::styled("  [y]", Style::default().fg(Color::Green)),
        Span::styled(
            format!(" {}  ", about.map_or("approve", |about| about.yes.as_str())),
            Style::default().fg(Color::DarkGray),
        ),
    ];
    if allow_for_session {
        keys.extend([
            Span::styled("[s]", Style::default().fg(Color::Green)),
            Span::styled(
                format!(" {}  ", thread_label.unwrap_or("this thread")),
                Style::default().fg(Color::DarkGray),
            ),
        ]);
    }
    if let Some(always) = always {
        keys.extend([
            Span::styled("[a]", Style::default().fg(Color::Green)),
            Span::styled(
                format!(" {} always  ", always.host),
                Style::default().fg(Color::DarkGray),
            ),
        ]);
    }
    if let Some(repository) = about.and_then(|about| about.repository.as_deref()) {
        let name = crate::approval_menu::folder_name(repository);
        keys.extend([
            Span::styled("[a]", Style::default().fg(Color::Green)),
            Span::styled(
                format!(" always in {name}  "),
                Style::default().fg(Color::DarkGray),
            ),
        ]);
    }
    keys.extend([
        Span::styled("[n]", Style::default().fg(Color::Red)),
        Span::styled(" reject  ", Style::default().fg(Color::DarkGray)),
    ]);
    if about.is_some_and(|about| !about.printed) {
        keys.extend([
            Span::styled("[c]", Style::default().fg(Color::Yellow)),
            Span::styled(" command  ", Style::default().fg(Color::DarkGray)),
        ]);
    }
    if !background {
        keys.extend([
            Span::styled("[f]", Style::default().fg(Color::Yellow)),
            Span::styled(" feedback  ", Style::default().fg(Color::DarkGray)),
        ]);
    }
    keys.extend([
        Span::styled("[esc]", Style::default().fg(Color::Rgb(124, 111, 100))),
        Span::styled(
            if from_agent { " reject" } else { " stop" },
            Style::default().fg(Color::DarkGray),
        ),
    ]);
    Line::from(keys)
}

/// The hard-cap question.
fn loop_cap_lines() -> Vec<Line<'static>> {
    vec![
        Line::from(vec![
            Span::styled("  \u{26a0} ", Style::default().fg(Color::Yellow)),
            Span::styled(
                "Hard cap reached. Continue?",
                Style::default().fg(Color::DarkGray),
            ),
        ]),
        Line::from(vec![
            Span::styled("  [y]", Style::default().fg(Color::Green)),
            Span::styled(" continue  ", Style::default().fg(Color::DarkGray)),
            Span::styled("[n]", Style::default().fg(Color::Red)),
            Span::styled(" stop", Style::default().fg(Color::DarkGray)),
        ]),
    ]
}

/// The question, and its choices or how to answer.
fn ask_user_lines(question: &str, hint: String, suffix: &'static str) -> Vec<Line<'static>> {
    vec![
        Line::from(vec![
            Span::styled("  \u{2753} ", Style::default().fg(Color::Cyan)),
            Span::styled(question.to_string(), Style::default().fg(Color::White)),
        ]),
        Line::from(vec![
            Span::raw("  "),
            Span::styled(hint, Style::default().fg(Color::DarkGray)),
            Span::styled(suffix, Style::default().fg(Color::Rgb(80, 80, 80))),
        ]),
    ]
}

/// The history search: its header, then the matches that fit.
fn history_search_lines<'a>(
    query: &'a str,
    matches: &[String],
    selected: usize,
    width: u16,
) -> Vec<Line<'a>> {
    let header = Line::from(vec![
        Span::styled(
            "  \u{1f50d} (reverse-i-search) ",
            Style::default().fg(Color::Cyan),
        ),
        Span::styled(query, Style::default().fg(Color::White)),
        if matches.is_empty() {
            Span::styled(": (no match)", Style::default().fg(Color::DarkGray))
        } else {
            Span::styled(
                "  \u{2191}\u{2193} navigate \u{00b7} Enter accept \u{00b7} Esc cancel",
                Style::default().fg(Color::DarkGray),
            )
        },
    ]);
    let mut lines = vec![header];
    for (i, m) in matches.iter().take(6).enumerate() {
        let snippet: String = m.chars().take(width.saturating_sub(4) as usize).collect();
        let style = if i == selected {
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Gray)
        };
        lines.push(Line::from(vec![
            Span::styled("  ", Style::default()),
            Span::styled(snippet, style),
        ]));
    }
    lines
}

// ── AskUser dynamic height (#1024) ─────────────────────

/// The line under an AskUser menu's question: how to answer, or an MCP
/// form's choices.
fn ask_user_hint(options: &[UserInputOption]) -> String {
    if options.is_empty() {
        return "Type your answer and press Enter".to_string();
    }
    let choices: Vec<String> = options
        .iter()
        .enumerate()
        .map(|(i, option)| format!("[{}] {}", i + 1, option.label))
        .collect();
    format!("Choices: {}", choices.join("  "))
}

/// Compute the dynamic height for an AskUser menu so the question (and
/// the hint with options) wraps instead of being truncated at the
/// screen edge. Capped at half the viewport so the menu can never
/// crowd out the history panel.
///
/// The rendered lines are:
/// - `"  ❓ " + question` (prefix is 5 visual cols: 2 spaces + wide
///   emoji + 1 space).
/// - `"  " + hint`, one or a line per choice, `"  · Esc to stop"` after the
///   last (prefix is 2 visual cols).
///
/// We compute the wrap count of each by reusing
/// [`crate::wrap_util::visual_line_count`] \u2014 the same word-wrap
/// algorithm ratatui's `Paragraph::wrap(Wrap { trim: false })` uses,
/// so the rendered height matches the reserved menu_area height
/// exactly.
///
/// Regression coverage for #1024.
/// Split an approval detail that asks to run outside the sandbox into the
/// command and the model's reason (the host's `describe_action`).
fn outside_sandbox_request(detail: &str) -> Option<(&str, &str)> {
    let rest = detail
        .strip_prefix(koda_client::protocol::item::OUTSIDE_SANDBOX_TAG)?
        .trim_start();
    // The first dash: a reason often has dashes of its own, a command rarely.
    Some(
        rest.split_once(" \u{2014} ")
            .unwrap_or((rest, "no reason given")),
    )
}

/// What Esc does in the question dialog: stop the turn, or answer an MCP
/// server's request.
fn ask_user_suffix(form: Option<&crate::elicitation_form::ElicitationForm>) -> &'static str {
    use koda_client::protocol::mcp::McpServerElicitationAction;
    match form.map(|form| form.on_esc()) {
        Some(McpServerElicitationAction::Decline) => "  \u{00b7} Esc to decline",
        Some(_) => "  \u{00b7} Esc to cancel",
        None => "  \u{00b7} Esc to stop",
    }
}

fn ask_user_menu_height(
    question: &str,
    options: &[UserInputOption],
    suffix: &'static str,
    viewport_width: u16,
    viewport_height: u16,
) -> u16 {
    // Cap at half the viewport (min 2) so the menu can't eat the
    // history panel on a tiny terminal or with a giant question.
    let cap = (viewport_height / 2).max(2);
    let lines = ask_user_lines(question, ask_user_hint(options), suffix);
    let total = u16::try_from(wrapped_height(&lines, viewport_width)).unwrap_or(u16::MAX);
    total.clamp(2, cap)
}

// ── Terminal lifecycle ─────────────────────

/// Custom mouse-capture enable command (#1267).
///
/// Replaces `crossterm::event::EnableMouseCapture`, which enables five
/// mouse-tracking modes including `?1003h` (any-event tracking — fires
/// on every pixel of motion). That's far more event volume than we
/// consume, and under heavy scroll/move flow the terminal→stdin read
/// buffer can fragment between the leading `\x1b` byte and the
/// `[<…M` body. When that happens crossterm's parser emits ESC alone
/// and then each printable char individually, leaking sequences like
/// `[<65;107;38M` into the textarea as literal text (#1267).
///
/// We only consume `MouseEventKind::{ScrollUp, ScrollDown, Down(Left),
/// Drag(Left), Up(Left)}` — all reported by `?1002h` (button-event
/// tracking). Pairing it with `?1006h` (SGR coordinates) handles wide
/// terminals correctly. This mirrors the mode set used by gemini-cli
/// (`packages/core/src/utils/terminal.ts::enableMouseEvents`).
struct EnableSelectiveMouseCapture;

impl crossterm::Command for EnableSelectiveMouseCapture {
    fn write_ansi(&self, f: &mut impl std::fmt::Write) -> std::fmt::Result {
        // ?1002h = button-event tracking (clicks + drags + scroll wheel)
        // ?1006h = SGR extended coordinates (terminals wider than 223 cols)
        f.write_str("\x1b[?1002h\x1b[?1006h")
    }
}

/// Inverse of [`EnableSelectiveMouseCapture`], emitted in reverse order so
/// the terminal returns to whatever state it was in before we touched it.
struct DisableSelectiveMouseCapture;

impl crossterm::Command for DisableSelectiveMouseCapture {
    fn write_ansi(&self, f: &mut impl std::fmt::Write) -> std::fmt::Result {
        f.write_str("\x1b[?1006l\x1b[?1002l")
    }
}

/// Initialize the terminal in fullscreen mode (alternate screen buffer).
///
/// No DSR queries, no cursor position tracking. The app owns every pixel.
///
/// Also installs a panic hook that restores the terminal before the panic
/// propagates — without it, a panic anywhere in the app (provider code, tool
/// dispatch, ratatui render, tokio task, JSON deserialization, …) leaves the
/// terminal in raw mode + alternate screen + mouse capture on, which makes
/// the user's shell unusable until they run `reset` or open a new session.
pub(crate) fn init_terminal() -> Result<Term> {
    crossterm::terminal::enable_raw_mode()?;
    crossterm::execute!(
        std::io::stdout(),
        crossterm::terminal::EnterAlternateScreen,
        crossterm::event::EnableBracketedPaste,
        EnableSelectiveMouseCapture,
        // Focus reports, so notifications go out only while the terminal
        // isn't focused, as in Codex.
        crossterm::event::EnableFocusChange,
    )?;
    crate::notifications::init();

    set_panic_hook();
    install_signal_handler();
    install_atexit_hook();

    let stdout = std::io::stdout();
    let backend = crate::tui_types::Screen::Stdout(CrosstermBackend::new(stdout));
    let terminal = Terminal::with_options(
        backend,
        TerminalOptions {
            viewport: Viewport::Fullscreen,
        },
    )?;

    Ok(terminal)
}

/// Disable raw mode + leave alternate screen + drop mouse/paste capture.
///
/// Writes directly to `stdout()` so it can run from anywhere — including
/// the panic hook, which has no access to the `Terminal` value.
pub(crate) fn restore_terminal_modes() {
    let _ = crossterm::execute!(
        std::io::stdout(),
        DisableSelectiveMouseCapture,
        crossterm::event::DisableBracketedPaste,
        crossterm::event::DisableFocusChange,
        crossterm::terminal::LeaveAlternateScreen,
    );
    let _ = crossterm::terminal::disable_raw_mode();
}

/// Restore the terminal: exit alternate screen, disable raw mode.
///
/// Convenience wrapper for the normal-shutdown path that already owns a
/// `Terminal`. Equivalent to [`restore_terminal_modes`].
pub(crate) fn restore_terminal(terminal: &mut Term) {
    if terminal.backend().is_stdout() {
        restore_terminal_modes();
    }
}

/// Install a panic hook that restores the terminal before the original hook
/// runs (so the panic message + backtrace still surface to the user, but on a
/// sane TTY rather than a corrupted one).
///
/// Pattern lifted from `codex-rs/tui/src/tui.rs`; see issue #1119 for the
/// comparative analysis.
fn set_panic_hook() {
    // Production callers always restore the real terminal and log the
    // panic. The inner helper takes both as parameters so the regression
    // test in #1124 can substitute spies without depending on a real TTY
    // or logging into the user's log database.
    install_panic_hook(restore_terminal_modes, crate::panic_log::record_panic);
}

/// Install a panic hook that calls `restore` (best-effort) and records the
/// panic with `log` before chaining to whatever hook was previously
/// installed. Extracted from [`set_panic_hook`] purely so the
/// chain-integrity contract can be asserted under `#[cfg(test)]` without
/// touching real terminal state or the real panic log.
fn install_panic_hook(restore: fn(), log: fn(&std::panic::PanicHookInfo<'_>)) {
    let original = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // Best-effort: ignore errors here, we're already failing.
        restore();
        // Log it, with version and backtrace, and store it before the
        // abort a release build does next (#1122). Without a subscriber
        // (headless tests, very early panics) this is a no-op.
        log(info);
        original(info);
    }));
}

/// Install signal handlers (SIGTERM, SIGINT, SIGHUP) that stop a host in
/// this process and restore the terminal before the process dies (#1176).
///
/// Without this, `kill <pid>` from another shell or closing the iTerm tab
/// while koda is running leaves the terminal in raw mode + alt-screen +
/// mouse-capture mode — the user has to `printf '\x1b[?1003l\x1b[?1006l'`
/// or restart the shell to recover native text-selection.
///
/// Why all three signals:
/// - `SIGTERM`: standard "please exit gracefully", e.g. `kill <pid>`.
/// - `SIGINT`: Ctrl-C while raw mode is OFF (in raw mode the terminal
///   delivers Ctrl-C as a key event, not a signal, so this only fires when
///   another process sends `kill -INT` externally — still worth handling).
/// - `SIGHUP`: terminal disconnect (closing the iTerm tab, SSH session
///   drop, parent shell exit).
///
/// Note: this co-exists fine with crossterm's own `SIGWINCH` handler
/// (resize events). `signal-hook` is explicitly designed to allow multiple
/// consumers per signal; we use a disjoint signal set anyway.
///
/// Failure modes are best-effort: if `signal-hook::iterator::Signals::new`
/// returns an error (rare — typically only on signal-restricted sandboxes),
/// we silently skip handler installation. The terminal will still be
/// restored on normal exit and panic, just not on signal-induced exit.
fn install_signal_handler() {
    install_signal_handler_with(restore_terminal_modes);
}

/// Inner helper that takes the restore callback as a parameter so unit
/// tests can substitute a spy without sending real signals or touching a
/// real TTY (mirroring the [`install_panic_hook`] testability pattern).
fn install_signal_handler_with(restore: fn()) {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    use signal_hook::iterator::Signals;

    let mut signals = match Signals::new([SIGTERM, SIGINT, SIGHUP]) {
        Ok(s) => s,
        Err(_) => {
            // Signal-restricted environment (some sandboxes, some CI). The
            // panic hook + atexit hook still cover most cleanup paths.
            return;
        }
    };

    std::thread::Builder::new()
        .name("koda-signal-cleanup".into())
        .spawn(move || {
            // Block until any of the registered signals arrives. The
            // iterator yields one signal per occurrence; we only need to
            // restore + exit once, so we take the first.
            if let Some(sig) = signals.forever().next() {
                // A host in this process stops its threads, and with them
                // the commands they run, which lead sessions of their own
                // and would outlive Koda. Before the terminal is put back:
                // the TUI still draws while they stop.
                crate::backend::stop_own_host();
                // Putting the terminal back writes to it, which blocks for
                // good when nothing reads it (a stalled SSH session, a hung
                // terminal, a test run killed before it stopped the TUI):
                // it is tried for a moment, not waited on.
                let (done, restored) = std::sync::mpsc::channel();
                let tried = std::thread::Builder::new()
                    .name("koda-signal-restore".into())
                    .spawn(move || {
                        restore();
                        let _ = done.send(());
                    })
                    .is_ok();
                let restored = tried && restored.recv_timeout(RESTORE_WAIT).is_ok();
                // A `koda --oss` server is left before the exit below, which
                // runs no destructors (it would otherwise keep running).
                if let Some(hooks) = crate::signal_hooks() {
                    (hooks.exit)();
                }
                if !restored {
                    leave_a_stuck_terminal(128 + sig);
                }
                // Exit with the conventional 128 + signal number so that
                // shell scripts can detect signal-induced termination.
                // We deliberately do NOT re-raise the signal with default
                // disposition: that requires re-arming and avoids a race
                // where the process exits via two different paths
                // simultaneously (the signal default and our exit). The
                // 128+sig convention is what bash uses for `$?` after
                // signal death and is unambiguous to scripts.
                std::process::exit(128 + sig);
            }
        })
        .ok();
    if let Some(hooks) = crate::signal_hooks() {
        (hooks.taken)();
    }
}

/// How long a signal waits for the terminal to be put back before koda
/// leaves without it.
const RESTORE_WAIT: std::time::Duration = std::time::Duration::from_millis(500);

/// Leave with `code` when the terminal takes no output. `_exit` skips the
/// at-exit restore and the flush of stdout, which would block on it as the
/// restore did; the half-drawn screen still queued for it is dropped. The
/// terminal's blocking is left alone: the shell that started koda shares it.
fn leave_a_stuck_terminal(code: i32) -> ! {
    // SAFETY: `tcflush` on the standard descriptors only discards queued
    // output (an error, when one isn't a terminal, is ignored); `_exit` ends
    // the process.
    unsafe {
        for fd in [libc::STDIN_FILENO, libc::STDOUT_FILENO, libc::STDERR_FILENO] {
            libc::tcflush(fd, libc::TCOFLUSH);
        }
        libc::_exit(code)
    }
}

/// Register an `atexit` hook as defense-in-depth: any `std::process::exit`
/// call (including library-internal ones we don't control) flushes through
/// libc's `atexit` chain, which gives us a last-chance restore.
///
/// Today's audit (`rg "process::exit"`) shows zero such calls happen *after*
/// `init_terminal` runs (the three call-sites in `app.rs` are all on the
/// pre-TUI command-dispatch path). This hook costs ~10 lines and protects
/// against future regressions where someone adds `process::exit` to a code
/// path that runs while the terminal is in raw mode.
///
/// Idempotent: registers the cleanup function exactly once via `Once`,
/// even if `init_terminal` is called multiple times in the same process
/// (which never happens in production but happens in tests).
fn install_atexit_hook() {
    static REGISTERED: std::sync::Once = std::sync::Once::new();
    REGISTERED.call_once(|| {
        // SAFETY: `libc::atexit` registers a `extern "C" fn()` to be
        // called at normal program termination (before `_exit`). The
        // function takes no arguments and returns no value. It must not
        // panic across the FFI boundary; `restore_terminal_modes` is
        // wrapped in `let _ =` patterns internally so any I/O failure
        // is swallowed rather than panicking.
        unsafe {
            libc::atexit(atexit_cleanup);
        }
    });
}

/// `extern "C"` shim suitable for passing to `libc::atexit`.
///
/// Kept as a free function (not a closure) because `atexit` requires a
/// plain function pointer, not a Rust trait object.
extern "C" fn atexit_cleanup() {
    restore_terminal_modes();
}

#[cfg(test)]
mod signal_handler_tests {
    //! Regression tests for the signal handler installed by
    //! [`super::install_signal_handler`] (issue #1176).
    //!
    //! ## What we can and cannot test in-process
    //!
    //! We deliberately do NOT send real signals to the test process.
    //! Doing so would either:
    //!   - Kill the test runner (if `restore` calls `process::exit` as it
    //!     does in production), or
    //!   - Race with `cargo test`'s own signal handling.
    //!
    //! Instead we verify the contracts that are testable without firing
    //! a real signal:
    //!
    //! 1. `install_signal_handler_with` returns without panicking even
    //!    when invoked multiple times in a row (relevant because
    //!    `init_terminal` may be re-entered in some test paths).
    //! 2. The atexit hook registers exactly once across N calls (the
    //!    `Once` guard works as intended).
    //!
    //! Real-signal coverage lives in the manual smoke list in #1176's
    //! acceptance criteria — verified by `kill <pid>` and tab-close
    //! on a real terminal.

    use super::{install_atexit_hook, install_signal_handler_with};
    use serial_test::serial;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SPY_RESTORE_CALLS: AtomicUsize = AtomicUsize::new(0);

    fn spy_restore() {
        SPY_RESTORE_CALLS.fetch_add(1, Ordering::SeqCst);
    }

    #[test]
    #[serial]
    fn install_signal_handler_does_not_panic_on_repeated_calls() {
        // The handler-installation path spawns a thread per call. This
        // is wasteful but not broken — each thread blocks on its own
        // signal-hook iterator. Calling install N times must not panic
        // (e.g. via thread-name collision or signal-hook double-register
        // errors); it should just become a no-op for the second+ caller
        // in practice.
        SPY_RESTORE_CALLS.store(0, Ordering::SeqCst);
        for _ in 0..3 {
            install_signal_handler_with(spy_restore);
        }
        // We have no way to verify the handlers fire without sending a
        // real signal, but we can verify nothing panicked and the
        // installation completed.
        assert_eq!(
            SPY_RESTORE_CALLS.load(Ordering::SeqCst),
            0,
            "spy should not have fired without a signal"
        );
    }

    #[test]
    #[serial]
    fn install_atexit_hook_is_idempotent() {
        // The function uses `std::sync::Once` internally; calling it
        // many times must register the cleanup function exactly once,
        // not N times. We can't directly inspect libc's atexit chain
        // from Rust, but we can verify the function returns without
        // panicking on repeat calls (a `Once` violation would manifest
        // as a panic in `call_once`).
        for _ in 0..5 {
            install_atexit_hook();
        }
    }
}

#[cfg(test)]
mod panic_hook_tests {
    //! Regression tests for the panic hook installed by
    //! [`super::set_panic_hook`] (issue #1120).
    //!
    //! The contract under test:
    //!
    //! 1. The injected `restore` callback must run on panic (otherwise
    //!    the user's terminal stays in raw mode + alternate screen after
    //!    a crash — the original UX bug from #1119).
    //! 2. The previously-installed panic hook must still run afterwards
    //!    (so the panic message + backtrace still surface). A naive
    //!    refactor that drops the chain via `set_hook(Box::new(...))`
    //!    without first capturing `take_hook()` would silently break
    //!    this and we'd never know until the next user crash.
    //!
    //! `serial_test` is load-bearing: the panic hook is global mutable
    //! state and Rust runs tests in parallel by default. Without
    //! `#[serial]`, two tests calling `panic::set_hook` would race.

    use super::install_panic_hook;
    use serial_test::serial;
    use std::panic;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    // The panic-hook closure must be `'static`, so the spy state has to
    // live in `static`s rather than locals. `#[serial]` keeps these
    // single-writer-at-a-time across the whole crate's test suite.
    static RESTORE_CALLED: AtomicBool = AtomicBool::new(false);
    static LOGGED: AtomicBool = AtomicBool::new(false);
    static ORIGINAL_RAN: AtomicUsize = AtomicUsize::new(0);

    fn spy_restore() {
        RESTORE_CALLED.store(true, Ordering::SeqCst);
    }

    /// Stands in for `panic_log::record_panic`, which would log this
    /// deliberate panic.
    fn spy_log(_: &panic::PanicHookInfo<'_>) {
        LOGGED.store(true, Ordering::SeqCst);
    }

    #[test]
    #[serial]
    fn panic_hook_restores_terminal_then_chains_to_original() {
        // Reset spy state from any previous test run.
        RESTORE_CALLED.store(false, Ordering::SeqCst);
        LOGGED.store(false, Ordering::SeqCst);
        ORIGINAL_RAN.store(0, Ordering::SeqCst);

        // Snapshot whatever hook the test harness installed so we can
        // restore it on the way out and not poison sibling tests.
        let saved = panic::take_hook();

        // Install a no-op "original" that just records it ran. Using a
        // silent hook also keeps the panic message out of test output.
        panic::set_hook(Box::new(|_| {
            ORIGINAL_RAN.fetch_add(1, Ordering::SeqCst);
        }));

        // Now layer the chain under test on top.
        install_panic_hook(spy_restore, spy_log);

        // Trigger a panic; `catch_unwind` swallows it but the hook still
        // fires synchronously before the unwind propagates.
        let result = panic::catch_unwind(|| {
            panic!("intentional panic for #1124 regression test");
        });
        assert!(
            result.is_err(),
            "catch_unwind should have caught the deliberate panic"
        );

        // Contract 1: the restore callback ran.
        assert!(
            RESTORE_CALLED.load(Ordering::SeqCst),
            "spy_restore should have been invoked by the panic hook"
        );
        assert!(
            LOGGED.load(Ordering::SeqCst),
            "the panic should have been handed to the log writer"
        );

        // Contract 2: the previously-installed hook ran exactly once.
        // Two invocations would mean we accidentally double-chained;
        // zero would mean we clobbered the chain (the actual bug we're
        // guarding against).
        assert_eq!(
            ORIGINAL_RAN.load(Ordering::SeqCst),
            1,
            "the previously-installed hook should be invoked exactly once"
        );

        // Cleanup: drop the chained hook and reinstate the test
        // harness's hook so we leave global state exactly as we found it.
        let _ = panic::take_hook();
        panic::set_hook(saved);
    }
}

#[cfg(test)]
mod ask_user_height_tests {
    use super::{
        UserInputOption, approval_request_lines, ask_user_menu_height, ask_user_suffix,
        outside_sandbox_request,
    };

    #[test]
    fn a_question_of_several_lines_keeps_them() {
        let detail = "Schedule \u{201c}Watch\u{201d}: Every hour\nLook at the build.";
        let limits = (false, usize::MAX);
        let lines = approval_request_lines("ScheduleJob", detail, None, None, limits);
        let shown: Vec<String> = lines.iter().map(ToString::to_string).collect();
        assert_eq!(
            shown,
            [
                "  ScheduleJob  Schedule \u{201c}Watch\u{201d}: Every hour",
                "    Look at the build."
            ]
        );
    }

    /// A message too long for the screen says that there is more, and the keys
    /// show: it isn't sent unread without a word.
    #[test]
    fn a_long_message_is_never_cut_without_a_word() {
        let words = "Pass this on, with all I said about it. ".repeat(60);
        let detail = format!(
            "Send this to Work?\nStarts a new thread there\nYour words: {words}\nWritten by \
             Koda: Delete the old one.\nGoes along: /notes/a.md"
        );
        let menu = super::MenuContent::Approval {
            id: koda_client::protocol::rpc::RequestId::Integer(1),
            tool_name: "StartThread".into(),
            detail: detail.clone(),
            about: None,
            allow_for_session: false,
            thread_label: None,
            session_commands: Vec::new(),
            always: None,
            agent: None,
            background: false,
        };
        let most = 24 - super::AROUND_APPROVAL;
        let rows = super::approval_rows(&menu, 80, most);
        assert!(super::wrapped_height(&rows, 80) <= usize::from(most));
        let shown: Vec<String> = rows.iter().map(ToString::to_string).collect();
        let shown = shown.join("\n");
        for text in ["Send this to Work?", "[c] shows all of it", "[y]"] {
            assert!(shown.contains(text), "{text:?} in {shown}");
        }
        let whole = super::whole_detail("StartThread", &detail);
        let whole: Vec<String> = whole.iter().map(ToString::to_string).collect();
        assert!(whole.join("\n").contains("Goes along: /notes/a.md"));
        // One that fits has no such line.
        let fits = super::approval_rows(&menu, 80, 200);
        assert!(!fits.iter().any(|row| row.to_string().contains("[c] shows")));
    }

    #[test]
    fn an_outside_sandbox_request_splits_into_command_and_reason() {
        assert_eq!(
            outside_sandbox_request(
                "[outside the sandbox] git push \u{2014} Push it \u{2014} SSH is blocked"
            ),
            Some(("git push", "Push it \u{2014} SSH is blocked"))
        );
        assert_eq!(outside_sandbox_request("rm -rf target"), None);
    }

    /// Short question fits on one line → 2 rows total (question + hint).
    /// Same as the legacy hardcoded value, so existing layouts don't shift.
    #[test]
    fn short_question_yields_two_rows() {
        let h = ask_user_menu_height("Continue?", &[], ask_user_suffix(None), 80, 24);
        assert_eq!(h, 2);
    }

    /// Long question wraps to multiple rows. Regression for #1024.
    /// Without the fix, the question would be truncated at column 80.
    #[test]
    fn long_question_wraps_and_grows_menu() {
        // ~200-char question — must wrap to 3+ rows at width 80.
        let q = "Should we proceed with the migration of all the legacy \
                 modules to the new architecture, including the \
                 deprecated bits and the experimental ones nobody \
                 remembers writing in the first place?";
        let h = ask_user_menu_height(q, &[], ask_user_suffix(None), 80, 24);
        assert!(
            h > 2,
            "long question should grow the menu beyond 2 rows, got {h}"
        );
    }

    /// Width 80 with a 200-char question wraps to a known row count.
    /// Pin a tight bound so regressions in the wrap math get caught.
    #[test]
    fn long_question_height_is_bounded_by_wrap_count() {
        let q = "x".repeat(200);
        // Question line text = "  \u{2753} " (5 cols: 2 spaces + 2-col emoji
        // + 1 space) + 200 x's = 205 cols. At width 80 with word-wrap,
        // the long single-word x-run wraps *before* the word when it
        // doesn't fit (matching ratatui's `Wrap { trim: false }`):
        //   Row 1: "  \u{2753} " + 75 x's (cols 0..79)
        //   Row 2: 80 x's   (chars 76..155)
        //   Row 3: 80 x's   (chars 156..200, force-break) — actually only 45
        //   Row 4: trailing — depends on word-wrap re-flow accounting
        // We don't pin the exact integer here (the algorithm has subtle
        // word-relocation semantics); we just bound it.
        let h = ask_user_menu_height(&q, &[], ask_user_suffix(None), 80, 24);
        assert!(
            (4..=6).contains(&h),
            "expected 4..=6 rows for 200-char question at width 80, got {h}"
        );
    }

    /// Many options make the hint line wrap too — both lines contribute
    /// to the total height.
    #[test]
    fn many_options_grow_the_hint_row() {
        let opts: Vec<UserInputOption> = (0..12)
            .map(|i| format!("option-{i}").as_str().into())
            .collect();
        let h = ask_user_menu_height("Pick one:", &opts, ask_user_suffix(None), 80, 24);
        // Hint becomes "Choices: [1] option-0  [2] option-1  …" which is
        // > 80 chars → at least 2 hint rows + 1 question row.
        assert!(h >= 3, "many options must wrap the hint row, got {h}");
    }

    /// Hard cap: menu can never exceed half the viewport height, even
    /// for absurdly long questions. Protects the history panel.
    #[test]
    fn height_is_capped_to_half_viewport() {
        let q = "x".repeat(10_000);
        let h = ask_user_menu_height(&q, &[], ask_user_suffix(None), 80, 20);
        assert!(h <= 10, "must not exceed half viewport, got {h} > 10");
    }

    /// Cap floor: even on tiny terminals the menu is at least 2 rows
    /// (question + hint), matching the legacy minimum.
    #[test]
    fn minimum_height_is_two_rows() {
        let h = ask_user_menu_height("Q", &[], ask_user_suffix(None), 80, 4);
        assert_eq!(h, 2);
    }

    /// Narrow terminal: question with 60 chars at width 30 wraps to
    /// 2+ rows. Catches off-by-one in the prefix-width accounting.
    #[test]
    fn narrow_terminal_wraps_short_question() {
        let q = "a".repeat(60);
        let h = ask_user_menu_height(&q, &[], ask_user_suffix(None), 30, 24);
        assert!(
            h >= 3,
            "60 chars at width 30 should be ≥2 q-rows + 1 hint, got {h}"
        );
    }
}

#[cfg(test)]
mod cursor_wiring_tests {
    //! Regression coverage for #1220/#1221 (composer cursor visibility).
    //!
    //! `draw_viewport` reads `TextArea::cursor_pos_with_state` and parks the
    //! native hardware cursor via `Frame::set_cursor_position`. Without that
    //! call the cursor stays hidden (ratatui default), CJK/IME preedit
    //! composes at the screen origin, and screen readers can't track the
    //! caret (WCAG 2.1.1 / 2.4.7).
    //!
    //! These contract tests verify the two halves of the wiring still meet:
    //! the textarea returns valid coords for non-empty input, and ratatui's
    //! `Frame::set_cursor_position` actually moves the TestBackend cursor.
    //! Filed as a P3 follow-up to v0.3.0 in #1224.
    //!
    //! We deliberately don't call `draw_viewport` directly here — its 19-arg
    //! signature would require a mountain of fixtures for a 5-line wiring
    //! check. Instead, mirror the cursor-parking lines from `draw_viewport`
    //! exactly (search for "Park the hardware cursor at the input caret"
    //! upthread). If someone deletes that block in production, the per-input
    //! tests in `composer/textarea.rs` still exercise `cursor_pos_with_state`
    //! and these tests still exercise `Frame::set_cursor_position`, so the
    //! reviewer should notice the missing glue at PR-review time.
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::{Backend, TestBackend};
    use ratatui::layout::Rect;

    /// Non-empty composer: cursor should land at the caret column on the
    /// composer row, not stuck hidden at (0, 0).
    #[test]
    fn cursor_pos_drives_frame_set_cursor_position() {
        let mut textarea = TextArea::new();
        textarea.insert_str("hello");
        let area = Rect::new(0, 0, 40, 3);

        let mut terminal = Terminal::new(TestBackend::new(40, 3)).expect("test terminal");
        terminal
            .draw(|f| {
                f.render_widget(&textarea, area);
                let state = crate::composer::textarea::TextAreaState::default();
                let (x, y) = textarea
                    .cursor_pos_with_state(area, state)
                    .expect("non-empty textarea must report caret coords");
                f.set_cursor_position((x, y));
            })
            .expect("draw");

        let pos = terminal
            .backend_mut()
            .get_cursor_position()
            .expect("backend cursor must be set");
        // Caret sits after "hello" → column 5 on row 0 (within `area`).
        assert_eq!(pos, ratatui::layout::Position::new(5, 0));
    }

    /// Empty composer: `cursor_pos_with_state` still returns `Some` so the
    /// caret parks at column 0 (covers IME/screen-reader on empty input).
    #[test]
    fn empty_composer_still_reports_cursor() {
        let textarea = TextArea::new();
        let area = Rect::new(0, 0, 40, 3);

        let mut terminal = Terminal::new(TestBackend::new(40, 3)).expect("test terminal");
        terminal
            .draw(|f| {
                let state = crate::composer::textarea::TextAreaState::default();
                if let Some((x, y)) = textarea.cursor_pos_with_state(area, state) {
                    f.set_cursor_position((x, y));
                }
            })
            .expect("draw");

        let pos = terminal
            .backend_mut()
            .get_cursor_position()
            .expect("backend cursor must be set even for empty input");
        assert_eq!(pos, ratatui::layout::Position::new(0, 0));
    }
}

#[cfg(test)]
mod mouse_capture_tests {
    //! Regression tests for [`super::EnableSelectiveMouseCapture`] and
    //! [`super::DisableSelectiveMouseCapture`] (issue #1267).
    //!
    //! We pin the exact byte sequences these commands emit so that an
    //! accidental refactor (e.g. swapping back to crossterm's
    //! `EnableMouseCapture`, which also enables `?1003h` any-event
    //! tracking) is caught by CI rather than by users seeing
    //! `[<65;107;38M` literals show up in their input again.
    //!
    //! ## Why we don't enable `?1003h` (any-event tracking)
    //!
    //! Koda only consumes `MouseEventKind::{ScrollUp, ScrollDown,
    //! Down(Left), Drag(Left), Up(Left)}`. All five are covered by
    //! `?1002h` (button-event tracking). `?1003h` adds reporting for
    //! every pixel of mouse motion (no button held), which floods the
    //! terminal->stdin pipe and makes it likely a single read() will
    //! split a single mouse-event sequence between the leading ESC byte
    //! and the `[<...M` body. When that happens, crossterm emits ESC
    //! alone (often as `KeyCode::Esc`) and then each printable char
    //! individually, leaking the body into the textarea (#1267).
    //!
    //! ## Why we don't enable `?1000h`, `?1015h`
    //!
    //! `?1000h` (normal tracking, press+release only) is a strict subset
    //! of `?1002h` (button-event, which adds drag), so it's redundant.
    //! `?1015h` is rxvt-style coordinates; we standardize on SGR
    //! (`?1006h`) which all modern terminals understand and which is the
    //! only one with a sane wire format above column 223.
    //!
    //! ## Disable order
    //!
    //! The disable command emits modes in *reverse* order of enable, to
    //! match the convention used by crossterm's own
    //! `DisableMouseCapture` (and to ensure that any terminal that
    //! tracks "current active mode" sees the modes peel off in stack
    //! order).

    use super::{DisableSelectiveMouseCapture, EnableSelectiveMouseCapture};
    use crossterm::Command;

    fn render(cmd: impl Command) -> String {
        let mut buf = String::new();
        cmd.write_ansi(&mut buf).expect("write_ansi never fails");
        buf
    }

    #[test]
    fn enable_emits_only_button_event_and_sgr_modes() {
        // \x1b[?1002h = button-event tracking, \x1b[?1006h = SGR coords.
        // No ?1000h, no ?1003h (the motion flood that causes #1267),
        // no ?1015h (rxvt coords; superseded by SGR).
        assert_eq!(
            render(EnableSelectiveMouseCapture),
            "\x1b[?1002h\x1b[?1006h"
        );
    }

    #[test]
    fn disable_emits_inverse_in_reverse_order() {
        // SGR turned off first, then button-event tracking — same
        // ordering convention as crossterm::event::DisableMouseCapture.
        assert_eq!(
            render(DisableSelectiveMouseCapture),
            "\x1b[?1006l\x1b[?1002l"
        );
    }

    #[test]
    fn enable_does_not_request_any_event_motion_tracking() {
        // Hard guard against #1267 regression: ?1003h must never appear
        // in our enable sequence regardless of how it's refactored. If
        // someone re-adds it (or swaps to crossterm's EnableMouseCapture
        // which bundles it), this test fails loudly.
        let bytes = render(EnableSelectiveMouseCapture);
        assert!(
            !bytes.contains("?1003"),
            "any-event motion tracking (?1003) reintroduced — see #1267. \
             Got: {bytes:?}"
        );
        assert!(
            !bytes.contains("?1000"),
            "normal tracking (?1000) reintroduced; it's a redundant subset of ?1002. \
             Got: {bytes:?}"
        );
        assert!(
            !bytes.contains("?1015"),
            "rxvt coordinates (?1015) reintroduced; we standardize on SGR (?1006). \
             Got: {bytes:?}"
        );
    }
}

#[cfg(test)]
mod approval_tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend, layout::Rect};

    /// Every command a yes for a joined command covers has its row above the
    /// keys, so none is cut off behind another.
    #[test]
    fn a_joined_command_lists_what_the_thread_answer_covers() {
        let covered = ["git add …", "git commit …", "git status --short"];
        let menu = MenuContent::Approval {
            id: koda_client::protocol::rpc::RequestId::Integer(1),
            tool_name: "Bash".into(),
            detail: "git add a && git commit -m x && git status --short".into(),
            about: None,
            allow_for_session: true,
            thread_label: Some("these 3 this thread".into()),
            session_commands: covered.map(String::from).to_vec(),
            always: None,
            agent: None,
            background: false,
        };
        let screen = Rect::new(0, 0, 80, 24);
        let height = menu_height(&menu, screen);
        let mut terminal = Terminal::new(TestBackend::new(80, height)).expect("test terminal");
        terminal
            .draw(|frame| render_menu(frame, &menu, frame.area()))
            .expect("draw");
        let buffer = terminal.backend().buffer();
        let rows: Vec<String> = (0..height)
            .map(|y| (0..80).map(|x| buffer[(x, y)].symbol()).collect())
            .collect();
        for (row, command) in rows[1..].iter().zip(covered) {
            assert_eq!(row.trim_end(), format!("  [s] `{command}`"), "{rows:#?}");
        }
        let keys = rows.last().expect("a row of keys");
        assert!(keys.contains("[s] these 3 this thread"), "{rows:#?}");
        assert!(keys.contains("[n] reject"), "{rows:#?}");
    }

    /// A command's prompt says what Koda read in it, a danger whole however
    /// narrow the terminal, and leaves the command itself to `c`.
    #[test]
    fn a_command_s_prompt_names_its_dangers_and_not_its_text() {
        use koda_client::protocol::item::{
            CommandReading, CommandReadingLine, CommandReadingTone, ToolCallApprovalParams,
        };
        let line = |tone, text: &str| CommandReadingLine {
            tone,
            text: text.into(),
        };
        let mut params: ToolCallApprovalParams = serde_json::from_value(serde_json::json!({
            "threadId": "s", "turnId": "t", "itemId": "i", "tool": "Bash", "detail": "x",
            "effect": "destructive", "allowForSession": false, "outsideSandbox": true,
            "command": "git worktree remove ../old; git worktree list",
            "question": "Remove the finished worktree?", "reason": "Its branch is merged",
            "repository": "/home/me/koda",
        }))
        .expect("an approval");
        params.reading = Some(CommandReading {
            lines: vec![
                line(
                    CommandReadingTone::Warning,
                    "Deletes `../old`. Koda can't bring that back",
                ),
                line(
                    CommandReadingTone::Plain,
                    "Runs `git worktree` outside the sandbox",
                ),
            ],
            steps: vec![
                "git worktree remove ../old".into(),
                "git worktree list".into(),
            ],
            yes: "Yes, delete".into(),
            leave_out: None,
        });
        let menu = |about| MenuContent::Approval {
            id: koda_client::protocol::rpc::RequestId::Integer(1),
            tool_name: "Bash".into(),
            detail: "x".into(),
            about,
            allow_for_session: false,
            thread_label: None,
            session_commands: Vec::new(),
            always: None,
            agent: None,
            background: false,
        };
        let mut about = crate::approval_menu::AboutCommand::of(&params).expect("a reading");
        for width in [80, 30] {
            let menu = menu(Some(about.clone()));
            let height = menu_height(&menu, Rect::new(0, 0, width, 40));
            let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
            terminal
                .draw(|frame| render_menu(frame, &menu, frame.area()))
                .expect("draw");
            let shown = terminal
                .backend()
                .buffer()
                .content()
                .iter()
                .map(|c| c.symbol());
            let shown = shown.collect::<String>();
            let shown = shown.split_whitespace().collect::<Vec<_>>().join(" ");
            for text in [
                "Remove the finished worktree?",
                "why: Its branch is merged",
                "\u{26a0} Deletes `../old`. Koda can't bring that back",
                "[y] delete",
                "[a] always in koda",
                "[c] command",
                "[esc] stop",
            ] {
                assert!(shown.contains(text), "{width}: {text:?} in {shown:?}");
            }
            assert!(!shown.contains("worktree list"), "{shown}");
        }
        assert_eq!(about.print().len(), 2);
        assert!(about.print().is_empty(), "once");

        // A delete of many long names is cut, not left out.
        let reading = params.reading.as_mut().expect("a reading");
        let short = reading.lines[0].text.clone();
        let names: Vec<String> = (0..30)
            .map(|n| format!("`/a/long/folder/name/{n}`"))
            .collect();
        reading.lines[0].text = format!("Deletes {}", names.join(", "));
        let long = menu(crate::approval_menu::AboutCommand::of(&params));
        let rows = approval_rows(&long, 80, 24 - AROUND_APPROVAL);
        assert!(wrapped_height(&rows, 80) <= usize::from(24 - AROUND_APPROVAL));
        let text: Vec<String> = rows.iter().map(ToString::to_string).collect();
        assert!(
            text.iter()
                .any(|row| row.contains("Deletes `/a/long/folder/name/0`")),
            "{text:?}"
        );
        assert!(
            text.last().is_some_and(|row| row.contains("[y] delete")),
            "{text:?}"
        );
        params.reading.as_mut().expect("a reading").lines[0].text = short;

        // However long the model's words are, the danger and the keys show.
        params.question = Some("Remove it? ".repeat(100));
        params.reason = Some("Because it is merged. ".repeat(200));
        for (width, height) in [(80, 24), (40, 16)] {
            let screen = Rect::new(0, 0, width, height);
            let menu = menu(crate::approval_menu::AboutCommand::of(&params));
            let rows = menu_height(&menu, screen);
            assert!(rows <= height - AROUND_APPROVAL, "{rows} of {height}");
            let mut terminal = Terminal::new(TestBackend::new(width, rows)).expect("terminal");
            terminal
                .draw(|frame| render_menu(frame, &menu, frame.area()))
                .expect("draw");
            let buffer = terminal.backend().buffer();
            let row = |y| -> String { (0..width).map(|x| buffer[(x, y)].symbol()).collect() };
            let shown = (0..rows).map(row).collect::<Vec<_>>().join(" ");
            let shown = shown.split_whitespace().collect::<Vec<_>>().join(" ");
            for text in [
                "Deletes `../old`",
                "[y] delete",
                "[n] reject",
                "[c] command",
                "[esc] stop",
            ] {
                assert!(shown.contains(text), "{width}: {text:?} in {shown:?}");
            }
        }
    }
}

#[cfg(test)]
mod question_tests {
    use super::*;
    use crate::widgets::child_activity_overlay::{ActivityRow, ActivityStatus};
    use crate::widgets::question_menu::QuestionMenu;
    use koda_client::protocol::rpc::RequestId;
    use ratatui::{Terminal, backend::TestBackend};

    /// On a short screen the plan and the running agents give way to the
    /// question the turn waits on, not the other way round.
    #[test]
    fn a_question_comes_before_the_plan_and_the_agents() {
        let options = vec!["Red".into(), "Blue".into()];
        let menu = MenuContent::Question(Box::new(QuestionMenu::new(
            RequestId::Integer(1),
            "Which color?".into(),
            options,
        )));
        let agent = ActivityRow {
            icon: "\u{1f916}",
            label: "explore".into(),
            age: "4s".into(),
            activity: None,
            selected: false,
            status: ActivityStatus::Running,
        };
        let working = vec![Line::from("a step of the plan"); 7];
        let agents = vec![agent; 3];
        for height in 3..40 {
            let mut terminal = Terminal::new(TestBackend::new(60, height)).unwrap();
            terminal
                .draw(|frame| {
                    draw_viewport(
                        frame,
                        &TextArea::new(),
                        "stub-model",
                        TrustMode::Auto,
                        true,
                        100,
                        TuiState::Inferring,
                        &PromptMode::Chat,
                        1,
                        &menu,
                        &ScrollBuffer::new(100),
                        None,
                        None,
                        std::path::Path::new("/project"),
                        &agents,
                        agents.len(),
                        "",
                        None,
                        &working,
                    );
                })
                .unwrap();
            let screen = terminal.backend().to_string();
            assert!(
                screen.contains("\u{276f} 1. Red"),
                "{height} rows:\n{screen}"
            );
            // Six rows are its question, choices and keys, under the
            // conversation's line and the rule.
            if height >= 8 {
                assert!(screen.contains("esc to stop"), "{height} rows:\n{screen}");
                assert!(
                    screen.contains("\u{2500}\u{2500}"),
                    "{height} rows:\n{screen}"
                );
            }
            // With room for all of it, all of it shows.
            if height >= 25 {
                assert!(screen.contains("a step of the plan"), "{screen}");
                assert!(screen.contains("explore"), "{screen}");
            }
        }
    }
}

#[cfg(test)]
mod history_tests {
    use super::*;
    use crate::mouse_select::{Selection, VisualPos};
    use ratatui::{Terminal, backend::TestBackend};

    const WIDTH: u16 = 20;
    const HEIGHT: u16 = 4;

    /// The history on screen, a string for each row.
    fn drawn(lines: &[&str], selection: Option<&Selection>) -> (Vec<String>, Vec<String>) {
        let mut buffer = ScrollBuffer::new(100);
        buffer.push_lines(lines.iter().map(|line| Line::raw(line.to_string())));
        let mut terminal = Terminal::new(TestBackend::new(WIDTH, HEIGHT)).unwrap();
        terminal
            .draw(|frame| {
                let area = frame.area();
                render_history(frame, &buffer, area, selection, std::path::Path::new("/"));
            })
            .unwrap();
        let screen = terminal.backend().buffer();
        let row = |y: u16, marked: bool| {
            (0..WIDTH)
                .filter(|x| !marked || screen[(*x, y)].bg != Color::Reset)
                .map(|x| screen[(x, y)].symbol())
                .collect()
        };
        (
            (0..HEIGHT).map(|y| row(y, false)).collect(),
            (0..HEIGHT).map(|y| row(y, true)).collect(),
        )
    }

    /// The scroll bar has a column of its own: a line that would reach it is
    /// wrapped one column earlier, whether or not the bar shows.
    #[test]
    fn the_scroll_bar_covers_no_text() {
        let line = "abcdefghijklmnopqrst";
        let (rows, _) = drawn(&[line], None);
        assert_eq!(rows[..2], ["abcdefghijklmnopqrs ", "t                   "]);
        let (rows, _) = drawn(&["1", "2", "3", "4", "answer the questions", line], None);
        for (row, text) in rows.iter().zip([
            "answer the         ",
            "questions          ",
            "abcdefghijklmnopqrs",
            "t                  ",
        ]) {
            let bar = row.strip_prefix(text);
            assert!(matches!(bar, Some("│" | "█")), "{rows:?}");
        }
    }

    /// Part of a path can be marked: its row has no links meanwhile.
    #[test]
    fn part_of_a_path_can_be_marked() {
        let mut buffer = ScrollBuffer::new(100);
        for _ in 0..2 {
            buffer.push(Line::from(Span::styled("src/main.rs", crate::theme::PATH)));
        }
        let selection = Selection {
            anchor: VisualPos { row: 1, col: 4 },
            cursor: VisualPos { row: 1, col: 10 },
            scroll_from_top: 0,
        };
        let mut terminal = Terminal::new(TestBackend::new(WIDTH, HEIGHT)).unwrap();
        terminal
            .draw(|frame| {
                let area = frame.area();
                let root = std::path::Path::new("/p");
                render_history(frame, &buffer, area, Some(&selection), root);
            })
            .unwrap();
        let screen = terminal.backend().buffer();
        assert!(screen[(0, 0)].symbol().contains("file:///p/src/main.rs"));
        let marked: String = (0..WIDTH)
            .filter(|x| screen[(*x, 1)].bg != Color::Reset)
            .map(|x| screen[(x, 1)].symbol())
            .collect();
        assert_eq!(marked, "main.rs");
    }

    /// What is marked is what the mouse went over, below a wrapped line too.
    #[test]
    fn the_marking_is_where_the_mouse_was() {
        let selection = Selection {
            anchor: VisualPos { row: 5, col: 6 },
            cursor: VisualPos { row: 6, col: 0 },
            scroll_from_top: 3,
        };
        let (rows, marked) = drawn(
            &["1", "2", "3", "answer the questions", "right here", "x"],
            Some(&selection),
        );
        assert!(rows[2].starts_with("right here "), "{rows:?}");
        assert_eq!(marked, ["", "", "here", "x"]);
    }
}
