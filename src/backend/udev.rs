//! measwm as the session: displays through DRM/KMS, input through libinput,
//! devices through udev and the seat through libseat.
//!
//! Each frame goes to the display as an atomic commit. Windows that can be
//! shown straight from their buffers (fullscreen games and videos above all)
//! go on a hardware plane without a copy; the cursor uses the cursor plane.
//! Clients get dmabuf feedback that tells them which buffers allow that.
//! On NVIDIA, overlay planes stay unused (they misbehave there) and explicit
//! sync is offered when the kernel supports it.

use std::{collections::HashMap, path::Path, time::Duration};

use smithay::{backend::renderer::gles::GlesTexture, desktop::layer_map_for_output};

use smithay::{
    backend::{
        allocator::{
            dmabuf::Dmabuf,
            format::FormatSet,
            gbm::{GbmAllocator, GbmBufferFlags, GbmDevice},
            Fourcc, Modifier,
        },
        drm::{
            compositor::FrameFlags,
            exporter::gbm::GbmFramebufferExporter,
            output::{DrmOutput, DrmOutputManager, DrmOutputRenderElements},
            DrmAccessError, DrmDevice, DrmDeviceFd, DrmError, DrmEvent, DrmEventMetadata, DrmEventTime, DrmNode,
            DrmSurface, NodeType,
        },
        egl::{context::ContextPriority, EGLDevice, EGLDisplay},
        input::InputEvent,
        libinput::{LibinputInputBackend, LibinputSessionInterface},
        renderer::{
            element::utils::select_dmabuf_feedback,
            gles::GlesRenderer,
            multigpu::{gbm::GbmGlesBackend, GpuManager, MultiRenderer},
            ImportDma, ImportMemWl,
        },
        session::{
            libseat::{LibSeatSession, LibSeatSessionNotifier},
            Event as SessionEvent, Session,
        },
        udev::{all_gpus, primary_gpu, UdevBackend, UdevEvent},
        SwapBuffersError,
    },
    desktop::utils::{surface_primary_scanout_output, OutputPresentationFeedback},
    output::{Mode as WlMode, Output, PhysicalProperties, Scale},
    reexports::{
        calloop::{
            timer::{TimeoutAction, Timer},
            LoopHandle, RegistrationToken,
        },
        drm::{
            control::{connector, crtc, Device as ControlDevice, ModeTypeFlags},
            Device as _,
        },
        input::{AccelProfile, Device as InputDevice, DeviceCapability, Libinput},
        rustix::fs::OFlags,
        wayland_protocols::wp::{
            linux_dmabuf::zv1::server::zwp_linux_dmabuf_feedback_v1,
            presentation_time::server::wp_presentation_feedback,
        },
        wayland_server::{backend::GlobalId, protocol::wl_surface::WlSurface},
    },
    utils::DeviceFd,
    wayland::{
        dmabuf::{DmabufFeedback, DmabufFeedbackBuilder, DmabufGlobal},
        drm_syncobj::{supports_syncobj_eventfd, DrmSyncobjState},
        presentation::Refresh,
    },
};
use tracing::{debug, error, info, warn};

use crate::{
    backend::Backend,
    config::{Input, OutputConfig},
    render::{self, MeasElement},
    state::{frame_duration, State},
};

type Renderer<'a> = MultiRenderer<'a, 'a, GbmGlesBackend<GlesRenderer, DrmDeviceFd>, GbmGlesBackend<GlesRenderer, DrmDeviceFd>>;
type Manager = DrmOutputManager<
    GbmAllocator<DrmDeviceFd>,
    GbmFramebufferExporter<DrmDeviceFd>,
    Option<OutputPresentationFeedback>,
    DrmDeviceFd,
>;
type Out = DrmOutput<GbmAllocator<DrmDeviceFd>, GbmFramebufferExporter<DrmDeviceFd>, Option<OutputPresentationFeedback>, DrmDeviceFd>;

/// 8-bit formats: half the bandwidth of 10-bit and scanned out everywhere.
const FORMATS: &[Fourcc] = &[Fourcc::Xrgb8888, Fourcc::Argb8888, Fourcc::Xbgr8888, Fourcc::Abgr8888];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct OutputId {
    node: DrmNode,
    crtc: crtc::Handle,
}

struct Feedback {
    render: DmabufFeedback,
    scanout: DmabufFeedback,
}

struct Surface {
    output: Output,
    drm_output: Out,
    global: GlobalId,
    connector: connector::Handle,
    feedback: Option<Feedback>,
    /// After a frame failed, everything is composited for a while: some
    /// client buffers pass the display's test yet fail on screen.
    scanout_off_until: Option<std::time::Instant>,
    /// What the display offers, and the scale its density suggests.
    modes: Vec<smithay::reexports::drm::control::Mode>,
    auto_scale: f64,
}

struct Device {
    manager: Manager,
    render_node: Option<DrmNode>,
    surfaces: HashMap<crtc::Handle, Surface>,
    /// Connected connectors and the CRTC each drives.
    connectors: HashMap<connector::Handle, crtc::Handle>,
    token: RegistrationToken,
}

pub struct Udev {
    session: LibSeatSession,
    primary_gpu: DrmNode,
    gpus: GpuManager<GbmGlesBackend<GlesRenderer, DrmDeviceFd>>,
    devices: HashMap<DrmNode, Device>,
    libinput: Option<Libinput>,
    input_devices: Vec<InputDevice>,
    _dmabuf_global: Option<DmabufGlobal>,
}

/// Runs `f` with the udev backend lifted out of the state.
fn with_udev<T>(state: &mut State, f: impl FnOnce(&mut Udev, &mut State) -> T) -> Option<T> {
    let mut b = std::mem::replace(&mut state.backend, Backend::None);
    let r = match &mut b {
        Backend::Udev(u) => Some(f(u, state)),
        _ => None,
    };
    state.backend = b;
    r
}

impl Udev {
    pub fn new() -> Result<(Self, LibSeatSessionNotifier), String> {
        let (session, notifier) = LibSeatSession::new().map_err(|e| format!("no seat session (is seatd or logind running?): {e}"))?;
        let primary_gpu = match std::env::var("MEASWM_DRM_DEVICE") {
            Ok(p) => DrmNode::from_path(&p).map_err(|e| format!("MEASWM_DRM_DEVICE={p}: {e}"))?,
            Err(_) => primary_gpu(session.seat())
                .ok()
                .flatten()
                .and_then(|p| DrmNode::from_path(p).ok()?.node_with_type(NodeType::Render)?.ok())
                .or_else(|| {
                    all_gpus(session.seat())
                        .ok()?
                        .into_iter()
                        .find_map(|p| DrmNode::from_path(p).ok())
                })
                .ok_or("no GPU found")?,
        };
        info!(gpu = %primary_gpu, "primary GPU");
        let gpus = GpuManager::new(GbmGlesBackend::with_context_priority(ContextPriority::High))
            .map_err(|e| format!("GPU manager: {e}"))?;
        Ok((
            Self {
                session,
                primary_gpu,
                gpus,
                devices: HashMap::new(),
                libinput: None,
                input_devices: Vec::new(),
                _dmabuf_global: None,
            },
            notifier,
        ))
    }

    pub fn seat_name(&self) -> String {
        self.session.seat()
    }

    pub fn change_vt(&mut self, vt: i32) {
        if let Err(e) = self.session.change_vt(vt) {
            warn!("could not switch to VT {vt}: {e}");
        }
    }

    pub fn early_import(&mut self, surface: &WlSurface) {
        if let Err(e) = self.gpus.early_import(self.primary_gpu, surface) {
            debug!("early import: {e}");
        }
    }

    /// A buffer any GPU can read is fine: frames copy between GPUs as needed.
    /// Saying no ends a client that made it with create_immed, so every GPU
    /// is asked before that.
    pub fn import_dmabuf(&mut self, dmabuf: &Dmabuf) -> bool {
        let mut nodes = vec![self.primary_gpu];
        nodes.extend(self.devices.values().filter_map(|d| d.render_node).filter(|n| *n != self.primary_gpu));
        for node in nodes {
            if self.gpus.single_renderer(&node).is_ok_and(|mut r| r.import_dmabuf(dmabuf, None).is_ok()) {
                return true;
            }
        }
        warn!(format = ?smithay::backend::allocator::Buffer::format(dmabuf), "no GPU can read a client's buffer");
        false
    }

    pub fn apply_input_config(&mut self, cfg: &Input) {
        for d in &mut self.input_devices {
            configure_device(d, cfg);
        }
    }

    /// Everything after the state exists: input, devices, buffer formats.
    pub fn start(state: &mut State, notifier: LibSeatSessionNotifier, handle: &LoopHandle<'static, State>) -> Result<(), String> {
        let (seat, session) = with_udev(state, |u, _| (u.session.seat(), u.session.clone())).ok_or("not udev")?;

        let mut libinput = Libinput::new_with_udev::<LibinputSessionInterface<LibSeatSession>>(session.into());
        libinput.udev_assign_seat(&seat).map_err(|_| "libinput could not take the seat")?;
        handle
            .insert_source(LibinputInputBackend::new(libinput.clone()), |mut event, _, state| {
                match &mut event {
                    InputEvent::DeviceAdded { device } => {
                        let cfg = state.config.input.clone();
                        configure_device(device, &cfg);
                        let d = device.clone();
                        with_udev(state, |u, _| u.input_devices.push(d));
                    }
                    InputEvent::DeviceRemoved { device } => {
                        let d = device.clone();
                        with_udev(state, |u, _| u.input_devices.retain(|x| x != &d));
                    }
                    _ => {}
                }
                state.process_input(event);
            })
            .map_err(|e| format!("libinput: {e}"))?;
        with_udev(state, |u, _| u.libinput = Some(libinput));

        handle
            .insert_source(notifier, |event, _, state| match event {
                SessionEvent::PauseSession => {
                    info!("session paused");
                    with_udev(state, |u, _| {
                        if let Some(l) = &u.libinput {
                            l.suspend();
                        }
                        for d in u.devices.values_mut() {
                            d.manager.pause();
                        }
                    });
                }
                SessionEvent::ActivateSession => {
                    info!("session resumed");
                    with_udev(state, |u, _| {
                        if let Some(l) = &mut u.libinput {
                            if l.resume().is_err() {
                                error!("libinput did not resume");
                            }
                        }
                        for d in u.devices.values_mut() {
                            if let Err(e) = d.manager.activate(false) {
                                error!("display device did not resume: {e}");
                            }
                        }
                    });
                    state.reset_redraw_all();
                }
            })
            .map_err(|e| format!("session events: {e}"))?;

        let udev = UdevBackend::new(&seat).map_err(|e| format!("udev: {e}"))?;
        // The primary GPU first, so display-only devices can render with it.
        let primary = with_udev(state, |u, _| u.primary_gpu).unwrap();
        let primary_primary = primary.node_with_type(NodeType::Primary).and_then(Result::ok);
        let mut list: Vec<(libc::dev_t, std::path::PathBuf)> = udev.device_list().map(|(id, p)| (id, p.to_owned())).collect();
        list.sort_by_key(|(id, _)| !(Some(*id) == primary_primary.map(|n| n.dev_id()) || *id == primary.dev_id()));
        for (id, path) in list {
            match DrmNode::from_dev_id(id) {
                Ok(node) => {
                    if let Some(Err(e)) = with_udev(state, |u, st| u.device_added(st, node, &path)) {
                        warn!("skipping {}: {e}", path.display());
                    }
                }
                Err(e) => warn!("skipping {}: {e}", path.display()),
            }
        }

        // Buffer formats and feedback, from the primary GPU.
        with_udev(state, |u, st| {
            let Ok(r) = u.gpus.single_renderer(&u.primary_gpu) else {
                error!("the primary GPU has no renderer");
                return;
            };
            st.shm_state.update_formats(r.shm_formats());
            let formats = r.dmabuf_formats();
            drop(r);
            match DmabufFeedbackBuilder::new(u.primary_gpu.dev_id(), formats).build() {
                Ok(fb) => {
                    let g = st.dmabuf_state.create_global_with_default_feedback::<State>(&st.display_handle, &fb);
                    u._dmabuf_global = Some(g);
                }
                Err(e) => error!("dmabuf feedback: {e}"),
            }
            let primary_gpu = u.primary_gpu;
            for (node, d) in u.devices.iter_mut() {
                for s in d.surfaces.values_mut() {
                    s.feedback = s.drm_output.with_compositor(|c| {
                        surface_feedback(primary_gpu, d.render_node, *node, &mut u.gpus, c.surface())
                    });
                }
            }
            // Explicit sync, when the kernel can signal through eventfd.
            if let Some(d) = primary_primary.and_then(|n| u.devices.get(&n)) {
                let fd = d.manager.device().device_fd().clone();
                if supports_syncobj_eventfd(&fd) {
                    st.syncobj_state = Some(DrmSyncobjState::new::<State>(&st.display_handle, fd));
                    info!("explicit sync enabled");
                }
            }
        });

        handle
            .insert_source(udev, |event, _, state| {
                match event {
                    UdevEvent::Added { device_id, path } => {
                        if let Ok(node) = DrmNode::from_dev_id(device_id) {
                            if let Some(Err(e)) = with_udev(state, |u, st| u.device_added(st, node, &path)) {
                                warn!("skipping {}: {e}", path.display());
                            }
                        }
                    }
                    UdevEvent::Changed { device_id } => {
                        if let Ok(node) = DrmNode::from_dev_id(device_id) {
                            with_udev(state, |u, st| u.device_changed(st, node));
                        }
                    }
                    UdevEvent::Removed { device_id } => {
                        if let Ok(node) = DrmNode::from_dev_id(device_id) {
                            with_udev(state, |u, st| u.device_removed(st, node));
                        }
                    }
                }
                crate::handlers::fixup_pointer(state);
            })
            .map_err(|e| format!("udev events: {e}"))?;
        Ok(())
    }

    fn device_added(&mut self, state: &mut State, node: DrmNode, path: &Path) -> Result<(), String> {
        if self.devices.contains_key(&node) {
            return Ok(());
        }
        let fd = self
            .session
            .open(path, OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK)
            .map_err(|e| format!("open: {e}"))?;
        let fd = DrmDeviceFd::new(DeviceFd::from(fd));
        let (drm, notifier) = DrmDevice::new(fd.clone(), true).map_err(|e| format!("DRM: {e}"))?;
        let gbm = GbmDevice::new(fd).map_err(|e| format!("GBM: {e}"))?;

        let token = state
            .loop_handle
            .insert_source(notifier, move |event, meta, state| match event {
                DrmEvent::VBlank(crtc) => {
                    with_udev(state, |u, st| u.frame_finish(st, node, crtc, meta));
                }
                DrmEvent::Error(e) => error!("DRM: {e:?}"),
            })
            .map_err(|e| format!("DRM events: {e}"))?;

        // A device that can render gets its own renderer; one that only
        // drives displays borrows the primary GPU's.
        let render_node = (|| {
            // SAFETY: the GBM device stays alive with the renderer.
            let display = unsafe { EGLDisplay::new(gbm.clone()) }.ok()?;
            let egl = EGLDevice::device_for_display(&display).ok()?;
            if egl.is_software() {
                return None;
            }
            let rn = egl.try_get_render_node().ok().flatten().unwrap_or(node);
            self.gpus.as_mut().add_node(rn, gbm.clone()).ok()?;
            Some(rn)
        })();

        let allocator = match render_node {
            Some(_) => GbmAllocator::new(gbm.clone(), GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT),
            None => self
                .devices
                .values()
                .find(|d| d.render_node == Some(self.primary_gpu))
                .map(|d| d.manager.allocator().clone())
                .ok_or("no renderer for this display device")?,
        };
        let exporter = GbmFramebufferExporter::new(gbm.clone(), render_node);
        let mut renderer = self
            .gpus
            .single_renderer(&render_node.unwrap_or(self.primary_gpu))
            .map_err(|e| format!("renderer: {e}"))?;
        let render_formats = renderer
            .as_mut()
            .egl_context()
            .dmabuf_render_formats()
            .iter()
            .filter(|f| render_node.is_some() || f.modifier == Modifier::Linear)
            .copied()
            .collect::<FormatSet>();
        drop(renderer);

        let nvidia = drm
            .get_driver()
            .map(|d| {
                let n = d.name().to_string_lossy().to_lowercase();
                n.contains("nvidia")
            })
            .unwrap_or(false);
        if nvidia {
            info!("NVIDIA display device");
        }
        let manager = DrmOutputManager::new(drm, allocator, exporter, Some(gbm), FORMATS.iter().copied(), render_formats);
        self.devices.insert(
            node,
            Device {
                manager,
                render_node,
                surfaces: HashMap::new(),
                connectors: HashMap::new(),
                token,
            },
        );
        self.device_changed(state, node);
        Ok(())
    }

    /// Finds connectors that came or went, and gives the new ones a CRTC.
    fn device_changed(&mut self, state: &mut State, node: DrmNode) {
        let Some(dev) = self.devices.get_mut(&node) else { return };
        let drm = dev.manager.device();
        let Ok(res) = drm.resource_handles() else { return };
        let mut connected = Vec::new();
        let mut gone = Vec::new();
        for &c in res.connectors() {
            let Ok(info) = drm.get_connector(c, true) else { continue };
            let is_on = info.state() == connector::State::Connected;
            match (is_on, dev.connectors.contains_key(&c)) {
                (true, false) => connected.push(info),
                (false, true) => gone.push(c),
                _ => {}
            }
        }
        for c in gone {
            self.connector_disconnected(state, node, c);
        }
        for info in connected {
            let Some(dev) = self.devices.get_mut(&node) else { return };
            let drm = dev.manager.device();
            let used: Vec<crtc::Handle> = dev.connectors.values().copied().collect();
            let crtc = info
                .encoders()
                .iter()
                .filter_map(|e| drm.get_encoder(*e).ok())
                .flat_map(|e| res.filter_crtcs(e.possible_crtcs()))
                .find(|c| !used.contains(c));
            match crtc {
                Some(crtc) => self.connector_connected(state, node, info, crtc),
                None => warn!("no free CRTC for {:?}", info.interface()),
            }
        }
    }

    fn connector_connected(&mut self, state: &mut State, node: DrmNode, info: connector::Info, crtc: crtc::Handle) {
        let primary_gpu = self.primary_gpu;
        let Some(dev) = self.devices.get_mut(&node) else { return };
        let name = format!("{}-{}", info.interface().as_str(), info.interface_id());
        let cfg = state.config.output(&name).cloned().unwrap_or_default();
        if cfg.off {
            // Not taken: turning it on in the configuration finds it free.
            info!(output = name, "turned off in the configuration");
            return;
        }
        dev.connectors.insert(info.handle(), crtc);
        let Some(drm_mode) = pick_mode(info.modes(), &cfg) else {
            warn!(output = name, "no modes");
            return;
        };
        let mode = WlMode::from(drm_mode);
        let (mm_w, mm_h) = info.size().unwrap_or((0, 0));
        let (make, model) = edid_names(dev.manager.device(), info.handle()).unwrap_or_else(|| ("Unknown".into(), name.clone()));
        let output = Output::new(
            name.clone(),
            PhysicalProperties {
                size: (mm_w as i32, mm_h as i32).into(),
                subpixel: info.subpixel().into(),
                make,
                model,
            },
        );
        let auto_scale = guess_scale(mode.size.w, mm_w);
        let scale = cfg.scale.unwrap_or(auto_scale);
        for m in info.modes() {
            output.add_mode(WlMode::from(*m));
        }
        output.set_preferred(mode);
        output.change_current_state(Some(mode), None, Some(Scale::Fractional(scale)), None);
        output.user_data().insert_if_missing(|| OutputId { node, crtc });
        let global = output.create_global::<State>(&state.display_handle);

        let render_node = dev.render_node.unwrap_or(primary_gpu);
        let Ok(mut renderer) = self.gpus.single_renderer(&render_node) else { return };
        let mut planes = match dev.manager.device().planes(&crtc) {
            Ok(p) => p,
            Err(e) => {
                warn!("planes of {name}: {e}");
                return;
            }
        };
        // Overlay planes stay unused, as in other mature compositors: on some
        // GPUs a client buffer passes the display's test on one and then
        // fails on screen, frame after frame. Windows are composited; a
        // fullscreen one still goes straight to the primary plane.
        {
            planes.overlay.clear();
        }
        let drm_output = match dev.manager.initialize_output::<_, MeasElement<Renderer<'_>>>(
            crtc,
            drm_mode,
            &[info.handle()],
            &output,
            Some(planes),
            &mut renderer,
            &DrmOutputRenderElements::default(),
        ) {
            Ok(o) => o,
            Err(e) => {
                warn!("could not start {name}: {e}");
                state.display_handle.remove_global::<State>(global);
                return;
            }
        };
        drop(renderer);
        let render_node_opt = dev.render_node;
        let feedback = drm_output.with_compositor(|c| surface_feedback(primary_gpu, render_node_opt, node, &mut self.gpus, c.surface()));
        let Some(dev) = self.devices.get_mut(&node) else { return };
        dev.surfaces.insert(
            crtc,
            Surface {
                output: output.clone(),
                drm_output,
                global,
                connector: info.handle(),
                feedback,
                scanout_off_until: None,
                modes: info.modes().to_vec(),
                auto_scale,
            },
        );
        info!(output = name, mode = ?(mode.size.w, mode.size.h, mode.refresh), scale, "output on");
        state.add_output(&output);
    }

    /// The configuration changed: displays turn off or on, change mode and scale.
    pub fn apply_output_config(&mut self, state: &mut State) {
        let primary_gpu = self.primary_gpu;
        let nodes: Vec<DrmNode> = self.devices.keys().copied().collect();
        for node in nodes {
            let Some(dev) = self.devices.get(&node) else { continue };
            let off: Vec<connector::Handle> = dev
                .surfaces
                .values()
                .filter(|s| state.config.output(&s.output.name()).is_some_and(|c| c.off))
                .map(|s| s.connector)
                .collect();
            for c in off {
                self.connector_disconnected(state, node, c);
            }
            let Some(dev) = self.devices.get_mut(&node) else { continue };
            let render_node = dev.render_node.unwrap_or(primary_gpu);
            for s in dev.surfaces.values_mut() {
                let o = s.output.clone();
                let cfg = state.config.output(&o.name()).cloned().unwrap_or_default();
                let scale = cfg.scale.unwrap_or(s.auto_scale);
                if o.current_scale().fractional_scale() != scale {
                    info!(output = o.name(), scale, "scale");
                    o.change_current_state(None, None, Some(Scale::Fractional(scale)), None);
                    layer_map_for_output(&o).arrange();
                }
                let Some(m) = pick_mode(&s.modes, &cfg) else { continue };
                let mode = WlMode::from(m);
                if o.current_mode() == Some(mode) {
                    continue;
                }
                let Ok(mut renderer) = self.gpus.single_renderer(&render_node) else { continue };
                match s.drm_output.use_mode::<_, MeasElement<Renderer<'_>>>(m, &mut renderer, &DrmOutputRenderElements::default()) {
                    Ok(()) => {
                        info!(output = o.name(), mode = ?(mode.size.w, mode.size.h, mode.refresh), "mode");
                        o.change_current_state(Some(mode), None, None, None);
                        o.set_preferred(mode);
                    }
                    Err(e) => warn!(output = o.name(), "could not change the mode: {e}"),
                }
            }
            // Displays the configuration turned back on.
            self.device_changed(state, node);
        }
    }

    fn connector_disconnected(&mut self, state: &mut State, node: DrmNode, conn: connector::Handle) {
        let Some(dev) = self.devices.get_mut(&node) else { return };
        let Some(crtc) = dev.connectors.remove(&conn) else { return };
        if let Some(s) = dev.surfaces.remove(&crtc) {
            info!(output = s.output.name(), "output gone");
            state.remove_output(&s.output);
            state.display_handle.disable_global::<State>(s.global.clone());
            let dh = state.display_handle.clone();
            let g = s.global.clone();
            // Clients get a moment to let go of the global before it is removed.
            let _ = state.loop_handle.insert_source(Timer::from_duration(Duration::from_secs(5)), move |_, _, _| {
                dh.remove_global::<State>(g.clone());
                TimeoutAction::Drop
            });
            let _ = s.connector;
        }
        let render_node = dev.render_node.unwrap_or(self.primary_gpu);
        if let Ok(mut r) = self.gpus.single_renderer(&render_node) {
            let _ = dev
                .manager
                .try_to_restore_modifiers::<_, MeasElement<Renderer<'_>>>(&mut r, &DrmOutputRenderElements::default());
        }
    }

    fn device_removed(&mut self, state: &mut State, node: DrmNode) {
        let Some(dev) = self.devices.get(&node) else { return };
        let conns: Vec<connector::Handle> = dev.connectors.keys().copied().collect();
        for c in conns {
            self.connector_disconnected(state, node, c);
        }
        if let Some(dev) = self.devices.remove(&node) {
            if let Some(rn) = dev.render_node {
                self.gpus.as_mut().remove_node(&rn);
            }
            state.loop_handle.remove(dev.token);
        }
    }

    fn frame_finish(&mut self, state: &mut State, node: DrmNode, crtc: crtc::Handle, meta: &mut Option<DrmEventMetadata>) {
        let Some(s) = self.devices.get_mut(&node).and_then(|d| d.surfaces.get_mut(&crtc)) else { return };
        let o = s.output.clone();
        let tp = meta.as_ref().and_then(|m| match m.time {
            DrmEventTime::Monotonic(t) if !t.is_zero() => Some(t),
            _ => None,
        });
        let seq = meta.as_ref().map(|m| m.sequence).unwrap_or(0);
        let (clock, flags) = match tp {
            Some(t) => (
                t.into(),
                wp_presentation_feedback::Kind::Vsync
                    | wp_presentation_feedback::Kind::HwClock
                    | wp_presentation_feedback::Kind::HwCompletion,
            ),
            None => (state.clock.now(), wp_presentation_feedback::Kind::Vsync),
        };
        match s.drm_output.frame_submitted() {
            Ok(Some(Some(mut fb))) => fb.presented(clock, Refresh::fixed(frame_duration(&o)), seq as u64, flags),
            Ok(_) => {}
            Err(e) => warn!("frame: {e:?}"),
        }
        state.vblank(&o);
    }

    pub fn capture(&mut self, state: &mut State, o: &Output) {
        self.read_back(state, o, |s, r, o| crate::screencopy::fulfil::<_, GlesTexture>(s, r, o));
    }

    pub fn backdrop(&mut self, state: &mut State, o: &Output) {
        self.read_back(state, o, |s, r, o| crate::screencopy::backdrop::<_, GlesTexture>(s, r, o));
    }

    /// Runs `f` with the renderer that draws `o`, to read pixels back.
    fn read_back(&mut self, state: &mut State, o: &Output, f: impl FnOnce(&mut State, &mut Renderer<'_>, &Output)) {
        let Some(id) = o.user_data().get::<OutputId>().copied() else { return };
        if !self.session.is_active() {
            return;
        }
        let primary_gpu = self.primary_gpu;
        let Some(dev) = self.devices.get(&id.node) else { return };
        let render_node = dev.render_node.unwrap_or(primary_gpu);
        let renderer = if render_node == primary_gpu {
            self.gpus.single_renderer(&render_node)
        } else {
            self.gpus.renderer(&primary_gpu, &render_node, Fourcc::Argb8888)
        };
        match renderer {
            Ok(mut r) => f(state, &mut r, o),
            Err(e) => warn!("reading the screen back: {e}"),
        }
    }

    pub fn render(&mut self, state: &mut State, o: &Output) {
        let Some(id) = o.user_data().get::<OutputId>().copied() else {
            state.frame_failed(o);
            return;
        };
        if !self.session.is_active() {
            state.frame_failed(o);
            return;
        }
        let primary_gpu = self.primary_gpu;
        let Some(dev) = self.devices.get_mut(&id.node) else {
            state.frame_failed(o);
            return;
        };
        let Some(s) = dev.surfaces.get_mut(&id.crtc) else {
            state.frame_failed(o);
            return;
        };
        let render_node = dev.render_node.unwrap_or(primary_gpu);
        let renderer = if render_node == primary_gpu {
            self.gpus.single_renderer(&render_node)
        } else {
            let format = s.drm_output.format();
            self.gpus.renderer(&primary_gpu, &render_node, format)
        };
        let mut renderer = match renderer {
            Ok(r) => r,
            Err(e) => {
                error!("renderer: {e}");
                state.frame_failed(o);
                return;
            }
        };
        let (elements, clear) = render::output_elements(state, &mut renderer, o);
        let now_i = std::time::Instant::now();
        let scanout = s.scanout_off_until.is_none_or(|t| now_i >= t);
        let flags = if scanout {
            FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT | FrameFlags::ALLOW_CURSOR_PLANE_SCANOUT
        } else {
            FrameFlags::empty()
        };
        let result = s
            .drm_output
            .render_frame(&mut renderer, &elements, clear, flags)
            .map(|r| (r.is_empty, r.states))
            .map_err(|e| match e {
                smithay::backend::drm::compositor::RenderFrameError::PrepareFrame(e) => Some(SwapBuffersError::from(e)),
                smithay::backend::drm::compositor::RenderFrameError::RenderFrame(
                    smithay::backend::renderer::damage::Error::Rendering(e),
                ) => Some(SwapBuffersError::from(e)),
                other => {
                    warn!("render: {other:?}");
                    None
                }
            });
        drop(elements);
        drop(renderer);
        let now = state.clock.now();
        match result {
            Ok((empty, states)) => {
                state.post_repaint(o, &states, now.into());
                if let Some(fb) = &s.feedback {
                    for w in state.space.elements() {
                        if state.space.outputs_for_element(w).contains(o) {
                            w.send_dmabuf_feedback(o, surface_primary_scanout_output, |surface, _| {
                                select_dmabuf_feedback(surface, &states, &fb.render, &fb.scanout)
                            });
                        }
                    }
                }
                if empty {
                    state.frame_skipped(o);
                    return;
                }
                let feedback = state.presentation_feedback(o, &states);
                match s.drm_output.queue_frame(Some(feedback)) {
                    Ok(()) => state.frame_queued(o),
                    Err(e) => {
                        warn!("queue frame: {e:?}");
                        retry(state, o, s, scanout);
                    }
                }
            }
            Err(None) => retry(state, o, s, scanout),
            Err(Some(e)) => {
                match &e {
                    SwapBuffersError::ContextLost(inner) if matches!(inner.downcast_ref::<DrmError>(), Some(DrmError::TestFailed(_))) => {
                        // Another program changed the display state while we were away.
                        if let Some(dev) = self.devices.get_mut(&id.node) {
                            let _ = dev.manager.device_mut().reset_state();
                        }
                        state.frame_failed(o);
                        state.queue_redraw(o);
                    }
                    SwapBuffersError::TemporaryFailure(inner)
                        if matches!(inner.downcast_ref::<DrmError>(), Some(DrmError::DeviceInactive))
                            || matches!(inner.downcast_ref::<DrmError>(), Some(DrmError::Access(DrmAccessError { .. }))) =>
                    {
                        state.frame_failed(o);
                    }
                    _ => {
                        warn!("render: {e}");
                        retry(state, o, s, scanout);
                    }
                }
            }
        }
    }
}

/// A frame that failed is drawn again: at once without direct scan-out if
/// it was on, else a little later. The screen never stays frozen.
fn retry(state: &mut State, o: &Output, s: &mut Surface, scanout: bool) {
    state.frame_failed(o);
    if scanout {
        warn!(output = o.name(), "a frame failed; compositing everything for a while");
        s.scanout_off_until = Some(std::time::Instant::now() + Duration::from_secs(10));
        state.queue_redraw(o);
    } else {
        let o = o.clone();
        let _ = state.loop_handle.insert_source(Timer::from_duration(Duration::from_millis(100)), move |_, _, state| {
            state.queue_redraw(&o);
            TimeoutAction::Drop
        });
    }
}

fn configure_device(d: &mut InputDevice, cfg: &Input) {
    if d.config_tap_finger_count() > 0 {
        let _ = d.config_tap_set_enabled(cfg.touchpad.tap);
        let _ = d.config_dwt_set_enabled(cfg.touchpad.disable_while_typing);
        let _ = d.config_scroll_set_natural_scroll_enabled(cfg.touchpad.natural_scroll);
    } else if d.has_capability(DeviceCapability::Pointer) {
        if cfg.mouse.flat_accel {
            let _ = d.config_accel_set_profile(AccelProfile::Flat);
        }
        let _ = d.config_accel_set_speed(cfg.mouse.accel_speed.clamp(-1.0, 1.0));
    }
}

/// The configured mode if the display has it, else its preferred one.
fn pick_mode(modes: &[smithay::reexports::drm::control::Mode], cfg: &OutputConfig) -> Option<smithay::reexports::drm::control::Mode> {
    if let Some((w, h, rate)) = cfg.mode {
        let fits = modes.iter().filter(|m| {
            let (mw, mh) = m.size();
            mw as i32 == w && mh as i32 == h
        });
        let best = match rate {
            Some(r) => fits.min_by_key(|m| ((m.vrefresh() as f64 - r).abs() * 1000.0) as i64),
            None => fits.max_by_key(|m| m.vrefresh()),
        };
        if let Some(m) = best {
            return Some(*m);
        }
        warn!(?cfg.mode, "mode not offered by the display");
    }
    modes
        .iter()
        .find(|m| m.mode_type().contains(ModeTypeFlags::PREFERRED))
        .or_else(|| modes.first())
        .copied()
}

/// A scale from pixel density: 1, 1.5 or 2.
fn guess_scale(px_w: i32, mm_w: u32) -> f64 {
    if mm_w == 0 {
        return 1.0;
    }
    let dpi = px_w as f64 / (mm_w as f64 / 25.4);
    if dpi >= 200.0 {
        2.0
    } else if dpi >= 150.0 {
        1.5
    } else {
        1.0
    }
}

/// Manufacturer and model name from the display's EDID.
fn edid_names(drm: &DrmDevice, conn: connector::Handle) -> Option<(String, String)> {
    let props = drm.get_properties(conn).ok()?;
    let (handles, values) = props.as_props_and_values();
    let blob = handles.iter().zip(values).find_map(|(h, v)| {
        let info = drm.get_property(*h).ok()?;
        (info.name().to_str() == Ok("EDID")).then_some(*v)
    })?;
    let edid = drm.get_property_blob(blob).ok()?;
    if edid.len() < 128 {
        return None;
    }
    let id = u16::from_be_bytes([edid[8], edid[9]]);
    let letter = |s: u16| (b'A' - 1 + (s & 0x1f) as u8) as char;
    let make: String = [letter(id >> 10), letter(id >> 5), letter(id)].iter().collect();
    let model = (0..4).find_map(|i| {
        let d = &edid[54 + i * 18..72 + i * 18];
        (d[0] == 0 && d[1] == 0 && d[3] == 0xfc).then(|| {
            String::from_utf8_lossy(&d[5..18]).trim_end_matches(['\n', ' ', '\0']).to_owned()
        })
    });
    Some((make, model.unwrap_or_default()))
}

fn surface_feedback(
    primary_gpu: DrmNode,
    render_node: Option<DrmNode>,
    scanout_node: DrmNode,
    gpus: &mut GpuManager<GbmGlesBackend<GlesRenderer, DrmDeviceFd>>,
    surface: &DrmSurface,
) -> Option<Feedback> {
    let primary_formats = gpus.single_renderer(&primary_gpu).ok()?.dmabuf_formats();
    let render_formats = match render_node {
        Some(n) => gpus.single_renderer(&n).ok()?.dmabuf_formats(),
        None => FormatSet::default(),
    };
    let all: FormatSet = primary_formats.iter().chain(render_formats.iter()).copied().collect();
    let planes = surface.planes().clone();
    // Scan-out formats the GPU can also draw from, so there is always a way back.
    let plane_formats: FormatSet = surface
        .plane_info()
        .formats
        .iter()
        .copied()
        .chain(planes.overlay.into_iter().flat_map(|p| p.formats))
        .collect::<FormatSet>()
        .intersection(&all)
        .copied()
        .collect();
    let builder = DmabufFeedbackBuilder::new(primary_gpu.dev_id(), primary_formats);
    let render = match render_node {
        Some(n) => builder.clone().add_preference_tranche(n.dev_id(), None, render_formats.clone()).build().ok()?,
        None => builder.clone().build().ok()?,
    };
    let scanout = builder
        .add_preference_tranche(
            surface.device_fd().dev_id().ok()?,
            Some(zwp_linux_dmabuf_feedback_v1::TrancheFlags::Scanout),
            plane_formats,
        )
        .add_preference_tranche(scanout_node.dev_id(), None, render_formats)
        .build()
        .ok()?;
    Some(Feedback { render, scanout })
}
