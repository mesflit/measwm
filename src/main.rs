//! measwm: a scrolling Wayland compositor for Mesale OS, with its own bar and app menu.

mod apps;
mod backend;
mod calc;
mod config;
mod cursor;
mod handlers;
mod input;
mod json;
mod kdl;
mod layout;
mod lock;
mod media;
mod menu;
mod render;
mod screencopy;
mod snapshot;
mod state;
mod status;
mod tray;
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

    let filter =
        || tracing_subscriber::EnvFilter::try_from_env("MEASWM_LOG").unwrap_or_else(|_| "measwm=info,smithay=warn".into());
    // Each session's log is kept in ~/.local/state/measwm/measwm.log (the one
    // before in measwm.log.old): display managers often hide stderr.
    match session_log() {
        Some(file) => {
            use tracing_subscriber::fmt::writer::MakeWriterExt;
            let file = std::sync::Arc::new(file);
            tracing_subscriber::fmt()
                .with_env_filter(filter())
                .with_ansi(false)
                .with_writer(std::io::stderr.and(move || file.clone()))
                .init();
        }
        None => tracing_subscriber::fmt().with_env_filter(filter()).init(),
    }

    install_crash_log();
    start_watchdog();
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
    state.start_tray();
    state.session_startup(state.backend.is_session());
    info!(socket = ?state.socket_name, "measwm is running");

    let dh = state.display_handle.clone();
    event_loop
        .run(None, &mut state, move |state| {
            HEARTBEAT.store(uptime_ms(), std::sync::atomic::Ordering::Relaxed);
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

fn state_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("XDG_STATE_HOME")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".local/state")))
        .map(|d| d.join("measwm"))
}

fn session_log() -> Option<std::fs::File> {
    let dir = state_dir()?;
    std::fs::create_dir_all(&dir).ok()?;
    let log = dir.join("measwm.log");
    let _ = std::fs::rename(&log, dir.join("measwm.log.old"));
    std::fs::File::create(log).ok()
}

/// When the event loop last went round, in milliseconds since start.
static HEARTBEAT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
static MAIN_THREAD: std::sync::OnceLock<libc::pthread_t> = std::sync::OnceLock::new();

fn uptime_ms() -> u64 {
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64
}

/// Timers wake the loop every two seconds at most. Stuck for 15 seconds, the
/// main thread writes where it is to crash.log, and measwm ends so the
/// display manager takes over again rather than leaving a frozen screen.
fn start_watchdog() {
    uptime_ms();
    // SAFETY: pthread_self has no preconditions.
    let _ = MAIN_THREAD.set(unsafe { libc::pthread_self() });
    // SAFETY: the handler only runs when the watchdog asks, on the main thread.
    unsafe {
        libc::signal(libc::SIGUSR1, stuck_handler as *const () as libc::sighandler_t);
    }
    let _ = std::thread::Builder::new().name("watchdog".into()).spawn(|| {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
            let beat = HEARTBEAT.load(std::sync::atomic::Ordering::Relaxed);
            if beat == 0 || uptime_ms().saturating_sub(beat) < 15_000 {
                continue;
            }
            error!("the event loop has been stuck for 15 s; ending measwm");
            if let Some(t) = MAIN_THREAD.get() {
                // SAFETY: the main thread lives as long as the process.
                unsafe {
                    libc::pthread_kill(*t, libc::SIGUSR1);
                }
            }
            std::thread::sleep(std::time::Duration::from_secs(3));
            if uptime_ms().saturating_sub(HEARTBEAT.load(std::sync::atomic::Ordering::Relaxed)) >= 15_000 {
                std::process::abort();
            }
        }
    });
}

extern "C" fn stuck_handler(_: libc::c_int) {
    // Not signal-safe, but the alternative is a frozen session with no clue.
    let bt = std::backtrace::Backtrace::force_capture();
    if let Some(dir) = state_dir() {
        let text = format!("measwm {} got stuck here:\n\n{bt}\n", env!("CARGO_PKG_VERSION"));
        let _ = std::fs::write(dir.join("crash.log"), text);
    }
}

/// A crash leaves its reason in $XDG_STATE_HOME/measwm/crash.log, as the
/// session's own output is often nowhere to be seen.
fn install_crash_log() {
    let dir = state_dir();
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
