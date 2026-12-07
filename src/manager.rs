//! The download manager: owns the list of downloads, runs engines, applies the queue policy,
//! bandwidth limits, schedule and post-completion actions.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::category::Category;
use crate::config::{Config, Paths, PostAction};
use crate::detect;
use crate::engine::{self, Event, Job, Meta, Outcome, Progress};
use crate::limiter::RateLimiter;
use crate::logging;
use crate::model::{Download, DownloadId, Kind, NewDownload, Status};
use crate::{batch, power, scheduler, store, util};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone)]
pub struct LogEntry {
    pub time: i64,
    pub level: LogLevel,
    pub message: String,
}

#[derive(Debug, Clone, Copy)]
pub struct PendingAction {
    pub action: PostAction,
    pub deadline: Instant,
}

struct Running {
    cancel: CancellationToken,
    progress: Arc<Progress>,
    task_limiter: Arc<RateLimiter>,
    handle: Option<JoinHandle<()>>,
    last_bytes: u64,
    last_tick: Instant,
    speed: f64,
}

/// Everything the UI needs to read, protected by one mutex.
pub struct State {
    pub downloads: Vec<Download>,
    pub config: Config,
    pub log: VecDeque<LogEntry>,
    pub speed_history: VecDeque<u64>,
    pub total_speed: u64,
    pub pending_action: Option<PendingAction>,
    pub exit_requested: bool,
    pub bell_pending: bool,
    pub schedule_open: bool,
    shutting_down: bool,
    next_id: u64,
    running: HashMap<DownloadId, Running>,
    dirty: bool,
    last_save: Instant,
    activity: bool,
}

impl State {
    pub fn find(&self, id: DownloadId) -> Option<&Download> {
        self.downloads.iter().find(|d| d.id == id)
    }

    fn find_mut(&mut self, id: DownloadId) -> Option<&mut Download> {
        self.downloads.iter_mut().find(|d| d.id == id)
    }

    pub fn push_log(&mut self, level: LogLevel, message: impl Into<String>) {
        let message = message.into();
        logging::log(
            match level {
                LogLevel::Info => "INFO",
                LogLevel::Warn => "WARN",
                LogLevel::Error => "ERROR",
            },
            &message,
        );
        self.log.push_back(LogEntry { time: util::now_ts(), level, message });
        while self.log.len() > 300 {
            self.log.pop_front();
        }
    }

    pub fn active_count(&self) -> usize {
        self.downloads.iter().filter(|d| d.status.is_active()).count()
    }
}

struct Inner {
    state: Mutex<State>,
    tx: mpsc::UnboundedSender<Event>,
    global_limiter: Arc<RateLimiter>,
    paths: Arc<Paths>,
}

#[derive(Clone)]
pub struct Manager {
    inner: Arc<Inner>,
}

/// Result of adding several links at once.
#[derive(Debug, Default)]
pub struct AddReport {
    pub ids: Vec<DownloadId>,
    pub errors: Vec<String>,
}

impl Manager {
    pub fn new(paths: Arc<Paths>, config: Config) -> Result<(Manager, mpsc::UnboundedReceiver<Event>)> {
        let (mut downloads, next_id) = store::load(&paths)?;
        for d in &mut downloads {
            if d.status.is_active() {
                d.status = if config.resume_on_start { Status::Queued } else { Status::Paused };
            }
            d.speed = 0;
            d.eta = None;
        }
        downloads.sort_by_key(|d| d.position);
        let (tx, rx) = mpsc::unbounded_channel();
        let global_limiter = Arc::new(RateLimiter::new(config.traffic.limit_bps()));
        let schedule_open = scheduler::is_open_now(&config.schedule);
        let state = State {
            downloads,
            config,
            log: VecDeque::new(),
            speed_history: VecDeque::new(),
            total_speed: 0,
            pending_action: None,
            exit_requested: false,
            bell_pending: false,
            schedule_open,
            shutting_down: false,
            next_id,
            running: HashMap::new(),
            dirty: false,
            last_save: Instant::now(),
            activity: false,
        };
        let manager = Manager { inner: Arc::new(Inner { state: Mutex::new(state), tx, global_limiter, paths }) };
        Ok((manager, rx))
    }

    pub fn lock(&self) -> MutexGuard<'_, State> {
        self.inner.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn paths(&self) -> Arc<Paths> {
        self.inner.paths.clone()
    }

    pub fn config(&self) -> Config {
        self.lock().config.clone()
    }

    /// Spawns the background task that processes engine events and periodic ticks.
    pub fn start(&self, mut rx: mpsc::UnboundedReceiver<Event>) -> JoinHandle<()> {
        let this = self.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_millis(500));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    Some(event) = rx.recv() => this.handle_event(event),
                    _ = ticker.tick() => this.on_tick(),
                }
            }
        })
    }

    // ---------------------------------------------------------------- adding

    /// Adds a list of links, magnet links and `.torrent` files. Batch patterns are expanded
    /// for ordinary links; local `.torrent` files are copied into the application data folder
    /// so that the download keeps working if the original file is moved.
    pub fn add_items(&self, items: Vec<String>, template: &NewDownload) -> AddReport {
        let mut report = AddReport::default();
        let mut st = self.lock();
        for item in items {
            let urls = if detect::is_torrent_source(&item) {
                vec![item.clone()]
            } else {
                match batch::expand(&item) {
                    Ok(u) => u,
                    Err(e) => {
                        report.errors.push(format!("{item}: {e}"));
                        continue;
                    }
                }
            };
            for url in urls {
                let label = util::truncate_middle(&url, 60);
                let prepared = match prepare_source(&self.inner.paths, &url) {
                    Ok(u) => u,
                    Err(e) => {
                        report.errors.push(format!("{label}: {e}"));
                        continue;
                    }
                };
                let mut req = template.clone();
                req.url = prepared;
                match add_locked(&mut st, req) {
                    Ok(id) => report.ids.push(id),
                    Err(e) => report.errors.push(format!("{label}: {e}")),
                }
            }
        }
        if !report.ids.is_empty() {
            st.push_log(LogLevel::Info, format!("Added {} download(s)", report.ids.len()));
        }
        self.pump(&mut st);
        report
    }

    /// Adds already-built requests (imports, metalinks, browser integration).
    pub fn add_many(&self, reqs: Vec<NewDownload>) -> AddReport {
        let mut report = AddReport::default();
        let mut st = self.lock();
        for req in reqs {
            let label = util::truncate_middle(&req.url, 60);
            let mut req = req;
            match prepare_source(&self.inner.paths, &req.url) {
                Ok(u) => req.url = u,
                Err(e) => {
                    report.errors.push(format!("{label}: {e}"));
                    continue;
                }
            }
            match add_locked(&mut st, req) {
                Ok(id) => report.ids.push(id),
                Err(e) => report.errors.push(format!("{label}: {e}")),
            }
        }
        self.pump(&mut st);
        report
    }

    // --------------------------------------------------------------- control

    pub fn pause(&self, id: DownloadId) {
        let mut st = self.lock();
        pause_locked(&mut st, id);
    }

    pub fn resume(&self, id: DownloadId) {
        let mut st = self.lock();
        resume_locked(&mut st, id);
        self.pump(&mut st);
    }

    /// Toggles between pause and resume depending on the current status.
    pub fn toggle(&self, id: DownloadId) {
        let status = self.lock().find(id).map(|d| d.status);
        match status {
            Some(Status::Paused) | Some(Status::Failed) => self.resume(id),
            Some(Status::Completed) | None => {}
            Some(_) => self.pause(id),
        }
    }

    pub fn pause_all(&self) {
        let mut st = self.lock();
        let ids: Vec<_> = st.downloads.iter().filter(|d| matches!(d.status, Status::Queued) || d.status.is_active()).map(|d| d.id).collect();
        for id in ids {
            pause_locked(&mut st, id);
        }
    }

    pub fn resume_all(&self) {
        let mut st = self.lock();
        let ids: Vec<_> = st.downloads.iter().filter(|d| matches!(d.status, Status::Paused | Status::Failed)).map(|d| d.id).collect();
        for id in ids {
            resume_locked(&mut st, id);
        }
        self.pump(&mut st);
    }

    pub fn remove(&self, ids: &[DownloadId], delete_files: bool) {
        let mut st = self.lock();
        for &id in ids {
            let Some(pos) = st.downloads.iter().position(|d| d.id == id) else { continue };
            let dl = st.downloads.remove(pos);
            let handle = st.running.get_mut(&id).and_then(|r| {
                r.cancel.cancel();
                r.handle.take()
            });
            if delete_files {
                tokio::spawn(async move {
                    if let Some(h) = handle {
                        let _ = h.await;
                    }
                    delete_files_of(&dl);
                });
            }
        }
        st.dirty = true;
        self.pump(&mut st);
    }

    /// Changes which files of a torrent are downloaded. A running torrent is restarted to apply
    /// the change; a finished one downloads the newly selected files.
    pub fn set_torrent_selection(&self, id: DownloadId, selected: &[bool]) {
        let mut st = self.lock();
        let mut restart = false;
        if let Some(dl) = st.find_mut(id) {
            if dl.files.len() != selected.len() {
                return;
            }
            let newly_selected = dl.files.iter().zip(selected).any(|(f, &s)| s && !f.selected);
            for (f, &s) in dl.files.iter_mut().zip(selected) {
                f.selected = s;
            }
            let total: u64 = dl.files.iter().filter(|f| f.selected && !f.is_padding()).map(|f| f.size).sum();
            dl.total = Some(total);
            if dl.status.is_active() {
                dl.status = Status::Queued;
                restart = true;
            } else if dl.status == Status::Completed && newly_selected {
                dl.status = Status::Queued;
                dl.completed_at = None;
            }
        }
        if restart {
            if let Some(run) = st.running.get(&id) {
                run.cancel.cancel();
            }
        }
        st.dirty = true;
        self.pump(&mut st);
    }

    /// Throws away partial data and downloads the file again from scratch.
    pub fn restart(&self, id: DownloadId) {
        let mut st = self.lock();
        if let Some(run) = st.running.get(&id) {
            run.cancel.cancel();
        }
        if let Some(dl) = st.find_mut(id) {
            if !dl.part_path().as_os_str().is_empty() && !dl.name.is_empty() {
                let _ = std::fs::remove_file(dl.part_path());
            }
            dl.name.clear();
            dl.total = None;
            dl.downloaded = 0;
            dl.pieces.clear();
            dl.error = None;
            dl.completed_at = None;
            dl.etag = None;
            dl.last_modified = None;
            dl.status = Status::Queued;
        }
        st.dirty = true;
        self.pump(&mut st);
    }

    /// Moves a download up (`-1`) or down (`+1`) in the queue.
    pub fn move_by(&self, id: DownloadId, delta: i32) {
        let mut st = self.lock();
        let Some(i) = st.downloads.iter().position(|d| d.id == id) else { return };
        let j = i as i64 + delta as i64;
        if j < 0 || j as usize >= st.downloads.len() {
            return;
        }
        let j = j as usize;
        let (pi, pj) = (st.downloads[i].position, st.downloads[j].position);
        st.downloads.swap(i, j);
        st.downloads[i].position = pi;
        st.downloads[j].position = pj;
        st.dirty = true;
    }

    pub fn set_speed_limit(&self, id: DownloadId, kib: u64) {
        let mut st = self.lock();
        if let Some(run) = st.running.get(&id) {
            run.task_limiter.set_rate(kib * 1024);
        }
        if let Some(dl) = st.find_mut(id) {
            dl.speed_limit_kib = kib;
        }
        st.dirty = true;
    }

    /// Edits a download in place (properties dialog).
    pub fn update_download(&self, id: DownloadId, f: impl FnOnce(&mut Download)) {
        let mut st = self.lock();
        if let Some(dl) = st.find_mut(id) {
            f(dl);
        }
        st.dirty = true;
    }

    pub fn retry_failed(&self) {
        let mut st = self.lock();
        let ids: Vec<_> = st.downloads.iter().filter(|d| d.status == Status::Failed).map(|d| d.id).collect();
        for id in ids {
            resume_locked(&mut st, id);
        }
        self.pump(&mut st);
    }

    /// Removes every completed download from the list (files stay on disk).
    pub fn clear_completed(&self) {
        let mut st = self.lock();
        st.downloads.retain(|d| d.status != Status::Completed);
        st.dirty = true;
    }

    pub fn set_config(&self, config: Config) -> Result<()> {
        config.save(&self.inner.paths)?;
        let mut st = self.lock();
        st.config = config;
        st.schedule_open = scheduler::is_open_now(&st.config.schedule);
        st.dirty = true;
        self.apply_limits(&st);
        self.pump(&mut st);
        Ok(())
    }

    /// Cycles the global traffic mode (unlimited → high → medium → low → custom).
    pub fn cycle_traffic_mode(&self) {
        let mut cfg = self.config();
        cfg.traffic.mode = cfg.traffic.mode.next();
        let label = cfg.traffic.mode.label();
        if self.set_config(cfg).is_ok() {
            self.log(LogLevel::Info, format!("Traffic mode: {label}"));
        }
    }

    pub fn log(&self, level: LogLevel, message: impl Into<String>) {
        self.lock().push_log(level, message);
    }

    pub fn cancel_pending_action(&self) {
        let mut st = self.lock();
        if st.pending_action.take().is_some() {
            st.push_log(LogLevel::Info, "Scheduled action cancelled");
        }
    }

    // ------------------------------------------------------------- internals

    fn apply_limits(&self, st: &State) {
        let mut limit = st.config.traffic.limit_bps();
        let sched = &st.config.schedule;
        if sched.enabled && sched.limit_kib > 0 {
            let s = sched.limit_kib * 1024;
            limit = if limit == 0 { s } else { limit.min(s) };
        }
        self.inner.global_limiter.set_rate(limit);
    }

    /// Starts queued downloads while there are free slots.
    fn pump(&self, st: &mut State) {
        if !st.schedule_open || st.shutting_down {
            return;
        }
        let free = st.config.max_active.max(1).saturating_sub(st.running.len());
        if free == 0 {
            return;
        }
        let mut candidates: Vec<(u64, DownloadId)> = st
            .downloads
            .iter()
            .filter(|d| d.status == Status::Queued && !st.running.contains_key(&d.id))
            .map(|d| (d.position, d.id))
            .collect();
        candidates.sort_unstable();
        for (_, id) in candidates.into_iter().take(free) {
            self.start_task(st, id);
        }
    }

    fn start_task(&self, st: &mut State, id: DownloadId) {
        let config = Arc::new(st.config.clone());
        let Some(dl) = st.find_mut(id) else { return };
        dl.status = Status::Connecting;
        dl.error = None;
        dl.detail.clear();
        let snapshot = dl.clone();
        let progress = Progress::new(&snapshot);
        let task_limiter = Arc::new(RateLimiter::new(snapshot.speed_limit_kib * 1024));
        let cancel = CancellationToken::new();
        let job = Job {
            dl: snapshot,
            progress: progress.clone(),
            global_limiter: self.inner.global_limiter.clone(),
            task_limiter: task_limiter.clone(),
            cancel: cancel.clone(),
            config,
            paths: self.inner.paths.clone(),
            events: self.inner.tx.clone(),
        };
        let tx = self.inner.tx.clone();
        let handle = tokio::spawn(async move {
            let inner = tokio::spawn(engine::run(job));
            let result = match inner.await {
                Ok(r) => r,
                Err(e) => Err(anyhow!("internal error: {e}")),
            };
            let _ = tx.send(Event::Finished(id, result));
        });
        st.running.insert(
            id,
            Running { cancel, progress, task_limiter, handle: Some(handle), last_bytes: 0, last_tick: Instant::now(), speed: 0.0 },
        );
        st.activity = true;
        st.dirty = true;
    }

    fn handle_event(&self, event: Event) {
        let mut st = self.lock();
        match event {
            Event::Meta(id, meta) => {
                if let Some(dl) = st.find_mut(id) {
                    apply_meta(dl, meta);
                }
                st.dirty = true;
            }
            Event::Finished(id, result) => {
                // Take the final state of the progress counters before dropping the task.
                if let Some(mut run) = st.running.remove(&id) {
                    let State { downloads, .. } = &mut *st;
                    if let Some(dl) = downloads.iter_mut().find(|d| d.id == id) {
                        sync_download(dl, &mut run, Instant::now());
                    }
                }
                let shutting_down = st.shutting_down;
                let video_defaults = st.config.video.defaults.clone();
                let mut completed: Option<Download> = None;
                let mut log: Option<(LogLevel, String)> = None;
                if let Some(dl) = st.find_mut(id) {
                    dl.speed = 0;
                    dl.eta = None;
                    dl.active_connections = 0;
                    match result {
                        Ok(Outcome::Completed) => {
                            dl.status = Status::Completed;
                            dl.completed_at = Some(util::now_ts());
                            dl.downloaded = dl.total.unwrap_or(dl.downloaded);
                            dl.pieces.clear();
                            dl.detail.clear();
                            dl.error = None;
                            completed = Some(dl.clone());
                        }
                        Ok(Outcome::Paused) => {
                            if dl.status.is_active() && !shutting_down {
                                dl.status = Status::Paused;
                            }
                        }
                        Ok(Outcome::SwitchToVideo) => {
                            dl.kind = Kind::Video;
                            dl.detect_video = false;
                            dl.name.clear();
                            dl.downloaded = 0;
                            dl.total = None;
                            dl.pieces.clear();
                            dl.status = Status::Queued;
                            dl.video = dl.video.take().or(Some(video_defaults.clone()));
                            log = Some((LogLevel::Info, format!("{} is a web page: using the video engine", util::truncate_middle(&dl.url, 60))));
                        }
                        Err(e) => {
                            let msg = util::one_line(&e);
                            dl.status = Status::Failed;
                            dl.error = Some(msg.clone());
                            log = Some((LogLevel::Error, format!("{}: {msg}", util::truncate_middle(&dl.display_name(), 50))));
                        }
                    }
                }
                if let Some((level, msg)) = log {
                    st.push_log(level, msg);
                }
                if let Some(dl) = completed {
                    on_completed(&mut st, &dl);
                }
                st.dirty = true;
                self.pump(&mut st);
            }
        }
    }

    fn on_tick(&self) {
        let mut st = self.lock();
        let now = Instant::now();

        // Progress, speed and ETA of running downloads.
        let mut total_speed = 0u64;
        {
            let State { downloads, running, .. } = &mut *st;
            for (id, run) in running.iter_mut() {
                if let Some(dl) = downloads.iter_mut().find(|d| d.id == *id) {
                    sync_download(dl, run, now);
                    total_speed += dl.speed;
                }
            }
        }
        st.total_speed = total_speed;
        st.speed_history.push_back(total_speed);
        while st.speed_history.len() > 120 {
            st.speed_history.pop_front();
        }
        if !st.running.is_empty() {
            st.dirty = true;
        }

        // Schedule window.
        let open = scheduler::is_open_now(&st.config.schedule);
        if st.schedule_open && !open {
            st.push_log(LogLevel::Info, "Schedule window closed: downloads are waiting");
            let ids: Vec<_> = st.running.keys().copied().collect();
            for id in ids {
                if let Some(run) = st.running.get(&id) {
                    run.cancel.cancel();
                }
                if let Some(dl) = st.find_mut(id) {
                    dl.status = Status::Queued;
                    dl.detail = "Waiting for the schedule".into();
                }
            }
        } else if !st.schedule_open && open {
            st.push_log(LogLevel::Info, "Schedule window opened: downloads resume");
        }
        st.schedule_open = open;
        self.apply_limits(&st);
        self.pump(&mut st);

        // Post-queue action.
        let queued = st.downloads.iter().any(|d| d.status == Status::Queued);
        if !st.running.is_empty() {
            st.activity = true;
        } else if !queued && st.activity {
            st.activity = false;
            let action = st.config.after_queue;
            if action != PostAction::None && st.pending_action.is_none() {
                st.pending_action = Some(PendingAction { action, deadline: now + Duration::from_secs(30) });
                st.push_log(LogLevel::Warn, format!("Queue finished: '{}' in 30 seconds", action.label()));
            }
        }
        if let Some(p) = st.pending_action {
            if !st.running.is_empty() {
                st.pending_action = None;
            } else if now >= p.deadline {
                st.pending_action = None;
                match p.action {
                    PostAction::Exit => st.exit_requested = true,
                    PostAction::None => {}
                    other => {
                        // Persist first: the machine may go down immediately.
                        let _ = store::save(&self.inner.paths, &st.downloads, st.next_id);
                        std::thread::spawn(move || {
                            if let Err(e) = power::execute(other) {
                                logging::log("ERROR", &format!("power action failed: {e:#}"));
                            }
                        });
                    }
                }
            }
        }

        // Persistence.
        if st.dirty && now.duration_since(st.last_save) >= Duration::from_secs(3) {
            if let Err(e) = store::save(&self.inner.paths, &st.downloads, st.next_id) {
                logging::log("ERROR", &format!("cannot save the download list: {e:#}"));
            }
            st.dirty = false;
            st.last_save = now;
        }
    }

    /// Stops every running download (keeping partial data) and saves the list.
    pub async fn shutdown(&self) {
        let handles: Vec<JoinHandle<()>> = {
            let mut st = self.lock();
            st.shutting_down = true;
            st.running
                .values_mut()
                .filter_map(|r| {
                    r.cancel.cancel();
                    r.handle.take()
                })
                .collect()
        };
        for handle in handles {
            let _ = tokio::time::timeout(Duration::from_secs(5), handle).await;
        }
        let mut st = self.lock();
        let now = Instant::now();
        {
            let State { downloads, running, .. } = &mut *st;
            for (id, run) in running.iter_mut() {
                if let Some(dl) = downloads.iter_mut().find(|d| d.id == *id) {
                    sync_download(dl, run, now);
                }
            }
        }
        if let Err(e) = store::save(&self.inner.paths, &st.downloads, st.next_id) {
            logging::log("ERROR", &format!("cannot save the download list: {e:#}"));
        }
    }
}

// ------------------------------------------------------------------ helpers

fn add_locked(st: &mut State, req: NewDownload) -> Result<DownloadId> {
    let mut url = req.url.trim().to_string();
    if url.is_empty() {
        bail!("empty link");
    }
    let (kind, detect_video) =
        detect::classify(&url, req.kind).ok_or_else(|| anyhow!("unsupported or invalid link"))?;

    // Credentials embedded in the URL become explicit fields.
    let (mut username, mut password) = (req.username.clone(), req.password.clone());
    if kind == Kind::Http || kind == Kind::Ftp {
        if let Ok(mut parsed) = Url::parse(&url) {
            if !parsed.username().is_empty() {
                let dec = |s: &str| percent_encoding::percent_decode_str(s).decode_utf8_lossy().to_string();
                username.get_or_insert_with(|| dec(parsed.username()));
                if password.is_none() {
                    password = parsed.password().map(dec);
                }
                let _ = parsed.set_username("");
                let _ = parsed.set_password(None);
                url = parsed.to_string();
            }
        }
    }

    let magnet = detect::parse_magnet(&url);
    let same_torrent = |other: &str| match (&magnet, detect::parse_magnet(other)) {
        (Some(a), Some(b)) => a.info_hash.is_some() && a.info_hash == b.info_hash,
        _ => false,
    };
    if let Some(existing) = st
        .downloads
        .iter()
        .find(|d| (d.url == url || same_torrent(&d.url)) && !matches!(d.status, Status::Completed | Status::Failed))
    {
        bail!("already in the list (#{})", existing.id);
    }

    let cfg = &st.config;
    // A magnet link may carry a display name, shown until the real metadata is known.
    let requested_name = req.name.clone().or_else(|| magnet.as_ref().and_then(|m| m.name.clone()));
    let name = requested_name.as_deref().map(util::sanitize_filename).unwrap_or_default();
    let category = if !name.is_empty() {
        Category::from_name(&name)
    } else {
        match kind {
            Kind::Torrent => Category::Torrent,
            Kind::Video => Category::Video,
            _ => Category::Other,
        }
    };
    let dir_fixed = req.dir.is_some();
    let dir = req.dir.clone().unwrap_or_else(|| {
        if cfg.organize_by_category {
            cfg.download_dir.join(category.folder())
        } else {
            cfg.download_dir.clone()
        }
    });
    let video = match (kind, req.video.clone()) {
        (Kind::Video, v) => Some(v.unwrap_or_else(|| cfg.video.defaults.clone())),
        (_, Some(v)) if detect_video => Some(v),
        _ => None,
    };
    let id = st.next_id;
    st.next_id += 1;
    let dl = Download {
        id,
        url,
        mirrors: req.mirrors.clone(),
        kind,
        detect_video,
        name,
        dir,
        dir_fixed,
        category,
        total: req.expected_size,
        downloaded: 0,
        status: if req.start { Status::Queued } else { Status::Paused },
        error: None,
        resumable: false,
        etag: None,
        last_modified: None,
        pieces: Vec::new(),
        connections: req.connections.unwrap_or(cfg.default_connections).clamp(1, 32),
        speed_limit_kib: req.speed_limit_kib,
        referer: req.referer.clone().filter(|s| !s.is_empty()),
        user_agent: req.user_agent.clone().filter(|s| !s.is_empty()),
        cookies: req.cookies.clone().filter(|s| !s.is_empty()),
        headers: req.headers.clone(),
        username: username.filter(|s| !s.is_empty()),
        password: password.filter(|s| !s.is_empty()),
        checksum: req.checksum.clone(),
        video,
        files: req.torrent_files.clone().unwrap_or_default(),
        added_at: util::now_ts(),
        completed_at: None,
        position: id,
        speed: 0,
        eta: None,
        detail: String::new(),
        active_connections: 0,
    };
    st.downloads.push(dl);
    st.dirty = true;
    Ok(id)
}

fn pause_locked(st: &mut State, id: DownloadId) {
    if let Some(run) = st.running.get(&id) {
        run.cancel.cancel();
    }
    if let Some(dl) = st.find_mut(id) {
        if matches!(dl.status, Status::Queued) || dl.status.is_active() {
            dl.status = Status::Paused;
            dl.speed = 0;
            dl.eta = None;
        }
    }
    st.dirty = true;
}

fn resume_locked(st: &mut State, id: DownloadId) {
    if let Some(dl) = st.find_mut(id) {
        if matches!(dl.status, Status::Paused | Status::Failed) {
            dl.status = Status::Queued;
            dl.error = None;
            dl.detail.clear();
        }
    }
    st.dirty = true;
}

fn apply_meta(dl: &mut Download, meta: Meta) {
    if meta.reset {
        dl.downloaded = 0;
        dl.pieces.clear();
    }
    if let Some(name) = meta.name {
        dl.name = name;
    }
    if let Some(dir) = meta.dir {
        dl.dir = dir;
    }
    if let Some(category) = meta.category {
        dl.category = category;
    }
    if let Some(total) = meta.total {
        dl.total = Some(total);
    }
    if let Some(r) = meta.resumable {
        dl.resumable = r;
    }
    if meta.etag.is_some() {
        dl.etag = meta.etag;
    }
    if meta.last_modified.is_some() {
        dl.last_modified = meta.last_modified;
    }
    if let Some(pieces) = meta.pieces {
        dl.pieces = pieces;
    }
    if let Some(files) = meta.files {
        // Keep the user's selection when the file list is the same as before.
        let same = dl.files.len() == files.len() && dl.files.iter().zip(&files).all(|(a, b)| a.path == b.path && a.size == b.size);
        if !same {
            dl.files = files;
        }
    }
}

/// Copies live progress counters into the download record and updates speed/ETA/status.
fn sync_download(dl: &mut Download, run: &mut Running, now: Instant) {
    use std::sync::atomic::Ordering::Relaxed;
    let p = &run.progress;
    let done = p.downloaded.load(Relaxed);
    let total = p.total.load(Relaxed);
    let connections = p.connections.load(Relaxed);

    let dt = now.duration_since(run.last_tick).as_secs_f64().max(0.001);
    if p.external_speed.load(Relaxed) {
        dl.speed = p.speed.load(Relaxed);
        let eta = p.eta.load(Relaxed);
        dl.eta = (eta != u64::MAX).then_some(eta);
    } else {
        let instant = if done >= run.last_bytes { (done - run.last_bytes) as f64 / dt } else { 0.0 };
        run.speed = if run.speed == 0.0 { instant } else { run.speed * 0.6 + instant * 0.4 };
        dl.speed = run.speed as u64;
        dl.eta = if dl.speed > 0 && total > done { Some((total - done) / dl.speed) } else { None };
    }
    run.last_bytes = done;
    run.last_tick = now;

    dl.downloaded = done;
    if total > 0 {
        dl.total = Some(total);
    }
    dl.active_connections = connections;
    if p.has_pieces() {
        dl.pieces = p.piece_snapshot();
    }
    dl.detail = p.detail();
    if dl.status.is_active() {
        dl.status = if p.processing.load(Relaxed) {
            Status::Processing
        } else if done > 0 || connections > 0 {
            Status::Downloading
        } else if dl.status == Status::Processing {
            Status::Downloading
        } else {
            dl.status
        };
    }
}

fn delete_files_of(dl: &Download) {
    if dl.name.is_empty() {
        return;
    }
    let _ = std::fs::remove_file(dl.part_path());
    let path: PathBuf = dl.final_path();
    if path.is_dir() {
        // Torrent folders and playlists: only remove what the download itself created.
        if matches!(dl.kind, Kind::Torrent | Kind::Video) {
            let _ = std::fs::remove_dir_all(&path);
        }
    } else {
        let _ = std::fs::remove_file(&path);
    }
}

/// Validates a link and, for local `.torrent` files, stores a private copy of the file.
fn prepare_source(paths: &Paths, url: &str) -> Result<String> {
    if !detect::is_torrent_source(url) || url.starts_with("magnet:") || url.contains("://") {
        return Ok(url.to_string());
    }
    let path = std::path::Path::new(url);
    let bytes = std::fs::read(path).map_err(|e| anyhow!("cannot read the .torrent file: {e}"))?;
    if bytes.first() != Some(&b'd') {
        bail!("not a valid .torrent file");
    }
    std::fs::create_dir_all(&paths.torrent_dir)?;
    let digest = {
        use sha1::Digest;
        hex::encode(&sha1::Sha1::digest(&bytes)[..6])
    };
    let file_name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "file.torrent".into());
    let copy = paths.torrent_dir.join(format!("{digest}-{}", util::sanitize_filename(&file_name)));
    std::fs::write(&copy, &bytes)?;
    Ok(copy.to_string_lossy().to_string())
}

/// Bell, log entry and user command after a successful download.
fn on_completed(st: &mut State, dl: &Download) {
    st.push_log(LogLevel::Info, format!("Completed: {}", dl.display_name()));
    if st.config.bell_on_complete {
        st.bell_pending = true;
    }
    let command = st.config.on_complete_command.trim().to_string();
    if command.is_empty() {
        return;
    }
    let mut cmd = if cfg!(windows) {
        let mut c = std::process::Command::new("cmd");
        c.arg("/C").arg(&command);
        c
    } else {
        let mut c = std::process::Command::new("sh");
        c.arg("-c").arg(&command);
        c
    };
    cmd.env("RFDM_PATH", dl.final_path())
        .env("RFDM_NAME", &dl.name)
        .env("RFDM_URL", &dl.url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if let Err(e) = cmd.spawn() {
        st.push_log(LogLevel::Error, format!("Cannot run the completion command: {e}"));
    }
}
