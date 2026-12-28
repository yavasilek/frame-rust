//! Draws a widget with Direct2D and DirectWrite, in software: no GPU device is created.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Globalization::{LCMAP_LINGUISTIC_CASING, LCMAP_UPPERCASE, LCMapStringEx};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_BEZIER_SEGMENT,
    D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED,
    D2D1_FIGURE_END_OPEN, D2D1_FILL_MODE_ALTERNATE, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::core::{Interface, PCWSTR, Result};
use windows_numerics::{Matrix3x2, Vector2};

use super::glyphs;
use super::surface::Surface;
use super::text::{Style, Typesetter, without_marks};
use crate::backdrop::{Light, Look};
use crate::bind;
use crate::format::{
    Align, Element, Fit, GraphStyle, Icon, Kind, Mark, Paint, SpectrumStyle, Weight, Widget,
};
use crate::path::{self, Step};
use crate::symbols;
use crate::value::{Picture, Values, days_in_month, weekday_of};

/// What is drawn that is not part of the widget or its data.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ViewState {
    /// Months the calendar is turned away from today's.
    pub month_offset: i32,
    /// Element under the pointer, drawn highlighted when it is a button.
    pub hovered: Option<usize>,
}

/// Pictures a widget's `image` elements name, ready to draw.
pub type Pictures = HashMap<String, Arc<Picture>>;

pub struct Renderer {
    factory: ID2D1Factory,
    pub type_: Typesetter,
    target: ID2D1DCRenderTarget,
    bitmaps: HashMap<usize, (Arc<Picture>, ID2D1Bitmap)>,
    /// Covers in two colours, by the cover and the colours, with the cover they were made of: its
    /// address stands for it only as long as it is there.
    duotones: HashMap<(usize, String), (Arc<Picture>, Arc<Picture>)>,
    /// The wallpaper behind glass, by the scene and the look.
    glass: RefCell<HashMap<(u64, String), ID2D1Bitmap>>,
    /// Specks by their strength.
    grain: RefCell<HashMap<u32, ID2D1Bitmap>>,
}

fn point(x: f32, y: f32) -> Vector2 {
    Vector2 { x, y }
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

fn rounded(area: D2D_RECT_F, radius: f32) -> D2D1_ROUNDED_RECT {
    let radius = radius
        .min((area.right - area.left) / 2.0)
        .min((area.bottom - area.top) / 2.0)
        .max(0.0);
    D2D1_ROUNDED_RECT {
        rect: area,
        radiusX: radius,
        radiusY: radius,
    }
}

/// The matrix that takes back what `m` does; nothing when it cannot be.
fn undone(m: &Matrix3x2) -> Matrix3x2 {
    let size = m.m11 * m.m22 - m.m12 * m.m21;
    if size.abs() < 1e-6 {
        return Matrix3x2::identity();
    }
    Matrix3x2 {
        m11: m.m22 / size,
        m12: -m.m12 / size,
        m21: -m.m21 / size,
        m22: m.m11 / size,
        m31: (m.m21 * m.m32 - m.m22 * m.m31) / size,
        m32: (m.m12 * m.m31 - m.m11 * m.m32) / size,
    }
}

/// Upper case by the rules of the user's language, so that Turkish `i` becomes `İ`.
fn uppercase(text: &str) -> String {
    let wide: Vec<u16> = text.encode_utf16().collect();
    if wide.is_empty() {
        return String::new();
    }
    let flags = LCMAP_UPPERCASE | LCMAP_LINGUISTIC_CASING;
    let mut out = vec![0u16; wide.len() * 2];
    // SAFETY: both buffers are given with their lengths; a null locale name is the user's.
    let written = unsafe {
        LCMapStringEx(
            PCWSTR::null(),
            flags,
            &wide,
            Some(&mut out),
            None,
            None,
            LPARAM(0),
        )
    };
    if written <= 0 {
        return text.to_uppercase();
    }
    String::from_utf16_lossy(&out[..written as usize])
}

impl Renderer {
    /// # Errors
    /// When Direct2D or DirectWrite cannot be started.
    pub fn new() -> Result<Self> {
        // SAFETY: plain factory creation; the render target draws into DCs bound before use.
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let properties = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                ..Default::default()
            };
            let target = factory.CreateDCRenderTarget(&properties)?;
            Ok(Self {
                factory,
                type_: Typesetter::new()?,
                target,
                bitmaps: HashMap::new(),
                duotones: HashMap::new(),
                glass: RefCell::default(),
                grain: RefCell::default(),
            })
        }
    }

    /// Draws `widget` into `surface`, which is `scale` pixels per design unit.
    ///
    /// # Errors
    /// When Direct2D fails; the caller draws again with a new `Renderer`.
    pub fn draw(
        &mut self,
        surface: &Surface,
        widget: &Widget,
        values: &Values,
        pictures: &Pictures,
        scale: f32,
        state: ViewState,
    ) -> Result<()> {
        let all = 0..widget.elements.len();
        self.draw_part(surface, widget, all, values, pictures, scale, state)
    }

    /// Draws some of the elements, over what the surface holds unless they begin with the first.
    ///
    /// # Errors
    /// As `draw`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_part(
        &mut self,
        surface: &Surface,
        widget: &Widget,
        part: std::ops::Range<usize>,
        values: &Values,
        pictures: &Pictures,
        scale: f32,
        state: ViewState,
    ) -> Result<()> {
        let area = RECT {
            left: 0,
            top: 0,
            right: surface.width() as i32,
            bottom: surface.height() as i32,
        };
        // SAFETY: the surface's DC outlives the drawing, which ends with `EndDraw` below.
        unsafe {
            self.target.BindDC(surface.dc(), &area)?;
            self.target.SetDpi(96.0 * scale, 96.0 * scale);
            self.target.BeginDraw();
            self.target
                .SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            if part.start == 0 {
                self.target.Clear(Some(&D2D1_COLOR_F::default()));
            }
        }
        for (index, element) in widget.elements.iter().enumerate() {
            if !part.contains(&index) {
                continue;
            }
            if let Some(condition) = &element.visible
                && !bind::holds(condition, values)
            {
                continue;
            }
            self.place(element, values);
            let hovered = state.hovered == Some(index);
            if let Err(err) = self.element(element, values, pictures, state, hovered) {
                tracing::debug!("widget element {index} was not drawn: {err}");
            }
        }
        // SAFETY: ends the drawing begun above.
        unsafe {
            self.target.SetTransform(&Matrix3x2::identity());
            let ended = self.target.EndDraw(None, None);
            if ended.is_err() {
                self.bitmaps.clear();
                self.glass.borrow_mut().clear();
                self.grain.borrow_mut().clear();
            }
            ended
        }
    }

    /// Turns and moves the target for an element.
    fn place(&self, element: &Element, values: &Values) {
        let mut transform = match &element.rotate {
            Some(angle) => {
                let [px, py] = element
                    .pivot
                    .unwrap_or([element.x + element.w / 2.0, element.y + element.h / 2.0]);
                Matrix3x2::rotation_around(bind::value(angle, values) as f32, point(px, py))
            }
            None => Matrix3x2::identity(),
        };
        if let Some([right, down]) = &element.shift {
            transform = transform
                * Matrix3x2::translation(
                    bind::value(right, values) as f32,
                    bind::value(down, values) as f32,
                );
        }
        // SAFETY: a plain state change between BeginDraw and EndDraw.
        unsafe { self.target.SetTransform(&transform) };
    }

    fn color(&self, paint: &str, values: &Values, opacity: f32) -> D2D1_COLOR_F {
        let [r, g, b, a] = bind::color(paint, values);
        D2D1_COLOR_F {
            r,
            g,
            b,
            a: a * opacity.clamp(0.0, 1.0),
        }
    }

    fn solid(&self, color: D2D1_COLOR_F) -> Result<ID2D1Brush> {
        // SAFETY: creating a brush on the render target.
        unsafe { self.target.CreateSolidColorBrush(&color, None)?.cast() }
    }

    /// A brush of `paint` over `area`.
    fn brush(
        &self,
        paint: &Paint,
        area: D2D_RECT_F,
        values: &Values,
        opacity: f32,
    ) -> Result<ID2D1Brush> {
        let ends;
        let (stops, angle, radial, center, reach): (&[(f32, String)], _, _, _, _) = match paint {
            Paint::Solid(color) => return self.solid(self.color(color, values, opacity)),
            Paint::Glass {
                glass,
                tint,
                saturation,
                letters,
            } => {
                let color = |paint: &String| bind::color(paint, values);
                let look = Look {
                    blur: *glass,
                    saturation: *saturation,
                    tint: tint.as_ref().map_or([0.0; 4], color),
                    light: letters
                        .as_ref()
                        .map_or(Light::Any, |l| Light::for_letters(color(l))),
                };
                return self.glass(look, values, opacity);
            }
            Paint::Grain { grain } => return self.grain(*grain * opacity),
            Paint::Gradient {
                from,
                to,
                angle,
                radial,
                center,
                reach,
            } => {
                ends = [(0.0, from.clone()), (1.0, to.clone())];
                (&ends, *angle, *radial, center, *reach)
            }
            Paint::Stops {
                stops,
                angle,
                radial,
                center,
                reach,
            } => (stops, *angle, *radial, center, *reach),
        };
        let stops: Vec<D2D1_GRADIENT_STOP> = stops
            .iter()
            .map(|(position, color)| D2D1_GRADIENT_STOP {
                position: position.clamp(0.0, 1.0),
                color: self.color(color, values, opacity),
            })
            .collect();
        if stops.is_empty() {
            return self.solid(D2D1_COLOR_F::default());
        }
        let (w, h) = (area.right - area.left, area.bottom - area.top);
        let share = |i: usize| {
            center
                .as_ref()
                .map_or(0.5, |at| bind::value(&at[i], values) as f32)
        };
        let (cx, cy) = (area.left + w * share(0), area.top + h * share(1));
        // SAFETY: creating a gradient on the render target from the stops above.
        unsafe {
            let collection = self.target.CreateGradientStopCollection(
                &stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            )?;
            if radial {
                let properties = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
                    center: point(cx, cy),
                    radiusX: (w / 2.0 * reach).max(0.1),
                    radiusY: (h / 2.0 * reach).max(0.1),
                    ..Default::default()
                };
                return self
                    .target
                    .CreateRadialGradientBrush(&properties, None, &collection)?
                    .cast();
            }
            // The line of the gradient runs through the middle, long enough to reach the
            // corners.
            let (sin, cos) = angle.to_radians().sin_cos();
            let half = (w * cos.abs() + h * sin.abs()) / 2.0;
            let properties = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: point(cx - cos * half, cy - sin * half),
                endPoint: point(cx + cos * half, cy + sin * half),
            };
            self.target
                .CreateLinearGradientBrush(&properties, None, &collection)?
                .cast()
        }
    }

    /// The wallpaper behind the widget as `look` says, its blur in design units. Stays in its place
    /// when the element is turned or moved.
    fn glass(&self, look: Look, values: &Values, opacity: f32) -> Result<ID2D1Brush> {
        let tint = look.tint;
        let Some(behind) = &values.backdrop else {
            // Frost in front of nothing known.
            let mix = |v: f32, over: f32| v + (over - v) * tint[3];
            return self.solid(D2D1_COLOR_F {
                r: mix(0.42, tint[0]),
                g: mix(0.46, tint[1]),
                b: mix(0.52, tint[2]),
                a: 0.9 * opacity.clamp(0.0, 1.0),
            });
        };
        let look = Look {
            blur: (look.blur * behind.scale).max(1.5),
            ..look
        };
        let scene = &behind.scene;
        let key = (scene.id, format!("{look:?}"));
        let known = self.glass.borrow().get(&key).cloned();
        let bitmap = match known {
            Some(bitmap) => bitmap,
            None => {
                let bitmap = self.opaque(scene.width, scene.height, &scene.behind(look))?;
                let mut kept = self.glass.borrow_mut();
                // Those of earlier scenes are not asked for again; with two monitors the other's is
                // made once more when its widgets are drawn.
                kept.retain(|(id, _), _| *id == scene.id);
                kept.insert(key, bitmap.clone());
                bitmap
            }
        };
        let size = 1.0 / behind.scale.max(1e-4);
        let place = Matrix3x2::scale(size, size)
            * Matrix3x2::translation(-behind.at[0] * size, -behind.at[1] * size);
        let mut turned = Matrix3x2::identity();
        // SAFETY: reading the state of the bound target, and making a brush of a bitmap of it.
        unsafe {
            self.target.GetTransform(&mut turned);
            let brush = self.target.CreateBitmapBrush(&bitmap, None, None)?;
            brush.SetTransform(&(place * undone(&turned)));
            brush.SetInterpolationMode(D2D1_BITMAP_INTERPOLATION_MODE_LINEAR);
            brush.SetOpacity(opacity.clamp(0.0, 1.0));
            brush.cast()
        }
    }

    /// Specks of light and dark, one pixel each, up to `strength`.
    fn grain(&self, strength: f32) -> Result<ID2D1Brush> {
        const TILE: u32 = 128;
        let strength = (strength.clamp(0.0, 1.0) * 255.0) as u32;
        let known = self.grain.borrow().get(&strength).cloned();
        let bitmap = match known {
            Some(bitmap) => bitmap,
            None => {
                let mut state = 0x9e37_79b9u32;
                let mut pixels = Vec::with_capacity((TILE * TILE * 4) as usize);
                for _ in 0..TILE * TILE {
                    // xorshift: the same specks every time.
                    state ^= state << 13;
                    state ^= state >> 17;
                    state ^= state << 5;
                    let alpha = ((state >> 8) % (strength + 1)) as u8;
                    let light = if state & 1 == 0 { alpha } else { 0 };
                    pixels.extend_from_slice(&[light, light, light, alpha]);
                }
                let bitmap = self.opaque(TILE, TILE, &pixels)?;
                self.grain.borrow_mut().insert(strength, bitmap.clone());
                bitmap
            }
        };
        let (mut across, mut down) = (96.0, 96.0);
        // SAFETY: as in `glass`.
        unsafe {
            self.target.GetDpi(&mut across, &mut down);
            let brush = self.target.CreateBitmapBrush(&bitmap, None, None)?;
            brush.SetExtendModeX(D2D1_EXTEND_MODE_WRAP);
            brush.SetExtendModeY(D2D1_EXTEND_MODE_WRAP);
            brush.SetInterpolationMode(D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR);
            brush.SetTransform(&Matrix3x2::scale(96.0 / across, 96.0 / down));
            brush.cast()
        }
    }

    /// A bitmap of premultiplied blue, green, red and alpha.
    fn opaque(&self, width: u32, height: u32, bgra: &[u8]) -> Result<ID2D1Bitmap> {
        let properties = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        debug_assert_eq!(bgra.len(), (width * height * 4) as usize);
        // SAFETY: `bgra` holds `height` rows of `width` pixels and is copied during the call.
        unsafe {
            self.target.CreateBitmap(
                D2D_SIZE_U { width, height },
                Some(bgra.as_ptr().cast()),
                width * 4,
                &properties,
            )
        }
    }

    /// Soft light or shade around a shape: many faint strokes, one inside the other.
    fn halo(
        &self,
        shape: &ID2D1Geometry,
        paint: &Paint,
        area: D2D_RECT_F,
        size: f32,
        values: &Values,
        opacity: f32,
    ) -> Result<()> {
        let size = size.clamp(0.5, 60.0);
        let steps = (size / 1.6).ceil().clamp(3.0, 16.0);
        let brush = self.brush(paint, area, values, opacity * 1.7 / steps)?;
        let style = self.round_stroke()?;
        for i in 0..steps as u32 {
            // Closer together near the shape, where light falls off fastest.
            let far = (1.0 - i as f32 / steps).powf(1.5);
            // SAFETY: drawing on the bound target.
            unsafe {
                self.target
                    .DrawGeometry(shape, &brush, size * 2.0 * far, &style);
            }
        }
        // SAFETY: as above.
        unsafe { self.target.FillGeometry(shape, &brush, None) };
        Ok(())
    }

    /// The geometry of path data, scaled and moved.
    fn drawing(&self, data: &str, scale: [f32; 2], at: [f32; 2]) -> Result<ID2D1PathGeometry> {
        let to = |[x, y]: [f32; 2]| point(at[0] + x * scale[0], at[1] + y * scale[1]);
        // SAFETY: the sink is filled and closed before the geometry is used; a figure is begun
        // before every line and ended before the next.
        unsafe {
            let geometry = self.factory.CreatePathGeometry()?;
            let sink = geometry.Open()?;
            sink.SetFillMode(D2D1_FILL_MODE_ALTERNATE);
            let (mut open, mut start) = (false, [0.0; 2]);
            for step in path::parse(data) {
                if let Step::Move(p) = step {
                    if open {
                        sink.EndFigure(D2D1_FIGURE_END_OPEN);
                    }
                    open = false;
                    start = p;
                    continue;
                }
                if step == Step::Close {
                    if open {
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                    }
                    open = false;
                    continue;
                }
                if !open {
                    sink.BeginFigure(to(start), D2D1_FIGURE_BEGIN_FILLED);
                    open = true;
                }
                match step {
                    Step::Line(p) => sink.AddLine(to(p)),
                    Step::Curve(a, b, p) => sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: to(a),
                        point2: to(b),
                        point3: to(p),
                    }),
                    Step::Move(_) | Step::Close => {}
                }
            }
            if open {
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
            }
            sink.Close()?;
            Ok(geometry)
        }
    }

    /// A stroke with rounded ends.
    fn round_stroke(&self) -> Result<ID2D1StrokeStyle> {
        let properties = D2D1_STROKE_STYLE_PROPERTIES {
            startCap: D2D1_CAP_STYLE_ROUND,
            endCap: D2D1_CAP_STYLE_ROUND,
            lineJoin: D2D1_LINE_JOIN_ROUND,
            miterLimit: 1.0,
            ..Default::default()
        };
        // SAFETY: creating a stroke style on the factory.
        unsafe { self.factory.CreateStrokeStyle(&properties, None) }
    }

    /// A stroke of `width` broken into dashes and gaps of the given lengths, with round ends.
    fn dashed(&self, width: f32, [on, off]: [f32; 2]) -> Result<ID2D1StrokeStyle> {
        let properties = D2D1_STROKE_STYLE_PROPERTIES {
            startCap: D2D1_CAP_STYLE_ROUND,
            endCap: D2D1_CAP_STYLE_ROUND,
            dashCap: D2D1_CAP_STYLE_ROUND,
            lineJoin: D2D1_LINE_JOIN_ROUND,
            miterLimit: 1.0,
            dashStyle: D2D1_DASH_STYLE_CUSTOM,
            ..Default::default()
        };
        // Direct2D counts dashes in stroke widths.
        let width = width.max(0.1);
        let dashes = [on.max(0.0) / width, off.max(0.1) / width];
        // SAFETY: creating a stroke style on the factory; the dashes are read during the call.
        unsafe { self.factory.CreateStrokeStyle(&properties, Some(&dashes)) }
    }

    /// A path through `points`, closed and filled or open.
    fn path(&self, points: &[Vector2], closed: bool) -> Result<ID2D1PathGeometry> {
        // SAFETY: the sink is filled and closed before the geometry is used.
        unsafe {
            let geometry = self.factory.CreatePathGeometry()?;
            let sink = geometry.Open()?;
            if let Some((first, rest)) = points.split_first() {
                let begin = if closed {
                    D2D1_FIGURE_BEGIN_FILLED
                } else {
                    D2D1_FIGURE_BEGIN_HOLLOW
                };
                sink.BeginFigure(*first, begin);
                for p in rest {
                    sink.AddLine(*p);
                }
                sink.EndFigure(if closed {
                    D2D1_FIGURE_END_CLOSED
                } else {
                    D2D1_FIGURE_END_OPEN
                });
            }
            sink.Close()?;
            Ok(geometry)
        }
    }

    /// An arc from `start` over `sweep` degrees clockwise from twelve o'clock.
    fn arc(
        &self,
        center: Vector2,
        radius: f32,
        start: f32,
        sweep: f32,
    ) -> Result<ID2D1PathGeometry> {
        let at = |degrees: f32| {
            let (sin, cos) = degrees.to_radians().sin_cos();
            point(center.x + radius * sin, center.y - radius * cos)
        };
        // SAFETY: as in `path`.
        unsafe {
            let geometry = self.factory.CreatePathGeometry()?;
            let sink = geometry.Open()?;
            sink.BeginFigure(at(start), D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddArc(&D2D1_ARC_SEGMENT {
                point: at(start + sweep),
                size: D2D_SIZE_F {
                    width: radius,
                    height: radius,
                },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                arcSize: if sweep > 180.0 {
                    D2D1_ARC_SIZE_LARGE
                } else {
                    D2D1_ARC_SIZE_SMALL
                },
            });
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            sink.Close()?;
            Ok(geometry)
        }
    }

    fn element(
        &mut self,
        element: &Element,
        values: &Values,
        pictures: &Pictures,
        state: ViewState,
        hovered: bool,
    ) -> Result<()> {
        let Element {
            x,
            y,
            w,
            h,
            opacity,
            ..
        } = *element;
        let area = rect(x, y, w, h);
        let center = point(x + w / 2.0, y + h / 2.0);
        match &element.kind {
            Kind::Rect {
                fill,
                radius,
                stroke,
                stroke_width,
                dash,
                shadow,
                shadow_size,
            } => {
                let shape = rounded(area, *radius);
                if let Some(shadow) = shadow {
                    // Many faint boxes, one inside the other, fall off like a blur.
                    let steps = (shadow_size.clamp(1.0, 60.0) / 1.5).ceil();
                    let brush = self.brush(shadow, area, values, opacity * 1.6 / steps)?;
                    for i in 0..steps as u32 {
                        let grown = shadow_size * (1.0 - i as f32 / steps);
                        let below = shadow_size * 0.35;
                        let outer = rect(
                            x - grown,
                            y - grown + below,
                            w + grown * 2.0,
                            h + grown * 2.0,
                        );
                        // SAFETY: drawing on the bound target.
                        unsafe {
                            self.target
                                .FillRoundedRectangle(&rounded(outer, radius + grown), &brush);
                        }
                    }
                }
                if let Some(fill) = fill {
                    let brush = self.brush(fill, area, values, opacity)?;
                    // SAFETY: drawing on the bound target.
                    unsafe { self.target.FillRoundedRectangle(&shape, &brush) };
                }
                if let Some(stroke) = stroke {
                    let brush = self.brush(stroke, area, values, opacity)?;
                    // Inside the box, so that a border is not cut off at the widget's edge.
                    let half = stroke_width / 2.0;
                    let inner = rect(x + half, y + half, w - stroke_width, h - stroke_width);
                    let style = dash.map(|d| self.dashed(*stroke_width, d)).transpose()?;
                    // SAFETY: drawing on the bound target.
                    unsafe {
                        self.target.DrawRoundedRectangle(
                            &rounded(inner, radius - half),
                            &brush,
                            *stroke_width,
                            style.as_ref(),
                        );
                    }
                }
            }
            Kind::Path {
                d,
                view,
                fill,
                stroke,
                stroke_width,
                shadow,
                shadow_size,
                shadow_drop,
            } => {
                let scale = view.map_or([1.0; 2], |[vw, vh]| [w / vw.max(0.01), h / vh.max(0.01)]);
                let shape = self.drawing(d, scale, [x, y])?;
                if let Some(shadow) = shadow {
                    let cast = self.drawing(d, scale, [x, y + shadow_drop])?;
                    self.halo(&cast.cast()?, shadow, area, *shadow_size, values, opacity)?;
                }
                if let Some(fill) = fill {
                    let brush = self.brush(fill, area, values, opacity)?;
                    // SAFETY: drawing on the bound target.
                    unsafe { self.target.FillGeometry(&shape, &brush, None) };
                }
                if let Some(stroke) = stroke {
                    let brush = self.brush(stroke, area, values, opacity)?;
                    let style = self.round_stroke()?;
                    // SAFETY: drawing on the bound target.
                    unsafe {
                        self.target
                            .DrawGeometry(&shape, &brush, *stroke_width, &style);
                    }
                }
            }
            Kind::Symbol {
                name,
                color,
                width,
                filled,
            } => {
                let name = bind::text(name, values);
                let Some([body, details]) = symbols::symbol(&name) else {
                    return Ok(());
                };
                let size = w.min(h) / 24.0;
                let at = [center.x - size * 12.0, center.y - size * 12.0];
                let brush = self.brush(color, area, values, opacity)?;
                let style = self.round_stroke()?;
                for (data, body) in [(body, true), (details, false)] {
                    if data.is_empty() {
                        continue;
                    }
                    let shape = self.drawing(data, [size; 2], at)?;
                    // SAFETY: drawing on the bound target.
                    unsafe {
                        if *filled && body {
                            self.target.FillGeometry(&shape, &brush, None);
                        } else {
                            self.target
                                .DrawGeometry(&shape, &brush, width * size, &style);
                        }
                    }
                }
            }
            Kind::Ticks {
                count,
                length,
                width,
                color,
                start,
                sweep,
                skip,
                value,
                max,
                track,
            } => {
                let count = (*count).clamp(1, 360);
                let radius = w.min(h) / 2.0;
                let lit = value.as_ref().map_or(count, |value| {
                    let share = bind::value(value, values) as f32 / max.max(f32::EPSILON);
                    (share.clamp(0.0, 1.0) * count as f32).round() as u32
                });
                let on = self.brush(color, area, values, opacity)?;
                let off = track
                    .as_ref()
                    .map(|paint| self.brush(paint, area, values, opacity))
                    .transpose()?;
                // All the way round the last mark would fall on the first.
                let gaps = if *sweep >= 359.9 {
                    count
                } else {
                    (count - 1).max(1)
                };
                for i in 0..count {
                    if *skip > 0 && i % skip == 0 {
                        continue;
                    }
                    let brush = match (&off, i < lit) {
                        (_, true) => &on,
                        (Some(off), false) => off,
                        (None, false) => continue,
                    };
                    let angle = (start + sweep * i as f32 / gaps as f32).to_radians();
                    let (sin, cos) = angle.sin_cos();
                    let at = |r: f32| point(center.x + r * sin, center.y - r * cos);
                    // SAFETY: drawing on the bound target.
                    unsafe {
                        self.target
                            .DrawLine(at(radius), at(radius - length), brush, *width, None);
                    }
                }
            }
            Kind::Circle {
                fill,
                stroke,
                stroke_width,
                dash,
            } => {
                let radius = w.min(h) / 2.0;
                if let Some(fill) = fill {
                    let brush = self.brush(fill, area, values, opacity)?;
                    let shape = D2D1_ELLIPSE {
                        point: center,
                        radiusX: radius,
                        radiusY: radius,
                    };
                    // SAFETY: drawing on the bound target.
                    unsafe { self.target.FillEllipse(&shape, &brush) };
                }
                if let Some(stroke) = stroke {
                    let brush = self.brush(stroke, area, values, opacity)?;
                    let inner = radius - stroke_width / 2.0;
                    let shape = D2D1_ELLIPSE {
                        point: center,
                        radiusX: inner,
                        radiusY: inner,
                    };
                    let style = dash.map(|d| self.dashed(*stroke_width, d)).transpose()?;
                    // SAFETY: drawing on the bound target.
                    unsafe {
                        self.target
                            .DrawEllipse(&shape, &brush, *stroke_width, style.as_ref());
                    };
                }
            }
            Kind::Line {
                color,
                width,
                round,
                dash,
            } => {
                let brush = self.brush(color, area, values, opacity)?;
                let style = match dash {
                    Some(dash) => Some(self.dashed(*width, *dash)?),
                    None if *round => Some(self.round_stroke()?),
                    None => None,
                };
                // SAFETY: drawing on the bound target.
                unsafe {
                    self.target.DrawLine(
                        point(x, y),
                        point(x + w, y + h),
                        &brush,
                        *width,
                        style.as_ref(),
                    );
                }
            }
            Kind::Text {
                text,
                size,
                weight,
                font,
                color,
                align,
                valign,
                spacing,
                uppercase: upper,
                wrap,
                shadow,
                italic,
                fit,
                line_height,
                outline,
                plain,
                glow,
                glow_size,
            } => {
                let mut content = if *upper {
                    bind::capitals(text, values, uppercase)
                } else {
                    bind::text(text, values)
                };
                if *plain {
                    content = without_marks(&content);
                }
                if content.is_empty() {
                    return Ok(());
                }
                let brush = self.brush(color, area, values, opacity)?;
                let font = bind::text(font, values);
                // Its blank of a digit's width is written `!`; its space is a hair.
                if *plain && font.starts_with("DSEG") {
                    content = content.replace(' ', "!");
                }
                let style = Style {
                    font: &font,
                    size: *size,
                    weight: *weight,
                    italic: *italic,
                    align: *align,
                    valign: *valign,
                    wrap: *wrap,
                    // The sign for what is cut off has no edges to draw.
                    fit: *fit || *outline > 0.0,
                    line_height: *line_height,
                    spacing: *spacing,
                };
                let layout = self.type_.layout(&content, &style, w, h)?;
                if let Some(glow) = glow {
                    for letters in self.type_.edges(&self.factory, &layout, x, y)? {
                        self.halo(&letters, glow, area, *glow_size, values, opacity)?;
                    }
                }
                if *outline > 0.0 {
                    let stroke = self.round_stroke()?;
                    for letters in self.type_.edges(&self.factory, &layout, x, y)? {
                        // SAFETY: drawing on the bound target.
                        unsafe {
                            self.target
                                .DrawGeometry(&letters, &brush, *outline, &stroke);
                        }
                    }
                    return Ok(());
                }
                // Tall capitals of display faces may reach out of their box; lines may not.
                let clip = if *wrap {
                    D2D1_DRAW_TEXT_OPTIONS_CLIP
                } else {
                    D2D1_DRAW_TEXT_OPTIONS_NONE
                };
                if let Some(shadow) = shadow {
                    let shade = self.brush(shadow, area, values, opacity)?;
                    let drop = (*size / 20.0).clamp(1.0, 3.0);
                    // SAFETY: drawing on the bound target.
                    unsafe {
                        self.target.DrawTextLayout(
                            point(x + drop * 0.5, y + drop),
                            &layout,
                            &shade,
                            clip,
                        );
                    }
                }
                // SAFETY: drawing on the bound target.
                unsafe {
                    self.target
                        .DrawTextLayout(point(x, y), &layout, &brush, clip);
                }
            }
            Kind::Matrix {
                text,
                color,
                off,
                align,
            } => {
                let content = bind::text(text, values);
                self.matrix(&content, area, color, off.as_ref(), *align, values, opacity)?;
            }
            Kind::Image {
                source,
                radius,
                fit,
                duotone,
            } => {
                let picture = if source.trim() == "{media.cover}" {
                    values.cover.clone()
                } else {
                    pictures.get(source).cloned()
                };
                if let Some(mut picture) = picture {
                    if let Some([dark, light]) = duotone {
                        let ends = [bind::color(dark, values), bind::color(light, values)];
                        picture = self.duotone(&picture, ends);
                    }
                    self.image(&picture, area, *radius, *fit, opacity)?;
                }
            }
            Kind::Ring {
                value,
                max,
                thickness,
                color,
                track,
                start,
                sweep,
                dash,
                flat,
            } => {
                let radius = (w.min(h) - thickness) / 2.0;
                if radius <= 0.0 {
                    return Ok(());
                }
                let share =
                    (bind::value(value, values) as f32 / max.max(f32::EPSILON)).clamp(0.0, 1.0);
                let sweep = sweep.clamp(0.0, 360.0);
                let style = match dash {
                    Some(dash) => self.dashed(*thickness, *dash)?,
                    None => self.round_stroke()?,
                };
                let part = |paint: &Paint, degrees: f32| -> Result<()> {
                    if degrees <= 0.01 {
                        return Ok(());
                    }
                    let brush = self.brush(paint, area, values, opacity)?;
                    if degrees >= 359.9 {
                        let shape = D2D1_ELLIPSE {
                            point: center,
                            radiusX: radius,
                            radiusY: radius,
                        };
                        // SAFETY: drawing on the bound target.
                        unsafe {
                            self.target.DrawEllipse(
                                &shape,
                                &brush,
                                *thickness,
                                dash.is_some().then_some(&style),
                            );
                        };
                    } else {
                        let arc = self.arc(center, radius, *start, degrees)?;
                        // SAFETY: drawing on the bound target.
                        unsafe {
                            self.target.DrawGeometry(
                                &arc,
                                &brush,
                                *thickness,
                                (!*flat).then_some(&style),
                            );
                        }
                    }
                    Ok(())
                };
                if let Some(track) = track {
                    part(track, sweep)?;
                }
                part(color, sweep * share)?;
            }
            Kind::Bar {
                value,
                max,
                color,
                track,
                radius,
                vertical,
            } => {
                let share =
                    (bind::value(value, values) as f32 / max.max(f32::EPSILON)).clamp(0.0, 1.0);
                if let Some(track) = track {
                    let brush = self.brush(track, area, values, opacity)?;
                    // SAFETY: drawing on the bound target.
                    unsafe {
                        self.target
                            .FillRoundedRectangle(&rounded(area, *radius), &brush)
                    };
                }
                if share > 0.0 {
                    let filled = if *vertical {
                        rect(x, y + h * (1.0 - share), w, h * share)
                    } else {
                        rect(x, y, w * share, h)
                    };
                    // The gradient spans the whole bar, not only the filled part.
                    let brush = self.brush(color, area, values, opacity)?;
                    // SAFETY: drawing on the bound target.
                    unsafe {
                        self.target
                            .FillRoundedRectangle(&rounded(filled, *radius), &brush)
                    };
                }
            }
            Kind::Graph {
                source,
                max,
                floor,
                color,
                fill,
                width,
                style,
                points: shown,
            } => {
                let Some(history) = values.history(source) else {
                    return Ok(());
                };
                if history.len() < 2 {
                    return Ok(());
                }
                let top = max
                    .unwrap_or_else(|| history.iter().copied().fold(*floor, f32::max))
                    .max(1.0);
                let shown = (*shown as usize).clamp(2, crate::value::HISTORY);
                let history: Vec<f32> = history
                    .iter()
                    .skip(history.len().saturating_sub(shown))
                    .copied()
                    .collect();
                if *style == GraphStyle::Bars {
                    let brush = self.brush(color, area, values, opacity)?;
                    let step = w / shown as f32;
                    let thick = (step - width).max(step * 0.3);
                    for (i, v) in history.iter().rev().enumerate() {
                        let tall = ((v / top).clamp(0.0, 1.0) * h).max(1.0);
                        let left = x + w - step * (i + 1) as f32 + (step - thick);
                        // SAFETY: drawing on the bound target.
                        unsafe {
                            self.target
                                .FillRectangle(&rect(left, y + h - tall, thick, tall), &brush);
                        }
                    }
                    return Ok(());
                }
                // A short history starts at the right and grows leftwards.
                let step = w / (shown - 1) as f32;
                let first = x + w - step * (history.len() - 1) as f32;
                let mut points: Vec<Vector2> = history
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        let share = (v / top).clamp(0.0, 1.0);
                        point(
                            first + step * i as f32,
                            y + h - share * (h - width) - width / 2.0,
                        )
                    })
                    .collect();
                if let Some(fill) = fill {
                    let mut closed = points.clone();
                    closed.push(point(x + w, y + h));
                    closed.push(point(first, y + h));
                    let brush = self.brush(fill, area, values, opacity)?;
                    let shape = self.path(&closed, true)?;
                    // SAFETY: drawing on the bound target.
                    unsafe { self.target.FillGeometry(&shape, &brush, None) };
                }
                let line = self.path(&std::mem::take(&mut points), false)?;
                let brush = self.brush(color, area, values, opacity)?;
                let style = self.round_stroke()?;
                // SAFETY: drawing on the bound target.
                unsafe { self.target.DrawGeometry(&line, &brush, *width, &style) };
            }
            Kind::Spectrum {
                bars,
                gap,
                color,
                radius,
                mirror,
                style,
                segment,
                off,
                inner,
            } => {
                let bars = (*bars).clamp(1, 128) as usize;
                let bands = &values.spectrum;
                let loud: Vec<f32> = (0..bars)
                    .map(|bar| {
                        let from = bar * bands.len() / bars;
                        let to = ((bar + 1) * bands.len() / bars)
                            .max(from + 1)
                            .min(bands.len());
                        bands.get(from..to).map_or(0.0, |part| {
                            part.iter().sum::<f32>() / part.len().max(1) as f32
                        })
                    })
                    .map(|v| v.clamp(0.0, 1.0))
                    .collect();
                let brush = self.brush(color, area, values, opacity)?;
                let off = off
                    .as_ref()
                    .map(|paint| self.brush(paint, area, values, opacity))
                    .transpose()?;
                if *style == SpectrumStyle::Wave {
                    return self.wave(&loud, area, &brush, off.as_ref(), *segment, *mirror);
                }
                if *style == SpectrumStyle::Radial {
                    let (outer, inner) = (w.min(h) / 2.0, inner.max(1.0));
                    let width = (std::f32::consts::TAU * inner / bars as f32 - gap).max(0.5);
                    let round = self.round_stroke()?;
                    for (i, loud) in loud.iter().enumerate() {
                        let angle = std::f32::consts::TAU * i as f32 / bars as f32;
                        let (sin, cos) = angle.sin_cos();
                        let at = |r: f32| point(center.x + r * sin, center.y - r * cos);
                        let long = (loud * (outer - inner)).max(0.1);
                        // SAFETY: drawing on the bound target.
                        unsafe {
                            self.target.DrawLine(
                                at(inner),
                                at(inner + long),
                                &brush,
                                width,
                                &round,
                            );
                        }
                    }
                    return Ok(());
                }
                let width = (w - gap * (bars - 1) as f32) / bars as f32;
                if width <= 0.0 {
                    return Ok(());
                }
                for (bar, loud) in loud.iter().enumerate() {
                    let left = x + bar as f32 * (width + gap);
                    if *style == SpectrumStyle::Blocks {
                        let step = segment.max(1.0) + gap;
                        let lamps = ((h + gap) / step).floor().max(1.0) as u32;
                        let lit = (loud * lamps as f32).round() as u32;
                        for lamp in 0..lamps {
                            let brush = match (&off, lamp < lit) {
                                (_, true) => &brush,
                                (Some(off), false) => off,
                                (None, false) => break,
                            };
                            let top = y + h - lamp as f32 * step - segment;
                            let shape = rounded(rect(left, top, width, *segment), *radius);
                            // SAFETY: drawing on the bound target.
                            unsafe { self.target.FillRoundedRectangle(&shape, brush) };
                        }
                        continue;
                    }
                    // A silent bar stays a dot, so that the widget does not vanish.
                    let height = (loud * h).max(width.min(3.0));
                    let top = if *mirror {
                        center.y - height / 2.0
                    } else {
                        y + h - height
                    };
                    let shape = rounded(rect(left, top, width, height), *radius);
                    // SAFETY: drawing on the bound target.
                    unsafe { self.target.FillRoundedRectangle(&shape, &brush) };
                }
            }
            Kind::Calendar { .. } => self.calendar(element, values, state)?,
            Kind::Button { icon, color, .. } => {
                let playing = bind::holds("{media.playing}", values);
                if hovered {
                    let shade = self.solid(D2D1_COLOR_F {
                        r: 1.0,
                        g: 1.0,
                        b: 1.0,
                        a: 0.12,
                    })?;
                    let radius = w.min(h) / 2.0;
                    let shape = D2D1_ELLIPSE {
                        point: center,
                        radiusX: radius,
                        radiusY: radius,
                    };
                    // SAFETY: drawing on the bound target.
                    unsafe { self.target.FillEllipse(&shape, &shade) };
                }
                let brush = self.brush(color, area, values, opacity)?;
                self.icon(*icon, center, w.min(h) * 0.22, playing, &brush)?;
            }
        }
        Ok(())
    }

    /// A smooth line through how loud each band is.
    fn wave(
        &self,
        loud: &[f32],
        area: D2D_RECT_F,
        line: &ID2D1Brush,
        below: Option<&ID2D1Brush>,
        width: f32,
        mirror: bool,
    ) -> Result<()> {
        let (w, h) = (area.right - area.left, area.bottom - area.top);
        let base = if mirror {
            area.top + h / 2.0
        } else {
            area.bottom - width / 2.0
        };
        let tall = if mirror { h / 2.0 } else { h - width };
        let last = (loud.len().max(2) - 1) as f32;
        let sides: &[f32] = if mirror { &[-1.0, 1.0] } else { &[-1.0] };
        let style = self.round_stroke()?;
        for side in sides {
            let at = |i: usize| {
                point(
                    area.left + w * i as f32 / last,
                    base + side * loud.get(i).copied().unwrap_or(0.0) * tall,
                )
            };
            // SAFETY: the sink is filled and closed before the geometry is used.
            let shape = |closed: bool| unsafe {
                let geometry = self.factory.CreatePathGeometry()?;
                let sink = geometry.Open()?;
                if closed {
                    sink.BeginFigure(point(area.left, base), D2D1_FIGURE_BEGIN_FILLED);
                    sink.AddLine(at(0));
                } else {
                    sink.BeginFigure(at(0), D2D1_FIGURE_BEGIN_HOLLOW);
                }
                for i in 1..loud.len() {
                    let (a, b) = (at(i - 1), at(i));
                    let middle = (a.x + b.x) / 2.0;
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: point(middle, a.y),
                        point2: point(middle, b.y),
                        point3: b,
                    });
                }
                if closed {
                    sink.AddLine(point(area.right, base));
                }
                sink.EndFigure(if closed {
                    D2D1_FIGURE_END_CLOSED
                } else {
                    D2D1_FIGURE_END_OPEN
                });
                sink.Close()?;
                Ok::<_, windows::core::Error>(geometry)
            };
            if let Some(below) = below {
                let filled = shape(true)?;
                // SAFETY: drawing on the bound target.
                unsafe { self.target.FillGeometry(&filled, below, None) };
            }
            if width > 0.0 {
                let edge = shape(false)?;
                // SAFETY: drawing on the bound target.
                unsafe { self.target.DrawGeometry(&edge, line, width, &style) };
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn matrix(
        &self,
        text: &str,
        area: D2D_RECT_F,
        color: &Paint,
        off: Option<&Paint>,
        align: Align,
        values: &Values,
        opacity: f32,
    ) -> Result<()> {
        // The dots that are lit and those that are off, by column and row.
        let (dots, columns, rows) = glyphs::dots(text);
        if columns == 0 {
            return Ok(());
        }
        let (width, height) = (area.right - area.left, area.bottom - area.top);
        let columns = columns as f32;
        let step = (width / columns).min(height / rows as f32);
        let left = match align {
            Align::Left => area.left,
            Align::Center => area.left + (width - step * columns) / 2.0,
            Align::Right => area.right - step * columns,
        };
        let top = area.top + (height - step * rows as f32) / 2.0;
        let on = self.brush(color, area, values, opacity)?;
        let off = off
            .map(|paint| self.brush(paint, area, values, opacity))
            .transpose()?;
        for (column, row, lit) in dots {
            let brush = match (&off, lit) {
                (_, true) => &on,
                (Some(off), false) => off,
                (None, false) => continue,
            };
            let dot = D2D1_ELLIPSE {
                point: point(
                    left + column as f32 * step + step / 2.0,
                    top + row as f32 * step + step / 2.0,
                ),
                radiusX: step * 0.4,
                radiusY: step * 0.4,
            };
            // SAFETY: drawing on the bound target.
            unsafe { self.target.FillEllipse(&dot, brush) };
        }
        Ok(())
    }

    /// `picture` with its shadows in one colour and its lights in another.
    fn duotone(&mut self, picture: &Arc<Picture>, [dark, light]: [[f32; 4]; 2]) -> Arc<Picture> {
        let key = (Arc::as_ptr(picture) as usize, format!("{dark:?}{light:?}"));
        if let Some((_, made)) = self.duotones.get(&key) {
            return Arc::clone(made);
        }
        self.forget_unseen();
        let mut rgba = picture.rgba.clone();
        for pixel in rgba.as_chunks_mut::<4>().0 {
            let [r, g, b, _] = pixel.map(f32::from);
            let bright = ((r * 0.299 + g * 0.587 + b * 0.114) / 255.0).clamp(0.0, 1.0);
            // A little more contrast than the photograph has.
            let bright = bright * bright * (3.0 - 2.0 * bright);
            for i in 0..3 {
                pixel[i] = ((dark[i] + (light[i] - dark[i]) * bright) * 255.0) as u8;
            }
        }
        let made = Arc::new(Picture {
            width: picture.width,
            height: picture.height,
            rgba,
        });
        self.duotones
            .insert(key, (Arc::clone(picture), Arc::clone(&made)));
        made
    }

    /// Lets go of the pictures that nobody but this keeps, such as the covers of earlier songs.
    fn forget_unseen(&mut self) {
        let mut held: HashMap<usize, usize> = HashMap::new();
        let sources = self.duotones.values().map(|(source, _)| source);
        for picture in self.bitmaps.values().map(|(p, _)| p).chain(sources) {
            *held.entry(Arc::as_ptr(picture) as usize).or_default() += 1;
        }
        let elsewhere = |picture: &Arc<Picture>| {
            let ours = held.get(&(Arc::as_ptr(picture) as usize)).copied();
            Arc::strong_count(picture) > ours.unwrap_or(0)
        };
        let made: Vec<usize> = self
            .duotones
            .values()
            .filter(|(source, _)| elsewhere(source))
            .map(|(_, made)| Arc::as_ptr(made) as usize)
            .collect();
        self.bitmaps
            .retain(|key, (picture, _)| made.contains(key) || elsewhere(picture));
        self.duotones
            .retain(|_, (_, m)| made.contains(&(Arc::as_ptr(m) as usize)));
    }

    fn bitmap(&mut self, picture: &Arc<Picture>) -> Result<ID2D1Bitmap> {
        let key = Arc::as_ptr(picture) as usize;
        if let Some((_, bitmap)) = self.bitmaps.get(&key) {
            return Ok(bitmap.clone());
        }
        // Direct2D wants premultiplied BGRA.
        let mut pixels = picture.rgba.clone();
        for pixel in pixels.as_chunks_mut::<4>().0 {
            let alpha = u16::from(pixel[3]);
            let mix = |v: u8| ((u16::from(v) * alpha + 127) / 255) as u8;
            *pixel = [mix(pixel[2]), mix(pixel[1]), mix(pixel[0]), pixel[3]];
        }
        let size = D2D_SIZE_U {
            width: picture.width,
            height: picture.height,
        };
        let properties = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        // SAFETY: `pixels` holds `height` rows of `width * 4` bytes, copied during the call.
        let bitmap = unsafe {
            self.target.CreateBitmap(
                size,
                Some(pixels.as_ptr().cast()),
                picture.width * 4,
                &properties,
            )?
        };
        self.forget_unseen();
        self.bitmaps
            .insert(key, (Arc::clone(picture), bitmap.clone()));
        Ok(bitmap)
    }

    fn image(
        &mut self,
        picture: &Arc<Picture>,
        area: D2D_RECT_F,
        radius: f32,
        fit: Fit,
        opacity: f32,
    ) -> Result<()> {
        let bitmap = self.bitmap(picture)?;
        let (w, h) = (area.right - area.left, area.bottom - area.top);
        let (pw, ph) = (picture.width.max(1) as f32, picture.height.max(1) as f32);
        let scale = match fit {
            Fit::Cover => (w / pw).max(h / ph),
            Fit::Contain => (w / pw).min(h / ph),
        };
        let (dw, dh) = (pw * scale, ph * scale);
        let (left, top) = (area.left + (w - dw) / 2.0, area.top + (h - dh) / 2.0);
        let shown = match fit {
            Fit::Cover => area,
            Fit::Contain => rect(left, top, dw, dh),
        };
        // A bitmap brush, so that the corners can be rounded.
        // SAFETY: creating a brush of the bitmap and filling with it on the bound target.
        unsafe {
            let brush = self.target.CreateBitmapBrush(&bitmap, None, None)?;
            brush.SetTransform(
                &(Matrix3x2::scale(scale, scale) * Matrix3x2::translation(left, top)),
            );
            brush.SetOpacity(opacity.clamp(0.0, 1.0));
            self.target
                .FillRoundedRectangle(&rounded(shown, radius), &brush);
        }
        Ok(())
    }

    fn calendar(&self, element: &Element, values: &Values, state: ViewState) -> Result<()> {
        let Kind::Calendar {
            color,
            muted,
            accent,
            accent_text,
            size,
            sunday_first,
            font,
            weight,
            mark,
            heads,
            others,
        } = &element.kind
        else {
            return Ok(());
        };
        let Element {
            x,
            y,
            w,
            h,
            opacity,
            ..
        } = *element;
        let area = rect(x, y, w, h);
        let months = i32::from(values.clock.year) * 12 + i32::from(values.clock.month) - 1
            + state.month_offset;
        let (year, month) = (months.div_euclid(12), months.rem_euclid(12) as u32 + 1);
        let shift = u32::from(bind::holds(sunday_first, values));
        let first = (weekday_of(year, month, 1) + shift) % 7;
        let days = days_in_month(year, month);
        let head = u32::from(*heads);
        let (column, row) = (w / 7.0, h / (6 + head) as f32);
        let brush = |paint: &Paint| self.brush(paint, area, values, opacity);
        let (normal, muted) = (brush(color)?, brush(muted)?);
        let (marked, on_mark) = (brush(accent)?, brush(accent_text)?);
        let others = others.as_ref().map(brush).transpose()?;
        let font = bind::text(font, values);
        let cell = |text: &str, slot: u32, weight: Weight, brush: &ID2D1Brush| -> Result<()> {
            let style = Style {
                font: &font,
                size: *size,
                weight,
                ..Style::default()
            };
            let layout = self.type_.layout(text, &style, column, row)?;
            let at = point(x + (slot % 7) as f32 * column, y + (slot / 7) as f32 * row);
            // SAFETY: drawing on the bound target.
            unsafe {
                self.target
                    .DrawTextLayout(at, &layout, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
            }
            Ok(())
        };
        if *heads {
            for c in 0..7u32 {
                let weekday = (c + 7 - shift) % 7;
                let name = &values.names.shortest_days[weekday as usize];
                cell(name, c, *weight, &muted)?;
            }
        }
        let today = (state.month_offset == 0).then_some(u32::from(values.clock.day));
        for slot in 0..42u32 {
            let place = slot + head * 7;
            let day = (slot + 1)
                .checked_sub(first)
                .filter(|d| (1..=days).contains(d));
            let Some(day) = day else {
                if let Some(brush) = &others {
                    let day = if slot < first {
                        let (y, m) = if month == 1 {
                            (year - 1, 12)
                        } else {
                            (year, month - 1)
                        };
                        days_in_month(y, m) + slot + 1 - first
                    } else {
                        slot + 1 - first - days
                    };
                    cell(&day.to_string(), place, *weight, brush)?;
                }
                continue;
            };
            let weekend = (slot % 7 + 7 - shift) % 7 >= 5;
            if today != Some(day) {
                let brush = if weekend { &muted } else { &normal };
                cell(&day.to_string(), place, *weight, brush)?;
                continue;
            }
            let middle = point(
                x + ((place % 7) as f32 + 0.5) * column,
                y + ((place / 7) as f32 + 0.5) * row,
            );
            let radius = column.min(row) * 0.46;
            let round = D2D1_ELLIPSE {
                point: middle,
                radiusX: radius,
                radiusY: radius,
            };
            // SAFETY: drawing on the bound target.
            unsafe {
                match mark {
                    Mark::Circle => self.target.FillEllipse(&round, &marked),
                    Mark::Ring => self.target.DrawEllipse(&round, &marked, 1.6, None),
                    Mark::Square => {
                        let square = rect(
                            middle.x - radius,
                            middle.y - radius,
                            radius * 2.0,
                            radius * 2.0,
                        );
                        self.target.FillRectangle(&square, &marked);
                    }
                    Mark::Underline => {
                        let below = middle.y + size * 0.78;
                        self.target.DrawLine(
                            point(middle.x - size * 0.7, below),
                            point(middle.x + size * 0.7, below),
                            &marked,
                            2.0,
                            None,
                        );
                    }
                }
            }
            cell(&day.to_string(), place, Weight::Bold, &on_mark)?;
        }
        Ok(())
    }

    /// Draws a button's sign, `r` being half its height.
    fn icon(
        &self,
        icon: Icon,
        c: Vector2,
        r: f32,
        playing: bool,
        brush: &ID2D1Brush,
    ) -> Result<()> {
        let triangle = |left: f32, tip: f32, half: f32| {
            self.path(
                &[
                    point(left, c.y - half),
                    point(tip, c.y),
                    point(left, c.y + half),
                ],
                true,
            )
        };
        let bar = |left: f32, width: f32| {
            let shape = rounded(rect(left, c.y - r, width, r * 2.0), width / 3.0);
            // SAFETY: drawing on the bound target.
            unsafe { self.target.FillRoundedRectangle(&shape, brush) };
        };
        let fill = |shape: ID2D1PathGeometry| {
            // SAFETY: drawing on the bound target.
            unsafe { self.target.FillGeometry(&shape, brush, None) };
        };
        let icon = match icon {
            Icon::Toggle if playing => Icon::Pause,
            Icon::Toggle => Icon::Play,
            other => other,
        };
        match icon {
            Icon::None => {}
            Icon::Play | Icon::Toggle => fill(triangle(c.x - r * 0.7, c.x + r, r)?),
            Icon::Pause => {
                bar(c.x - r * 0.75, r * 0.55);
                bar(c.x + r * 0.2, r * 0.55);
            }
            Icon::Next => {
                fill(triangle(c.x - r, c.x + r * 0.55, r * 0.85)?);
                bar(c.x + r * 0.55, r * 0.35);
            }
            Icon::Previous => {
                fill(triangle(c.x + r, c.x - r * 0.55, r * 0.85)?);
                bar(c.x - r * 0.9, r * 0.35);
            }
            Icon::Left | Icon::Right => {
                let toward = if icon == Icon::Left { -1.0 } else { 1.0 };
                let chevron = self.path(
                    &[
                        point(c.x - toward * r * 0.35, c.y - r * 0.7),
                        point(c.x + toward * r * 0.35, c.y),
                        point(c.x - toward * r * 0.35, c.y + r * 0.7),
                    ],
                    false,
                )?;
                let style = self.round_stroke()?;
                // SAFETY: drawing on the bound target.
                unsafe { self.target.DrawGeometry(&chevron, brush, r * 0.28, &style) };
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn covers_of_earlier_songs_are_let_go() {
        let mut renderer = Renderer::new().unwrap();
        let surface = Surface::new(8, 8).unwrap();
        let area = RECT {
            right: 8,
            bottom: 8,
            ..RECT::default()
        };
        // SAFETY: the surface's DC is there as long as the target is used.
        unsafe { renderer.target.BindDC(surface.dc(), &area) }.unwrap();
        let cover = |shade: u8| {
            Arc::new(Picture {
                width: 4,
                height: 4,
                rgba: vec![shade; 64],
            })
        };
        let ends = [[0.0; 4], [1.0; 4]];
        let still = cover(1);
        for song in 0..20 {
            let playing = cover(song);
            let two = renderer.duotone(&playing, ends);
            for picture in [&playing, &two, &still] {
                renderer.bitmap(picture).unwrap();
            }
            assert!(Arc::ptr_eq(&two, &renderer.duotone(&playing, ends)));
            // This song's and its two colours, the one that stays, and at most the last song's.
            assert!(renderer.bitmaps.len() <= 5, "{}", renderer.bitmaps.len());
            assert!(renderer.duotones.len() <= 2);
        }
    }

    #[test]
    fn a_widget_drawn_in_two_parts_looks_the_same() {
        let widget = Widget::parse(
            r##"{"name":"x","size":[60,40],"elements":[
            {"type":"rect","w":60,"h":40,"radius":12,"fill":"#20406080"},
            {"type":"circle","x":10,"y":5,"w":30,"h":30,"fill":"#ff8000c0"}]}"##,
        )
        .unwrap();
        let mut renderer = Renderer::new().unwrap();
        let (values, pictures) = (Values::default(), Pictures::new());
        let state = ViewState::default();
        let whole = Surface::new(60, 40).unwrap();
        renderer
            .draw(&whole, &widget, &values, &pictures, 1.0, state)
            .unwrap();
        let parts = Surface::new(60, 40).unwrap();
        for part in [0..1, 1..2] {
            renderer
                .draw_part(&parts, &widget, part, &values, &pictures, 1.0, state)
                .unwrap();
        }
        assert!(whole.pixels() == parts.pixels());
        assert!(whole.pixels().iter().any(|p| *p != 0));
    }
}
