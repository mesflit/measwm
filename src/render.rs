//! What goes on screen, front to back, and the bookkeeping after a frame.
//!
//! The bar, the menu and the sky are drawn on the CPU only when what they
//! show changes; every frame just hands the same textures to the GPU, and the
//! damage tracker skips them unless they changed. A fullscreen window is shown
//! alone, so it can go straight to the display without a copy.

use std::time::Duration;

use smithay::{
    backend::renderer::{
        element::{
            memory::MemoryRenderBufferRenderElement,
            solid::SolidColorRenderElement,
            surface::{render_elements_from_surface_tree, WaylandSurfaceRenderElement},
            AsRenderElements, Kind, RenderElementStates,
        },
        ImportAll, ImportMem, Renderer,
    },
    desktop::{
        layer_map_for_output,
        utils::{
            surface_presentation_feedback_flags_from_states, surface_primary_scanout_output,
            update_surface_primary_scanout_output, OutputPresentationFeedback,
        },
    },
    input::pointer::CursorImageStatus,
    output::Output,
    utils::{IsAlive, Logical, Physical, Point, Scale, Size},
    wayland::{
        compositor::with_surface_tree_downward,
        fractional_scale::with_fractional_scale,
        shell::wlr_layer::Layer,
    },
};

use crate::{
    config::Rgba,
    layout::Kind as PlaceKind,
    state::{output_state, title_and_app_id, State, UiLayer},
    status,
    ui::{bar, canvas::Canvas, launcher, osd, sky, traymenu},
};

smithay::backend::renderer::element::render_elements! {
    pub MeasElement<R> where R: ImportAll + ImportMem;
    Surface=WaylandSurfaceRenderElement<R>,
    Memory=MemoryRenderBufferRenderElement<R>,
    Solid=SolidColorRenderElement,
}

impl<R: Renderer> std::fmt::Debug for MeasElement<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Surface(_) => "Surface",
            Self::Memory(_) => "Memory",
            Self::Solid(_) => "Solid",
            Self::_GenericCatcher(_) => "Other",
        })
    }
}

fn phys(p: (f64, f64), scale: f64) -> Point<f64, Physical> {
    // Whole pixels keep the CPU-drawn UI sharp.
    ((p.0 * scale).round(), (p.1 * scale).round()).into()
}

fn ui_element<R>(renderer: &mut R, l: &UiLayer, scale: f64) -> Option<MeasElement<R>>
where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Send + Clone + 'static,
{
    let (x, y, w, h) = l.rect;
    let size: Size<i32, Logical> = ((w.round() as i32).max(1), (h.round() as i32).max(1)).into();
    // The whole texture, stretched over the rect: it may be drawn at any density.
    let src = smithay::utils::Rectangle::from_size((l.px.0 as f64, l.px.1 as f64).into());
    MemoryRenderBufferRenderElement::from_buffer(renderer, phys((x, y), scale), &l.buffer, None, Some(src), Some(size), Kind::Unspecified)
        .ok()
        .map(MeasElement::Memory)
}

impl State {
    /// Redraws the CPU-side pieces of an output whose content changed.
    pub fn update_ui(&self, o: &Output) {
        let Some(geo) = self.output_geometry(o) else { return };
        let (ow, oh) = (geo.size.w as f32, geo.size.h as f32);
        let scale = o.current_scale().fractional_scale();
        let s = scale as f32;
        let t = &self.theme;
        let mut st = output_state(o);
        if st.ui_scale != scale {
            st.ui_scale = scale;
            st.bar_model = None;
            st.sky = None;
            st.line = None;
            st.launcher_gen = u64::MAX;
            st.osd = None;
        }

        // The sky, once per size and theme.
        if t.horizon() {
            let pw = (ow * s).round() as i32;
            let ph = (oh * s).round() as i32;
            let key = ((pw, ph), t.name, t.accent.to_u32());
            if st.sky.as_ref().is_none_or(|(_, k, n, a)| (*k, *n, *a) != key) {
                let c = sky::draw(t, pw, ph);
                st.sky = Some((UiLayer::new(&c, (0.0, 0.0, ow as f64, oh as f64), true), key.0, key.1, key.2));
            }
        } else {
            st.sky = None;
        }

        // The bar, when anything it shows changed.
        let model = self.bar_model(o, ow);
        let bar_y;
        if self.config.bar.enabled {
            if st.bar_model.as_ref() != Some(&model) {
                let img = bar::draw(&model, t, &self.fonts, &self.icons, s);
                let x = ((ow - img.width) / 2.0).round() as f64;
                let y = (oh - t.bar_margin - img.height).round() as f64;
                let rect = (x, y, img.width as f64, img.height as f64);
                match &mut st.bar {
                    Some(l) => l.update(&img.canvas, rect),
                    None => st.bar = Some(UiLayer::new(&img.canvas, rect, false)),
                }
                st.bar_hits = img.hits;
                st.bar_model = Some(model);
            }
            let (_, y, _, h) = st.bar.as_ref().map(|b| b.rect).unwrap_or_default();
            bar_y = y as f32;
            if t.horizon() && st.line.is_none() {
                let mut line = Canvas::new(ow, 1.0, s);
                for x in 0..line.w {
                    let f = x as f32 / line.w as f32;
                    let a = 0.45 * (1.0 - ((f - 0.5).abs() * 2.0).powf(2.5)).max(0.0);
                    for y in 0..line.h {
                        line.blend_px(x, y, Rgba::hex(0xb9b4ff).with_alpha(a).premultiplied(), 1.0);
                    }
                }
                st.line = Some(UiLayer::new(&line, (0.0, (y + h / 2.0).round(), ow as f64, 1.0), false));
            }
        } else {
            st.bar = None;
            bar_y = oh;
        }

        // A tray icon's menu, above the bar.
        match self.tray_menu.as_ref().filter(|m| &m.output == o) {
            Some(m) => {
                if st.tray_menu.is_none() || st.tray_menu_gen != self.ui_gen {
                    let img = traymenu::draw(&m.entries, m.hover, t, &self.fonts, s);
                    let x = (m.x - img.w / 2.0).clamp(8.0, (ow - img.w - 8.0).max(8.0)).round();
                    let top = if self.config.bar.enabled { bar_y - 10.0 } else { oh - 16.0 };
                    let y = (top - img.h).max(8.0).round();
                    let rect = (x as f64, y as f64, img.w as f64, img.h as f64);
                    match &mut st.tray_menu {
                        Some(l) => l.update(&img.canvas, rect),
                        None => st.tray_menu = Some(UiLayer::new(&img.canvas, rect, false)),
                    }
                    st.tray_menu_rows = img
                        .rows
                        .iter()
                        .map(|&(y0, y1, i)| (launcher::HitRect { x, y: y + y0, w: img.w, h: y1 - y0 }, i))
                        .collect();
                    st.tray_menu_gen = self.ui_gen;
                }
            }
            None => {
                st.tray_menu = None;
                st.tray_menu_rows.clear();
            }
        }

        // The level of volume or brightness, above the bar.
        let here = self.layout.active_output() == Some(o);
        match self.osd.as_ref().filter(|_| here) {
            Some((osd, _)) => {
                if st.osd.as_ref().is_none_or(|(_, k)| k != osd) {
                    let c = osd::draw(osd, t, &self.fonts, s);
                    let top = if self.config.bar.enabled { bar_y - 14.0 } else { oh - 48.0 };
                    let rect = (((ow - osd::W) / 2.0).round() as f64, (top - osd::H).round() as f64, osd::W as f64, osd::H as f64);
                    match &mut st.osd {
                        Some((l, k)) => {
                            l.update(&c, rect);
                            *k = *osd;
                        }
                        None => st.osd = Some((UiLayer::new(&c, rect, false), *osd)),
                    }
                }
            }
            None => st.osd = None,
        }

        // The menu, on the output it was opened on.
        if self.menu.open && here {
            if st.launcher_gen != self.ui_gen || st.launcher.is_none() {
                let clock = status::strftime(&self.config.bar.clock);
                let date = status::strftime("%A %-d %B");
                let labels = self.status.labels();
                let history: Vec<u8> = self.cpu_history.iter().copied().collect();
                let (workspace, windows) =
                    self.layout.monitor().map(|m| (m.active, m.ws().window_count())).unwrap_or((0, 0));
                let lm = launcher::LauncherModel {
                    menu: &self.menu,
                    clock: &clock,
                    date: &date,
                    status: &labels,
                    cpu_history: &history,
                    user: &self.user,
                    workspace,
                    windows,
                };
                let img = launcher::draw(&lm, t, &self.fonts, &self.icons, s, ow, oh, bar_y);
                let rect = (img.x as f64, img.y as f64, img.w as f64, img.h as f64);
                match &mut st.launcher {
                    Some(l) => l.update(&img.canvas, rect),
                    None => st.launcher = Some(UiLayer::new(&img.canvas, rect, false)),
                }
                st.launcher_hits = img.hits;
                st.launcher_gen = self.ui_gen;
            }
        } else if st.launcher.is_some() {
            st.launcher = None;
            st.launcher_hits.clear();
        }
    }

    fn bar_model(&self, o: &Output, ow: f32) -> bar::BarModel {
        let m = self.layout.monitor_for(o);
        let counts: Vec<usize> = m.map(|m| m.workspaces.iter().map(|w| w.window_count()).collect()).unwrap_or_default();
        let active = m.map(|m| m.active).unwrap_or(0);
        let shown = bar::visible_workspaces(&counts, active, 5);
        let workspaces = counts.iter().take(shown).enumerate().map(|(i, &n)| (i == active, n)).collect();
        let focused = m.and_then(|m| m.ws().focused());
        let (title, app_id) = focused.map(title_and_app_id).unwrap_or_default();
        let n = counts.get(active).copied().unwrap_or(0);
        let plural = if n == 1 { "window" } else { "windows" };
        let (title, subtitle) = if focused.is_some() {
            let app = if app_id.is_empty() { "App".to_owned() } else { app_name(&self.apps, &app_id) };
            (if title.is_empty() { app.clone() } else { title }, format!("{app} · {n} {plural}"))
        } else {
            ("Desktop".to_owned(), format!("Workspace {} · empty", active + 1))
        };
        bar::BarModel {
            workspaces,
            title,
            subtitle,
            status: self.status.labels(),
            clock: status::strftime(&self.config.bar.clock),
            date: status::strftime(&self.config.bar.date),
            launcher_open: self.menu.open && self.layout.active_output() == Some(o),
            notice: self.notice.as_ref().map(|(n, _)| n.clone()),
            max_width: (ow - 40.0) as i32,
            tray: self.tray_items.iter().map(|i| i.icon.clone()).collect(),
        }
    }
}

/// The name the app's desktop file gives, else `org.gnome.Nautilus` → `Nautilus`.
fn app_name(apps: &[crate::apps::App], id: &str) -> String {
    if let Some(a) = apps.iter().find(|a| a.id.eq_ignore_ascii_case(id)) {
        return a.name.clone();
    }
    let short = id.rsplit('.').next().unwrap_or(id);
    let mut c = short.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

/// Everything on `o`, front to back, and the colour behind it all.
pub fn output_elements<R>(state: &State, renderer: &mut R, o: &Output) -> (Vec<MeasElement<R>>, [f32; 4])
where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Send + Clone + 'static,
{
    state.update_ui(o);
    let Some(geo) = state.output_geometry(o) else { return (Vec::new(), [0.0, 0.0, 0.0, 1.0]) };
    let scale = o.current_scale().fractional_scale();
    let sc = Scale::from(scale);
    let st = output_state(o);
    let mut out: Vec<MeasElement<R>> = Vec::new();

    // Pointer.
    let pointer = state.pointer.current_location();
    if geo.to_f64().contains(pointer) {
        let rel = pointer - geo.loc.to_f64();
        match &state.cursor_status {
            CursorImageStatus::Hidden => {}
            CursorImageStatus::Named(icon) => {
                let img = state.cursors.get(*icon, scale.ceil() as i32);
                let pos = rel - img.hotspot.to_f64();
                if let Ok(e) = MemoryRenderBufferRenderElement::from_buffer(
                    renderer,
                    phys((pos.x, pos.y), scale),
                    &img.buffer,
                    None,
                    None,
                    None,
                    Kind::Cursor,
                ) {
                    out.push(MeasElement::Memory(e));
                }
            }
            CursorImageStatus::Surface(s) => {
                if s.alive() {
                    let hotspot = smithay::wayland::compositor::with_states(s, |st| {
                        st.data_map
                            .get::<smithay::input::pointer::CursorImageSurfaceData>()
                            .map(|a| a.lock().unwrap().hotspot)
                            .unwrap_or_default()
                    });
                    let pos = (rel - hotspot.to_f64()).to_physical(sc).to_i32_round();
                    out.extend(render_elements_from_surface_tree(renderer, s, pos, sc, 1.0, Kind::Cursor));
                }
            }
        }
    }

    // Locked: the lock screen alone, or black until the locker draws.
    if state.lock.is_locked() {
        if let Some(s) = state.lock_surface_for(o) {
            out.extend(render_elements_from_surface_tree(renderer, &s, (0, 0), sc, 1.0, Kind::Unspecified));
        }
        return (out, [0.0, 0.0, 0.0, 1.0]);
    }

    let map = layer_map_for_output(o);
    let layer = |out: &mut Vec<MeasElement<R>>, renderer: &mut R, which: Layer| {
        for l in map.layers_on(which).rev() {
            let Some(g) = map.layer_geometry(l) else { continue };
            out.extend(
                l.render_elements::<WaylandSurfaceRenderElement<R>>(renderer, g.loc.to_physical_precise_round(scale), sc, 1.0)
                    .into_iter()
                    .map(MeasElement::Surface),
            );
        }
    };

    layer(&mut out, renderer, Layer::Overlay);
    if let Some(l) = &st.tray_menu {
        out.extend(ui_element(renderer, l, scale));
    }
    if let Some((l, _)) = &st.osd {
        out.extend(ui_element(renderer, l, scale));
    }

    let monitor = state.layout.monitor_for(o);
    let menu_here = state.menu.open && state.layout.active_output() == Some(o) && !state.hide_menu.get();

    // A fullscreen window alone: no bar, no sky, nothing to composite.
    if let Some(fs) = monitor.and_then(|m| m.ws().fullscreen.as_ref()).filter(|_| !menu_here) {
        if let Some(loc) = state.space.element_location(fs) {
            let loc = (loc - fs.geometry().loc - geo.loc).to_physical_precise_round(scale);
            out.extend(
                fs.render_elements::<WaylandSurfaceRenderElement<R>>(renderer, loc, sc, 1.0)
                    .into_iter()
                    .map(MeasElement::Surface),
            );
        }
        return (out, [0.0, 0.0, 0.0, 1.0]);
    }

    // The menu, the bar it rises from, then the dimmed desktop behind both.
    if menu_here {
        if let Some(l) = &st.launcher {
            out.extend(ui_element(renderer, l, scale));
        }
    }
    if let Some(b) = &st.bar {
        out.extend(ui_element(renderer, b, scale));
    }
    if menu_here {
        out.push(MeasElement::Solid(SolidColorRenderElement::from_buffer(
            &st.dim,
            (0, 0),
            sc,
            1.0,
            Kind::Unspecified,
        )));
        // Opaque: what lies behind it is skipped.
        if let Some(b) = &st.backdrop {
            out.extend(ui_element(renderer, b, scale));
        }
    }
    if let Some(l) = &st.line {
        out.extend(ui_element(renderer, l, scale));
    }

    layer(&mut out, renderer, Layer::Top);

    // The focus border, around the focused window.
    if let Some(w) = monitor.and_then(|m| m.ws().focused()) {
        let is_fs = monitor.is_some_and(|m| m.ws().fullscreen.as_ref() == Some(w));
        let bw = state.config.layout.border_width;
        if !is_fs && bw > 0 {
            if let Some(loc) = state.space.element_location(w) {
                let g = w.geometry();
                let (x, y, ww, hh) = (loc.x - geo.loc.x, loc.y - geo.loc.y, g.size.w, g.size.h);
                let rects = [
                    (x - bw, y - bw, ww + 2 * bw, bw),
                    (x - bw, y + hh, ww + 2 * bw, bw),
                    (x - bw, y, bw, hh),
                    (x + ww, y, bw, hh),
                ];
                for (buf, (rx, ry, rw, rh)) in st.borders.iter().zip(rects) {
                    let p: Point<i32, Logical> = (rx, ry).into();
                    out.push(MeasElement::Solid(SolidColorRenderElement::from_buffer(
                        buf,
                        p.to_physical_precise_round(scale),
                        sc,
                        1.0,
                        Kind::Unspecified,
                    )));
                    let _ = (rw, rh);
                }
            }
        }
    }

    // Windows, with their popups.
    out.extend(
        state
            .space
            .render_elements_for_region::<R, _>(renderer, &geo, sc, 1.0)
            .into_iter()
            .map(MeasElement::Surface),
    );

    layer(&mut out, renderer, Layer::Bottom);
    layer(&mut out, renderer, Layer::Background);

    let has_background = map.layers_on(Layer::Background).next().is_some();
    if !has_background {
        if let Some((l, ..)) = &st.sky {
            out.extend(ui_element(renderer, l, scale));
        }
    }
    (out, state.theme.clear_color())
}

impl State {
    /// Sizes and colours of the solid pieces for this frame.
    pub fn prepare_solids(&self, o: &Output) {
        let Some(geo) = self.output_geometry(o) else { return };
        let mut st = output_state(o);
        let t = &self.theme;
        let dim = if t.horizon() { Rgba::hex(0x000000).with_alpha(0.35) } else { t.panel_bg };
        st.dim.update(geo.size, dim.premultiplied());
        let monitor = self.layout.monitor_for(o);
        let Some(w) = monitor.and_then(|m| m.ws().focused()) else { return };
        let g = w.geometry().size;
        let bw = self.config.layout.border_width;
        let floating = monitor.is_some_and(|m| m.ws().is_floating(w));
        let active = self.layout.active_output() == Some(o);
        let color = if !active {
            t.border_inactive
        } else if floating && !t.horizon() {
            t.accent
        } else {
            t.border_active
        };
        let sizes = [(g.w + 2 * bw, bw), (g.w + 2 * bw, bw), (bw, g.h), (bw, g.h)];
        for (b, s) in st.borders.iter_mut().zip(sizes) {
            b.update(s, color.premultiplied());
        }
        let _ = PlaceKind::Tiled;
    }

    /// After a frame: who was shown where, frame callbacks, and feedback.
    pub fn post_repaint(&self, o: &Output, states: &RenderElementStates, time: Duration) {
        let throttle = Some(Duration::from_secs(1));
        let scale = o.current_scale().fractional_scale();
        for w in self.space.elements() {
            w.with_surfaces(|surface, s| {
                update_surface_primary_scanout_output(
                    surface,
                    o,
                    s,
                    states,
                    smithay::backend::renderer::element::default_primary_scanout_output_compare,
                );
                if surface_primary_scanout_output(surface, s).as_ref() == Some(o) {
                    with_fractional_scale(s, |f| f.set_preferred_scale(scale));
                }
            });
            if self.space.outputs_for_element(w).contains(o) {
                w.send_frame(o, time, throttle, surface_primary_scanout_output);
            }
        }
        let map = layer_map_for_output(o);
        for l in map.layers() {
            l.with_surfaces(|surface, s| {
                update_surface_primary_scanout_output(
                    surface,
                    o,
                    s,
                    states,
                    smithay::backend::renderer::element::default_primary_scanout_output_compare,
                );
                with_fractional_scale(s, |f| f.set_preferred_scale(scale));
            });
            l.send_frame(o, time, throttle, surface_primary_scanout_output);
        }
        if let CursorImageStatus::Surface(s) = &self.cursor_status {
            with_surface_tree_downward(
                s,
                (),
                |_, _, _| smithay::wayland::compositor::TraversalAction::DoChildren(()),
                |surface, st, _| {
                    update_surface_primary_scanout_output(
                        surface,
                        o,
                        st,
                        states,
                        smithay::backend::renderer::element::default_primary_scanout_output_compare,
                    );
                },
                |_, _, _| true,
            );
            smithay::desktop::utils::send_frames_surface_tree(s, o, time, throttle, surface_primary_scanout_output);
        }
        if let Some(s) = self.lock_surface_for(o) {
            with_surface_tree_downward(
                &s,
                (),
                |_, _, _| smithay::wayland::compositor::TraversalAction::DoChildren(()),
                |surface, st, _| {
                    update_surface_primary_scanout_output(
                        surface,
                        o,
                        st,
                        states,
                        smithay::backend::renderer::element::default_primary_scanout_output_compare,
                    );
                    with_fractional_scale(st, |f| f.set_preferred_scale(scale));
                },
                |_, _, _| true,
            );
            smithay::desktop::utils::send_frames_surface_tree(&s, o, time, throttle, surface_primary_scanout_output);
        }
    }

    pub fn presentation_feedback(&self, o: &Output, states: &RenderElementStates) -> OutputPresentationFeedback {
        let mut fb = OutputPresentationFeedback::new(o);
        for w in self.space.elements() {
            if self.space.outputs_for_element(w).contains(o) {
                w.take_presentation_feedback(&mut fb, surface_primary_scanout_output, |s, _| {
                    surface_presentation_feedback_flags_from_states(s, states)
                });
            }
        }
        for l in layer_map_for_output(o).layers() {
            l.take_presentation_feedback(&mut fb, surface_primary_scanout_output, |s, _| {
                surface_presentation_feedback_flags_from_states(s, states)
            });
        }
        fb
    }
}
