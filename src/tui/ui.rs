//! Rendering of the terminal interface.

use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Row, Sparkline, Table, Wrap};
use ratatui::Frame;

use super::app::{count_for, App, Dialog, Filter, Focus, LinksPurpose};
use super::dialogs::AddMode;
use super::form::{FieldKind, Form};
use super::picker::{Check, FilePicker};
use crate::manager::{LogLevel, State};
use crate::model::{Download, Status};
use crate::util::{format_bytes, format_eta, format_speed, format_timestamp, truncate_middle};

const ACCENT: Color = Color::Cyan;

fn status_color(s: Status) -> Color {
    match s {
        Status::Downloading => Color::Green,
        Status::Connecting | Status::Processing => Color::Yellow,
        Status::Queued => Color::Blue,
        Status::Paused => Color::DarkGray,
        Status::Completed => Color::White,
        Status::Failed => Color::Red,
    }
}

pub fn draw(frame: &mut Frame, app: &mut App) {
    let manager = app.manager.clone();
    let st = manager.lock();
    let area = frame.area();
    let rows = Layout::vertical([Constraint::Length(1), Constraint::Min(6), Constraint::Length(2)]).split(area);
    draw_title(frame, rows[0], &st);
    let cols = Layout::horizontal([Constraint::Length(22), Constraint::Min(40)]).split(rows[1]);
    draw_sidebar(frame, cols[0], app, &st);
    let (list_area, details_area) = if app.show_details && cols[1].height > 14 {
        let parts = Layout::vertical([Constraint::Min(6), Constraint::Length(10)]).split(cols[1]);
        (parts[0], Some(parts[1]))
    } else {
        (cols[1], None)
    };
    let visible: Vec<&Download> = st.downloads.iter().filter(|d| app.is_visible(d)).collect();
    if visible.is_empty() {
        app.selected = 0;
    } else {
        app.selected = app.selected.min(visible.len() - 1);
    }
    draw_list(frame, list_area, app, &visible);
    if let Some(area) = details_area {
        draw_details(frame, area, visible.get(app.selected).copied());
    }
    draw_footer(frame, rows[2], app, &st);
    drop(visible);
    if let Some(dialog) = &app.dialog {
        draw_dialog(frame, area, dialog, &st);
    }
}

fn draw_title(frame: &mut Frame, area: Rect, st: &State) {
    let cfg = &st.config;
    let limit = cfg.traffic.limit_bps();
    let mode = if limit == 0 { cfg.traffic.mode.label().to_string() } else { format!("{} ({}/s)", cfg.traffic.mode.label(), format_bytes(limit)) };
    let queued = st.downloads.iter().filter(|d| d.status == Status::Queued).count();
    let mut spans = vec![
        Span::styled(" rfdm ", Style::default().fg(Color::Black).bg(ACCENT).add_modifier(Modifier::BOLD)),
        Span::raw("  "),
        Span::styled(format!("↓ {}", format_speed(st.total_speed)), Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)),
        Span::raw(format!("   traffic: {mode}   active {}/{}   queued {queued}", st.active_count(), cfg.max_active)),
    ];
    if cfg.schedule.enabled {
        let (text, color) = if st.schedule_open { ("schedule: open", Color::Green) } else { ("schedule: waiting", Color::Yellow) };
        spans.push(Span::raw("   "));
        spans.push(Span::styled(text, Style::default().fg(color)));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn draw_sidebar(frame: &mut Frame, area: Rect, app: &App, st: &State) {
    let parts = Layout::vertical([Constraint::Min(8), Constraint::Length(5)]).split(area);
    let focused = app.focus == Focus::Sidebar;
    let mut lines: Vec<Line> = Vec::new();
    for f in Filter::items() {
        if f == Filter::Cat(crate::category::Category::Video) {
            lines.push(Line::styled("─ Categories", Style::default().fg(Color::DarkGray)));
        }
        let text = format!(" {:<12}{:>4}", f.label(), count_for(st, f));
        let style = if f == app.filter {
            let base = Style::default().add_modifier(Modifier::BOLD);
            if focused { base.fg(Color::Black).bg(ACCENT) } else { base.fg(ACCENT).add_modifier(Modifier::REVERSED) }
        } else {
            Style::default()
        };
        lines.push(Line::styled(text, style));
    }
    let block = Block::default().borders(Borders::ALL).title(" Filters ").border_style(Style::default().fg(if focused { ACCENT } else { Color::DarkGray }));
    frame.render_widget(Paragraph::new(lines).block(block), parts[0]);

    let width = parts[1].width.saturating_sub(2) as usize;
    let data: Vec<u64> = st.speed_history.iter().rev().take(width).rev().copied().collect();
    let spark = Sparkline::default()
        .block(Block::default().borders(Borders::ALL).title(" Speed "))
        .data(&data)
        .style(Style::default().fg(Color::Green));
    frame.render_widget(spark, parts[1]);
}

fn progress_bar(d: &Download, width: usize) -> String {
    match d.fraction() {
        Some(f) => {
            let filled = ((f * width as f64).round() as usize).min(width);
            format!("{}{} {:>3.0}%", "█".repeat(filled), "░".repeat(width - filled), f * 100.0)
        }
        None => {
            if d.status.is_active() {
                format!("{} ···", "░".repeat(width))
            } else {
                format!("{}  - ", "░".repeat(width))
            }
        }
    }
}

fn draw_list(frame: &mut Frame, area: Rect, app: &mut App, visible: &[&Download]) {
    let focused = app.focus == Focus::List;
    let name_width = (area.width as usize).saturating_sub(10 + 18 + 12 + 9 + 13 + 7).max(12);
    let header = Row::new(["Name", "Size", "Progress", "Speed", "ETA", "Status"]).style(Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD));
    let rows: Vec<Row> = visible
        .iter()
        .map(|d| {
            let mark = if app.marked.contains(&d.id) { "● " } else { "  " };
            let size = match d.total {
                Some(t) => format_bytes(t),
                None if d.downloaded > 0 => format!("{}+", format_bytes(d.downloaded)),
                None => "?".to_string(),
            };
            let status = if d.status == Status::Failed { "Failed".to_string() } else { d.status.label().to_string() };
            Row::new(vec![
                format!("{mark}{}", truncate_middle(&d.display_name(), name_width)),
                size,
                progress_bar(d, 10),
                format_speed(d.speed),
                if d.status.is_active() { format_eta(d.eta) } else { "-".into() },
                status,
            ])
            .style(Style::default().fg(status_color(d.status)))
        })
        .collect();
    let widths = [Constraint::Min(14), Constraint::Length(10), Constraint::Length(16), Constraint::Length(12), Constraint::Length(9), Constraint::Length(12)];
    let title = if app.search.is_empty() { format!(" {} ", app.filter.label()) } else { format!(" {} — search: {} ", app.filter.label(), app.search) };
    let table = Table::new(rows, widths)
        .header(header)
        .block(Block::default().borders(Borders::ALL).title(title).border_style(Style::default().fg(if focused { ACCENT } else { Color::DarkGray })))
        .row_highlight_style(Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD));
    app.table_state.select(if visible.is_empty() { None } else { Some(app.selected) });
    frame.render_stateful_widget(table, area, &mut app.table_state);
    if visible.is_empty() {
        let inner = Rect { x: area.x + 2, y: area.y + 3, width: area.width.saturating_sub(4), height: 2 };
        let hint = Paragraph::new("No download here. Press 'a' to add a link, 'v' for a video, or paste a link.").style(Style::default().fg(Color::DarkGray));
        frame.render_widget(hint, inner);
    }
}

/// Builds the piece map: one cell per slice of the file.
fn piece_map(d: &Download, width: usize) -> Line<'static> {
    let total = d.total.unwrap_or(0);
    if width < 4 {
        return Line::default();
    }
    if d.pieces.is_empty() || total == 0 {
        let f = d.fraction().unwrap_or(0.0);
        let filled = (f * width as f64).round() as usize;
        return Line::from(vec![
            Span::styled("█".repeat(filled.min(width)), Style::default().fg(Color::Green)),
            Span::styled("░".repeat(width - filled.min(width)), Style::default().fg(Color::DarkGray)),
        ]);
    }
    let mut cover = vec![0u64; width];
    let cell = (total as f64 / width as f64).max(1.0);
    for p in &d.pieces {
        if p.done == 0 {
            continue;
        }
        let (mut pos, end) = (p.start, p.start + p.done.min(p.len()));
        while pos < end {
            let idx = ((pos as f64 / cell) as usize).min(width - 1);
            let cell_end = (((idx + 1) as f64 * cell) as u64).max(pos + 1);
            let step = end.min(cell_end) - pos;
            cover[idx] += step;
            pos += step;
        }
    }
    let spans: Vec<Span> = cover
        .iter()
        .map(|&c| {
            let f = c as f64 / cell;
            if f >= 0.98 {
                Span::styled("█", Style::default().fg(Color::Green))
            } else if f > 0.0 {
                Span::styled("▒", Style::default().fg(Color::Yellow))
            } else {
                Span::styled("░", Style::default().fg(Color::DarkGray))
            }
        })
        .collect();
    Line::from(spans)
}

fn draw_details(frame: &mut Frame, area: Rect, dl: Option<&Download>) {
    let block = Block::default().borders(Borders::ALL).title(" Details ").border_style(Style::default().fg(Color::DarkGray));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let Some(d) = dl else { return };
    let label = Style::default().fg(Color::DarkGray);
    let kv = |k: &str, v: String| Line::from(vec![Span::styled(format!("{k:<11}"), label), Span::raw(v)]);
    let width = inner.width as usize;
    let mut lines = vec![
        kv("Name", d.display_name()),
        kv("Link", truncate_middle(&d.url, width.saturating_sub(12))),
        kv("Folder", d.dir.display().to_string()),
        kv(
            "Transfer",
            format!(
                "{} / {}   {}   type: {}   category: {}",
                format_bytes(d.downloaded),
                d.total.map(format_bytes).unwrap_or_else(|| "?".into()),
                d.fraction().map(|f| format!("{:.1}%", f * 100.0)).unwrap_or_default(),
                d.kind.label(),
                d.category.label()
            ),
        ),
        kv(
            "Connection",
            format!(
                "{} active / {} max   resumable: {}   limit: {}   mirrors: {}",
                d.active_connections,
                d.connections,
                if d.resumable { "yes" } else { "no" },
                if d.speed_limit_kib == 0 { "none".to_string() } else { format!("{} KiB/s", d.speed_limit_kib) },
                d.mirrors.len()
            ),
        ),
        kv("Added", format!("{}{}", format_timestamp(d.added_at), d.completed_at.map(|t| format!("   completed: {}", format_timestamp(t))).unwrap_or_default())),
    ];
    if d.kind == crate::model::Kind::Torrent && !d.files.is_empty() {
        let shown = || d.files.iter().filter(|f| !f.is_padding());
        let selected = shown().filter(|f| f.selected).count();
        let (sel_size, all_size): (u64, u64) = (shown().filter(|f| f.selected).map(|f| f.size).sum(), shown().map(|f| f.size).sum());
        lines.push(kv("Files", format!("{selected} of {} selected ({} of {})   press F to choose", shown().count(), format_bytes(sel_size), format_bytes(all_size))));
    }
    if let Some(err) = &d.error {
        lines.push(Line::from(vec![Span::styled(format!("{:<11}", "Error"), label), Span::styled(err.clone(), Style::default().fg(Color::Red))]));
    } else if !d.detail.is_empty() {
        lines.push(kv("Info", d.detail.clone()));
    }
    if let Some(c) = &d.checksum {
        lines.push(kv("Checksum", c.to_string()));
    }
    let h = inner.height as usize;
    lines.truncate(h.saturating_sub(1));
    lines.push(piece_map(d, width));
    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_footer(frame: &mut Frame, area: Rect, app: &App, st: &State) {
    let rows = Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).split(area);
    let first = if let Some(p) = &st.pending_action {
        let left = p.deadline.saturating_duration_since(std::time::Instant::now()).as_secs();
        Line::styled(format!(" ⚠ Queue finished — '{}' in {left}s — press Esc to cancel", p.action.label()), Style::default().fg(Color::Black).bg(Color::Yellow))
    } else if let Some((text, _)) = &app.toast {
        Line::styled(format!(" {text}"), Style::default().fg(Color::Yellow))
    } else if let Some(entry) = st.log.back() {
        let color = match entry.level {
            LogLevel::Info => Color::DarkGray,
            LogLevel::Warn => Color::Yellow,
            LogLevel::Error => Color::Red,
        };
        Line::styled(format!(" {}", entry.message), Style::default().fg(color))
    } else {
        Line::raw("")
    };
    frame.render_widget(Paragraph::new(first), rows[0]);
    let hints = " a Add  v Video  T Torrent  Space Pause/Resume  d Remove  Enter Properties  / Search  t Traffic  z Schedule  , Settings  ? Help  q Quit";
    frame.render_widget(Paragraph::new(hints).style(Style::default().fg(Color::Black).bg(Color::Gray)), rows[1]);
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let w = width.min(area.width);
    let h = height.min(area.height);
    Rect { x: area.x + (area.width - w) / 2, y: area.y + (area.height - h) / 2, width: w, height: h }
}

fn draw_dialog(frame: &mut Frame, area: Rect, dialog: &Dialog, st: &State) {
    match dialog {
        Dialog::Add(mode, f) => {
            let footer = match mode {
                AddMode::Direct => "Enter add · Tab/↑↓ move · ←→/Space change · Esc cancel",
                AddMode::Video => "Enter add · Tab/↑↓ move · ←→/Space change · Ctrl+F video info · Esc cancel",
                AddMode::Torrent => "Enter add · Tab/↑↓ move · Ctrl+O pick .torrent files · Esc cancel",
            };
            draw_form(frame, area, f, footer);
        }
        Dialog::Settings(f) | Dialog::Schedule(f) | Dialog::Properties(_, f) => {
            draw_form(frame, area, f, "Enter save · Tab/↑↓ move · ←→/Space change · Esc cancel");
        }
        Dialog::Prompt(f, _) => draw_form(frame, area, f, "Enter confirm · Esc cancel"),
        Dialog::Confirm { text, .. } => {
            let rect = centered(area, 64, 7);
            frame.render_widget(Clear, rect);
            let block = Block::default().borders(Borders::ALL).title(" Confirm ").border_style(Style::default().fg(Color::Yellow));
            let body = Paragraph::new(vec![Line::raw(""), Line::raw(text.clone()), Line::raw(""), Line::styled("y / Enter = yes     n / Esc = no", Style::default().fg(Color::DarkGray))])
                .wrap(Wrap { trim: true })
                .alignment(Alignment::Center)
                .block(block);
            frame.render_widget(body, rect);
        }
        Dialog::Links(state) => {
            let rect = centered(area, area.width.saturating_sub(8).min(110), area.height.saturating_sub(4));
            frame.render_widget(Clear, rect);
            let title = match state.purpose {
                LinksPurpose::Grabbed => " Links found — Space toggle · a all/none · Enter add selected · Esc cancel ",
                LinksPurpose::TorrentFiles(_) => " .torrent files found — Space toggle · a all/none · Enter use selected · Esc back ",
            };
            let block = Block::default().borders(Borders::ALL).title(title).border_style(Style::default().fg(ACCENT));
            let inner = block.inner(rect);
            frame.render_widget(block, rect);
            let h = inner.height as usize;
            let start = state.cursor.saturating_sub(h.saturating_sub(1));
            let lines: Vec<Line> = state
                .items
                .iter()
                .enumerate()
                .skip(start)
                .take(h)
                .map(|(i, (l, on))| {
                    let text = format!("[{}] {}", if *on { "x" } else { " " }, truncate_middle(&l.url, inner.width.saturating_sub(6) as usize));
                    if i == state.cursor { Line::styled(text, Style::default().add_modifier(Modifier::REVERSED)) } else { Line::raw(text) }
                })
                .collect();
            frame.render_widget(Paragraph::new(lines), inner);
        }
        Dialog::Files(picker) => draw_picker(frame, area, picker),
        Dialog::Help => {
            let rect = centered(area, 78, area.height.saturating_sub(2).min(34));
            frame.render_widget(Clear, rect);
            let block = Block::default().borders(Borders::ALL).title(" Help — Esc to close ").border_style(Style::default().fg(ACCENT));
            let lines: Vec<Line> = HELP.iter().map(|l| if l.starts_with(' ') { Line::raw(*l) } else { Line::styled(*l, Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)) }).collect();
            frame.render_widget(Paragraph::new(lines).block(block), rect);
        }
        Dialog::Log { scroll } => {
            let rect = centered(area, area.width.saturating_sub(6), area.height.saturating_sub(4));
            frame.render_widget(Clear, rect);
            let block = Block::default().borders(Borders::ALL).title(" Log — ↑↓ scroll · Esc close ").border_style(Style::default().fg(ACCENT));
            let inner = block.inner(rect);
            frame.render_widget(block, rect);
            let h = inner.height as usize;
            let total = st.log.len();
            let end = total.saturating_sub((*scroll).min(total.saturating_sub(1)));
            let begin = end.saturating_sub(h);
            let lines: Vec<Line> = st
                .log
                .iter()
                .skip(begin)
                .take(end - begin)
                .map(|e| {
                    let color = match e.level {
                        LogLevel::Info => Color::Gray,
                        LogLevel::Warn => Color::Yellow,
                        LogLevel::Error => Color::Red,
                    };
                    Line::styled(format!("{} {}", format_timestamp(e.time), e.message), Style::default().fg(color))
                })
                .collect();
            frame.render_widget(Paragraph::new(lines), inner);
        }
    }
}

fn draw_form(frame: &mut Frame, area: Rect, form: &Form, footer: &str) {
    let note_lines = if form.note.is_empty() { 0 } else { 2 };
    let intro_lines: u16 = if form.intro.is_empty() { 0 } else { 3 };
    let want = form.fields.len() as u16 + 5 + note_lines + intro_lines;
    let accent = form.accent;
    let rect = centered(area, area.width.saturating_sub(6).min(100), want.min(area.height.saturating_sub(2)));
    frame.render_widget(Clear, rect);
    let block = Block::default().borders(Borders::ALL).title(format!(" {} ", form.title)).border_style(Style::default().fg(accent));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    let parts = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(intro_lines), Constraint::Min(1), Constraint::Length(note_lines), Constraint::Length(1), Constraint::Length(1)])
        .split(inner);
    if intro_lines > 0 {
        frame.render_widget(
            Paragraph::new(form.intro.clone()).style(Style::default().fg(accent).add_modifier(Modifier::ITALIC)).wrap(Wrap { trim: true }),
            parts[0],
        );
    }

    let rows = parts[1].height as usize;
    let start = form.focus.saturating_sub(rows.saturating_sub(1));
    let label_w = 30usize.min(parts[1].width as usize / 2);
    let value_w = (parts[1].width as usize).saturating_sub(label_w + 2).max(4);
    let mut lines: Vec<Line> = Vec::new();
    for (i, f) in form.fields.iter().enumerate().skip(start).take(rows) {
        let focused = i == form.focus;
        let label_style = if focused { Style::default().fg(accent).add_modifier(Modifier::BOLD) } else { Style::default().fg(Color::Gray) };
        let mut spans = vec![Span::styled(format!("{:<w$} ", f.label, w = label_w), label_style)];
        match &f.kind {
            FieldKind::Bool => {
                let on = f.value == "true";
                spans.push(Span::styled(if on { "[x]" } else { "[ ]" }, if focused { Style::default().fg(Color::Black).bg(accent) } else { Style::default() }));
            }
            FieldKind::Choice(_) => {
                let text = format!("◀ {} ▶", f.value);
                spans.push(Span::styled(text, if focused { Style::default().fg(Color::Black).bg(accent) } else { Style::default().fg(Color::Green) }));
            }
            FieldKind::Text | FieldKind::Password | FieldKind::Number => {
                let chars: Vec<char> = if f.kind == FieldKind::Password { f.value.chars().map(|_| '•').collect() } else { f.value.chars().collect() };
                if focused {
                    let begin = f.cursor.saturating_sub(value_w.saturating_sub(1));
                    let window: Vec<char> = chars.iter().skip(begin).take(value_w).copied().collect();
                    let pos = f.cursor - begin;
                    let before: String = window.iter().take(pos).collect();
                    let at: String = window.get(pos).map(|c| c.to_string()).unwrap_or_else(|| " ".to_string());
                    let after: String = window.iter().skip(pos + 1).collect();
                    spans.push(Span::raw(before));
                    spans.push(Span::styled(at, Style::default().add_modifier(Modifier::REVERSED)));
                    spans.push(Span::raw(after));
                } else {
                    let mut text: String = chars.iter().take(value_w).collect();
                    if chars.len() > value_w {
                        text.pop();
                        text.push('…');
                    }
                    spans.push(Span::raw(text));
                }
            }
        }
        lines.push(Line::from(spans));
    }
    frame.render_widget(Paragraph::new(lines), parts[1]);
    if note_lines > 0 {
        frame.render_widget(Paragraph::new(form.note.clone()).style(Style::default().fg(Color::Yellow)).wrap(Wrap { trim: true }), parts[2]);
    }
    let hint = form.fields.get(form.focus).map(|f| f.hint.clone()).unwrap_or_default();
    frame.render_widget(Paragraph::new(hint).style(Style::default().fg(Color::DarkGray)), parts[3]);
    frame.render_widget(Paragraph::new(footer).style(Style::default().fg(Color::Gray)), parts[4]);
}

fn draw_picker(frame: &mut Frame, area: Rect, p: &FilePicker) {
    let rect = centered(area, area.width.saturating_sub(6).min(120), area.height.saturating_sub(2));
    frame.render_widget(Clear, rect);
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" Torrent files ")
        .border_style(Style::default().fg(Color::Green));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    let parts = Layout::vertical([Constraint::Length(1), Constraint::Length(1), Constraint::Length(1), Constraint::Min(1), Constraint::Length(1), Constraint::Length(1)]).split(inner);

    frame.render_widget(Paragraph::new(p.title.clone()).style(Style::default().add_modifier(Modifier::BOLD)), parts[0]);
    let filter_text = if p.filtering { format!("Filter: {}█", p.filter) } else if p.filter.is_empty() { "Filter by name: press /".to_string() } else { format!("Filter: {}", p.filter) };
    let filter_style = if p.filtering { Style::default().fg(Color::Yellow) } else { Style::default().fg(Color::DarkGray) };
    let totals = format!("{} of {} files · {} of {}", p.selected_count(), p.shown_count(), format_bytes(p.selected_size()), format_bytes(p.total_size()));
    let row = Layout::horizontal([Constraint::Min(10), Constraint::Length(totals.chars().count() as u16 + 1)]).split(parts[1]);
    frame.render_widget(Paragraph::new(filter_text).style(filter_style), row[0]);
    frame.render_widget(Paragraph::new(totals).style(Style::default().fg(Color::Green)).alignment(Alignment::Right), row[1]);
    frame.render_widget(Paragraph::new("─".repeat(parts[2].width as usize)).style(Style::default().fg(Color::DarkGray)), parts[2]);

    let rows = p.visible();
    let height = parts[3].height as usize;
    let cursor = p.cursor.min(rows.len().saturating_sub(1));
    let start = cursor.saturating_sub(height.saturating_sub(1));
    let width = parts[3].width as usize;
    let lines: Vec<Line> = rows
        .iter()
        .enumerate()
        .skip(start)
        .take(height)
        .map(|(pos, &i)| {
            let node = &p.nodes[i];
            let mark = match p.check_state(i) {
                Check::All => "[x]",
                Check::Some => "[-]",
                Check::None => "[ ]",
            };
            let arrow = if node.file.is_some() { " " } else if p.collapsed[i] { "▸" } else { "▾" };
            let size = format_bytes(node.size);
            let indent = "  ".repeat(node.depth);
            let used = indent.chars().count() + 6;
            let name = truncate_middle(&node.name, width.saturating_sub(used + 13));
            let left = format!("{indent}{arrow} {mark} {name}");
            let pad = width.saturating_sub(left.chars().count() + size.chars().count());
            let text = format!("{left}{}{size}", " ".repeat(pad));
            let mut style = match (node.file, p.check_state(i)) {
                (None, _) => Style::default().fg(Color::Yellow),
                (Some(_), Check::None) => Style::default().fg(Color::DarkGray),
                _ => Style::default(),
            };
            if pos == cursor {
                style = style.add_modifier(Modifier::REVERSED);
            }
            Line::styled(text, style)
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), parts[3]);
    if !p.note.is_empty() {
        frame.render_widget(Paragraph::new(p.note.clone()).style(Style::default().fg(Color::Red)), parts[4]);
    }
    frame.render_widget(
        Paragraph::new("Space toggle · ←→ fold · a all/none (visible) · i invert · / filter · Enter confirm · Esc skip").style(Style::default().fg(Color::Gray)),
        parts[5],
    );
}

const HELP: &[&str] = &[
    "Downloads",
    "  a  add link(s) (HTTP/FTP)   v  add a video (YouTube & 1000+ sites)",
    "  T  add torrent: magnet links and .torrent files, mixed (Ctrl+O picks files)",
    "  Space/p  pause or resume  s  start        P  pause all     S  resume all",
    "  r  restart from scratch   R  retry all failed",
    "  d/Del  remove from list   D  remove and delete files    C  clear completed",
    "  Enter  properties         l  speed limit of the selection",
    "  K/J or +/-  move in the queue    F  choose the files of a torrent",
    "  x  mark/unmark (actions apply to marked downloads)   M  clear marks",
    "Files",
    "  o  open file   O  open folder   c  copy link",
    "  i  import (txt, json, metalink, .torrent)    e  export the list",
    "  w  grab the links of a web page",
    "View",
    "  Tab/←  filters panel    ↑↓/jk  move    g/G  first/last    h  details panel",
    "  / or f  search          Esc  clear search / marks / cancel countdown",
    "  L  log                  b  watch the clipboard for links",
    "Global",
    "  t  traffic mode (unlimited/high/medium/low/custom)",
    "  z  schedule & end-of-queue action     ,  settings     u  update yt-dlp",
    "  q or Ctrl+C  quit (running downloads are paused and resumed next time)",
    "Link patterns (add dialog)",
    "  img[001-100].jpg   [a-e]   [1-20:5] (step)   photo.[png,jpg]",
    "Add dialogs",
    "  Ctrl+F  (video) fetch the title and real qualities     Ctrl+O  (torrent) pick .torrent files",
    "  Pasting a magnet link or dropping a .torrent file in the terminal opens the torrent dialog",
];
