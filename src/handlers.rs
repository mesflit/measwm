//! What measwm does when clients ask for something: one impl per protocol.

use smithay::{
    backend::{allocator::dmabuf::Dmabuf, renderer::utils::on_commit_buffer_handler},
    delegate_compositor, delegate_cursor_shape, delegate_data_control, delegate_data_device, delegate_dmabuf,
    delegate_drm_syncobj, delegate_fractional_scale, delegate_layer_shell, delegate_output, delegate_pointer_constraints,
    delegate_presentation, delegate_primary_selection, delegate_relative_pointer, delegate_seat, delegate_shm,
    delegate_viewporter, delegate_xdg_activation, delegate_xdg_decoration, delegate_xdg_shell,
    desktop::{
        find_popup_root_surface, get_popup_toplevel_coords, layer_map_for_output, LayerSurface, PopupKeyboardGrab,
        PopupKind, PopupPointerGrab, PopupUngrabStrategy, Window, WindowSurfaceType,
    },
    input::{
        pointer::{CursorImageStatus, Focus},
        Seat, SeatHandler, SeatState,
    },
    output::Output,
    reexports::{
        calloop::Interest,
        wayland_protocols::xdg::{decoration::zv1::server::zxdg_toplevel_decoration_v1, shell::server::xdg_toplevel},
        wayland_server::{
            protocol::{wl_buffer::WlBuffer, wl_output::WlOutput, wl_seat::WlSeat, wl_surface::WlSurface},
            Client, Resource,
        },
    },
    utils::{Logical, Point, Serial},
    wayland::{
        buffer::BufferHandler,
        compositor::{
            add_blocker, add_pre_commit_hook, get_parent, is_sync_subsurface, with_states, BufferAssignment,
            CompositorClientState, CompositorHandler, CompositorState, SurfaceAttributes,
        },
        dmabuf::{get_dmabuf, DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier},
        drm_syncobj::{DrmSyncobjCachedState, DrmSyncobjHandler, DrmSyncobjState},
        fractional_scale::FractionalScaleHandler,
        output::OutputHandler,
        pointer_constraints::{with_pointer_constraint, PointerConstraintsHandler},
        selection::{
            data_device::{ClientDndGrabHandler, DataDeviceHandler, DataDeviceState, ServerDndGrabHandler},
            primary_selection::{PrimarySelectionHandler, PrimarySelectionState},
            wlr_data_control::{DataControlHandler, DataControlState},
            SelectionHandler,
        },
        shell::{
            wlr_layer::{Layer, LayerSurface as WlrLayerSurface, LayerSurfaceData, WlrLayerShellHandler, WlrLayerShellState},
            xdg::{
                decoration::XdgDecorationHandler, PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler,
                XdgShellState,
            },
        },
        shm::{ShmHandler, ShmState},
        xdg_activation::{XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData},
    },
};
use tracing::warn;

use crate::state::{output_state, ClientState, State};

// ------------------------------------------------------------------ compositor

impl CompositorHandler for State {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client.get_data::<ClientState>().expect("every client has measwm's data").compositor_state
    }

    /// A buffer is used only once the GPU has finished drawing it: clients
    /// that render slowly never stall the compositor.
    fn new_surface(&mut self, surface: &WlSurface) {
        add_pre_commit_hook::<Self, _>(surface, |state, _dh, surface| {
            let mut acquire_point = None;
            let dmabuf = with_states(surface, |s| {
                acquire_point.clone_from(&s.cached_state.get::<DrmSyncobjCachedState>().pending().acquire_point);
                s.cached_state
                    .get::<SurfaceAttributes>()
                    .pending()
                    .buffer
                    .as_ref()
                    .and_then(|a| match a {
                        BufferAssignment::NewBuffer(b) => get_dmabuf(b).cloned().ok(),
                        _ => None,
                    })
            });
            let Some(dmabuf) = dmabuf else { return };
            let Some(client) = surface.client() else { return };
            // Explicit sync first (what NVIDIA wants), else the buffer's implicit fence.
            if let Some(point) = acquire_point {
                if let Ok((blocker, source)) = point.generate_blocker() {
                    let c = client.clone();
                    let ok = state.loop_handle.insert_source(source, move |_, _, state| {
                        let dh = state.display_handle.clone();
                        state.client_compositor_state(&c).blocker_cleared(state, &dh);
                        Ok(())
                    });
                    if ok.is_ok() {
                        add_blocker(surface, blocker);
                        return;
                    }
                }
            }
            if let Ok((blocker, source)) = dmabuf.generate_blocker(Interest::READ) {
                let ok = state.loop_handle.insert_source(source, move |_, _, state| {
                    let dh = state.display_handle.clone();
                    state.client_compositor_state(&client).blocker_cleared(state, &dh);
                    Ok(())
                });
                if ok.is_ok() {
                    add_blocker(surface, blocker);
                }
            }
        });
    }

    fn commit(&mut self, surface: &WlSurface) {
        on_commit_buffer_handler::<Self>(surface);
        self.backend.early_import(surface);

        if !is_sync_subsurface(surface) {
            let mut root = surface.clone();
            while let Some(parent) = get_parent(&root) {
                root = parent;
            }
            if let Some(w) = self.window_for_surface(&root) {
                w.on_commit();
                if &root == surface {
                    self.toplevel_commit(&w);
                }
            }
        }
        self.popups.commit(surface);
        if let Some(popup) = self.popups.find_popup(surface) {
            if let PopupKind::Xdg(p) = popup {
                if !p.is_initial_configure_sent() {
                    let _ = p.send_configure();
                }
            }
        }
        self.layer_commit(surface);

        if let CursorImageStatus::Surface(s) = &self.cursor_status {
            if s == surface {
                with_states(surface, |states| {
                    let delta = states.cached_state.get::<SurfaceAttributes>().current().buffer_delta.take();
                    if let (Some(d), Some(attrs)) = (
                        delta,
                        states.data_map.get::<smithay::input::pointer::CursorImageSurfaceData>(),
                    ) {
                        attrs.lock().unwrap().hotspot -= d;
                    }
                });
            }
        }

        // Only the outputs that show this surface repaint.
        self.redraw_for_surface(&root_of(surface));
    }
}

fn root_of(s: &WlSurface) -> WlSurface {
    let mut root = s.clone();
    while let Some(p) = get_parent(&root) {
        root = p;
    }
    root
}

impl State {
    fn toplevel_commit(&mut self, w: &Window) {
        let Some(t) = w.toplevel() else { return };
        if !t.is_initial_configure_sent() {
            // The first configure: suggest the size the layout would give.
            let width = self.config.layout.default_column_width;
            let area = self.active_area();
            // Read before with_pending_state: it holds the toplevel's lock.
            let floating = crate::state::wants_floating(w);
            let gaps = self.config.layout.gaps;
            t.with_pending_state(|s| {
                if !floating {
                    s.size = Some(((area.w as f64 * width) as i32 - gaps * 2, area.h - gaps * 2).into());
                    for st in [
                        xdg_toplevel::State::TiledLeft,
                        xdg_toplevel::State::TiledRight,
                        xdg_toplevel::State::TiledTop,
                        xdg_toplevel::State::TiledBottom,
                    ] {
                        s.states.set(st);
                    }
                }
            });
            t.send_configure();
            return;
        }
        // The buffer handler has already moved the buffer into the renderer state.
        let has_buffer =
            smithay::backend::renderer::utils::with_renderer_surface_state(t.wl_surface(), |s| s.buffer().is_some())
                .unwrap_or(false);
        let mapped = self.layout.find(w).is_some();
        if !mapped && has_buffer && self.unmapped.contains(w) {
            self.map_window(w.clone());
            self.layout.activate(w);
            self.relayout();
        } else if mapped && !has_buffer {
            // A null buffer unmaps; the toplevel may map again later.
            self.unmap_window(w);
            self.unmapped.push(w.clone());
        } else if mapped {
            // A floating window keeps its own size; a tiled one may have a new geometry.
            self.relayout_quiet();
        }
    }

    fn layer_commit(&mut self, surface: &WlSurface) {
        let Some(output) = self
            .space
            .outputs()
            .find(|o| layer_map_for_output(o).layer_for_surface(surface, WindowSurfaceType::TOPLEVEL).is_some())
            .cloned()
        else {
            return;
        };
        let initial_sent = with_states(surface, |s| {
            s.data_map
                .get::<LayerSurfaceData>()
                .map(|d| d.lock().unwrap().initial_configure_sent)
                .unwrap_or(true)
        });
        let changed = layer_map_for_output(&output).arrange();
        if !initial_sent {
            if let Some(l) = layer_map_for_output(&output).layer_for_surface(surface, WindowSurfaceType::TOPLEVEL) {
                l.layer_surface().send_configure();
            }
        }
        if changed {
            self.relayout();
        }
        // A launcher or lock screen that wants the keyboard gets it.
        let exclusive = self.exclusive_layer();
        if let Some(l) = exclusive {
            if self.keyboard.current_focus().as_ref() != Some(l.wl_surface()) {
                self.focus_layer(&l);
            }
        } else {
            self.update_focus();
        }
        self.queue_redraw(&output);
    }

    /// Repaints only the outputs a surface is on.
    pub fn redraw_for_surface(&mut self, root: &WlSurface) {
        let mut outputs: Vec<Output> = Vec::new();
        if let Some(w) = self.window_for_surface(root) {
            outputs.extend(self.space.outputs_for_element(&w));
        } else {
            for o in self.space.outputs() {
                if layer_map_for_output(o).layer_for_surface(root, WindowSurfaceType::ALL).is_some() {
                    outputs.push(o.clone());
                }
            }
        }
        if outputs.is_empty() {
            // Cursor surfaces, popups of layers, drag icons: repaint all, rare anyway.
            self.queue_redraw_all();
        }
        for o in outputs {
            self.queue_redraw(&o);
        }
    }

    /// Re-places windows without moving focus or animating anew.
    pub fn relayout_quiet(&mut self) {
        self.relayout();
    }

    fn unconstrain_popup(&self, popup: &PopupSurface) {
        let Ok(root) = find_popup_root_surface(&PopupKind::Xdg(popup.clone())) else { return };
        // A popup of a window stays on that window's output; of a layer, on the layer's.
        let (origin, output) = if let Some(w) = self.window_for_surface(&root) {
            let Some(loc) = self.space.element_location(&w) else { return };
            let Some(o) = self.output_for_window(&w) else { return };
            (loc, o)
        } else if let Some((o, l)) = self.space.outputs().find_map(|o| {
            let map = layer_map_for_output(o);
            map.layer_for_surface(&root, WindowSurfaceType::TOPLEVEL)
                .and_then(|l| map.layer_geometry(l))
                .map(|g| (o.clone(), g))
        }) {
            let og = self.output_geometry(&o).unwrap_or_default();
            (og.loc + l.loc, o)
        } else {
            return;
        };
        let Some(mut target) = self.output_geometry(&output) else { return };
        target.loc -= get_popup_toplevel_coords(&PopupKind::Xdg(popup.clone()));
        target.loc -= origin;
        popup.with_pending_state(|s| {
            s.geometry = s.positioner.get_unconstrained_geometry(target);
        });
    }
}

impl BufferHandler for State {
    fn buffer_destroyed(&mut self, _buffer: &WlBuffer) {}
}

impl ShmHandler for State {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}

impl DmabufHandler for State {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.dmabuf_state
    }

    fn dmabuf_imported(&mut self, _global: &DmabufGlobal, dmabuf: Dmabuf, notifier: ImportNotifier) {
        if self.backend.import_dmabuf(&dmabuf) {
            let _ = notifier.successful::<State>();
        } else {
            notifier.failed();
        }
    }
}

impl DrmSyncobjHandler for State {
    fn drm_syncobj_state(&mut self) -> Option<&mut DrmSyncobjState> {
        self.syncobj_state.as_mut()
    }
}

delegate_compositor!(State);
delegate_shm!(State);
delegate_dmabuf!(State);
delegate_drm_syncobj!(State);
delegate_viewporter!(State);
delegate_presentation!(State);

// ----------------------------------------------------------------------- seat

impl SeatHandler for State {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<State> {
        &mut self.seat_state
    }

    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&WlSurface>) {
        let dh = &self.display_handle;
        let client = focused.and_then(|s| dh.get_client(s.id()).ok());
        smithay::wayland::selection::data_device::set_data_device_focus(dh, seat, client.clone());
        smithay::wayland::selection::primary_selection::set_primary_focus(dh, seat, client);
    }

    fn cursor_image(&mut self, _seat: &Seat<Self>, image: CursorImageStatus) {
        self.cursor_status = image;
        self.queue_redraw_pointer_output();
    }
}

impl State {
    /// Also called from inside the pointer's own calls (a cursor change
    /// while focus moves), where asking the pointer would deadlock: the
    /// location measwm last gave it is used instead.
    pub fn queue_redraw_pointer_output(&mut self) {
        let p = self.pointer_at;
        if let Some(o) = self.output_at(p) {
            self.queue_redraw(&o);
        }
    }
}

delegate_seat!(State);
impl smithay::wayland::tablet_manager::TabletSeatHandler for State {}
delegate_cursor_shape!(State);
delegate_relative_pointer!(State);

impl PointerConstraintsHandler for State {
    fn new_constraint(&mut self, surface: &WlSurface, pointer: &smithay::input::pointer::PointerHandle<Self>) {
        // Activate at once when the pointer is already over the surface.
        if pointer.current_focus().as_ref() == Some(surface) {
            with_pointer_constraint(surface, pointer, |c| {
                if let Some(c) = c {
                    c.activate();
                }
            });
        }
    }

    fn cursor_position_hint(
        &mut self,
        surface: &WlSurface,
        pointer: &smithay::input::pointer::PointerHandle<Self>,
        location: Point<f64, Logical>,
    ) {
        let active = with_pointer_constraint(surface, pointer, |c| c.is_some_and(|c| c.is_active()));
        if !active {
            return;
        }
        let Some(origin) = self.surface_origin(surface) else { return };
        pointer.set_location(origin + location);
    }
}

delegate_pointer_constraints!(State);

impl State {
    /// Where a toplevel or layer surface's (0, 0) is, in global coordinates.
    pub fn surface_origin(&self, surface: &WlSurface) -> Option<Point<f64, Logical>> {
        if let Some(w) = self.window_for_surface(surface) {
            return self.space.element_location(&w).map(|p| (p - w.geometry().loc).to_f64());
        }
        for o in self.space.outputs() {
            let map = layer_map_for_output(o);
            if let Some(l) = map.layer_for_surface(surface, WindowSurfaceType::TOPLEVEL) {
                let og = self.space.output_geometry(o)?;
                return map.layer_geometry(l).map(|g| (og.loc + g.loc).to_f64());
            }
        }
        None
    }
}

// ------------------------------------------------------------------ selection

impl SelectionHandler for State {
    type SelectionUserData = ();
}

impl DataDeviceHandler for State {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.data_device_state
    }
}

impl ClientDndGrabHandler for State {}
impl ServerDndGrabHandler for State {}

impl PrimarySelectionHandler for State {
    fn primary_selection_state(&self) -> &PrimarySelectionState {
        &self.primary_selection_state
    }
}

impl DataControlHandler for State {
    fn data_control_state(&self) -> &DataControlState {
        &self.data_control_state
    }
}

delegate_data_device!(State);
delegate_primary_selection!(State);
delegate_data_control!(State);

// -------------------------------------------------------------------- outputs

impl OutputHandler for State {}
delegate_output!(State);

impl FractionalScaleHandler for State {
    fn new_fractional_scale(&mut self, surface: WlSurface) {
        // Tell the client its output's scale before it draws its first frame.
        let root = root_of(&surface);
        let output = self
            .window_for_surface(&root)
            .and_then(|w| self.output_for_window(&w))
            .or_else(|| self.layout.active_output().cloned());
        if let Some(o) = output {
            let scale = o.current_scale().fractional_scale();
            with_states(&surface, |s| {
                smithay::wayland::fractional_scale::with_fractional_scale(s, |f| f.set_preferred_scale(scale));
            });
        }
    }
}
delegate_fractional_scale!(State);

// ------------------------------------------------------------------ xdg shell

impl XdgShellHandler for State {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        let w = Window::new_wayland_window(surface);
        crate::state::window_id(&w);
        self.unmapped.push(w);
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        if let Some(w) = self.window_for_surface(surface.wl_surface()) {
            self.unmap_window(&w);
        }
    }

    fn new_popup(&mut self, surface: PopupSurface, _positioner: PositionerState) {
        self.unconstrain_popup(&surface);
        if let Err(e) = self.popups.track_popup(PopupKind::from(surface)) {
            warn!("popup: {e}");
        }
    }

    fn reposition_request(&mut self, surface: PopupSurface, positioner: PositionerState, token: u32) {
        surface.with_pending_state(|s| {
            s.geometry = positioner.get_geometry();
            s.positioner = positioner;
        });
        self.unconstrain_popup(&surface);
        surface.send_repositioned(token);
    }

    fn grab(&mut self, surface: PopupSurface, seat: WlSeat, serial: Serial) {
        let Some(seat) = Seat::<State>::from_resource(&seat) else { return };
        let kind = PopupKind::Xdg(surface);
        let Ok(root) = find_popup_root_surface(&kind) else { return };
        let Ok(mut grab) = self.popups.grab_popup(root, kind, &seat, serial) else { return };
        if let Some(keyboard) = seat.get_keyboard() {
            if keyboard.is_grabbed()
                && !(keyboard.has_grab(serial) || keyboard.has_grab(grab.previous_serial().unwrap_or(serial)))
            {
                grab.ungrab(PopupUngrabStrategy::All);
                return;
            }
            keyboard.set_focus(self, grab.current_grab(), serial);
            keyboard.set_grab(self, PopupKeyboardGrab::new(&grab), serial);
        }
        if let Some(pointer) = seat.get_pointer() {
            if pointer.is_grabbed()
                && !(pointer.has_grab(serial) || pointer.has_grab(grab.previous_serial().unwrap_or_else(|| grab.serial())))
            {
                grab.ungrab(PopupUngrabStrategy::All);
                return;
            }
            pointer.set_grab(self, PopupPointerGrab::new(&grab), serial, Focus::Keep);
        }
    }

    /// Only floating windows move with the pointer; tiled ones stay in their strip.
    fn move_request(&mut self, surface: ToplevelSurface, _seat: WlSeat, _serial: Serial) {
        let Some(w) = self.window_for_surface(surface.wl_surface()) else { return };
        let floating = self.layout.monitor().is_some_and(|m| m.ws().is_floating(&w));
        if !floating {
            return;
        }
        let Some(loc) = self.space.element_location(&w) else { return };
        let start = self.pointer.current_location();
        self.grab_float = Some((w, start, loc));
    }

    fn maximize_request(&mut self, surface: ToplevelSurface) {
        if let Some(w) = self.window_for_surface(surface.wl_surface()) {
            if self.layout.activate(&w) {
                if let Some(m) = self.layout.monitor_mut() {
                    m.ws_mut().toggle_maximize();
                }
                self.relayout();
            }
        }
        surface.send_configure();
    }

    fn unmaximize_request(&mut self, surface: ToplevelSurface) {
        self.maximize_request(surface);
    }

    fn fullscreen_request(&mut self, surface: ToplevelSurface, _output: Option<WlOutput>) {
        if let Some(w) = self.window_for_surface(surface.wl_surface()) {
            if let Some(m) = self.layout.monitor_mut() {
                if m.ws().contains(&w) {
                    m.ws_mut().set_fullscreen(&w, true);
                }
            }
            self.relayout();
        } else {
            surface.with_pending_state(|s| {
                s.states.set(xdg_toplevel::State::Fullscreen);
            });
        }
    }

    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        if let Some(w) = self.window_for_surface(surface.wl_surface()) {
            for m in &mut self.layout.monitors {
                for ws in &mut m.workspaces {
                    if ws.contains(&w) {
                        ws.set_fullscreen(&w, false);
                    }
                }
            }
            self.relayout();
        }
    }

    fn title_changed(&mut self, _surface: ToplevelSurface) {
        self.queue_redraw_all();
    }

    fn app_id_changed(&mut self, _surface: ToplevelSurface) {
        self.queue_redraw_all();
    }
}

delegate_xdg_shell!(State);

/// measwm draws no title bars: clients are told to leave theirs out, too.
impl XdgDecorationHandler for State {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|s| {
            s.decoration_mode = Some(zxdg_toplevel_decoration_v1::Mode::ServerSide);
        });
        if toplevel.is_initial_configure_sent() {
            toplevel.send_pending_configure();
        }
    }

    fn request_mode(&mut self, toplevel: ToplevelSurface, _mode: zxdg_toplevel_decoration_v1::Mode) {
        self.new_decoration(toplevel);
    }

    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        self.new_decoration(toplevel);
    }
}

delegate_xdg_decoration!(State);

// ---------------------------------------------------------------- layer shell

impl WlrLayerShellHandler for State {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.layer_shell_state
    }

    fn new_layer_surface(&mut self, surface: WlrLayerSurface, output: Option<WlOutput>, _layer: Layer, namespace: String) {
        let output = output
            .as_ref()
            .and_then(Output::from_resource)
            .or_else(|| self.layout.active_output().cloned())
            .or_else(|| self.space.outputs().next().cloned());
        let Some(output) = output else {
            surface.send_close();
            return;
        };
        let mut map = layer_map_for_output(&output);
        if let Err(e) = map.map_layer(&LayerSurface::new(surface, namespace)) {
            warn!("layer surface: {e}");
        }
    }

    fn layer_destroyed(&mut self, surface: WlrLayerSurface) {
        let found = self.space.outputs().find_map(|o| {
            let map = layer_map_for_output(o);
            map.layers().find(|l| l.layer_surface() == &surface).cloned().map(|l| (o.clone(), l))
        });
        if let Some((o, l)) = found {
            layer_map_for_output(&o).unmap_layer(&l);
            self.relayout();
        }
    }

    fn new_popup(&mut self, _parent: WlrLayerSurface, popup: PopupSurface) {
        self.unconstrain_popup(&popup);
    }
}

delegate_layer_shell!(State);

// ----------------------------------------------------------------- activation

impl XdgActivationHandler for State {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.activation_state
    }

    /// Focus moves only for a fresh token from a client that had input
    /// recently; the rest wait, without stealing the keyboard.
    fn request_activation(&mut self, _token: XdgActivationToken, data: XdgActivationTokenData, surface: WlSurface) {
        if data.timestamp.elapsed().as_secs() >= 10 {
            return;
        }
        if let Some(w) = self.window_for_surface(&surface) {
            if self.layout.activate(&w) {
                self.relayout();
            }
        }
    }
}

delegate_xdg_activation!(State);

/// Called once outputs or exclusive zones change.
pub fn fixup_pointer(state: &mut State) {
    let p = state.pointer.current_location();
    if state.output_at(p).is_none() {
        if let Some(g) = state.layout.active_output().and_then(|o| state.output_geometry(o)) {
            let c = g.loc.to_f64() + g.size.to_f64().downscale(2.0).to_point();
            state.pointer.set_location(c);
            state.pointer_at = c;
        }
    }
    let _ = output_state;
}
