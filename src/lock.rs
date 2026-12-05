//! Locking and idling: lock screens (ext-session-lock, used by swaylock,
//! hyprlock, gtklock), idle notifications for swayidle and hypridle, and
//! idle inhibition for videos. Also starts a polkit agent, so apps can ask
//! for an administrator password.

use smithay::{
    delegate_idle_inhibit, delegate_idle_notify, delegate_session_lock,
    output::Output,
    reexports::{
        wayland_protocols::ext::session_lock::v1::server::ext_session_lock_v1::ExtSessionLockV1,
        wayland_server::{protocol::wl_output::WlOutput, protocol::wl_surface::WlSurface, Resource},
    },
    utils::Size,
    wayland::{
        idle_inhibit::IdleInhibitHandler,
        idle_notify::{IdleNotifierHandler, IdleNotifierState},
        session_lock::{LockSurface, SessionLockHandler, SessionLockManagerState, SessionLocker},
    },
};
use tracing::{info, warn};

use crate::{apps, state::State};

/// Where the session is in locking.
#[derive(Default)]
pub enum Lock {
    #[default]
    Unlocked,
    /// The locker asked; outputs are blanked before it is told so.
    Pending(SessionLocker),
    /// The lock the locker holds: only it can unlock.
    Locked(ExtSessionLockV1),
}

impl Lock {
    pub fn is_locked(&self) -> bool {
        !matches!(self, Lock::Unlocked)
    }
}

impl State {
    pub fn lock_surface_for(&self, o: &Output) -> Option<WlSurface> {
        self.lock_surfaces
            .iter()
            .find(|(out, _)| out == o)
            .map(|(_, s)| s.wl_surface().clone())
    }

    /// After a blank frame: the locker learns that the session is locked.
    pub fn confirm_lock(&mut self) {
        if let Lock::Pending(_) = &self.lock {
            if let Lock::Pending(locker) = std::mem::replace(&mut self.lock, Lock::Unlocked) {
                self.lock = Lock::Locked(locker.ext_session_lock().clone());
                locker.lock();
                info!("session locked");
            }
        }
    }

    fn configure_lock_surface(&self, s: &LockSurface, o: &Output) {
        let size = self.output_geometry(o).map(|g| g.size).unwrap_or_else(|| Size::from((1280, 720)));
        s.with_pending_state(|st| st.size = Some((size.w as u32, size.h as u32).into()));
        s.send_configure();
    }

    /// Outputs that change size give the lock surface on them the new size.
    pub fn reconfigure_lock_surfaces(&self) {
        for (o, s) in &self.lock_surfaces {
            self.configure_lock_surface(s, o);
        }
    }

    pub fn update_idle_inhibit(&mut self) {
        self.inhibitors.retain(|s| s.is_alive());
        let inhibited = !self.inhibitors.is_empty();
        self.idle_notifier_state.set_is_inhibited(inhibited);
    }

    /// mako shows notifications, in the theme's colours, unless the
    /// configuration starts something else that does.
    pub fn start_notifications(&self) {
        let own = ["mako", "swaync", "dunst", "fnott"];
        if self.config.spawn_at_startup.iter().flatten().any(|a| own.iter().any(|o| a.contains(o))) || !apps::in_path("mako") {
            return;
        }
        let hex = |c: crate::config::Rgba, a: f32| {
            let u = c.to_u32();
            format!("#{:06x}{:02x}", (u >> 8) & 0xffffff, (a * 255.0).round() as u8)
        };
        let t = &self.theme;
        let radius = if t.horizon() { "14" } else { "0" };
        let argv: Vec<String> = [
            "mako",
            "--font",
            "Inter 10.5",
            "--background-color",
            &hex(crate::config::Rgba::hex(0x120f40), 0.95),
            "--text-color",
            &hex(t.fg, 1.0),
            "--border-color",
            &hex(t.border_active, 1.0),
            "--border-size",
            "1",
            "--border-radius",
            radius,
            "--padding",
            "12,16",
            "--margin",
            "16",
            "--width",
            "360",
            "--icon-path",
            "/usr/share/icons/Adwaita",
            "--max-icon-size",
            "40",
            "--default-timeout",
            "7000",
            "--anchor",
            "top-right",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        self.spawn(&argv, None);
    }

    /// A polkit agent, unless the configuration starts one.
    pub fn start_polkit_agent(&self) {
        if self.config.spawn_at_startup.iter().flatten().any(|a| a.contains("polkit")) {
            return;
        }
        const AGENTS: [&str; 6] = [
            "/usr/libexec/hyprpolkitagent",
            "/usr/lib/hyprpolkitagent/hyprpolkitagent",
            "/usr/libexec/polkit-mate-authentication-agent-1",
            "/usr/lib/x86_64-linux-gnu/polkit-mate/polkit-mate-authentication-agent-1",
            "/usr/libexec/polkit-gnome-authentication-agent-1",
            "/usr/lib/policykit-1-gnome/polkit-gnome-authentication-agent-1",
        ];
        let found = AGENTS
            .iter()
            .find(|p| std::path::Path::new(p).exists())
            .map(|p| p.to_string())
            .or_else(|| ["lxqt-policykit-agent", "polkit-kde-authentication-agent-1"].into_iter().find(|p| apps::in_path(p)).map(String::from));
        match found {
            Some(agent) => self.spawn(&[agent], None),
            None => warn!("no polkit agent found: apps cannot ask for an administrator password"),
        }
    }
}

impl SessionLockHandler for State {
    fn lock_state(&mut self) -> &mut SessionLockManagerState {
        &mut self.lock_state
    }

    fn lock(&mut self, confirmation: SessionLocker) {
        match &self.lock {
            Lock::Unlocked => {}
            // The locker crashed: the session stays locked, and a new
            // locker may take over (run it again from a text console).
            Lock::Locked(old) if !old.is_alive() => {
                warn!("the lock screen went away; a new one takes over");
                self.lock_surfaces.clear();
                self.lock = Lock::Locked(confirmation.ext_session_lock().clone());
                confirmation.lock();
                self.queue_redraw_all();
                return;
            }
            // Dropping it tells the second locker no.
            _ => return,
        }
        if self.menu.open {
            self.menu.close();
        }
        self.lock = Lock::Pending(confirmation);
        self.update_focus();
        self.refresh_pointer_focus();
        if self.space.outputs().next().is_none() {
            self.confirm_lock();
        }
        self.queue_redraw_all();
    }

    fn unlock(&mut self) {
        info!("session unlocked");
        self.lock = Lock::Unlocked;
        self.lock_surfaces.clear();
        self.update_focus();
        self.refresh_pointer_focus();
        self.queue_redraw_all();
    }

    fn new_surface(&mut self, surface: LockSurface, output: WlOutput) {
        let Some(o) = Output::from_resource(&output) else { return };
        self.configure_lock_surface(&surface, &o);
        self.lock_surfaces.retain(|(out, _)| out != &o);
        self.lock_surfaces.push((o.clone(), surface));
        self.update_focus();
        self.queue_redraw(&o);
    }
}

delegate_session_lock!(State);

impl IdleNotifierHandler for State {
    fn idle_notifier_state(&mut self) -> &mut IdleNotifierState<Self> {
        &mut self.idle_notifier_state
    }
}

delegate_idle_notify!(State);

impl IdleInhibitHandler for State {
    fn inhibit(&mut self, surface: WlSurface) {
        self.inhibitors.push(surface);
        self.update_idle_inhibit();
    }

    fn uninhibit(&mut self, surface: WlSurface) {
        self.inhibitors.retain(|s| s != &surface);
        self.update_idle_inhibit();
    }
}

delegate_idle_inhibit!(State);
