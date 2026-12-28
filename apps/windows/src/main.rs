#![cfg_attr(windows, windows_subsystem = "windows")]
#[cfg(windows)]
mod canvas;
#[cfg(any(windows, test))]
mod dib;
#[cfg(any(windows, test))]
mod dispatch;
#[cfg(windows)]
mod editor;
#[cfg(windows)]
mod graphics;
#[cfg(windows)]
mod host;
#[cfg(windows)]
mod notifications;
#[cfg(windows)]
mod quick_drop;
#[cfg(windows)]
mod settings;
#[cfg(any(windows, test))]
mod theme;
#[cfg(windows)]
mod windows_io;
#[cfg(windows)]
fn main() {
    unsafe { host::run() }
}
#[cfg(not(windows))]
fn main() {
    eprintln!("Build the native Luma host on Windows.");
}
