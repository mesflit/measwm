//! Where frames go: a window on another desktop (winit) or the displays
//! themselves (udev: DRM/KMS with libinput, on AMD, Intel and NVIDIA alike).

pub mod udev;
pub mod winit;

use smithay::{
    backend::allocator::dmabuf::Dmabuf, output::Output, reexports::wayland_server::protocol::wl_surface::WlSurface,
};

use crate::{config::Input, state::State};

pub enum Backend {
    /// Between frames this never shows: it stands in while a backend draws.
    None,
    Winit(Box<winit::Winit>),
    Udev(Box<udev::Udev>),
}

impl Backend {
    pub fn seat_name(&self) -> String {
        match self {
            Backend::Udev(u) => u.seat_name(),
            _ => "seat0".into(),
        }
    }

    /// True when measwm runs the whole session, not inside another desktop.
    pub fn is_session(&self) -> bool {
        matches!(self, Backend::Udev(_))
    }

    pub fn apply_input_config(&mut self, cfg: &Input) {
        if let Backend::Udev(u) = self {
            u.apply_input_config(cfg);
        }
    }

    pub fn change_vt(&mut self, vt: i32) {
        if let Backend::Udev(u) = self {
            u.change_vt(vt);
        }
    }

    pub fn early_import(&mut self, surface: &WlSurface) {
        if let Backend::Udev(u) = self {
            u.early_import(surface);
        }
    }

    pub fn import_dmabuf(&mut self, dmabuf: &Dmabuf) -> bool {
        match self {
            Backend::Udev(u) => u.import_dmabuf(dmabuf),
            Backend::Winit(w) => w.import_dmabuf(dmabuf),
            Backend::None => false,
        }
    }
}

/// Applies the outputs' configuration to the displays that are on.
pub fn apply_output_config(state: &mut State) {
    let mut backend = std::mem::replace(&mut state.backend, Backend::None);
    match &mut backend {
        Backend::Udev(u) => u.apply_output_config(state),
        Backend::Winit(w) => w.apply_output_config(state),
        Backend::None => {}
    }
    state.backend = backend;
}

/// Draws `o` with whichever backend runs.
pub fn render(state: &mut State, o: &Output) {
    let mut backend = std::mem::replace(&mut state.backend, Backend::None);
    match &mut backend {
        Backend::Winit(w) => w.render(state, o),
        Backend::Udev(u) => u.render(state, o),
        Backend::None => state.frame_failed(o),
    }
    state.backend = backend;
}

/// Draws the blurred desktop behind the menu on `o`.
pub fn backdrop(state: &mut State, o: &Output) {
    let mut backend = std::mem::replace(&mut state.backend, Backend::None);
    match &mut backend {
        Backend::Winit(w) => w.backdrop(state, o),
        Backend::Udev(u) => u.backdrop(state, o),
        Backend::None => {}
    }
    state.backend = backend;
}

/// Copies `o` for the screen copies that wait for it.
pub fn capture(state: &mut State, o: &Output) {
    let mut backend = std::mem::replace(&mut state.backend, Backend::None);
    match &mut backend {
        Backend::Winit(w) => w.capture(state, o),
        Backend::Udev(u) => u.capture(state, o),
        Backend::None => {}
    }
    state.backend = backend;
}
