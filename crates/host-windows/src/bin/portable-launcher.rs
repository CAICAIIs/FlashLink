#![cfg_attr(windows, windows_subsystem = "windows")]

use std::{env, io, process::Command};

// Published portable updaters require Sunshine/sunshine.exe. Keep that entry as a
// shortcut to the control panel so opening it cannot start a second, unmanaged engine.
fn main() -> io::Result<()> {
    let current = env::current_exe()?;
    let root = current
        .parent()
        .and_then(|dir| dir.parent())
        .ok_or_else(|| io::Error::other("找不到 FlashLink 便携包目录"))?;
    Command::new(root.join("FlashLink.exe")).spawn()?;
    Ok(())
}
