//! The compositor's state: Wayland globals, windows, layout, the bar and the
//! menu, and how they are kept in step.

use std::{
    cell::RefCell,
    collections::VecDeque,
    ffi::OsString,
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, Instant, SystemTime},
};

use smithay::{
    backend::renderer::element::{memory::MemoryRenderBuffer, solid::SolidColorBuffer},
    desktop::{layer_map_for_output, LayerSurface, PopupManager, Space, Window},
    input::{
        keyboard::{KeyboardHandle, XkbConfig},
        pointer::{CursorImageStatus, PointerHandle},
        Seat, SeatState,
    },
    output::Output,
    reexports::{
        calloop::{
            generic::Generic,
            timer::{TimeoutAction, Timer},
            Interest, LoopHandle, LoopSignal, Mode, PostAction, RegistrationToken,
        },
        wayland_protocols::xdg::shell::server::xdg_toplevel,
        wayland_server::{
            backend::{ClientData, ClientId, DisconnectReason},
            protocol::wl_surface::WlSurface,
            Display, DisplayHandle,
        },
    },
    utils::{Clock, Logical, Monotonic, Point, Rectangle, Size},
    wayland::{
        compositor::{with_states, CompositorClientState, CompositorState},
        cursor_shape::CursorShapeManagerState,
        fractional_scale::FractionalScaleManagerState,
        output::OutputManagerState,
        pointer_constraints::PointerConstraintsState,
        presentation::PresentationState,
        relative_pointer::RelativePointerManagerState,
        selection::{
            data_device::DataDeviceState, primary_selection::PrimarySelectionState,
            wlr_data_control::DataControlState,
        },
        shell::{
            wlr_layer::WlrLayerShellState,
            xdg::{decoration::XdgDecorationState, XdgShellState, XdgToplevelSurfaceData},
        },
        dmabuf::DmabufState,
        drm_syncobj::DrmSyncobjState,
        shm::ShmState,
        socket::ListeningSocketSource,
        viewporter::ViewporterState,
        idle_inhibit::IdleInhibitManagerState,
        idle_notify::IdleNotifierState,
        session_lock::{LockSurface, SessionLockManagerState},
        xdg_activation::XdgActivationState,
    },
};
use tracing::{error, info, warn};

use crate::{
    apps::{self, App, Counts},
    backend::Backend,
    config::{Action, Config, ThemeName},
    cursor::Cursors,
    lock::Lock,
    layout::{Kind, Layout, Placement, Rect},
    menu::{ItemAction, Menu, WindowInfo},
    status::{self, Status},
    ui::{bar::BarHit, icons::Icons, launcher::MenuHit, text::Fonts, theme::Theme},
};

/// A stable number for each window, for the menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowId(pub u64);

static NEXT_WINDOW_ID: AtomicU64 = AtomicU64::new(1);

/// An open tray menu.
pub struct TrayMenu {
    pub key: String,
    pub entries: Vec<crate::tray::MenuEntry>,
    pub output: Output,
    /// The centre of the icon it belongs to, from the output's left edge.
    pub x: f32,
    pub hover: Option<usize>,
}

/// Where the Debian package keeps its own xwayland-satellite.
const BUNDLED_SATELLITE: &str = "/usr/lib/measwm/xwayland-satellite";

/// How long the volume or brightness level stays on screen.
const OSD_TIME: Duration = Duration::from_millis(1400);

pub fn window_id(w: &Window) -> u64 {
    w.user_data()
        .get_or_insert(|| WindowId(NEXT_WINDOW_ID.fetch_add(1, Ordering::Relaxed)))
        .0
}

pub fn title_and_app_id(w: &Window) -> (String, String) {
    let Some(t) = w.toplevel() else { return Default::default() };
    with_states(t.wl_surface(), |s| {
        s.data_map
            .get::<XdgToplevelSurfaceData>()
            .map(|d| {
                let d = d.lock().unwrap();
                (d.title.clone().unwrap_or_default(), d.app_id.clone().unwrap_or_default())
            })
            .unwrap_or_default()
    })
}

/// Where in its frame cycle an output is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Redraw {
    #[default]
    Idle,
    /// A repaint is scheduled.
    Queued,
    /// A frame is on screen soon; `again` means something changed meanwhile.
    Waiting { again: bool },
}

/// A texture measwm draws on the CPU and the GPU composites.
pub struct UiLayer {
    pub buffer: MemoryRenderBuffer,
    pub px: (i32, i32),
    /// Logical position on the output and size.
    pub rect: (f64, f64, f64, f64),
}

impl UiLayer {
    pub fn new(canvas: &crate::ui::canvas::Canvas, rect: (f64, f64, f64, f64), opaque: bool) -> Self {
        use smithay::backend::allocator::Fourcc;
        let opaque_regions = opaque.then(|| vec![Rectangle::from_size((canvas.w, canvas.h).into())]);
        let buffer = MemoryRenderBuffer::from_slice(
            &canvas.px,
            Fourcc::Argb8888,
            (canvas.w, canvas.h),
            1,
            smithay::utils::Transform::Normal,
            opaque_regions,
        );
        Self {
            buffer,
            px: (canvas.w, canvas.h),
            rect,
        }
    }

    /// Replaces the pixels, reusing the texture when the size is unchanged.
    pub fn update(&mut self, canvas: &crate::ui::canvas::Canvas, rect: (f64, f64, f64, f64)) {
        self.rect = rect;
        if (canvas.w, canvas.h) != self.px {
            *self = Self::new(canvas, rect, false);
            return;
        }
        let mut ctx = self.buffer.render();
        let _ = ctx.draw(|mem| {
            mem.copy_from_slice(&canvas.px);
            Ok::<_, ()>(vec![Rectangle::from_size((canvas.w, canvas.h).into())])
        });
    }
}

/// Per-output state, kept in the output's user data.
#[derive(Default)]
pub struct OutputState {
    pub redraw: Redraw,
    pub bar: Option<UiLayer>,
    pub bar_model: Option<crate::ui::bar::BarModel>,
    pub bar_hits: Vec<(f32, f32, BarHit)>,
    pub line: Option<UiLayer>,
    pub launcher: Option<UiLayer>,
    pub launcher_hits: Vec<(crate::ui::launcher::HitRect, MenuHit)>,
    pub sky: Option<(UiLayer, (i32, i32), ThemeName, u32)>,
    pub borders: [SolidColorBuffer; 4],
    pub dim: SolidColorBuffer,
    /// The open tray menu, its rows and the generation it was drawn for.
    pub tray_menu: Option<UiLayer>,
    pub tray_menu_rows: Vec<(crate::ui::launcher::HitRect, usize)>,
    pub tray_menu_gen: u64,
    /// The volume or brightness level, and what it was drawn for.
    pub osd: Option<(UiLayer, crate::media::Osd)>,
    /// The blurred desktop behind the open menu.
    pub backdrop: Option<UiLayer>,
    pub launcher_gen: u64,
    /// Physical size and scale the UI was last drawn for.
    pub ui_scale: f64,
}

pub fn output_state(o: &Output) -> std::cell::RefMut<'_, OutputState> {
    o.user_data().insert_if_missing(|| RefCell::new(OutputState::default()));
    o.user_data().get::<RefCell<OutputState>>().unwrap().borrow_mut()
}

#[derive(Default)]
pub struct ClientState {
    pub compositor_state: CompositorClientState,
}

impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {}
}

pub struct State {
    pub display_handle: DisplayHandle,
    pub loop_handle: LoopHandle<'static, State>,
    pub loop_signal: LoopSignal,
    pub clock: Clock<Monotonic>,
    pub start: Instant,
    pub socket_name: OsString,
    pub backend: Backend,

    pub config: Config,
    pub config_path: PathBuf,
    config_mtime: Vec<Option<SystemTime>>,
    /// The theme the configuration file names; Super+Shift+T may differ from it
    /// until the file itself names another.
    file_theme: ThemeName,
    pub notice: Option<(String, Instant)>,
    pub theme: Theme,
    pub fonts: Fonts,
    pub icons: Icons,

    pub space: Space<Window>,
    pub layout: Layout<Window, Output>,
    /// Toplevels that exist but have not shown a buffer yet.
    pub unmapped: Vec<Window>,
    pub popups: PopupManager,

    // Globals live as long as these do, even those never read again.
    pub compositor_state: CompositorState,
    pub xdg_shell_state: XdgShellState,
    #[allow(dead_code)]
    pub xdg_decoration_state: XdgDecorationState,
    pub layer_shell_state: WlrLayerShellState,
    pub shm_state: ShmState,
    #[allow(dead_code)]
    pub output_manager_state: OutputManagerState,
    pub seat_state: SeatState<State>,
    pub data_device_state: DataDeviceState,
    pub primary_selection_state: PrimarySelectionState,
    pub data_control_state: DataControlState,
    #[allow(dead_code)]
    pub viewporter_state: ViewporterState,
    #[allow(dead_code)]
    pub presentation_state: PresentationState,
    pub activation_state: XdgActivationState,
    #[allow(dead_code)]
    pub fractional_scale_state: FractionalScaleManagerState,
    #[allow(dead_code)]
    pub cursor_shape_state: CursorShapeManagerState,
    #[allow(dead_code)]
    pub relative_pointer_state: RelativePointerManagerState,
    #[allow(dead_code)]
    pub pointer_constraints_state: PointerConstraintsState,
    pub dmabuf_state: DmabufState,
    pub syncobj_state: Option<DrmSyncobjState>,
    pub lock_state: SessionLockManagerState,
    pub idle_notifier_state: IdleNotifierState<State>,
    #[allow(dead_code)]
    pub idle_inhibit_state: IdleInhibitManagerState,
    pub lock: Lock,
    pub lock_surfaces: Vec<(Output, LockSurface)>,
    /// Surfaces that keep the session from idling while they are shown.
    pub inhibitors: Vec<WlSurface>,
    /// Screen copies waiting for their output's next frame.
    pub screencopies: Vec<crate::screencopy::Copy>,
    /// Set while the desktop is drawn for the menu's backdrop.
    pub hide_menu: std::cell::Cell<bool>,

    #[allow(dead_code)]
    pub seat: Seat<State>,
    pub pointer: PointerHandle<State>,
    pub keyboard: KeyboardHandle<State>,
    pub cursor_status: CursorImageStatus,
    /// Where the pointer is, as measwm last moved it; readable while the
    /// pointer itself is busy.
    pub pointer_at: Point<f64, Logical>,
    pub cursors: Cursors,
    /// Key codes whose release must not reach clients, as their press did not.
    pub suppressed_keys: Vec<u32>,
    /// Super pressed with nothing else since: releasing it opens the menu.
    pub super_tap: bool,
    /// A volume or brightness key held down, and the timer repeating it.
    pub repeat: Option<(u32, RegistrationToken)>,
    pub media: crate::media::Worker,
    /// The level last changed, shown above the bar for a moment.
    pub osd: Option<(crate::media::Osd, Instant)>,
    pub tray: crate::tray::Tray,
    pub tray_items: Vec<crate::tray::TrayItem>,
    pub tray_menu: Option<TrayMenu>,
    /// A menu asked of the helper: the item, and where to show it.
    tray_pending: Option<(String, Output, f32)>,
    pub grab_float: Option<(Window, Point<f64, Logical>, Point<i32, Logical>)>,

    pub menu: Menu,
    pub apps: Vec<App>,
    apps_scanned: Option<Instant>,
    pub counts: Counts,
    pub status: Status,
    pub cpu_history: VecDeque<u8>,
    pub user: String,
    /// Bumped whenever what the menu shows changes.
    pub ui_gen: u64,
    /// Scrolling over the bar or the menu, in notches not yet used.
    pub scroll_acc: f64,
}

impl State {
    pub fn new(display: Display<State>, loop_handle: LoopHandle<'static, State>, loop_signal: LoopSignal, backend: Backend) -> Self {
        let dh = display.handle();
        let clock = Clock::new();

        let config_path = Config::path();
        let (config, notice) = match Config::load(&config_path) {
            Ok(c) => (c, None),
            Err(e) => {
                error!("{e}");
                (Config::default(), Some((e, Instant::now())))
            }
        };
        let config_mtime = Config::stamp(&config_path, &config.includes);
        let theme = Theme::new(config.theme, config.accent);

        let compositor_state = CompositorState::new::<Self>(&dh);
        let xdg_shell_state = XdgShellState::new::<Self>(&dh);
        let xdg_decoration_state = XdgDecorationState::new::<Self>(&dh);
        let layer_shell_state = WlrLayerShellState::new::<Self>(&dh);
        let shm_state = ShmState::new::<Self>(&dh, vec![]);
        let output_manager_state = OutputManagerState::new_with_xdg_output::<Self>(&dh);
        let data_device_state = DataDeviceState::new::<Self>(&dh);
        let primary_selection_state = PrimarySelectionState::new::<Self>(&dh);
        let data_control_state = DataControlState::new::<Self, _>(&dh, Some(&primary_selection_state), |_| true);
        let viewporter_state = ViewporterState::new::<Self>(&dh);
        let presentation_state = PresentationState::new::<Self>(&dh, clock.id() as u32);
        let activation_state = XdgActivationState::new::<Self>(&dh);
        let fractional_scale_state = FractionalScaleManagerState::new::<Self>(&dh);
        let cursor_shape_state = CursorShapeManagerState::new::<Self>(&dh);
        let relative_pointer_state = RelativePointerManagerState::new::<Self>(&dh);
        let pointer_constraints_state = PointerConstraintsState::new::<Self>(&dh);
        let lock_state = SessionLockManagerState::new::<Self, _>(&dh, |_| true);
        let idle_notifier_state = IdleNotifierState::new(&dh, loop_handle.clone());
        let idle_inhibit_state = IdleInhibitManagerState::new::<Self>(&dh);
        crate::screencopy::create_global(&dh);

        let mut seat_state = SeatState::new();
        let mut seat = seat_state.new_wl_seat(&dh, backend.seat_name());
        let kb = &config.input.keyboard;
        let xkb = XkbConfig {
            rules: "",
            model: &kb.model,
            layout: &kb.layout,
            variant: &kb.variant,
            options: Some(kb.options.clone()).filter(|o| !o.is_empty()),
        };
        let keyboard = seat
            .add_keyboard(xkb, kb.repeat_delay, kb.repeat_rate)
            .or_else(|e| {
                warn!("keyboard layout: {e:?}; using the default layout");
                seat.add_keyboard(XkbConfig::default(), kb.repeat_delay, kb.repeat_rate)
            })
            .expect("a keyboard with the default layout");
        let pointer = seat.add_pointer();

        // The configuration's environment first: the cursor theme is read below.
        set_environment(&config.environment);
        let socket_name = Self::listen(display, &loop_handle);
        let fonts = Fonts::load_system();
        let icons = Icons::new(&config.icon_theme);
        let (media, osd_rx) = crate::media::Worker::start();
        loop_handle
            .insert_source(osd_rx, |ev, _, state| {
                if let smithay::reexports::calloop::channel::Event::Msg(o) = ev {
                    state.show_osd(o);
                }
            })
            .expect("media channel");
        let file_theme = config.theme;
        let user = std::env::var("USER").unwrap_or_else(|_| "you".into());

        let mut state = State {
            display_handle: dh,
            loop_handle,
            loop_signal,
            clock,
            start: Instant::now(),
            socket_name,
            backend,
            config,
            config_path,
            config_mtime,
            file_theme,
            notice,
            theme,
            fonts,
            icons,
            space: Space::default(),
            layout: Layout::default(),
            unmapped: Vec::new(),
            popups: PopupManager::default(),
            compositor_state,
            xdg_shell_state,
            xdg_decoration_state,
            layer_shell_state,
            shm_state,
            output_manager_state,
            seat_state,
            data_device_state,
            primary_selection_state,
            data_control_state,
            viewporter_state,
            presentation_state,
            activation_state,
            fractional_scale_state,
            cursor_shape_state,
            relative_pointer_state,
            pointer_constraints_state,
            dmabuf_state: DmabufState::new(),
            syncobj_state: None,
            lock_state,
            idle_notifier_state,
            idle_inhibit_state,
            lock: Lock::Unlocked,
            lock_surfaces: Vec::new(),
            inhibitors: Vec::new(),
            screencopies: Vec::new(),
            hide_menu: Default::default(),
            seat,
            pointer,
            keyboard,
            cursor_status: CursorImageStatus::default_named(),
            pointer_at: Point::default(),
            cursors: Cursors::load(),
            suppressed_keys: Vec::new(),
            super_tap: false,
            repeat: None,
            media,
            osd: None,
            tray: crate::tray::Tray::none(),
            tray_items: Vec::new(),
            tray_menu: None,
            tray_pending: None,
            grab_float: None,
            menu: Menu::default(),
            apps: Vec::new(),
            apps_scanned: None,
            counts: Counts::load(),
            status: Status::default(),
            cpu_history: VecDeque::new(),
            user,
            ui_gen: 0,
            scroll_acc: 0.0,
        };
        state.status.refresh();
        state.start_timers();
        state
    }

    fn listen(display: Display<State>, handle: &LoopHandle<'static, State>) -> OsString {
        let socket = ListeningSocketSource::new_auto().expect("a free Wayland socket name");
        let name = socket.socket_name().to_os_string();
        handle
            .insert_source(socket, |stream, _, state| {
                if let Err(e) = state.display_handle.insert_client(stream, Arc::new(ClientState::default())) {
                    warn!("could not add a client: {e}");
                }
            })
            .expect("the Wayland socket joins the event loop");
        handle
            .insert_source(Generic::new(display, Interest::READ, Mode::Level), |_, display, state| {
                // SAFETY: the display is never dropped while the loop runs.
                if let Err(e) = unsafe { display.get_mut().dispatch_clients(state) } {
                    warn!("reading from clients: {e}");
                }
                Ok(PostAction::Continue)
            })
            .expect("the display joins the event loop");
        info!(socket = ?name, "listening");
        name
    }

    /// The status line ticks on its own interval; the clock on the minute.
    fn start_timers(&mut self) {
        let interval = Duration::from_millis(self.config.bar.status_interval_ms as u64);
        self.loop_handle
            .insert_source(Timer::from_duration(interval), |_, _, state| {
                state.status.refresh();
                if let Some(c) = state.status.cpu {
                    state.cpu_history.push_back(c);
                    while state.cpu_history.len() > 12 {
                        state.cpu_history.pop_front();
                    }
                }
                state.check_config();
                state.ui_gen += 1;
                if state.notice.as_ref().is_some_and(|(_, at)| at.elapsed() > Duration::from_secs(15)) {
                    state.notice = None;
                }
                state.queue_redraw_all();
                TimeoutAction::ToDuration(Duration::from_millis(state.config.bar.status_interval_ms as u64))
            })
            .expect("status timer");
        self.loop_handle
            .insert_source(Timer::from_duration(Duration::from_millis(status::ms_to_next_minute())), |_, _, state| {
                state.ui_gen += 1;
                state.queue_redraw_all();
                TimeoutAction::ToDuration(Duration::from_millis(status::ms_to_next_minute()))
            })
            .expect("clock timer");
    }

    pub fn now_ms(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    // ---------------------------------------------------------------- outputs

    pub fn add_output(&mut self, output: &Output) {
        let position = self.output_position(output);
        output.change_current_state(None, None, None, Some(position.into()));
        self.space.map_output(output, position);
        self.layout.add_output(output.clone());
        self.relayout();
        self.reconfigure_lock_surfaces();
        self.write_outputs();
        self.queue_redraw(output);
    }

    /// $XDG_RUNTIME_DIR/measwm/outputs.json: the displays, their modes and
    /// scales, for settings apps. Turned-off displays are not listed.
    /// `$XDG_RUNTIME_DIR/measwm/theme`: the theme in use, for a settings app
    /// that wants to keep a switch made with the keyboard.
    pub fn write_theme(&self) {
        let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR").map(|d| PathBuf::from(d).join("measwm")) else { return };
        let name = match self.config.theme {
            ThemeName::Horizon => "horizon",
            ThemeName::Tiles => "tiles",
        };
        let _ = std::fs::create_dir_all(&dir);
        let tmp = dir.join("theme.new");
        if std::fs::write(&tmp, format!("{name}\n")).is_ok() {
            let _ = std::fs::rename(&tmp, dir.join("theme"));
        }
    }

    pub fn write_outputs(&self) {
        let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR").map(|d| PathBuf::from(d).join("measwm")) else { return };
        let q = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
        let mut items = Vec::new();
        for o in self.space.outputs() {
            let p = o.physical_properties();
            let mode = |m: smithay::output::Mode| format!("[{}, {}, {}]", m.size.w, m.size.h, m.refresh);
            let mut modes: Vec<String> = o.modes().into_iter().map(mode).collect();
            modes.dedup();
            items.push(format!(
                "{{\"name\": {}, \"make\": {}, \"model\": {}, \"scale\": {}, \"mode\": {}, \"modes\": [{}]}}",
                q(&o.name()),
                q(&p.make),
                q(&p.model),
                o.current_scale().fractional_scale(),
                o.current_mode().map(mode).unwrap_or_else(|| "null".into()),
                modes.join(", ")
            ));
        }
        let text = format!("[\n  {}\n]\n", items.join(",\n  "));
        let _ = std::fs::create_dir_all(&dir);
        let tmp = dir.join("outputs.json.new");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, dir.join("outputs.json"));
        }
    }

    pub fn remove_output(&mut self, output: &Output) {
        self.lock_surfaces.retain(|(o, _)| o != output);
        let (gone, rest) = std::mem::take(&mut self.screencopies).into_iter().partition(|c| c.is_for(output));
        self.screencopies = rest;
        gone.into_iter().for_each(crate::screencopy::Copy::fail);
        self.space.unmap_output(output);
        self.layout.remove_output(output);
        self.relayout();
        self.write_outputs();
    }

    /// From the configuration, or to the right of the outputs already there.
    fn output_position(&self, output: &Output) -> (i32, i32) {
        if let Some(p) = self.config.output(&output.name()).and_then(|o| o.position) {
            return p;
        }
        let x = self
            .space
            .outputs()
            .filter(|o| *o != output)
            .filter_map(|o| self.space.output_geometry(o))
            .map(|g| g.loc.x + g.size.w)
            .max()
            .unwrap_or(0);
        (x, 0)
    }

    pub fn output_geometry(&self, o: &Output) -> Option<Rectangle<i32, Logical>> {
        self.space.output_geometry(o)
    }

    pub fn output_at(&self, p: Point<f64, Logical>) -> Option<Output> {
        self.space.output_under(p).next().cloned()
    }

    pub fn queue_redraw(&mut self, o: &Output) {
        let schedule = {
            let mut st = output_state(o);
            match st.redraw {
                Redraw::Idle => {
                    st.redraw = Redraw::Queued;
                    true
                }
                Redraw::Queued => false,
                Redraw::Waiting { .. } => {
                    st.redraw = Redraw::Waiting { again: true };
                    false
                }
            }
        };
        if schedule {
            let o = o.clone();
            self.loop_handle.insert_idle(move |state| state.render_output(&o));
        }
    }

    pub fn queue_redraw_all(&mut self) {
        let outputs: Vec<Output> = self.space.outputs().cloned().collect();
        for o in outputs {
            self.queue_redraw(&o);
        }
    }

    pub fn render_output(&mut self, o: &Output) {
        if output_state(o).redraw != Redraw::Queued {
            return;
        }
        if self.space.output_geometry(o).is_none() {
            output_state(o).redraw = Redraw::Idle;
            return;
        }
        // Mid-scroll, windows move every frame.
        if self.animating() {
            self.relayout();
        }
        self.prepare_solids(o);
        let menu_here = self.menu.open && self.layout.active_output() == Some(o);
        if menu_here && self.config.blur && output_state(o).backdrop.is_none() {
            crate::backend::backdrop(self, o);
        }
        crate::backend::render(self, o);
        if self.screencopies.iter().any(|c| c.is_for(o)) {
            crate::backend::capture(self, o);
        }
        // The screen is blank now: tell the locker it may go on.
        self.confirm_lock();
    }

    /// A frame went to the display; the next waits for its vblank.
    pub fn frame_queued(&mut self, o: &Output) {
        output_state(o).redraw = Redraw::Waiting { again: false };
    }

    /// Nothing changed on screen: clients still get their frame callbacks,
    /// but no sooner than one refresh later, so none can spin the CPU.
    pub fn frame_skipped(&mut self, o: &Output) {
        output_state(o).redraw = Redraw::Waiting { again: false };
        let d = frame_duration(o);
        let o = o.clone();
        let _ = self.loop_handle.insert_source(Timer::from_duration(d), move |_, _, state| {
            state.vblank(&o);
            TimeoutAction::Drop
        });
    }

    /// Rendering is not possible now (session paused, output off).
    pub fn frame_failed(&mut self, o: &Output) {
        output_state(o).redraw = Redraw::Idle;
    }

    /// The display showed the last frame: draw again only if something asked.
    pub fn vblank(&mut self, o: &Output) {
        let again = matches!(output_state(o).redraw, Redraw::Waiting { again: true });
        output_state(o).redraw = Redraw::Idle;
        if again || self.animating() {
            self.queue_redraw(o);
        }
    }

    pub fn reset_redraw_all(&mut self) {
        for o in self.space.outputs() {
            output_state(o).redraw = Redraw::Idle;
        }
        self.queue_redraw_all();
    }

    // ----------------------------------------------------------------- layout

    /// Where windows may go on an output: minus the bar and exclusive layers.
    pub fn work_area(&self, o: &Output) -> (Rect, Rect) {
        let geo = self.output_geometry(o).unwrap_or_default();
        let out = Rect::new(0, 0, geo.size.w, geo.size.h);
        let zone = layer_map_for_output(o).non_exclusive_zone();
        let mut area = Rect::new(zone.loc.x, zone.loc.y, zone.size.w, zone.size.h);
        if self.config.bar.enabled {
            let reserve = self.theme.bar_reserve();
            let bottom = (area.y + area.h).min(out.h - reserve);
            area.h = (bottom - area.y).max(1);
        }
        (out, area)
    }

    /// Puts every window where the layout says, and tells clients their sizes.
    pub fn relayout(&mut self) {
        let now = self.now_ms();
        let duration = if self.config.animations.enabled { self.config.animations.duration_ms as u64 } else { 0 };
        let monitors: Vec<Output> = self.layout.monitors.iter().map(|m| m.output.clone()).collect();
        let mut visible: Vec<Window> = Vec::new();
        for o in &monitors {
            let (out, area) = self.work_area(o);
            let geo = self.output_geometry(o).unwrap_or_default();
            let cfg = self.config.layout.clone();
            let Some(m) = self.layout.monitor_for_mut(o) else { continue };
            m.ws_mut().update_view(area.w, &cfg, now, duration, false);
            let placements = m.ws().arrange(out, area, &cfg, now);
            for p in &placements {
                self.place(p, geo.loc);
                visible.push(p.window.clone());
            }
        }
        // Everything else (other workspaces) leaves the space.
        let hidden: Vec<Window> = self.space.elements().filter(|w| !visible.contains(w)).cloned().collect();
        for w in hidden {
            self.space.unmap_elem(&w);
        }
        // Floating windows stay on top of tiled ones.
        for o in &monitors {
            if let Some(m) = self.layout.monitor_for(o) {
                for f in m.ws().floating.iter().map(|f| f.window.clone()).collect::<Vec<_>>() {
                    self.space.raise_element(&f, false);
                }
                if let Some(fs) = m.ws().fullscreen.clone() {
                    self.space.raise_element(&fs, false);
                }
            }
        }
        self.update_focus();
        self.queue_redraw_all();
    }

    fn place(&mut self, p: &Placement<Window>, origin: Point<i32, Logical>) {
        let w = &p.window;
        // A space places a window by its geometry, shadows left out.
        let loc = Point::from((origin.x + p.rect.x, origin.y + p.rect.y));
        if self.space.element_location(w) != Some(loc) || !self.space.elements().any(|e| e == w) {
            self.space.map_element(w.clone(), loc, false);
        }
        let Some(t) = w.toplevel() else { return };
        t.with_pending_state(|s| {
            let size: Size<i32, Logical> = (p.rect.w, p.rect.h).into();
            match p.kind {
                Kind::Tiled => {
                    s.size = Some(size);
                    s.states.unset(xdg_toplevel::State::Fullscreen);
                    for st in [
                        xdg_toplevel::State::TiledLeft,
                        xdg_toplevel::State::TiledRight,
                        xdg_toplevel::State::TiledTop,
                        xdg_toplevel::State::TiledBottom,
                    ] {
                        s.states.set(st);
                    }
                }
                Kind::Fullscreen => {
                    s.size = Some(size);
                    s.states.set(xdg_toplevel::State::Fullscreen);
                }
                Kind::Floating => {
                    s.states.unset(xdg_toplevel::State::Fullscreen);
                    s.size = Some(size);
                }
            }
        });
        if t.is_initial_configure_sent() {
            t.send_pending_configure();
        }
    }

    /// True while a workspace scrolls; the renderer keeps frames coming.
    pub fn animating(&self) -> bool {
        let now = self.now_ms();
        self.layout.monitors.iter().any(|m| m.ws().animating(now))
    }

    pub fn window_for_surface(&self, s: &WlSurface) -> Option<Window> {
        self.layout
            .all_windows()
            .chain(self.unmapped.iter())
            .find(|w| w.toplevel().is_some_and(|t| t.wl_surface() == s))
            .cloned()
    }

    pub fn output_for_window(&self, w: &Window) -> Option<Output> {
        self.layout.find(w).map(|(mi, _)| self.layout.monitors[mi].output.clone())
    }

    /// Area a new floating window is centred in.
    pub fn active_area(&self) -> Rect {
        self.layout.active_output().map(|o| self.work_area(o).1).unwrap_or(Rect::new(0, 0, 1280, 720))
    }

    // ------------------------------------------------------------------ focus

    pub fn exclusive_layer(&self) -> Option<LayerSurface> {
        use smithay::wayland::shell::wlr_layer::{KeyboardInteractivity, Layer};
        for o in self.space.outputs() {
            let map = layer_map_for_output(o);
            for l in map.layers() {
                let s = l.cached_state();
                if s.keyboard_interactivity == KeyboardInteractivity::Exclusive && matches!(s.layer, Layer::Top | Layer::Overlay) {
                    return Some(l.clone());
                }
            }
        }
        None
    }

    pub fn update_focus(&mut self) {
        let focused = self.layout.focused().cloned();
        for w in self.layout.all_windows() {
            let active = Some(w) == focused.as_ref();
            if w.set_activated(active) {
                if let Some(t) = w.toplevel() {
                    if t.is_initial_configure_sent() {
                        t.send_pending_configure();
                    }
                }
            }
        }
        let lock_target = if self.lock.is_locked() {
            let o = self.layout.active_output().cloned();
            o.and_then(|o| self.lock_surface_for(&o)).or_else(|| self.lock_surfaces.first().map(|(_, s)| s.wl_surface().clone()))
        } else {
            None
        };
        let target: Option<WlSurface> = if self.lock.is_locked() {
            lock_target
        } else if self.menu.open {
            None
        } else if let Some(l) = self.exclusive_layer() {
            Some(l.wl_surface().clone())
        } else {
            focused.and_then(|w| w.toplevel().map(|t| t.wl_surface().clone()))
        };
        if self.keyboard.current_focus() != target {
            let serial = smithay::utils::SERIAL_COUNTER.next_serial();
            self.keyboard.clone().set_focus(self, target, serial);
        }
    }

    pub fn focus_layer(&mut self, l: &LayerSurface) {
        let serial = smithay::utils::SERIAL_COUNTER.next_serial();
        self.keyboard.clone().set_focus(self, Some(l.wl_surface().clone()), serial);
    }

    // ---------------------------------------------------------------- windows

    /// A toplevel's first buffer arrived: give it a place.
    pub fn map_window(&mut self, w: Window) {
        self.unmapped.retain(|u| u != &w);
        window_id(&w);
        let floating = wants_floating(&w);
        let area = self.active_area();
        let width = self.config.layout.default_column_width;
        let Some(m) = self.layout.monitor_mut() else {
            // No output yet: keep it until one appears.
            self.unmapped.push(w);
            return;
        };
        if floating {
            let g = w.geometry().size;
            m.ws_mut().add_floating(w, (g.w, g.h), area);
        } else {
            m.ws_mut().add_tiled(w, width);
        }
        self.relayout();
    }

    pub fn unmap_window(&mut self, w: &Window) {
        self.unmapped.retain(|u| u != w);
        if self.layout.remove(w) {
            self.space.unmap_elem(w);
            self.relayout();
        }
    }

    pub fn window_infos(&self) -> Vec<WindowInfo> {
        let mut v = Vec::new();
        for m in &self.layout.monitors {
            for (i, ws) in m.workspaces.iter().enumerate() {
                for w in ws.windows() {
                    let (title, app_id) = title_and_app_id(w);
                    v.push(WindowInfo {
                        id: window_id(w),
                        title,
                        app_id,
                        workspace: i,
                    });
                }
            }
        }
        v
    }

    // ------------------------------------------------------------------- menu

    pub fn toggle_menu(&mut self) {
        if self.menu.open {
            self.close_menu();
        } else {
            self.open_menu();
        }
    }

    pub fn open_menu(&mut self) {
        // Rescan applications at most every few seconds; it is a directory walk.
        if self.apps_scanned.is_none_or(|t| t.elapsed() > Duration::from_secs(5)) {
            let t0 = Instant::now();
            let apps = apps::scan();
            if apps.len() != self.apps.len() || apps.iter().zip(&self.apps).any(|(a, b)| a.id != b.id || a.icon != b.icon) {
                self.icons.clear();
            }
            self.apps = apps;
            self.apps_scanned = Some(Instant::now());
            info!(count = self.apps.len(), ms = t0.elapsed().as_millis() as u64, "applications");
        }
        self.menu.open();
        self.refresh_menu();
        self.update_focus();
        self.refresh_pointer_focus();
    }

    pub fn close_menu(&mut self) {
        self.menu.close();
        for o in self.space.outputs() {
            output_state(o).backdrop = None;
        }
        self.ui_gen += 1;
        self.update_focus();
        self.refresh_pointer_focus();
        self.queue_redraw_all();
    }

    pub fn refresh_menu(&mut self) {
        let limit = if self.theme.horizon() { 40 } else { 60 };
        let windows = self.window_infos();
        self.menu.update(&self.apps, &windows, &self.counts, limit);
        self.menu_changed();
    }

    pub fn menu_changed(&mut self) {
        self.ui_gen += 1;
        self.queue_redraw_all();
    }

    pub fn activate_menu_item(&mut self, i: usize, as_command: bool) {
        if as_command {
            if let Some(cmd) = self.menu.run_query() {
                self.close_menu();
                self.spawn_sh(&cmd);
            }
            return;
        }
        let Some(item) = self.menu.items.get(i).cloned() else { return };
        self.close_menu();
        match item.action {
            ItemAction::Launch(idx) => {
                if let Some(app) = self.apps.get(idx).cloned() {
                    self.counts.bump(&app.id);
                    let mut argv = app.exec.clone();
                    if app.terminal {
                        if let Some(term) = self.terminal() {
                            let mut t = vec![term, "-e".into()];
                            t.extend(argv);
                            argv = t;
                        }
                    }
                    self.spawn(&argv, app.path.as_deref());
                }
            }
            ItemAction::Focus(id) => {
                let w = self.layout.all_windows().find(|w| window_id(w) == id).cloned();
                if let Some(w) = w {
                    self.layout.activate(&w);
                    self.relayout();
                }
            }
            ItemAction::Run(cmd) => self.spawn_sh(&cmd),
            ItemAction::Power(p) => self.power(p),
            ItemAction::Copy(text) => {
                if apps::in_path("wl-copy") {
                    self.spawn(&["wl-copy".into(), text], None);
                }
            }
        }
    }

    // ----------------------------------------------------------------- spawn

    pub fn terminal(&self) -> Option<String> {
        self.config.terminals.iter().find(|t| apps::in_path(t)).cloned()
    }

    pub fn spawn(&self, argv: &[String], dir: Option<&str>) {
        let Some((prog, args)) = argv.split_first() else { return };
        // measwm ignores SIGCHLD, and std waits for a child whose exec failed:
        // that wait finds nothing and panics, taking the session down. A
        // program that is missing or not executable must not get that far.
        if !apps::in_path(prog) {
            warn!(?argv, "could not start: {prog} is not an executable program");
            return;
        }
        let mut cmd = Command::new(prog);
        cmd.args(args).stdin(Stdio::null());
        if let Some(d) = dir {
            cmd.current_dir(d);
        }
        // SAFETY: only async-signal-safe calls between fork and exec.
        unsafe {
            cmd.pre_exec(|| {
                // Children start with default signal handling and their own session.
                libc::signal(libc::SIGPIPE, libc::SIG_DFL);
                libc::signal(libc::SIGCHLD, libc::SIG_DFL);
                libc::setsid();
                Ok(())
            });
        }
        match cmd.spawn() {
            Ok(_) => info!(?argv, "spawned"),
            Err(e) => warn!(?argv, "could not start: {e}"),
        }
    }

    pub fn spawn_sh(&self, line: &str) {
        self.spawn(&["sh".into(), "-c".into(), line.into()], None);
    }

    // ---------------------------------------------------------------- actions

    pub fn run(&mut self, action: Action) {
        let area = self.active_area();
        let width = self.config.layout.default_column_width;
        let presets = self.config.layout.column_widths.clone();
        match action {
            Action::Spawn(argv) => self.spawn(&argv, None),
            Action::SpawnSh(line) => self.spawn_sh(&line),
            Action::SpawnTerminal => match self.terminal() {
                Some(t) => self.spawn(&[t], None),
                None => self.notify("No terminal found; set one with `terminal` in the configuration"),
            },
            Action::Launcher => self.toggle_menu(),
            Action::CloseWindow => {
                if let Some(t) = self.layout.focused().and_then(|w| w.toplevel().cloned()) {
                    t.send_close();
                }
            }
            Action::Quit => self.loop_signal.stop(),
            Action::ReloadConfig => self.reload_config(),
            Action::SwitchTheme => {
                self.config.theme = match self.config.theme {
                    ThemeName::Horizon => ThemeName::Tiles,
                    ThemeName::Tiles => ThemeName::Horizon,
                };
                self.apply_theme();
                self.write_theme();
            }
            Action::FocusColumnLeft => ws(self).into_iter().for_each(|w| w.focus_column(-1)),
            Action::FocusColumnRight => ws(self).into_iter().for_each(|w| w.focus_column(1)),
            Action::FocusWindowUp => ws(self).into_iter().for_each(|w| w.focus_in_column(-1)),
            Action::FocusWindowDown => ws(self).into_iter().for_each(|w| w.focus_in_column(1)),
            Action::MoveColumnLeft => ws(self).into_iter().for_each(|w| w.move_column(-1)),
            Action::MoveColumnRight => ws(self).into_iter().for_each(|w| w.move_column(1)),
            Action::MoveWindowUp => ws(self).into_iter().for_each(|w| w.move_in_column(-1)),
            Action::MoveWindowDown => ws(self).into_iter().for_each(|w| w.move_in_column(1)),
            Action::ConsumeIntoColumn => ws(self).into_iter().for_each(|w| w.consume()),
            Action::ExpelFromColumn => ws(self).into_iter().for_each(|w| w.expel()),
            Action::CycleColumnWidth => ws(self).into_iter().for_each(|w| w.cycle_width(&presets)),
            Action::MaximizeColumn => ws(self).into_iter().for_each(|w| w.toggle_maximize()),
            Action::CenterColumn => {
                let now = self.now_ms();
                let d = self.config.animations.duration_ms as u64;
                let cfg = self.config.layout.clone();
                if let Some(w) = ws(self) {
                    w.update_view(area.w, &cfg, now, d, true);
                }
            }
            Action::Fullscreen => {
                if let Some(w) = self.layout.focused().cloned() {
                    ws(self).into_iter().for_each(|ws| ws.toggle_fullscreen(&w));
                }
            }
            Action::ToggleFloating => {
                if let Some(w) = self.layout.focused().cloned() {
                    let g = w.geometry().size;
                    let size = (g.w.max(area.w / 2), g.h.max(area.h / 2));
                    ws(self).into_iter().for_each(|ws| ws.toggle_floating(&w, area, width, size));
                }
            }
            Action::Workspace(n) => self.layout.switch_workspace(n),
            Action::MoveToWorkspace(n) => self.layout.move_to_workspace(n, area, width),
            Action::WorkspaceUp => {
                if let Some(m) = self.layout.monitor_mut() {
                    m.active = m.active.saturating_sub(1);
                }
            }
            Action::WorkspaceDown => {
                if let Some(m) = self.layout.monitor_mut() {
                    m.active = (m.active + 1).min(crate::layout::WORKSPACES - 1);
                }
            }
            Action::FocusMonitorNext => {
                self.layout.focus_next_monitor();
                if let Some(g) = self.layout.active_output().and_then(|o| self.output_geometry(o)) {
                    let c = g.loc.to_f64() + g.size.to_f64().downscale(2.0).to_point();
                    self.pointer.set_location(c);
                }
            }
            Action::MoveToMonitorNext => self.layout.move_to_next_monitor(area, width),
            Action::Media(m) => {
                self.media.send(m);
                return;
            }
            Action::Power(p) => {
                self.power(p);
                return;
            }
        }
        self.relayout();
    }

    pub fn show_osd(&mut self, o: crate::media::Osd) {
        self.osd = Some((o, Instant::now()));
        self.ui_gen += 1;
        self.queue_redraw_all();
        // Gone after a moment.
        let _ = self.loop_handle.insert_source(Timer::from_duration(OSD_TIME + Duration::from_millis(20)), |_, _, state| {
            if state.osd.as_ref().is_some_and(|(_, at)| at.elapsed() >= OSD_TIME) {
                state.osd = None;
                state.ui_gen += 1;
                state.queue_redraw_all();
            }
            TimeoutAction::Drop
        });
    }

    /// A key that repeats while held: volume and brightness.
    pub fn start_repeat(&mut self, code: u32, action: Action) {
        self.stop_repeat();
        let delay = Duration::from_millis(self.config.input.keyboard.repeat_delay.max(100) as u64);
        let every = Duration::from_millis((1000 / self.config.input.keyboard.repeat_rate.clamp(5, 60)) as u64 * 3);
        let token = self.loop_handle.insert_source(Timer::from_duration(delay), move |_, _, state| {
            state.run(action.clone());
            TimeoutAction::ToDuration(every)
        });
        if let Ok(t) = token {
            self.repeat = Some((code, t));
        }
    }

    pub fn stop_repeat(&mut self) {
        if let Some((_, t)) = self.repeat.take() {
            self.loop_handle.remove(t);
        }
    }

    fn locker(&self) -> Option<Vec<String>> {
        let lockers: [&[&str]; 3] = [&["swaylock", "-f", "-c", "0b1026"], &["hyprlock"], &["gtklock", "-d"]];
        lockers
            .iter()
            .find(|a| apps::in_path(a[0]))
            .map(|a| a.iter().map(|s| s.to_string()).collect())
    }

    pub fn power(&mut self, p: crate::config::Power) {
        use crate::config::Power;
        if self.menu.open {
            self.close_menu();
        }
        let lock = self.locker();
        match p {
            Power::Lock => match lock {
                Some(argv) => self.spawn(&argv, None),
                None => self.notify("No lock screen installed (swaylock, hyprlock or gtklock)"),
            },
            Power::Logout => self.loop_signal.stop(),
            // Locked first, so the computer wakes up locked.
            Power::Suspend => match lock {
                Some(argv) => self.spawn_sh(&format!("{} ; systemctl suspend", argv.join(" "))),
                None => self.spawn(&["systemctl".into(), "suspend".into()], None),
            },
            Power::Reboot => self.spawn(&["systemctl".into(), "reboot".into()], None),
            Power::PowerOff => self.spawn(&["systemctl".into(), "poweroff".into()], None),
        }
    }

    pub fn start_tray(&mut self) {
        let (tray, rx) = crate::tray::Tray::start();
        self.tray = tray;
        if let Some(rx) = rx {
            let _ = self.loop_handle.insert_source(rx, |ev, _, state| {
                if let smithay::reexports::calloop::channel::Event::Msg(ev) = ev {
                    state.tray_event(ev);
                }
            });
        }
    }

    fn tray_event(&mut self, ev: crate::tray::TrayEvent) {
        use crate::tray::TrayEvent;
        match ev {
            TrayEvent::Items(items) => {
                if self.tray_menu.as_ref().is_some_and(|m| !items.iter().any(|i| i.key == m.key)) {
                    self.tray_menu = None;
                }
                self.tray_items = items;
            }
            TrayEvent::Menu(key, entries) => {
                let Some((want, output, x)) = self.tray_pending.take() else { return };
                if want != key || entries.is_empty() {
                    return;
                }
                if self.menu.open {
                    self.close_menu();
                }
                self.tray_menu = Some(TrayMenu { key, entries, output, x, hover: None });
            }
        }
        self.ui_gen += 1;
        self.queue_redraw_all();
    }

    /// A click on a tray icon: `button` 1 left, 2 middle, 3 right.
    pub fn tray_click(&mut self, i: usize, button: u8, o: &Output, x: f32) {
        let Some(item) = self.tray_items.get(i).cloned() else { return };
        let had_menu = self.tray_menu.as_ref().is_some_and(|m| m.key == item.key);
        self.close_tray_menu();
        let p = self.pointer_at;
        match button {
            1 => {
                self.tray_pending = Some((item.key.clone(), o.clone(), x));
                self.tray.send(&format!("activate {} {} {}", item.key, p.x as i32, p.y as i32));
            }
            2 => self.tray.send(&format!("secondary {} {} {}", item.key, p.x as i32, p.y as i32)),
            _ if !had_menu => {
                self.tray_pending = Some((item.key.clone(), o.clone(), x));
                self.tray.send(&format!("menu {}", item.key));
            }
            _ => {}
        }
    }

    pub fn close_tray_menu(&mut self) {
        if self.tray_menu.take().is_some() {
            self.ui_gen += 1;
            self.queue_redraw_all();
        }
    }

    pub fn tray_menu_pick(&mut self, entry: usize) {
        let Some(m) = self.tray_menu.take() else { return };
        if let Some(e) = m.entries.get(entry).filter(|e| e.enabled && !e.separator) {
            self.tray.send(&format!("click {} {}", m.key, e.id));
        }
        self.ui_gen += 1;
        self.queue_redraw_all();
    }

    pub fn bar_click(&mut self, hit: BarHit) {
        match hit {
            BarHit::Tray(_) => {}
            BarHit::Launcher => self.toggle_menu(),
            BarHit::Workspace(n) => {
                self.layout.switch_workspace(n);
                self.relayout();
            }
        }
    }

    pub fn notify(&mut self, text: &str) {
        warn!("{text}");
        self.notice = Some((text.to_owned(), Instant::now()));
        self.queue_redraw_all();
    }

    // ----------------------------------------------------------------- config

    fn check_config(&mut self) {
        let mtime = Config::stamp(&self.config_path, &self.config.includes);
        if mtime != self.config_mtime {
            self.config_mtime = mtime;
            self.reload_config();
        }
    }

    pub fn reload_config(&mut self) {
        match Config::load(&self.config_path) {
            Ok(c) => {
                info!("configuration reloaded");
                let kb_changed = c.input.keyboard != self.config.input.keyboard;
                let env_changed = c.environment != self.config.environment;
                if c.icon_theme != self.config.icon_theme {
                    self.icons.set_theme(&c.icon_theme);
                }
                // A theme switched with the keyboard stays, unless the file
                // itself now names a different theme.
                let file_theme = c.theme;
                let mut c = c;
                if file_theme == self.file_theme {
                    c.theme = self.config.theme;
                }
                self.file_theme = file_theme;
                self.config = c;
                self.config_mtime = Config::stamp(&self.config_path, &self.config.includes);
                if env_changed {
                    set_environment(&self.config.environment);
                    self.cursors = Cursors::load();
                    self.queue_redraw_all();
                }
                self.notice = None;
                if kb_changed {
                    let kb = self.config.input.keyboard.clone();
                    let xkb = XkbConfig {
                        rules: "",
                        model: &kb.model,
                        layout: &kb.layout,
                        variant: &kb.variant,
                        options: Some(kb.options.clone()).filter(|o| !o.is_empty()),
                    };
                    let keyboard = self.keyboard.clone();
                    if let Err(e) = keyboard.set_xkb_config(self, xkb) {
                        self.notify(&format!("keyboard layout {:?}: {e:?}", kb.layout));
                    }
                    keyboard.change_repeat_info(kb.repeat_rate, kb.repeat_delay);
                }
                self.backend.apply_input_config(&self.config.input);
                crate::backend::apply_output_config(self);
                self.reconfigure_lock_surfaces();
                self.reset_redraw_all();
                self.write_outputs();
                self.apply_theme();
            }
            Err(e) => {
                error!("{e}");
                self.notice = Some((e, Instant::now()));
                self.queue_redraw_all();
            }
        }
    }

    pub fn apply_theme(&mut self) {
        self.theme = Theme::new(self.config.theme, self.config.accent);
        self.ui_gen += 1;
        for o in self.space.outputs() {
            let mut st = output_state(o);
            st.bar_model = None;
            st.sky = None;
            st.line = None;
            st.osd = None;
        }
        if self.menu.open {
            self.refresh_menu();
        }
        self.relayout();
    }

    // ----------------------------------------------------------- environment

    /// Variables children need; set before anything is spawned.
    pub fn export_environment(&self) {
        // SAFETY: called on the main thread before any other thread exists
        // that reads the environment.
        unsafe {
            std::env::set_var("WAYLAND_DISPLAY", &self.socket_name);
            std::env::set_var("XDG_CURRENT_DESKTOP", "measwm");
            std::env::set_var("XDG_SESSION_DESKTOP", "measwm");
            std::env::set_var("XDG_SESSION_TYPE", "wayland");
            std::env::set_var("_JAVA_AWT_WM_NONREPARENTING", "1");
            std::env::remove_var("DISPLAY");
        }
        set_environment(&self.config.environment);
    }

    /// X11 apps go through xwayland-satellite when it is installed.
    pub fn start_xwayland(&self) {
        if !self.config.xwayland {
            return;
        }
        // Packages may bring their own copy where Debian has none.
        let satellite = if apps::in_path("xwayland-satellite") {
            "xwayland-satellite".to_owned()
        } else if apps::in_path(BUNDLED_SATELLITE) {
            BUNDLED_SATELLITE.to_owned()
        } else {
            warn!("xwayland-satellite is not installed: X11 apps (Steam, many games) cannot open");
            return;
        };
        if !apps::in_path("Xwayland") {
            warn!("Xwayland is not installed: X11 apps (Steam, many games) cannot open");
            return;
        }
        let Some(n) = (0..32).find(|n| {
            !std::path::Path::new(&format!("/tmp/.X11-unix/X{n}")).exists()
                && !std::path::Path::new(&format!("/tmp/.X{n}-lock")).exists()
        }) else {
            return;
        };
        let display = format!(":{n}");
        // SAFETY: as in export_environment.
        unsafe { std::env::set_var("DISPLAY", &display) };
        self.spawn(&[satellite, display], None);
    }

    pub fn session_startup(&self, session: bool) {
        if session {
            // D-Bus and systemd start portals, Steam's helpers and the like:
            // they need to know where the session is.
            let mut vars = vec!["WAYLAND_DISPLAY", "XDG_CURRENT_DESKTOP", "XDG_SESSION_DESKTOP", "XDG_SESSION_TYPE"];
            for v in ["DISPLAY", "XCURSOR_THEME", "XCURSOR_SIZE"] {
                if std::env::var_os(v).is_some() {
                    vars.push(v);
                }
            }
            let vars = vars.join(" ");
            let update = if apps::in_path("dbus-update-activation-environment") {
                format!("dbus-update-activation-environment --systemd {vars}")
            } else {
                format!("systemctl --user import-environment {vars}")
            };
            // The user's systemd outlives a session: portals started under another
            // desktop (Hyprland, GNOME) still pick that desktop's backends, and
            // xdg-desktop-portal-hyprland crashes under measwm, so screen capture
            // (OBS, GPU Screen Recorder, browsers) hangs. Stop them once the new
            // environment is in; D-Bus starts them again, now for measwm.
            let portals = "xdg-desktop-portal.service xdg-desktop-portal-hyprland.service \
                           xdg-desktop-portal-gnome.service xdg-desktop-portal-gtk.service \
                           xdg-desktop-portal-wlr.service";
            self.spawn_sh(&format!("{update}; systemctl --user stop {portals} 2>/dev/null"));
        }
        for cmd in &self.config.spawn_at_startup {
            self.spawn(cmd, None);
        }
        if session {
            self.start_polkit_agent();
            self.start_notifications();
        }
    }
}

fn ws(s: &mut State) -> Option<&mut crate::layout::Workspace<Window>> {
    s.layout.monitor_mut().map(|m| m.ws_mut())
}

/// Sets (or, for an empty value, removes) the configuration's variables.
fn set_environment<'a>(vars: impl IntoIterator<Item = &'a (String, String)>) {
    for (k, v) in vars {
        // SAFETY: measwm sets these on its main thread before spawning anything.
        unsafe {
            if v.is_empty() {
                std::env::remove_var(k);
            } else {
                std::env::set_var(k, v);
            }
        }
    }
}

/// How long one refresh of `o` lasts.
pub fn frame_duration(o: &Output) -> Duration {
    let mhz = o.current_mode().map(|m| m.refresh).filter(|&r| r > 0).unwrap_or(60_000);
    Duration::from_secs_f64(1000.0 / mhz as f64)
}

/// Dialogs, and windows that cannot be resized, float.
pub fn wants_floating(w: &Window) -> bool {
    let Some(t) = w.toplevel() else { return false };
    if t.parent().is_some() {
        return true;
    }
    with_states(t.wl_surface(), |s| {
        let mut cached = s.cached_state.get::<smithay::wayland::shell::xdg::SurfaceCachedState>();
        let c = cached.current();
        let (min, max) = (c.min_size, c.max_size);
        min.w > 0 && min.h > 0 && min == max
    })
}
