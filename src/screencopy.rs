//! wlr-screencopy: grim, wf-recorder and screen sharing portals copy what is
//! on screen. A copy renders the output once more into a texture and reads
//! it back into the client's shared memory; nothing is spent while no one
//! asks. While the session is locked, a copy shows the lock screen.

use std::{sync::Mutex, time::Duration};

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            damage::OutputDamageTracker,
            element::{Element, Kind, RenderElement},
            Bind, ExportMem, ImportAll, ImportMem, Offscreen, Renderer, TextureMapping,
        },
    },
    output::Output,
    reexports::{
        wayland_protocols_wlr::screencopy::v1::server::{
            zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
            zwlr_screencopy_manager_v1::{self, ZwlrScreencopyManagerV1},
        },
        wayland_server::{
            protocol::{wl_buffer::WlBuffer, wl_shm},
            Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
        },
    },
    utils::{Physical, Point, Rectangle, Size, Transform},
    wayland::shm::{with_buffer_contents, with_buffer_contents_mut},
};
use tracing::warn;

use crate::{render, render::MeasElement, state::State};

const VERSION: u32 = 3;

pub fn create_global(dh: &DisplayHandle) {
    dh.create_global::<State, ZwlrScreencopyManagerV1, _>(VERSION, ());
}

pub struct FrameData {
    output: Output,
    /// Physical pixels of the output, before any transform is applied.
    region: Rectangle<i32, Physical>,
    cursor: bool,
    used: Mutex<bool>,
}

/// A copy a client asked for, done after the output's next frame.
pub struct Copy {
    frame: ZwlrScreencopyFrameV1,
    buffer: WlBuffer,
    output: Output,
    region: Rectangle<i32, Physical>,
    cursor: bool,
    damage: bool,
}

impl Copy {
    pub fn is_for(&self, o: &Output) -> bool {
        &self.output == o
    }

    pub fn fail(self) {
        self.frame.failed();
    }
}

fn output_size(o: &Output) -> Option<Size<i32, Physical>> {
    let mode = o.current_mode()?;
    Some(o.current_transform().transform_size(mode.size))
}

impl GlobalDispatch<ZwlrScreencopyManagerV1, ()> for State {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        resource: New<ZwlrScreencopyManagerV1>,
        _: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        data_init.init(resource, ());
    }
}

impl Dispatch<ZwlrScreencopyManagerV1, ()> for State {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &ZwlrScreencopyManagerV1,
        request: zwlr_screencopy_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        use zwlr_screencopy_manager_v1::Request;
        let (frame, cursor, output, logical) = match request {
            Request::CaptureOutput {
                frame,
                overlay_cursor,
                output,
            } => (frame, overlay_cursor != 0, output, None),
            Request::CaptureOutputRegion {
                frame,
                overlay_cursor,
                output,
                x,
                y,
                width,
                height,
            } => (frame, overlay_cursor != 0, output, Some(Rectangle::new((x, y).into(), (width, height).into()))),
            _ => return,
        };
        let o = Output::from_resource(&output);
        let size = o.as_ref().and_then(output_size);
        let (Some(o), Some(size)) = (o, size) else {
            let frame = data_init.init(frame, MaybeFrame(None));
            frame.failed();
            return;
        };
        let full = Rectangle::from_size(size);
        let region = match logical {
            None => full,
            Some(r) => {
                let scale = o.current_scale().fractional_scale();
                let r: Rectangle<i32, Physical> = r.to_f64().to_physical(scale).to_i32_round();
                r.intersection(full).unwrap_or_default()
            }
        };
        if region.is_empty() {
            let frame = data_init.init(frame, MaybeFrame(None));
            frame.failed();
            return;
        }
        let frame = data_init.init(
            frame,
            MaybeFrame(Some(FrameData {
                output: o,
                region,
                cursor,
                used: Mutex::new(false),
            })),
        );
        let (w, h) = (region.size.w as u32, region.size.h as u32);
        frame.buffer(wl_shm::Format::Xrgb8888, w, h, w * 4);
        if frame.version() >= 3 {
            frame.buffer_done();
        }
    }
}

/// Frames for outputs that went away carry no data.
pub struct MaybeFrame(Option<FrameData>);

impl Dispatch<ZwlrScreencopyFrameV1, MaybeFrame> for State {
    fn request(
        state: &mut Self,
        _: &Client,
        frame: &ZwlrScreencopyFrameV1,
        request: zwlr_screencopy_frame_v1::Request,
        data: &MaybeFrame,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        use zwlr_screencopy_frame_v1::{Error, Request};
        let (buffer, damage) = match request {
            Request::Copy { buffer } => (buffer, false),
            Request::CopyWithDamage { buffer } => (buffer, true),
            _ => return,
        };
        let Some(data) = &data.0 else {
            frame.failed();
            return;
        };
        if std::mem::replace(&mut *data.used.lock().unwrap(), true) {
            frame.post_error(Error::AlreadyUsed, "this frame was already copied");
            return;
        }
        let (w, h) = (data.region.size.w, data.region.size.h);
        let fits = with_buffer_contents(&buffer, |_, _, b| {
            b.width == w
                && b.height == h
                && b.stride == w * 4
                && matches!(b.format, wl_shm::Format::Xrgb8888 | wl_shm::Format::Argb8888)
        });
        match fits {
            Ok(true) => {}
            Ok(false) => {
                frame.post_error(Error::InvalidBuffer, "the buffer does not match the frame");
                return;
            }
            Err(_) => {
                // Only shared memory is offered.
                frame.post_error(Error::InvalidBuffer, "only wl_shm buffers can be copied into");
                return;
            }
        }
        state.screencopies.push(Copy {
            frame: frame.clone(),
            buffer,
            output: data.output.clone(),
            region: data.region,
            cursor: data.cursor,
            damage,
        });
        state.queue_redraw(&data.output);
    }
}

/// Renders `o` into a texture and hands the copies waiting for it their pixels.
pub fn fulfil<R, T>(state: &mut State, renderer: &mut R, o: &Output)
where
    R: Renderer + ImportAll + ImportMem + Offscreen<T> + Bind<T> + ExportMem,
    R::TextureId: Send + Clone + 'static,
    MeasElement<R>: RenderElement<R>,
{
    let (copies, rest): (Vec<Copy>, Vec<Copy>) = std::mem::take(&mut state.screencopies)
        .into_iter()
        .filter(|c| c.frame.is_alive())
        .partition(|c| c.is_for(o));
    state.screencopies = rest;
    if copies.is_empty() {
        return;
    }
    let Some(size) = output_size(o) else {
        copies.into_iter().for_each(Copy::fail);
        return;
    };
    let scale = o.current_scale().fractional_scale();
    let (elements, clear) = render::output_elements(state, renderer, o);
    // The pointer is drawn first and so leads the list.
    let pointer = elements.iter().take_while(|e| e.kind() == Kind::Cursor).count();
    let mut images: [Option<Result<Vec<u8>, String>>; 2] = [None, None];
    let now: Duration = state.clock.now().into();

    for c in copies {
        let image = images[c.cursor as usize].get_or_insert_with(|| {
            let elements = if c.cursor { &elements[..] } else { &elements[pointer..] };
            read_back(renderer, size, scale, elements, clear)
        });
        let pixels = match image {
            Ok(p) => p,
            Err(e) => {
                warn!("screen copy: {e}");
                c.fail();
                continue;
            }
        };
        let r = c.region;
        let written = with_buffer_contents_mut(&c.buffer, |ptr, len, _| {
            let row = r.size.w as usize * 4;
            if len < row * r.size.h as usize {
                return false;
            }
            // SAFETY: the pool is at least this long, checked just above.
            let dst = unsafe { std::slice::from_raw_parts_mut(ptr, len) };
            let stride = size.w as usize * 4;
            for y in 0..r.size.h as usize {
                let src = &pixels[(r.loc.y as usize + y) * stride + r.loc.x as usize * 4..][..row];
                dst[y * row..][..row].copy_from_slice(src);
            }
            true
        });
        if !matches!(written, Ok(true)) {
            c.fail();
            continue;
        }
        c.frame.flags(zwlr_screencopy_frame_v1::Flags::empty());
        if c.damage {
            c.frame.damage(0, 0, r.size.w as u32, r.size.h as u32);
        }
        let secs = now.as_secs();
        c.frame.ready((secs >> 32) as u32, secs as u32, now.subsec_nanos());
    }
}

/// The output drawn into a texture, as top-down BGRX rows.
fn read_back<R, T, E>(
    renderer: &mut R,
    size: Size<i32, Physical>,
    scale: f64,
    elements: &[E],
    clear: [f32; 4],
) -> Result<Vec<u8>, String>
where
    R: Renderer + Offscreen<T> + Bind<T> + ExportMem,
    E: RenderElement<R>,
{
    let buffer_size = size.to_logical(1).to_buffer(1, Transform::Normal);
    let mut texture: T = renderer.create_buffer(Fourcc::Abgr8888, buffer_size).map_err(|e| format!("{e:?}"))?;
    let mut fb = renderer.bind(&mut texture).map_err(|e| format!("{e:?}"))?;
    let mut damage = OutputDamageTracker::new(size, scale, Transform::Normal);
    damage
        .render_output(renderer, &mut fb, 0, elements, clear)
        .map_err(|e| format!("{e:?}"))?;
    let mapping = renderer
        .copy_framebuffer(&fb, Rectangle::new(Point::from((0, 0)), buffer_size), Fourcc::Abgr8888)
        .map_err(|e| format!("{e:?}"))?;
    let flipped = mapping.flipped();
    let rgba = renderer.map_texture(&mapping).map_err(|e| format!("{e:?}"))?;
    let stride = size.w as usize * 4;
    let mut out = vec![0u8; stride * size.h as usize];
    for y in 0..size.h as usize {
        let src_y = if flipped { size.h as usize - 1 - y } else { y };
        let src = &rgba[src_y * stride..][..stride];
        let dst = &mut out[y * stride..][..stride];
        for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = 255;
        }
    }
    Ok(out)
}

/// How much smaller than the output the backdrop is kept.
const BACKDROP_DOWNSCALE: usize = 4;

/// Draws the desktop as it would be without the menu, shrinks and blurs it,
/// and keeps it as the menu's backdrop until the menu closes.
pub fn backdrop<R, T>(state: &mut State, renderer: &mut R, o: &Output)
where
    R: Renderer + ImportAll + ImportMem + Offscreen<T> + Bind<T> + ExportMem,
    R::TextureId: Send + Clone + 'static,
    MeasElement<R>: RenderElement<R>,
{
    let (Some(size), Some(geo)) = (output_size(o), state.output_geometry(o)) else { return };
    let scale = o.current_scale().fractional_scale();
    let t0 = std::time::Instant::now();
    state.hide_menu.set(true);
    let (elements, clear) = render::output_elements(state, renderer, o);
    state.hide_menu.set(false);
    let pointer = elements.iter().take_while(|e| e.kind() == Kind::Cursor).count();
    let pixels = match read_back(renderer, size, scale, &elements[pointer..], clear) {
        Ok(p) => p,
        Err(e) => {
            warn!("menu backdrop: {e}");
            return;
        }
    };
    drop(elements);
    let (mut small, w, h) = downscale(&pixels, size.w as usize, size.h as usize, BACKDROP_DOWNSCALE);
    // Three box passes come close to a Gaussian.
    let radius = (6.0 * scale).round().max(2.0) as usize;
    for _ in 0..3 {
        box_blur(&mut small, w, h, radius);
    }
    let canvas = crate::ui::canvas::Canvas {
        w: w as i32,
        h: h as i32,
        scale: 1.0,
        px: small,
    };
    let rect = (0.0, 0.0, geo.size.w as f64, geo.size.h as f64);
    crate::state::output_state(o).backdrop = Some(crate::state::UiLayer::new(&canvas, rect, true));
    tracing::debug!(ms = t0.elapsed().as_secs_f64() * 1000.0, "menu backdrop");
}

/// Averages `f`×`f` blocks of BGRX pixels.
fn downscale(px: &[u8], w: usize, h: usize, f: usize) -> (Vec<u8>, usize, usize) {
    let (sw, sh) = ((w / f).max(1), (h / f).max(1));
    let mut out = vec![255u8; sw * sh * 4];
    let mut acc = vec![0u32; sw * 3];
    for sy in 0..sh {
        acc.fill(0);
        for y in sy * f..((sy + 1) * f).min(h) {
            let row = &px[y * w * 4..][..w * 4];
            for (sx, a) in acc.chunks_exact_mut(3).enumerate() {
                for p in row[sx * f * 4..((sx + 1) * f).min(w) * 4].chunks_exact(4) {
                    a[0] += p[0] as u32;
                    a[1] += p[1] as u32;
                    a[2] += p[2] as u32;
                }
            }
        }
        let n = (f * f) as u32;
        for (sx, a) in acc.chunks_exact(3).enumerate() {
            let o = &mut out[(sy * sw + sx) * 4..][..3];
            o[0] = (a[0] / n) as u8;
            o[1] = (a[1] / n) as u8;
            o[2] = (a[2] / n) as u8;
        }
    }
    (out, sw, sh)
}

/// One horizontal and one vertical running-sum pass, edges clamped.
fn box_blur(px: &mut [u8], w: usize, h: usize, r: usize) {
    let mut line = vec![0u8; w.max(h) * 4];
    let pass = |px: &mut [u8], line: &mut [u8], n: usize, at: &dyn Fn(usize) -> usize| {
        let d = (2 * r + 1) as u32;
        for i in 0..n {
            line[i * 4..i * 4 + 4].copy_from_slice(&px[at(i)..at(i) + 4]);
        }
        let get = |i: isize, c: usize| line[(i.clamp(0, n as isize - 1) as usize) * 4 + c] as u32;
        for c in 0..3 {
            let mut sum: u32 = (-(r as isize)..=r as isize).map(|i| get(i, c)).sum();
            for i in 0..n {
                px[at(i) + c] = (sum / d) as u8;
                sum += get(i as isize + r as isize + 1, c);
                sum -= get(i as isize - r as isize, c);
            }
        }
    };
    for y in 0..h {
        pass(px, &mut line, w, &|x| (y * w + x) * 4);
    }
    for x in 0..w {
        pass(px, &mut line, h, &|y| (y * w + x) * 4);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blur_keeps_flat_colour_and_spreads_a_dot() {
        let (w, h) = (9, 5);
        let mut px = vec![0u8; w * h * 4];
        for p in px.chunks_exact_mut(4) {
            p.copy_from_slice(&[10, 20, 30, 255]);
        }
        box_blur(&mut px, w, h, 2);
        assert!(px.chunks_exact(4).all(|p| p == [10, 20, 30, 255]));

        let mut px = vec![0u8; w * h * 4];
        px[(2 * w + 4) * 4] = 250;
        box_blur(&mut px, w, h, 1);
        assert_eq!(px[(2 * w + 4) * 4], 250 / 9);
        assert_eq!(px[(1 * w + 3) * 4], 250 / 9);
        assert_eq!(px[0], 0);
    }

    #[test]
    fn downscale_averages_blocks() {
        let px: Vec<u8> = [[0, 0, 0, 255], [100, 100, 100, 255], [200, 200, 200, 255], [100, 100, 100, 255]].concat();
        let (out, w, h) = downscale(&px, 2, 2, 2);
        assert_eq!((w, h), (1, 1));
        assert_eq!(out, vec![100, 100, 100, 255]);
    }
}
