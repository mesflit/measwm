//! measwm in a window, for trying it out inside another Wayland or X11 desktop.

use std::time::Duration;

use smithay::{
    backend::{
        allocator::dmabuf::Dmabuf,
        egl::EGLDevice,
        renderer::{damage::OutputDamageTracker, gles::{GlesRenderer, GlesTexture}, ImportDma, ImportMemWl},
        winit::{self, WinitEvent, WinitEventLoop, WinitGraphicsBackend},
    },
    output::{Mode, Output, PhysicalProperties, Scale, Subpixel},
    reexports::{
        calloop::{
            timer::{TimeoutAction, Timer},
            LoopHandle,
        },
        wayland_protocols::wp::presentation_time::server::wp_presentation_feedback,
    },
    utils::Transform,
    wayland::{
        dmabuf::{DmabufFeedbackBuilder, DmabufGlobal},
        presentation::Refresh,
    },
};
use tracing::{error, info, warn};

use crate::{
    render,
    state::{frame_duration, State},
};

pub const OUTPUT_NAME: &str = "winit";

pub struct Winit {
    backend: WinitGraphicsBackend<GlesRenderer>,
    damage: OutputDamageTracker,
    output: Output,
    _dmabuf_global: Option<DmabufGlobal>,
}

impl Winit {
    pub fn new() -> Result<(Self, WinitEventLoop), String> {
        let (backend, events) = winit::init::<GlesRenderer>().map_err(|e| format!("could not open a window: {e}"))?;
        let mode = Mode {
            size: backend.window_size(),
            refresh: 60_000,
        };
        let output = Output::new(
            OUTPUT_NAME.into(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "measwm".into(),
                model: "window".into(),
            },
        );
        // GL draws upside down into a window's surface.
        output.change_current_state(Some(mode), Some(Transform::Flipped180), None, Some((0, 0).into()));
        output.set_preferred(mode);
        let damage = OutputDamageTracker::from_output(&output);
        Ok((
            Self {
                backend,
                damage,
                output,
                _dmabuf_global: None,
            },
            events,
        ))
    }

    /// Joins the state: the output, buffer formats and the event source.
    pub fn start(state: &mut State, events: WinitEventLoop, handle: &LoopHandle<'static, State>) {
        let crate::backend::Backend::Winit(w) = &mut state.backend else { return };
        let output = w.output.clone();
        let shm = w.backend.renderer().shm_formats();
        let formats = w.backend.renderer().dmabuf_formats();
        let node = EGLDevice::device_for_display(w.backend.renderer().egl_context().display())
            .ok()
            .and_then(|d| d.try_get_render_node().ok().flatten());
        let scale = state.config.output(OUTPUT_NAME).and_then(|o| o.scale).unwrap_or(1.0);
        output.change_current_state(None, None, Some(Scale::Fractional(scale)), None);
        let global = match node.and_then(|n| DmabufFeedbackBuilder::new(n.dev_id(), formats.clone()).build().ok()) {
            Some(feedback) => state
                .dmabuf_state
                .create_global_with_default_feedback::<State>(&state.display_handle, &feedback),
            None => state.dmabuf_state.create_global::<State>(&state.display_handle, formats),
        };
        if let crate::backend::Backend::Winit(w) = &mut state.backend {
            w._dmabuf_global = Some(global);
        }
        state.shm_state.update_formats(shm);
        output.create_global::<State>(&state.display_handle);
        state.add_output(&output);

        handle
            .insert_source(events, move |event, _, state| match event {
                WinitEvent::Resized { size, .. } => {
                    let mode = Mode { size, refresh: 60_000 };
                    output.change_current_state(Some(mode), None, None, None);
                    output.set_preferred(mode);
                    state.relayout();
                    state.reconfigure_lock_surfaces();
                    state.reset_redraw_all();
                }
                WinitEvent::Input(event) => state.process_input(event),
                WinitEvent::Redraw => state.queue_redraw(&output),
                WinitEvent::CloseRequested => state.loop_signal.stop(),
                WinitEvent::Focus(_) => {}
            })
            .expect("winit events join the loop");
        info!("running in a window");
    }

    pub fn import_dmabuf(&mut self, dmabuf: &Dmabuf) -> bool {
        self.backend.renderer().import_dmabuf(dmabuf, None).is_ok()
    }

    pub fn apply_output_config(&mut self, state: &mut State) {
        let scale = state.config.output(OUTPUT_NAME).and_then(|o| o.scale).unwrap_or(1.0);
        if self.output.current_scale().fractional_scale() != scale {
            self.output.change_current_state(None, None, Some(Scale::Fractional(scale)), None);
            smithay::desktop::layer_map_for_output(&self.output).arrange();
        }
    }

    pub fn backdrop(&mut self, state: &mut State, o: &Output) {
        crate::screencopy::backdrop::<_, GlesTexture>(state, self.backend.renderer(), o);
    }

    pub fn capture(&mut self, state: &mut State, o: &Output) {
        crate::screencopy::fulfil::<_, GlesTexture>(state, self.backend.renderer(), o);
    }

    pub fn render(&mut self, state: &mut State, o: &smithay::output::Output) {
        let age = self.backend.buffer_age().unwrap_or(0);
        let result = match self.backend.bind() {
            Ok((renderer, mut fb)) => {
                let (elements, clear) = render::output_elements(state, renderer, o);
                self.damage
                    .render_output(renderer, &mut fb, age, &elements, clear)
                    .map(|r| (r.damage.cloned(), r.states))
                    .map_err(|e| format!("{e:?}"))
            }
            Err(e) => Err(format!("{e}")),
        };
        // The host desktop draws no cursor over us; ours is in the frame.
        self.backend.window().set_cursor_visible(false);
        match result {
            Ok((damage, states)) => {
                let now = state.clock.now();
                if let Some(damage) = damage {
                    if let Err(e) = self.backend.submit(Some(&damage)) {
                        warn!("could not show the frame: {e}");
                    }
                    let mut fb = state.presentation_feedback(o, &states);
                    fb.presented(
                        now,
                        Refresh::fixed(frame_duration(o)),
                        0,
                        wp_presentation_feedback::Kind::Vsync,
                    );
                    state.post_repaint(o, &states, now.into());
                    state.frame_queued(o);
                    // No vblank events in a window: one refresh later stands in.
                    let o = o.clone();
                    let _ = state.loop_handle.insert_source(Timer::from_duration(frame_duration(&o)), move |_, _, state| {
                        state.vblank(&o);
                        TimeoutAction::Drop
                    });
                } else {
                    state.post_repaint(o, &states, now.into());
                    state.frame_skipped(o);
                }
            }
            Err(e) => {
                error!("rendering: {e}");
                state.frame_failed(o);
            }
        }
        let _ = Duration::ZERO;
    }
}
