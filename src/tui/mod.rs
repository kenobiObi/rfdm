//! Terminal user interface.

mod app;
mod dialogs;
mod form;
mod picker;
mod ui;

use std::io::{stdout, Stdout};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use crossterm::event::{DisableBracketedPaste, EnableBracketedPaste, EventStream};
use crossterm::execute;
use crossterm::terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen};
use futures_util::StreamExt;
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use tokio::sync::mpsc::unbounded_channel;

use crate::clipboard;
use crate::manager::Manager;
use app::{App, AppMsg};

type Term = Terminal<CrosstermBackend<Stdout>>;

fn setup() -> Result<Term> {
    enable_raw_mode()?;
    let mut out = stdout();
    execute!(out, EnterAlternateScreen, EnableBracketedPaste)?;
    Ok(Terminal::new(CrosstermBackend::new(out))?)
}

fn restore() {
    let _ = disable_raw_mode();
    let _ = execute!(stdout(), DisableBracketedPaste, LeaveAlternateScreen);
}

/// Runs the interface until the user quits.
pub async fn run(manager: Manager, urls: Vec<String>) -> Result<()> {
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore();
        previous_hook(info);
    }));
    let mut terminal = setup()?;

    let (tx, mut rx) = unbounded_channel::<AppMsg>();
    let watching = Arc::new(AtomicBool::new(manager.config().clipboard_monitor));
    let (clip_tx, mut clip_rx) = unbounded_channel::<String>();
    clipboard::watch(watching.clone(), clip_tx);
    {
        let tx = tx.clone();
        tokio::spawn(async move {
            while let Some(text) = clip_rx.recv().await {
                if tx.send(AppMsg::Clipboard(text)).is_err() {
                    break;
                }
            }
        });
    }

    let mut app = App::new(manager, tx, watching);
    if !urls.is_empty() {
        app.add_startup(urls);
    }
    let mut events = EventStream::new();
    let mut tick = tokio::time::interval(Duration::from_millis(200));
    let result: Result<()> = loop {
        if let Err(e) = terminal.draw(|f| ui::draw(f, &mut app)) {
            break Err(e.into());
        }
        tokio::select! {
            _ = tick.tick() => app.on_tick(),
            event = events.next() => match event {
                Some(Ok(ev)) => app.on_event(ev),
                Some(Err(e)) => break Err(e.into()),
                None => break Ok(()),
            },
            Some(msg) = rx.recv() => app.on_msg(msg),
        }
        if app.should_quit {
            break Ok(());
        }
    };
    restore();
    result
}
