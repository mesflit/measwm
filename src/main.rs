//! measwm: a scrolling Wayland compositor for Mesale OS, with its own bar and app menu.

mod apps;
mod backend;
mod calc;
mod config;
mod cursor;
mod handlers;
mod input;
mod kdl;
mod layout;
mod lock;
mod menu;
mod render;
mod screencopy;
mod snapshot;
mod state;
mod status;
mod ui;

use std::process::ExitCode;

use smithay::reexports::{calloop::EventLoop, wayland_server::Display};
use tracing::{error, info};

use crate::{backend::Backend, config::Config, state::State};

const HELP: &str = "\
measwm: a scrolling Wayland compositor with its own bar and app menu

Usage: measwm [option]

  (none)              Run. Inside another desktop it opens a window;
                      from a text console it takes the displays.
  --check-config      Read the configuration and report errors.
  --default-config    Print the default configuration.
  --snapshot DIR      Draw the bar and the menu of both themes into PNG files.
  --version           Print the version.
  --help              Print this help.

Configuration: $XDG_CONFIG_HOME/measwm/config.kdl (or $MEASWM_CONFIG).
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--help" | "-h") => {
            print!("{HELP}");
            return ExitCode::SUCCESS;
        }
        Some("--version" | "-V") => {
            println!("measwm {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Some("--default-config") => {
            print!("{}", config::DEFAULT_CONFIG);
            return ExitCode::SUCCESS;
        }
        Some("--check-config") => {
            let path = Config::path();
            return match Config::load(&path) {
                Ok(_) => {
                    println!("{}: fine", path.display());
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("{e}");
                    ExitCode::FAILURE
                }
            };
        }
        Some("--snapshot") => {
            let Some(dir) = args.get(1) else {
                eprintln!("--snapshot needs a directory");
                return ExitCode::FAILURE;
            };
            return match snapshot::run(std::path::Path::new(dir)) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("{e}");
                    ExitCode::FAILURE
                }
            };
        }
        Some(other) => {
            eprintln!("unknown option {other:?}\n\n{HELP}");
            return ExitCode::FAILURE;
        }
        None => {}
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("MEASWM_LOG").unwrap_or_else(|_| "measwm=info,smithay=warn".into()),
        )
        .init();

    install_crash_log();
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            error!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    // Children must not inherit an ignored SIGPIPE; and they are reaped
    // automatically, so none become zombies.
    // SAFETY: setting signal dispositions before any thread starts.
    unsafe {
        libc::signal(libc::SIGCHLD, libc::SIG_IGN);
    }

    let mut event_loop: EventLoop<'static, State> = EventLoop::try_new().map_err(|e| format!("event loop: {e}"))?;
    let display: Display<State> = Display::new().map_err(|e| format!("display: {e}"))?;
    let handle = event_loop.handle();
    let signal = event_loop.get_signal();

    let nested = std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var_os("DISPLAY").is_some();
    let mut state = if nested {
        let (winit, events) = backend::winit::Winit::new()?;
        let mut state = State::new(display, handle.clone(), signal, Backend::Winit(Box::new(winit)));
        backend::winit::Winit::start(&mut state, events, &handle);
        state
    } else {
        let (udev, notifier) = backend::udev::Udev::new()?;
        let mut state = State::new(display, handle.clone(), signal, Backend::Udev(Box::new(udev)));
        backend::udev::Udev::start(&mut state, notifier, &handle)?;
        state
    };

    state.export_environment();
    state.start_xwayland();
    state.session_startup(state.backend.is_session());
    info!(socket = ?state.socket_name, "measwm is running");

    let dh = state.display_handle.clone();
    event_loop
        .run(None, &mut state, move |state| {
            state.space.refresh();
            state.popups.cleanup();
            let mut dh = dh.clone();
            if let Err(e) = dh.flush_clients() {
                tracing::warn!("flushing clients: {e}");
            }
        })
        .map_err(|e| format!("event loop: {e}"))?;
    info!("bye");
    Ok(())
}

/// A crash leaves its reason in $XDG_STATE_HOME/measwm/crash.log, as the
/// session's own output is often nowhere to be seen.
fn install_crash_log() {
    let dir = std::env::var_os("XDG_STATE_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".local/state")))
        .map(|d| d.join("measwm"));
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let bt = std::backtrace::Backtrace::force_capture();
        error!("measwm crashed: {info}");
        if let Some(dir) = &dir {
            let _ = std::fs::create_dir_all(dir);
            let text = format!("measwm {} crashed: {info}\n\n{bt}\n", env!("CARGO_PKG_VERSION"));
            let _ = std::fs::write(dir.join("crash.log"), text);
        }
        default(info);
    }));
}
