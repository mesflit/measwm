//! Keys, pointer and scrolling: bindings first, then the menu, then clients.

use smithay::{
    backend::input::{
        AbsolutePositionEvent, Axis, AxisSource, ButtonState, Event, InputBackend, InputEvent, KeyState,
        KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent, PointerMotionEvent,
    },
    desktop::{layer_map_for_output, WindowSurfaceType},
    input::{
        keyboard::{keysyms, FilterResult, Keysym, ModifiersState},
        pointer::{AxisFrame, ButtonEvent, MotionEvent, RelativeMotionEvent},
    },
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Point, SERIAL_COUNTER},
    wayland::{
        pointer_constraints::{with_pointer_constraint, PointerConstraint},
        shell::wlr_layer::Layer,
    },
};

use crate::{
    config::{Action, Mods},
    state::{output_state, State},
    ui::{bar::BarHit, launcher::MenuHit},
};

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const BTN_MIDDLE: u32 = 0x112;

/// What a key press turned into.
enum KeyAction {
    Bind(Action),
    Vt(i32),
    Menu(MenuKey),
}

enum MenuKey {
    Close,
    Enter { command: bool },
    Move(isize),
    Filter { back: bool },
    Backspace { word: bool },
    Text(String),
}

fn key_matches(bind: &str, sym: Keysym) -> bool {
    let name = smithay::input::keyboard::xkb::keysym_get_name(sym).to_ascii_lowercase();
    let alias = match bind {
        "enter" => "return",
        "esc" => "escape",
        "space" => "space",
        "pageup" | "page-up" => "page_up",
        "pagedown" | "page-down" => "page_down",
        b => b,
    };
    name == alias
}

impl State {
    pub fn process_input<B: InputBackend>(&mut self, event: InputEvent<B>) {
        let seat = self.seat.clone();
        self.idle_notifier_state.notify_activity(&seat);
        match event {
            InputEvent::Keyboard { event } => self.on_key::<B>(event),
            InputEvent::PointerMotion { event } => self.on_motion::<B>(event),
            InputEvent::PointerMotionAbsolute { event } => self.on_motion_absolute::<B>(event),
            InputEvent::PointerButton { event } => self.on_button::<B>(event),
            InputEvent::PointerAxis { event } => self.on_axis::<B>(event),
            _ => {}
        }
    }

    // ------------------------------------------------------------------ keys

    fn on_key<B: InputBackend>(&mut self, event: B::KeyboardKeyEvent) {
        let serial = SERIAL_COUNTER.next_serial();
        let time = Event::time_msec(&event);
        let code = event.key_code();
        let key_state = event.state();
        let keyboard = self.keyboard.clone();
        let action = keyboard.input(self, code, key_state, serial, time, |st, mods, handle| {
            let raw = handle.modified_sym();
            let sym = handle.raw_latin_sym_or_raw_current_sym().unwrap_or(raw);
            let pressed = key_state == KeyState::Pressed;

            if !pressed {
                if st.repeat.as_ref().is_some_and(|(c, _)| *c == code.raw()) {
                    st.stop_repeat();
                }
                if st.suppressed_keys.contains(&code.raw()) {
                    // Repeats pushed it more than once: one release ends them all.
                    st.suppressed_keys.retain(|&k| k != code.raw());
                    return FilterResult::Intercept(None);
                }
                let is_super = matches!(raw.raw(), keysyms::KEY_Super_L | keysyms::KEY_Super_R);
                if is_super && std::mem::take(&mut st.super_tap) {
                    return FilterResult::Intercept(Some(KeyAction::Bind(Action::Launcher)));
                }
                return FilterResult::Forward;
            }

            let is_super = matches!(raw.raw(), keysyms::KEY_Super_L | keysyms::KEY_Super_R);
            st.super_tap = is_super && !mods.ctrl && !mods.alt && !mods.shift && !st.lock.is_locked();

            if (keysyms::KEY_XF86Switch_VT_1..=keysyms::KEY_XF86Switch_VT_12).contains(&raw.raw()) {
                st.suppressed_keys.push(code.raw());
                return FilterResult::Intercept(Some(KeyAction::Vt((raw.raw() - keysyms::KEY_XF86Switch_VT_1 + 1) as i32)));
            }
            if st.tray_menu.is_some() && raw.raw() == keysyms::KEY_Escape {
                st.suppressed_keys.push(code.raw());
                st.close_tray_menu();
                return FilterResult::Intercept(None);
            }

            let held = Mods {
                logo: mods.logo,
                shift: mods.shift,
                ctrl: mods.ctrl,
                alt: mods.alt,
            };
            let bind = st
                .config
                .binds
                .iter()
                .find(|b| b.mods == held && key_matches(&b.key, sym))
                .map(|b| b.action.clone());
            // Locked: every key goes to the lock screen, but volume and
            // brightness still work.
            if st.lock.is_locked() {
                if let Some(a @ Action::Media(_)) = bind {
                    st.suppressed_keys.push(code.raw());
                    return FilterResult::Intercept(Some(KeyAction::Bind(a)));
                }
                return FilterResult::Forward;
            }
            if let Some(action) = bind {
                st.suppressed_keys.push(code.raw());
                return FilterResult::Intercept(Some(KeyAction::Bind(action)));
            }

            if st.menu.open {
                st.suppressed_keys.push(code.raw());
                return FilterResult::Intercept(menu_key(raw, mods).map(KeyAction::Menu));
            }
            FilterResult::Forward
        });

        match action.flatten() {
            Some(KeyAction::Bind(a)) => {
                if matches!(&a, Action::Media(m) if m.repeats()) {
                    // The backend's own repeat of a key measwm already repeats.
                    if self.repeat.as_ref().is_some_and(|(c, _)| *c == code.raw()) {
                        return;
                    }
                    self.start_repeat(code.raw(), a.clone());
                }
                self.run(a);
            }
            Some(KeyAction::Vt(n)) => self.backend.change_vt(n),
            Some(KeyAction::Menu(k)) => self.menu_key(k),
            None => {}
        }
    }

    fn menu_key(&mut self, k: MenuKey) {
        match k {
            MenuKey::Close => self.close_menu(),
            MenuKey::Enter { command } => {
                let i = self.menu.selected;
                self.activate_menu_item(i, command);
            }
            MenuKey::Move(d) => {
                self.menu.move_selection(d);
                self.menu_changed();
            }
            MenuKey::Filter { back } => {
                self.menu.cycle_filter(back);
                self.refresh_menu();
            }
            MenuKey::Backspace { word } => {
                if word {
                    let t = self.menu.query.trim_end().len();
                    let cut = self.menu.query[..t].rfind(' ').map(|i| i + 1).unwrap_or(0);
                    self.menu.query.truncate(cut);
                } else {
                    self.menu.query.pop();
                }
                self.refresh_menu();
            }
            MenuKey::Text(s) => {
                self.menu.query.push_str(&s);
                self.refresh_menu();
            }
        }
    }

    // --------------------------------------------------------------- pointer

    /// The surface under `pos`, with its origin in global coordinates.
    pub fn surface_under(&self, pos: Point<f64, Logical>) -> Option<(WlSurface, Point<f64, Logical>)> {
        let o = self.output_at(pos)?;
        let og = self.output_geometry(&o)?;
        if self.lock.is_locked() {
            let s = self.lock_surface_for(&o)?;
            return smithay::desktop::utils::under_from_surface_tree(&s, pos - og.loc.to_f64(), (0, 0), WindowSurfaceType::ALL)
                .map(|(s, p)| (s, (p + og.loc).to_f64()));
        }
        if self.menu.open && self.layout.active_output() == Some(&o) {
            return None;
        }
        let rel = pos - og.loc.to_f64();
        let map = layer_map_for_output(&o);
        let layer_under = |which: Layer| {
            map.layers_on(which).rev().find_map(|l| {
                let g = map.layer_geometry(l)?;
                let (s, p) = l.surface_under(rel - g.loc.to_f64(), WindowSurfaceType::ALL)?;
                Some((s, (p + g.loc + og.loc).to_f64()))
            })
        };
        let fullscreen = self.layout.monitor_for(&o).and_then(|m| m.ws().fullscreen.clone());
        if let Some(hit) = layer_under(Layer::Overlay) {
            return Some(hit);
        }
        if fullscreen.is_none() {
            if let Some(hit) = layer_under(Layer::Top) {
                return Some(hit);
            }
            if self.over_bar(&o, rel) {
                return None;
            }
        }
        if let Some((w, loc)) = self.space.element_under(pos) {
            if let Some((s, p)) = w.surface_under(pos - loc.to_f64(), WindowSurfaceType::ALL) {
                return Some((s, (p + loc).to_f64()));
            }
            return None;
        }
        layer_under(Layer::Bottom).or_else(|| layer_under(Layer::Background))
    }

    fn over_bar(&self, o: &smithay::output::Output, rel: Point<f64, Logical>) -> bool {
        let st = output_state(o);
        st.bar.as_ref().is_some_and(|b| {
            let (x, y, w, h) = b.rect;
            rel.x >= x && rel.y >= y && rel.x < x + w && rel.y < y + h
        })
    }

    /// Keeps the pointer on some output.
    fn clamp_to_outputs(&self, from: Point<f64, Logical>, to: Point<f64, Logical>) -> Point<f64, Logical> {
        if self.output_at(to).is_some() {
            return to;
        }
        let Some(g) = self.output_at(from).and_then(|o| self.output_geometry(&o)).or_else(|| {
            self.space.outputs().next().and_then(|o| self.output_geometry(o))
        }) else {
            return to;
        };
        let g = g.to_f64();
        (
            to.x.clamp(g.loc.x, g.loc.x + g.size.w - 1.0),
            to.y.clamp(g.loc.y, g.loc.y + g.size.h - 1.0),
        )
            .into()
    }

    fn on_motion<B: InputBackend>(&mut self, event: B::PointerMotionEvent) {
        let serial = SERIAL_COUNTER.next_serial();
        let from = self.pointer.current_location();
        let delta = (event.delta_x(), event.delta_y()).into();
        let under = self.surface_under(from);

        // A locked pointer stays put; a confined one stays in its surface.
        let mut locked = false;
        let mut confine: Option<smithay::utils::Rectangle<f64, Logical>> = None;
        if let Some((surface, origin)) = &under {
            with_pointer_constraint(surface, &self.pointer, |c| match c {
                Some(c) if c.is_active() => match &*c {
                    PointerConstraint::Locked(_) => locked = true,
                    PointerConstraint::Confined(_) => {
                        let size = smithay::wayland::compositor::with_states(surface, |s| {
                            s.data_map
                                .get::<smithay::backend::renderer::utils::RendererSurfaceStateUserData>()
                                .and_then(|d| d.lock().unwrap().surface_size())
                        });
                        if let Some(size) = size {
                            confine = Some(smithay::utils::Rectangle::new(*origin, size.to_f64()));
                        }
                    }
                },
                _ => {}
            });
        }

        let pointer = self.pointer.clone();
        pointer.relative_motion(
            self,
            under.clone(),
            &RelativeMotionEvent {
                delta,
                delta_unaccel: (event.delta_x_unaccel(), event.delta_y_unaccel()).into(),
                utime: event.time(),
            },
        );
        if locked {
            pointer.frame(self);
            return;
        }
        let mut to = self.clamp_to_outputs(from, from + delta);
        if let Some(r) = confine {
            to.x = to.x.clamp(r.loc.x, r.loc.x + r.size.w - 1.0);
            to.y = to.y.clamp(r.loc.y, r.loc.y + r.size.h - 1.0);
        }
        self.pointer_moved(to, serial, event.time_msec());
    }

    fn on_motion_absolute<B: InputBackend>(&mut self, event: B::PointerMotionAbsoluteEvent) {
        let serial = SERIAL_COUNTER.next_serial();
        let Some(o) = self.space.outputs().next().cloned() else { return };
        let Some(g) = self.output_geometry(&o) else { return };
        let pos = event.position_transformed(g.size) + g.loc.to_f64();
        self.pointer_moved(pos, serial, event.time_msec());
    }

    fn pointer_moved(&mut self, to: Point<f64, Logical>, serial: smithay::utils::Serial, time: u32) {
        self.tray_menu_hover(to);
        // Dragging a floating window.
        if let Some((w, start, loc)) = self.grab_float.clone() {
            let d = to - start;
            let new = loc + Point::from((d.x.round() as i32, d.y.round() as i32));
            if let Some(o) = self.output_for_window(&w) {
                let og = self.output_geometry(&o).unwrap_or_default();
                let area = self.work_area(&o).1;
                if let Some(m) = self.layout.monitor_for_mut(&o) {
                    m.ws_mut().move_floating(&w, new.x - og.loc.x - area.x, new.y - og.loc.y - area.y);
                }
                self.relayout();
            }
        }

        // The output under the pointer becomes the active one.
        if let Some(o) = self.output_at(to) {
            if self.layout.active_output() != Some(&o) && !self.menu.open {
                self.layout.focus_output(&o);
                self.update_focus();
                self.queue_redraw_all();
            }
        }

        let under = self.surface_under(to);
        // Over measwm's own UI, or nothing: measwm's arrow.
        if under.is_none() && !matches!(self.cursor_status, smithay::input::pointer::CursorImageStatus::Named(_)) {
            self.cursor_status = smithay::input::pointer::CursorImageStatus::default_named();
        }
        if self.config.input.focus_follows_mouse && self.grab_float.is_none() && !self.menu.open && !self.lock.is_locked() {
            if let Some((s, _)) = &under {
                if let Some(w) = self.window_for_surface(s) {
                    if self.layout.focused() != Some(&w) && self.layout.monitor().is_some_and(|m| m.ws().contains(&w)) {
                        if let Some(m) = self.layout.monitor_mut() {
                            m.ws_mut().focus_window(&w);
                        }
                        self.update_focus();
                        self.queue_redraw_all();
                    }
                }
            }
        }

        let pointer = self.pointer.clone();
        self.pointer_at = to;
        pointer.motion(self, under.clone(), &MotionEvent { location: to, serial, time });
        pointer.frame(self);

        // Activate a constraint the client asked for once the pointer is over it.
        if let Some((surface, _)) = under {
            with_pointer_constraint(&surface, &pointer, |c| {
                if let Some(c) = c {
                    if !c.is_active() {
                        c.activate();
                    }
                }
            });
        }
        self.queue_redraw_pointer_output();
    }

    /// Re-evaluates what is under a pointer that did not move: the menu
    /// opened, a window went away.
    pub fn refresh_pointer_focus(&mut self) {
        let serial = SERIAL_COUNTER.next_serial();
        let at = self.pointer.current_location();
        let time = self.start.elapsed().as_millis() as u32;
        let under = self.surface_under(at);
        if under.is_none() {
            self.cursor_status = smithay::input::pointer::CursorImageStatus::default_named();
        }
        let pointer = self.pointer.clone();
        self.pointer_at = at;
        pointer.motion(self, under, &MotionEvent { location: at, serial, time });
        pointer.frame(self);
    }

    fn on_button<B: InputBackend>(&mut self, event: B::PointerButtonEvent) {
        let serial = SERIAL_COUNTER.next_serial();
        let button = event.button_code();
        let state = event.state();
        let pos = self.pointer.current_location();

        if state == ButtonState::Released && self.grab_float.is_some() && button == BTN_LEFT {
            self.grab_float = None;
            return;
        }

        // An open tray menu takes the click, or closes.
        if state == ButtonState::Pressed && self.tray_menu.is_some() {
            if let Some(entry) = self.tray_menu_hit(pos) {
                if let Some(i) = entry {
                    self.tray_menu_pick(i);
                }
                return;
            }
            self.close_tray_menu();
        }

        // Right and middle clicks on tray icons.
        if state == ButtonState::Pressed && (button == BTN_RIGHT || button == BTN_MIDDLE) && !self.lock.is_locked() {
            if let Some(o) = self.output_at(pos) {
                let rel = pos - self.output_geometry(&o).unwrap_or_default().loc.to_f64();
                if self.over_bar(&o, rel) {
                    self.bar_click_at(&o, rel, if button == BTN_RIGHT { 3 } else { 2 });
                    return;
                }
            }
        }

        if state == ButtonState::Pressed && button == BTN_LEFT && !self.lock.is_locked() {
            if let Some(o) = self.output_at(pos) {
                let rel = pos - self.output_geometry(&o).unwrap_or_default().loc.to_f64();
                // The menu takes every click on its output.
                if self.menu.open && self.layout.active_output() == Some(&o) {
                    let hit = output_state(&o)
                        .launcher_hits
                        .iter()
                        .find(|(r, _)| r.contains(rel.x, rel.y))
                        .map(|(_, h)| *h);
                    match hit {
                        Some(MenuHit::Item(i)) => self.activate_menu_item(i, false),
                        Some(MenuHit::Filter(f)) => {
                            self.menu.filter = f;
                            self.refresh_menu();
                        }
                        None if self.over_bar(&o, rel) => self.bar_click_at(&o, rel, 1),
                        None => self.close_menu(),
                    }
                    return;
                }
                let top_layer = layer_map_for_output(&o).layer_under(Layer::Top, rel).is_some()
                    || layer_map_for_output(&o).layer_under(Layer::Overlay, rel).is_some();
                if !top_layer && self.over_bar(&o, rel) {
                    self.bar_click_at(&o, rel, 1);
                    return;
                }
            }

            // Super + drag moves floating windows.
            let logo = self.keyboard.modifier_state().logo;
            if let Some((w, _)) = self.space.element_under(pos).map(|(w, l)| (w.clone(), l)) {
                if logo && self.layout.monitor().is_some_and(|m| m.ws().is_floating(&w)) {
                    if let Some(loc) = self.space.element_location(&w) {
                        self.grab_float = Some((w, pos, loc));
                        return;
                    }
                }
                if self.layout.focused() != Some(&w) {
                    self.layout.activate(&w);
                    self.relayout();
                }
            } else if let Some((s, _)) = self.surface_under(pos) {
                // Layers that take the keyboard on demand get it on click.
                if let Some(o) = self.output_at(pos) {
                    let l = layer_map_for_output(&o).layer_for_surface(&s, WindowSurfaceType::ALL).cloned();
                    if let Some(l) = l {
                        if l.can_receive_keyboard_focus() {
                            self.focus_layer(&l);
                        }
                    }
                }
            }
        }

        let pointer = self.pointer.clone();
        pointer.button(
            self,
            &ButtonEvent {
                button,
                state: state.try_into().unwrap_or(smithay::backend::input::ButtonState::Released),
                serial,
                time: event.time_msec(),
            },
        );
        pointer.frame(self);
    }

    fn bar_click_at(&mut self, o: &smithay::output::Output, rel: Point<f64, Logical>, button: u8) {
        let hit = {
            let st = output_state(o);
            let Some(b) = &st.bar else { return };
            let x = (rel.x - b.rect.0) as f32;
            st.bar_hits
                .iter()
                .find(|(a, z, _)| x >= *a && x < *z)
                .map(|(a, z, h)| (*h, b.rect.0 as f32 + (a + z) / 2.0))
        };
        self.layout.focus_output(o);
        match hit {
            Some((BarHit::Tray(i), centre)) => self.tray_click(i, button, o, centre),
            Some((h, _)) if button == 1 => self.bar_click(h),
            _ => {}
        }
    }

    /// Over the open tray menu: Some(row under the pointer, if any).
    fn tray_menu_hit(&self, pos: Point<f64, Logical>) -> Option<Option<usize>> {
        let m = self.tray_menu.as_ref()?;
        let og = self.output_geometry(&m.output)?;
        let rel = pos - og.loc.to_f64();
        let st = output_state(&m.output);
        let l = st.tray_menu.as_ref()?;
        let (x, y, w, h) = l.rect;
        if !(rel.x >= x && rel.y >= y && rel.x < x + w && rel.y < y + h) {
            return None;
        }
        Some(st.tray_menu_rows.iter().find(|(r, _)| r.contains(rel.x, rel.y)).map(|(_, i)| *i))
    }

    fn tray_menu_hover(&mut self, pos: Point<f64, Logical>) {
        if self.tray_menu.is_none() {
            return;
        }
        let hover = self.tray_menu_hit(pos).flatten();
        if let Some(m) = &mut self.tray_menu {
            if m.hover != hover {
                m.hover = hover;
                self.ui_gen += 1;
                let o = m.output.clone();
                self.queue_redraw(&o);
            }
        }
    }

    fn on_axis<B: InputBackend>(&mut self, event: B::PointerAxisEvent) {
        let source = event.source();
        let amount = |axis| {
            event
                .amount(axis)
                .unwrap_or_else(|| event.amount_v120(axis).unwrap_or(0.0) * 15.0 / 120.0)
        };
        let (h, v) = (amount(Axis::Horizontal), amount(Axis::Vertical));
        let pos = self.pointer.current_location();

        // Scrolling the menu, or the bar's workspaces.
        if let Some(o) = self.output_at(pos).filter(|_| !self.lock.is_locked()) {
            let rel = pos - self.output_geometry(&o).unwrap_or_default().loc.to_f64();
            let menu_here = self.menu.open && self.layout.active_output() == Some(&o);
            if menu_here || self.over_bar(&o, rel) {
                let steps = event.amount_v120(Axis::Vertical).map(|d| d / 120.0).unwrap_or(v / 15.0);
                self.scroll_acc += steps;
                let n = self.scroll_acc.trunc();
                if n != 0.0 {
                    self.scroll_acc -= n;
                    if menu_here {
                        self.menu.move_selection(n as isize);
                        self.menu_changed();
                    } else {
                        self.layout.focus_output(&o);
                        for _ in 0..(n.abs() as usize) {
                            self.run(if n > 0.0 { Action::WorkspaceDown } else { Action::WorkspaceUp });
                        }
                    }
                }
                return;
            }
        }

        let mut frame = AxisFrame::new(event.time_msec()).source(source);
        if h != 0.0 {
            frame = frame.relative_direction(Axis::Horizontal, event.relative_direction(Axis::Horizontal)).value(Axis::Horizontal, h);
            if let Some(d) = event.amount_v120(Axis::Horizontal) {
                frame = frame.v120(Axis::Horizontal, d as i32);
            }
        }
        if v != 0.0 {
            frame = frame.relative_direction(Axis::Vertical, event.relative_direction(Axis::Vertical)).value(Axis::Vertical, v);
            if let Some(d) = event.amount_v120(Axis::Vertical) {
                frame = frame.v120(Axis::Vertical, d as i32);
            }
        }
        if source == AxisSource::Finger {
            if event.amount(Axis::Horizontal) == Some(0.0) {
                frame = frame.stop(Axis::Horizontal);
            }
            if event.amount(Axis::Vertical) == Some(0.0) {
                frame = frame.stop(Axis::Vertical);
            }
        }
        let pointer = self.pointer.clone();
        pointer.axis(self, frame);
        pointer.frame(self);
    }
}

fn menu_key(sym: Keysym, mods: &ModifiersState) -> Option<MenuKey> {
    Some(match sym.raw() {
        keysyms::KEY_Escape => MenuKey::Close,
        keysyms::KEY_Return | keysyms::KEY_KP_Enter => MenuKey::Enter { command: mods.shift },
        keysyms::KEY_Up => MenuKey::Move(-1),
        keysyms::KEY_Down => MenuKey::Move(1),
        keysyms::KEY_Page_Up => MenuKey::Move(-5),
        keysyms::KEY_Page_Down => MenuKey::Move(5),
        keysyms::KEY_Tab => MenuKey::Filter { back: mods.shift },
        keysyms::KEY_ISO_Left_Tab => MenuKey::Filter { back: true },
        keysyms::KEY_BackSpace => MenuKey::Backspace { word: mods.ctrl },
        _ => {
            if mods.ctrl || mods.logo {
                return None;
            }
            let c = sym.key_char()?;
            if c.is_control() {
                return None;
            }
            MenuKey::Text(c.to_string())
        }
    })
}
