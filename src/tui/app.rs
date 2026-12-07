//! Application state and input handling of the terminal interface.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::widgets::TableState;
use tokio::sync::mpsc::UnboundedSender;

use super::dialogs::{self, AddMode};
use super::form::{Form, FormEvent};
use super::picker::{FilePicker, PickerEvent, PickerPurpose};
use crate::category::Category;
use crate::clipboard;
use crate::manager::{LogLevel, Manager, State};
use crate::engine::TorrentListing;
use crate::model::{Download, DownloadId, Kind, NewDownload, Status, VideoQuality};
use crate::spider::Link;
use crate::tools::{self, VideoInfo};
use crate::{detect, engine, import, sources, spider, util};

/// Messages produced by background tasks for the interface.
pub enum AppMsg {
    Clipboard(String),
    VideoInfo(Result<VideoInfo, String>),
    Links(Result<Vec<Link>, String>),
    Toast(String),
    /// The file list of a torrent that is about to be added.
    TorrentListing { source: String, template: NewDownload, result: Result<TorrentListing, String> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    All,
    Active,
    Queued,
    Paused,
    Completed,
    Failed,
    Cat(Category),
}

impl Filter {
    pub fn items() -> Vec<Filter> {
        let mut v = vec![Filter::All, Filter::Active, Filter::Queued, Filter::Paused, Filter::Completed, Filter::Failed];
        v.extend(Category::ALL.iter().map(|c| Filter::Cat(*c)));
        v
    }

    pub fn label(self) -> &'static str {
        match self {
            Filter::All => "All",
            Filter::Active => "Downloading",
            Filter::Queued => "Queued",
            Filter::Paused => "Paused",
            Filter::Completed => "Completed",
            Filter::Failed => "Failed",
            Filter::Cat(c) => c.label(),
        }
    }

    pub fn matches(self, d: &Download) -> bool {
        match self {
            Filter::All => true,
            Filter::Active => d.status.is_active(),
            Filter::Queued => d.status == Status::Queued,
            Filter::Paused => d.status == Status::Paused,
            Filter::Completed => d.status == Status::Completed,
            Filter::Failed => d.status == Status::Failed,
            Filter::Cat(c) => d.category == c,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    List,
    Sidebar,
}

pub enum ConfirmAction {
    Quit,
    Remove(Vec<DownloadId>, bool),
    ClearCompleted,
}

#[derive(Clone, Copy)]
pub enum PromptAction {
    Import,
    Export,
    GrabLinks,
    SpeedLimit,
    Search,
}

/// What the list of found links is used for.
pub enum LinksPurpose {
    /// Links grabbed from a web page: added as new downloads.
    Grabbed,
    /// `.torrent` files found on disk: returned to the torrent dialog.
    TorrentFiles(Form),
}

pub struct LinksState {
    pub items: Vec<(Link, bool)>,
    pub cursor: usize,
    pub purpose: LinksPurpose,
}

pub enum Dialog {
    Add(AddMode, Form),
    Settings(Form),
    Schedule(Form),
    Properties(DownloadId, Form),
    Prompt(Form, PromptAction),
    Confirm { text: String, action: ConfirmAction },
    Links(LinksState),
    Files(FilePicker),
    Help,
    Log { scroll: usize },
}

pub struct App {
    pub manager: Manager,
    pub tx: UnboundedSender<AppMsg>,
    pub filter: Filter,
    pub search: String,
    pub table_state: TableState,
    pub selected: usize,
    pub focus: Focus,
    pub marked: HashSet<DownloadId>,
    pub dialog: Option<Dialog>,
    pub show_details: bool,
    pub should_quit: bool,
    pub toast: Option<(String, Instant)>,
    pub clipboard_enabled: Arc<AtomicBool>,
    /// File pickers waiting for the current dialog to close.
    pub pending_pickers: std::collections::VecDeque<FilePicker>,
    /// Number of torrents whose metadata is being read.
    pub inspecting: usize,
}

impl App {
    pub fn new(manager: Manager, tx: UnboundedSender<AppMsg>, clipboard_enabled: Arc<AtomicBool>) -> Self {
        Self {
            manager,
            tx,
            filter: Filter::All,
            search: String::new(),
            table_state: TableState::default(),
            selected: 0,
            focus: Focus::List,
            marked: HashSet::new(),
            dialog: None,
            show_details: true,
            should_quit: false,
            toast: None,
            clipboard_enabled,
            pending_pickers: std::collections::VecDeque::new(),
            inspecting: 0,
        }
    }

    pub fn toast(&mut self, text: impl Into<String>) {
        self.toast = Some((text.into(), Instant::now()));
    }

    // ------------------------------------------------------------ selection

    pub fn is_visible(&self, d: &Download) -> bool {
        if !self.filter.matches(d) {
            return false;
        }
        if self.search.is_empty() {
            return true;
        }
        let needle = self.search.to_lowercase();
        d.display_name().to_lowercase().contains(&needle) || d.url.to_lowercase().contains(&needle)
    }

    fn visible_ids(&self) -> Vec<DownloadId> {
        let st = self.manager.lock();
        st.downloads.iter().filter(|d| self.is_visible(d)).map(|d| d.id).collect()
    }

    fn selected_id(&self) -> Option<DownloadId> {
        self.visible_ids().get(self.selected).copied()
    }

    /// Marked downloads, or the highlighted one when nothing is marked.
    fn targets(&self) -> Vec<DownloadId> {
        if self.marked.is_empty() {
            return self.selected_id().into_iter().collect();
        }
        let st = self.manager.lock();
        st.downloads.iter().filter(|d| self.marked.contains(&d.id)).map(|d| d.id).collect()
    }

    fn move_selection(&mut self, delta: i64) {
        let len = self.visible_ids().len() as i64;
        if len == 0 {
            self.selected = 0;
            return;
        }
        self.selected = (self.selected as i64 + delta).clamp(0, len - 1) as usize;
    }

    fn set_filter(&mut self, filter: Filter) {
        self.filter = filter;
        self.selected = 0;
    }

    // --------------------------------------------------------------- ticks

    pub fn on_tick(&mut self) {
        let (bell, exit) = {
            let mut st = self.manager.lock();
            let bell = std::mem::take(&mut st.bell_pending);
            (bell, st.exit_requested)
        };
        if bell {
            use std::io::Write;
            let _ = std::io::stdout().write_all(b"\x07");
            let _ = std::io::stdout().flush();
        }
        if exit {
            self.should_quit = true;
        }
        if let Some((_, t)) = &self.toast {
            if t.elapsed() > Duration::from_secs(6) {
                self.toast = None;
            }
        }
        let len = self.visible_ids().len();
        if len == 0 {
            self.selected = 0;
        } else if self.selected >= len {
            self.selected = len - 1;
        }
        self.open_next_picker();
    }

    fn open_next_picker(&mut self) {
        if self.dialog.is_none() {
            if let Some(picker) = self.pending_pickers.pop_front() {
                self.dialog = Some(Dialog::Files(picker));
            }
        }
    }

    pub fn on_msg(&mut self, msg: AppMsg) {
        match msg {
            AppMsg::Toast(t) => self.toast(t),
            AppMsg::TorrentListing { source, mut template, result } => {
                self.inspecting = self.inspecting.saturating_sub(1);
                match result {
                    Ok(listing) if listing.files.iter().filter(|f| !f.is_padding()).count() > 1 => {
                        let purpose = PickerPurpose::New { source, template };
                        self.pending_pickers.push_back(FilePicker::new(listing.name, listing.files, purpose));
                        self.open_next_picker();
                    }
                    Ok(listing) => {
                        template.torrent_files = Some(listing.files);
                        let report = self.manager.add_items(vec![source], &template);
                        self.toast(format!("Added {} torrent(s)", report.ids.len()));
                    }
                    Err(e) => self.toast(format!(
                        "Cannot read {}: {e}. Add it with 'Choose files' off to download everything.",
                        util::truncate_middle(&source, 40)
                    )),
                }
            }
            AppMsg::Clipboard(text) => {
                if self.dialog.is_none() && self.clipboard_enabled.load(Ordering::Relaxed) {
                    self.route_links(&text, true);
                }
            }
            AppMsg::VideoInfo(result) => {
                if let Some(Dialog::Add(AddMode::Video, form)) = &mut self.dialog {
                    match result {
                        Ok(info) => {
                            let mut note = format!("{} — {}", info.title, info.uploader);
                            if let Some(d) = info.duration {
                                note.push_str(&format!(" — {}", util::format_eta(Some(d))));
                            }
                            if info.is_playlist {
                                note.push_str(&format!(" — playlist of {} items", info.entries));
                            }
                            let max = info.heights.first().copied().unwrap_or(0);
                            let mut options: Vec<String> = vec![VideoQuality::Best.label().to_string()];
                            for q in VideoQuality::ALL {
                                if let Some(h) = q.height() {
                                    if info.heights.is_empty() || h <= max {
                                        options.push(q.label().to_string());
                                    }
                                }
                            }
                            options.push(VideoQuality::AudioOnly.label().to_string());
                            form.set_choice_options("quality", options);
                            form.note = note;
                        }
                        Err(e) => form.note = format!("Cannot fetch info: {e}"),
                    }
                }
            }
            AppMsg::Links(result) => match result {
                Ok(links) if !links.is_empty() => {
                    let items = links.into_iter().map(|l| (l, true)).collect();
                    self.dialog = Some(Dialog::Links(LinksState { items, cursor: 0, purpose: LinksPurpose::Grabbed }));
                }
                Ok(_) => self.toast("No matching link found on that page"),
                Err(e) => self.toast(format!("Cannot read the page: {e}")),
            },
        }
    }

    // --------------------------------------------------------------- input

    pub fn on_event(&mut self, event: Event) {
        match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
                    self.request_quit();
                    return;
                }
                if self.dialog.is_some() {
                    self.on_dialog_key(key);
                } else {
                    self.on_main_key(key);
                }
            }
            Event::Paste(text) => self.on_paste(&text),
            _ => {}
        }
    }

    fn on_paste(&mut self, text: &str) {
        match &mut self.dialog {
            Some(Dialog::Add(_, f)) | Some(Dialog::Settings(f)) | Some(Dialog::Schedule(f)) => f.paste(text),
            Some(Dialog::Properties(_, f)) | Some(Dialog::Prompt(f, _)) => f.paste(text),
            Some(_) => {}
            None => self.route_links(text, false),
        }
    }

    /// Opens the right "add" dialog for pasted or copied text: magnet links and `.torrent`
    /// files go to the torrent dialog, other links to the download dialog.
    fn route_links(&mut self, text: &str, from_clipboard: bool) {
        let items = sources::split_sources(text);
        let (torrents, others): (Vec<String>, Vec<String>) = items.into_iter().partition(|i| detect::is_torrent_source(i));
        let others: Vec<String> = others.into_iter().filter(|i| util::looks_like_url(i)).take(20).collect();
        if !torrents.is_empty() {
            let quoted: Vec<String> = torrents.iter().map(|t| sources::quote_if_needed(t)).collect();
            let mut form = dialogs::torrent_form(&quoted.join(" "));
            if from_clipboard {
                form.note = "Torrent source detected in the clipboard".to_string();
            }
            self.dialog = Some(Dialog::Add(AddMode::Torrent, form));
            if !others.is_empty() {
                let template = NewDownload { start: true, ..NewDownload::default() };
                let report = self.manager.add_items(others, &template);
                self.toast(format!("{} other link(s) added directly", report.ids.len()));
            }
        } else if !others.is_empty() {
            let mut form = dialogs::add_form(&self.manager.config(), &others.join(" "));
            if from_clipboard {
                form.note = "Link detected in the clipboard".to_string();
            }
            self.dialog = Some(Dialog::Add(AddMode::Direct, form));
        }
    }

    fn open_add(&mut self, mode: AddMode, prefill: &str) {
        let cfg = self.manager.config();
        let form = match mode {
            AddMode::Direct => dialogs::add_form(&cfg, prefill),
            AddMode::Video => dialogs::video_form(&cfg, prefill),
            AddMode::Torrent => dialogs::torrent_form(prefill),
        };
        self.dialog = Some(Dialog::Add(mode, form));
    }

    fn request_quit(&mut self) {
        let busy = {
            let st = self.manager.lock();
            st.downloads.iter().any(|d| d.status.is_active() || d.status == Status::Queued)
        };
        if busy {
            self.dialog = Some(Dialog::Confirm {
                text: "Downloads are in progress. Quit? (they are paused and resume at the next start)".into(),
                action: ConfirmAction::Quit,
            });
        } else {
            self.should_quit = true;
        }
    }

    fn prompt(&mut self, title: &str, label: &str, value: &str, hint: &str, action: PromptAction) {
        let form = Form::new(title).text("v", label, value, hint);
        self.dialog = Some(Dialog::Prompt(form, action));
    }

    fn on_main_key(&mut self, key: KeyEvent) {
        if self.focus == Focus::Sidebar {
            let items = Filter::items();
            let idx = items.iter().position(|f| *f == self.filter).unwrap_or(0);
            match key.code {
                KeyCode::Up | KeyCode::Char('k') => return self.set_filter(items[idx.saturating_sub(1)]),
                KeyCode::Down | KeyCode::Char('j') => return self.set_filter(items[(idx + 1).min(items.len() - 1)]),
                KeyCode::Enter | KeyCode::Right | KeyCode::Tab | KeyCode::Char('l') => {
                    self.focus = Focus::List;
                    return;
                }
                _ => {}
            }
        }
        match key.code {
            KeyCode::Char('q') => self.request_quit(),
            KeyCode::Esc => {
                if !self.search.is_empty() {
                    self.search.clear();
                    self.selected = 0;
                } else {
                    self.manager.cancel_pending_action();
                    self.marked.clear();
                }
            }
            KeyCode::Up | KeyCode::Char('k') => self.move_selection(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_selection(1),
            KeyCode::PageUp => self.move_selection(-10),
            KeyCode::PageDown => self.move_selection(10),
            KeyCode::Home | KeyCode::Char('g') => self.selected = 0,
            KeyCode::End | KeyCode::Char('G') => self.selected = usize::MAX / 2,
            KeyCode::Tab | KeyCode::Left => self.focus = if self.focus == Focus::List { Focus::Sidebar } else { Focus::List },
            KeyCode::Char('a') => self.open_add(AddMode::Direct, ""),
            KeyCode::Char('v') => self.open_add(AddMode::Video, ""),
            KeyCode::Char('T') => self.open_add(AddMode::Torrent, ""),
            KeyCode::Char(' ') | KeyCode::Char('p') => {
                for id in self.targets() {
                    self.manager.toggle(id);
                }
            }
            KeyCode::Char('s') => {
                for id in self.targets() {
                    self.manager.resume(id);
                }
            }
            KeyCode::Char('P') => self.manager.pause_all(),
            KeyCode::Char('S') => self.manager.resume_all(),
            KeyCode::Char('R') => self.manager.retry_failed(),
            KeyCode::Char('r') => {
                for id in self.targets() {
                    self.manager.restart(id);
                }
            }
            KeyCode::Char('d') | KeyCode::Delete => self.confirm_remove(false),
            KeyCode::Char('D') => self.confirm_remove(true),
            KeyCode::Char('C') => {
                self.dialog = Some(Dialog::Confirm { text: "Remove every completed download from the list? (files stay on disk)".into(), action: ConfirmAction::ClearCompleted });
            }
            KeyCode::Enter => {
                if let Some(id) = self.selected_id() {
                    let dl = self.manager.lock().find(id).cloned();
                    if let Some(dl) = dl {
                        self.dialog = Some(Dialog::Properties(id, dialogs::properties_form(&dl)));
                    }
                }
            }
            KeyCode::Char('F') => self.open_files_of_selected(),
            KeyCode::Char('o') => self.open_selected(false),
            KeyCode::Char('O') => self.open_selected(true),
            KeyCode::Char('c') => {
                if let Some(id) = self.selected_id() {
                    let url = self.manager.lock().find(id).map(|d| d.url.clone());
                    if let Some(url) = url {
                        match clipboard::copy(&url) {
                            Ok(()) => self.toast("Link copied to the clipboard"),
                            Err(e) => self.toast(format!("Clipboard unavailable: {e}")),
                        }
                    }
                }
            }
            KeyCode::Char('x') => {
                if let Some(id) = self.selected_id() {
                    if !self.marked.remove(&id) {
                        self.marked.insert(id);
                    }
                    self.move_selection(1);
                }
            }
            KeyCode::Char('M') => self.marked.clear(),
            KeyCode::Char('K') | KeyCode::Char('+') => {
                if let Some(id) = self.selected_id() {
                    self.manager.move_by(id, -1);
                    self.move_selection(-1);
                }
            }
            KeyCode::Char('J') | KeyCode::Char('-') => {
                if let Some(id) = self.selected_id() {
                    self.manager.move_by(id, 1);
                    self.move_selection(1);
                }
            }
            KeyCode::Char('l') => {
                if let Some(id) = self.selected_id() {
                    let current = self.manager.lock().find(id).map(|d| d.speed_limit_kib).unwrap_or(0);
                    self.prompt("Speed limit", "KiB/s (0 = unlimited)", &current.to_string(), "Applies to the selected (or marked) downloads", PromptAction::SpeedLimit);
                }
            }
            KeyCode::Char('t') => self.manager.cycle_traffic_mode(),
            KeyCode::Char('/') | KeyCode::Char('f') => {
                let current = self.search.clone();
                self.prompt("Search", "Name or link", &current, "Empty clears the filter", PromptAction::Search);
            }
            KeyCode::Char('i') => self.prompt("Import", "File or link", "", "Text list, JSON export, .metalink/.meta4, .torrent, or an http(s) link to such a file", PromptAction::Import),
            KeyCode::Char('e') => self.prompt("Export", "File name", "rfdm-export.txt", "*.json exports details, anything else a plain list of links", PromptAction::Export),
            KeyCode::Char('w') => self.prompt("Grab links", "Page [extensions]", "", "Example: https://site.org/files zip,pdf — lists the matching links of the page", PromptAction::GrabLinks),
            KeyCode::Char(',') | KeyCode::F(2) => self.dialog = Some(Dialog::Settings(dialogs::settings_form(&self.manager.config()))),
            KeyCode::Char('z') | KeyCode::F(3) => self.dialog = Some(Dialog::Schedule(dialogs::schedule_form(&self.manager.config()))),
            KeyCode::Char('?') | KeyCode::F(1) => self.dialog = Some(Dialog::Help),
            KeyCode::Char('L') => self.dialog = Some(Dialog::Log { scroll: 0 }),
            KeyCode::Char('h') => self.show_details = !self.show_details,
            KeyCode::Char('b') => {
                let on = !self.clipboard_enabled.load(Ordering::Relaxed);
                self.clipboard_enabled.store(on, Ordering::Relaxed);
                self.toast(if on { "Clipboard watching enabled" } else { "Clipboard watching disabled" });
            }
            KeyCode::Char('u') => self.update_ytdlp(),
            _ => {}
        }
    }

    fn confirm_remove(&mut self, delete_files: bool) {
        let ids = self.targets();
        if ids.is_empty() {
            return;
        }
        let text = format!(
            "Remove {} download(s){}?",
            ids.len(),
            if delete_files { " AND delete their files from the disk" } else { " from the list (files stay on disk)" }
        );
        self.dialog = Some(Dialog::Confirm { text, action: ConfirmAction::Remove(ids, delete_files) });
    }

    fn open_selected(&mut self, folder: bool) {
        let Some(id) = self.selected_id() else { return };
        let Some(dl) = self.manager.lock().find(id).cloned() else { return };
        let path = if folder || dl.status != Status::Completed || dl.name.is_empty() { dl.dir.clone() } else { dl.final_path() };
        if let Err(e) = open::that_detached(&path) {
            self.toast(format!("Cannot open {}: {e}", path.display()));
        }
    }

    fn update_ytdlp(&mut self) {
        let (cfg, paths, tx) = (self.manager.config(), self.manager.paths(), self.tx.clone());
        self.toast("Updating yt-dlp…");
        tokio::spawn(async move {
            let msg = match tools::update_ytdlp(&cfg, &paths).await {
                Ok(out) => format!("yt-dlp: {}", out.lines().last().unwrap_or("updated")),
                Err(e) => format!("yt-dlp update failed: {}", util::one_line(&e)),
            };
            let _ = tx.send(AppMsg::Toast(msg));
        });
    }

    // -------------------------------------------------------------- dialogs

    fn on_dialog_key(&mut self, key: KeyEvent) {
        let Some(dialog) = self.dialog.take() else { return };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        self.dialog = match dialog {
            Dialog::Add(mode, mut form) => {
                if ctrl && key.code == KeyCode::Char('f') && mode == AddMode::Video {
                    self.fetch_video_info(&mut form);
                    Some(Dialog::Add(mode, form))
                } else if ctrl && key.code == KeyCode::Char('o') && mode == AddMode::Torrent {
                    self.open_torrent_picker(form)
                } else {
                    match form.handle_key(key) {
                        FormEvent::Cancel => None,
                        FormEvent::None => Some(Dialog::Add(mode, form)),
                        FormEvent::Submit => self.submit_add(mode, form),
                    }
                }
            }
            Dialog::Settings(mut form) => match form.handle_key(key) {
                FormEvent::Cancel => None,
                FormEvent::None => Some(Dialog::Settings(form)),
                FormEvent::Submit => {
                    let result = dialogs::apply_settings(&form, &self.manager.config()).and_then(|c| self.manager.set_config(c));
                    match result {
                        Ok(()) => {
                            self.clipboard_enabled.store(self.manager.config().clipboard_monitor, Ordering::Relaxed);
                            self.toast("Settings saved");
                            None
                        }
                        Err(e) => {
                            form.note = util::one_line(&e);
                            Some(Dialog::Settings(form))
                        }
                    }
                }
            },
            Dialog::Schedule(mut form) => match form.handle_key(key) {
                FormEvent::Cancel => None,
                FormEvent::None => Some(Dialog::Schedule(form)),
                FormEvent::Submit => {
                    let result = dialogs::apply_schedule(&form, &self.manager.config()).and_then(|c| self.manager.set_config(c));
                    match result {
                        Ok(()) => {
                            self.toast("Schedule saved");
                            None
                        }
                        Err(e) => {
                            form.note = util::one_line(&e);
                            Some(Dialog::Schedule(form))
                        }
                    }
                }
            },
            Dialog::Properties(id, mut form) => match form.handle_key(key) {
                FormEvent::Cancel => None,
                FormEvent::None => Some(Dialog::Properties(id, form)),
                FormEvent::Submit => {
                    let mut error = None;
                    let live_limit = form.get_u64("limit");
                    self.manager.update_download(id, |d| {
                        if let Err(e) = dialogs::apply_properties(&form, d) {
                            error = Some(util::one_line(&e));
                        }
                    });
                    match error {
                        Some(e) => {
                            form.note = e;
                            Some(Dialog::Properties(id, form))
                        }
                        None => {
                            self.manager.set_speed_limit(id, live_limit);
                            self.toast("Properties updated");
                            None
                        }
                    }
                }
            },
            Dialog::Prompt(mut form, action) => match form.handle_key(key) {
                FormEvent::Cancel => None,
                FormEvent::None => Some(Dialog::Prompt(form, action)),
                FormEvent::Submit => {
                    self.run_prompt(action, form.get("v").trim().to_string());
                    None
                }
            },
            Dialog::Confirm { text, action } => match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                    self.run_confirmed(action);
                    None
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => None,
                _ => Some(Dialog::Confirm { text, action }),
            },
            Dialog::Links(mut state) => match key.code {
                KeyCode::Esc | KeyCode::Char('q') => match state.purpose {
                    LinksPurpose::TorrentFiles(form) => Some(Dialog::Add(AddMode::Torrent, form)),
                    LinksPurpose::Grabbed => None,
                },
                KeyCode::Up | KeyCode::Char('k') => {
                    state.cursor = state.cursor.saturating_sub(1);
                    Some(Dialog::Links(state))
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    state.cursor = (state.cursor + 1).min(state.items.len().saturating_sub(1));
                    Some(Dialog::Links(state))
                }
                KeyCode::Char(' ') => {
                    if let Some(item) = state.items.get_mut(state.cursor) {
                        item.1 = !item.1;
                    }
                    Some(Dialog::Links(state))
                }
                KeyCode::Char('a') => {
                    let all = state.items.iter().all(|i| i.1);
                    state.items.iter_mut().for_each(|i| i.1 = !all);
                    Some(Dialog::Links(state))
                }
                KeyCode::Enter => {
                    let chosen: Vec<String> = state.items.iter().filter(|i| i.1).map(|(l, _)| l.url.clone()).collect();
                    match state.purpose {
                        LinksPurpose::TorrentFiles(mut form) => {
                            for path in &chosen {
                                form.append("sources", &sources::quote_if_needed(path));
                            }
                            Some(Dialog::Add(AddMode::Torrent, form))
                        }
                        LinksPurpose::Grabbed => {
                            let template = NewDownload { start: true, ..NewDownload::default() };
                            let report = self.manager.add_items(chosen, &template);
                            self.toast(format!("Added {} download(s), {} skipped", report.ids.len(), report.errors.len()));
                            None
                        }
                    }
                }
                _ => Some(Dialog::Links(state)),
            },
            Dialog::Files(mut picker) => match picker.handle_key(key) {
                PickerEvent::None => Some(Dialog::Files(picker)),
                PickerEvent::Cancel => {
                    self.toast("Torrent skipped");
                    None
                }
                PickerEvent::Confirm => {
                    if picker.selected_count() == 0 {
                        picker.note = "Select at least one file".to_string();
                        Some(Dialog::Files(picker))
                    } else {
                        self.apply_picker(picker);
                        None
                    }
                }
            },
            Dialog::Help => match key.code {
                KeyCode::Esc | KeyCode::Char('q') | KeyCode::Enter | KeyCode::Char('?') => None,
                _ => Some(Dialog::Help),
            },
            Dialog::Log { scroll } => match key.code {
                KeyCode::Esc | KeyCode::Char('q') | KeyCode::Enter => None,
                KeyCode::Up | KeyCode::Char('k') => Some(Dialog::Log { scroll: scroll + 1 }),
                KeyCode::Down | KeyCode::Char('j') => Some(Dialog::Log { scroll: scroll.saturating_sub(1) }),
                _ => Some(Dialog::Log { scroll }),
            },
        };
    }

    fn fetch_video_info(&mut self, form: &mut Form) {
        let Some(url) = form.get("url").split_whitespace().next().map(str::to_string) else {
            form.note = "Enter a link first".into();
            return;
        };
        form.note = "Fetching video information…".into();
        let (cfg, paths, tx) = (self.manager.config(), self.manager.paths(), self.tx.clone());
        tokio::spawn(async move {
            let result = tools::fetch_video_info(&cfg, &paths, &url).await.map_err(|e| util::one_line(&e));
            let _ = tx.send(AppMsg::VideoInfo(result));
        });
    }

    /// Lists the `.torrent` files found in the usual folders so they can be picked.
    fn open_torrent_picker(&mut self, mut form: Form) -> Option<Dialog> {
        let cfg = self.manager.config();
        let mut folders: Vec<std::path::PathBuf> = vec![std::env::current_dir().unwrap_or_default(), cfg.download_dir.clone()];
        if let Some(dirs) = directories::UserDirs::new() {
            folders.extend(dirs.download_dir().map(|p| p.to_path_buf()));
            folders.extend(dirs.desktop_dir().map(|p| p.to_path_buf()));
            folders.push(dirs.home_dir().to_path_buf());
        }
        let mut found: Vec<(std::time::SystemTime, String)> = Vec::new();
        for folder in folders {
            for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.is_file() && detect::is_torrent_source(&path.to_string_lossy()) {
                    let modified = entry.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
                    let text = path.to_string_lossy().to_string();
                    if !found.iter().any(|(_, p)| *p == text) {
                        found.push((modified, text));
                    }
                }
            }
        }
        found.sort_by(|a, b| b.0.cmp(&a.0));
        found.truncate(300);
        if found.is_empty() {
            form.note = "No .torrent file found in the current, Downloads, Desktop or home folders".to_string();
            return Some(Dialog::Add(AddMode::Torrent, form));
        }
        let items = found.into_iter().map(|(_, url)| (Link { url }, false)).collect();
        Some(Dialog::Links(LinksState { items, cursor: 0, purpose: LinksPurpose::TorrentFiles(form) }))
    }

    /// Reads the metadata of every torrent in the background; the file picker opens as each
    /// one arrives.
    fn start_inspection(&mut self, items: Vec<String>, template: NewDownload) {
        let cfg = self.manager.config();
        for source in items {
            self.inspecting += 1;
            let (tx, cfg, template) = (self.tx.clone(), cfg.clone(), template.clone());
            tokio::spawn(async move {
                let read = tokio::time::timeout(std::time::Duration::from_secs(120), engine::inspect_torrent(&cfg, &source)).await;
                let result = match read {
                    Err(_) => Err("timed out waiting for the torrent metadata".to_string()),
                    Ok(r) => r.map_err(|e| util::one_line(&e)),
                };
                let _ = tx.send(AppMsg::TorrentListing { source, template, result });
            });
        }
        self.toast(format!("Reading {} torrent(s)… the file list opens when the metadata is received", self.inspecting));
    }

    fn apply_picker(&mut self, picker: FilePicker) {
        match picker.purpose {
            PickerPurpose::New { source, mut template } => {
                template.torrent_files = Some(picker.files);
                let report = self.manager.add_items(vec![source], &template);
                match report.errors.first() {
                    Some(e) => self.toast(e.clone()),
                    None => self.toast("Torrent added"),
                }
            }
            PickerPurpose::Existing(id) => {
                let selected: Vec<bool> = picker.files.iter().map(|f| f.selected).collect();
                self.manager.set_torrent_selection(id, &selected);
                self.toast("File selection updated");
            }
        }
    }

    fn open_files_of_selected(&mut self) {
        let Some(id) = self.selected_id() else { return };
        let Some(dl) = self.manager.lock().find(id).cloned() else { return };
        if dl.kind != Kind::Torrent {
            self.toast("Only torrents have a file list");
        } else if dl.files.is_empty() {
            self.toast("The file list is read when the torrent starts: try again in a few seconds");
        } else {
            let picker = FilePicker::new(dl.display_name(), dl.files.clone(), PickerPurpose::Existing(id));
            self.dialog = Some(Dialog::Files(picker));
        }
    }

    fn submit_add(&mut self, mode: AddMode, mut form: Form) -> Option<Dialog> {
        let cfg = self.manager.config();
        let built = match mode {
            AddMode::Direct => dialogs::build_direct(&form),
            AddMode::Video => dialogs::build_video(&form, &cfg),
            AddMode::Torrent => dialogs::build_torrent(&form),
        };
        match built {
            Err(e) => {
                form.note = util::one_line(&e);
                Some(Dialog::Add(mode, form))
            }
            Ok((items, template)) if mode == AddMode::Torrent && form.get_bool("choose") => {
                self.start_inspection(items, template);
                None
            }
            Ok((items, template)) => {
                let report = self.manager.add_items(items, &template);
                if report.ids.is_empty() {
                    form.note = report.errors.join(" | ");
                    return Some(Dialog::Add(mode, form));
                }
                let mut msg = format!("Added {} download(s)", report.ids.len());
                if !report.errors.is_empty() {
                    msg.push_str(&format!(", {} skipped: {}", report.errors.len(), report.errors[0]));
                }
                self.toast(msg);
                None
            }
        }
    }

    fn run_confirmed(&mut self, action: ConfirmAction) {
        match action {
            ConfirmAction::Quit => self.should_quit = true,
            ConfirmAction::Remove(ids, delete) => {
                self.manager.remove(&ids, delete);
                self.marked.clear();
            }
            ConfirmAction::ClearCompleted => self.manager.clear_completed(),
        }
    }

    fn run_prompt(&mut self, action: PromptAction, value: String) {
        match action {
            PromptAction::Search => {
                self.search = value;
                self.selected = 0;
            }
            PromptAction::SpeedLimit => {
                let kib: u64 = value.parse().unwrap_or(0);
                for id in self.targets() {
                    self.manager.set_speed_limit(id, kib);
                }
                self.toast(if kib == 0 { "Speed limit removed".to_string() } else { format!("Speed limit: {kib} KiB/s") });
            }
            PromptAction::Export => {
                let downloads = self.manager.lock().downloads.clone();
                match import::export(&value, &downloads) {
                    Ok(n) => self.toast(format!("Exported {n} link(s) to {value}")),
                    Err(e) => self.toast(util::one_line(&e)),
                }
            }
            PromptAction::Import => {
                if value.is_empty() {
                    return;
                }
                let (manager, tx) = (self.manager.clone(), self.tx.clone());
                tokio::spawn(async move {
                    let msg = match engine::http::build_client(&manager.config()) {
                        Err(e) => util::one_line(&e),
                        Ok(client) => match import::load(&value, &client).await {
                            Err(e) => format!("Import failed: {}", util::one_line(&e)),
                            Ok(reqs) => {
                                let report = manager.add_many(reqs);
                                format!("Imported {} download(s), {} skipped", report.ids.len(), report.errors.len())
                            }
                        },
                    };
                    let _ = tx.send(AppMsg::Toast(msg));
                });
            }
            PromptAction::GrabLinks => {
                let mut parts = value.split_whitespace();
                let Some(page) = parts.next().map(str::to_string) else { return };
                let exts = parts.collect::<Vec<_>>().join(",");
                let (cfg, tx) = (self.manager.config(), self.tx.clone());
                self.toast("Reading the page…");
                tokio::spawn(async move {
                    let result = match engine::http::build_client(&cfg) {
                        Err(e) => Err(util::one_line(&e)),
                        Ok(client) => spider::grab(&client, &cfg.user_agent, &page, &exts).await.map_err(|e| util::one_line(&e)),
                    };
                    let _ = tx.send(AppMsg::Links(result));
                });
            }
        }
    }

    /// Adds links passed on the command line.
    pub fn add_startup(&mut self, urls: Vec<String>) {
        let template = NewDownload { start: true, ..NewDownload::default() };
        let items: Vec<String> = urls.iter().map(|u| sources::normalize(u)).collect();
        let report = self.manager.add_items(items, &template);
        if !report.errors.is_empty() {
            self.manager.log(LogLevel::Warn, report.errors.join("; "));
        }
        self.toast(format!("Added {} download(s) from the command line", report.ids.len()));
    }
}

/// Counts used by the sidebar.
pub fn count_for(st: &State, filter: Filter) -> usize {
    st.downloads.iter().filter(|d| filter.matches(d)).count()
}
