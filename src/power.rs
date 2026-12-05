//! Cross-platform power actions executed when the queue is finished.

use std::process::Command;

use anyhow::{bail, Result};

use crate::config::PostAction;

fn run(program: &str, args: &[&str]) -> Result<()> {
    let status = Command::new(program).args(args).status()?;
    if !status.success() {
        bail!("{program} exited with {status}");
    }
    Ok(())
}

/// Executes a power action. `Exit` is handled by the caller.
pub fn execute(action: PostAction) -> Result<()> {
    match action {
        PostAction::None | PostAction::Exit => Ok(()),
        PostAction::Shutdown => {
            if cfg!(target_os = "windows") {
                run("shutdown", &["/s", "/t", "0"])
            } else if cfg!(target_os = "macos") {
                run("osascript", &["-e", "tell app \"System Events\" to shut down"])
            } else {
                run("systemctl", &["poweroff"]).or_else(|_| run("shutdown", &["-h", "now"]))
            }
        }
        PostAction::Sleep => {
            if cfg!(target_os = "windows") {
                run("rundll32.exe", &["powrprof.dll,SetSuspendState", "0,1,0"])
            } else if cfg!(target_os = "macos") {
                run("pmset", &["sleepnow"])
            } else {
                run("systemctl", &["suspend"])
            }
        }
        PostAction::Hibernate => {
            if cfg!(target_os = "windows") {
                run("shutdown", &["/h"])
            } else if cfg!(target_os = "macos") {
                run("pmset", &["sleepnow"])
            } else {
                run("systemctl", &["hibernate"])
            }
        }
    }
}
