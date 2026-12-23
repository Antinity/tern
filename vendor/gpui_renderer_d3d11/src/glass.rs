//! Panes of glass: what lies below a pane is copied, blurred and bent on the graphics card.
//!
//! GPUI has no primitive that shows what was drawn before it. A pane travels through the scene as a quad
//! instead, whose background is a gradient at an angle that no gradient has ([`MARK`]). What the shader needs
//! to know is in the other numbers of that gradient. `glass_vertex` in `glass.hlsl` reads the same numbers,
//! and works out from the size of the pane what its glass looks like.

use std::slice;

use anyhow::{Context, Result};
use gpui::{
    Bounds, Hsla, LinearColorStop, PaintQuad, Pixels, Quad, Rgba, ScaledPixels, Window,
    linear_gradient, px,
};
use windows::Win32::Graphics::{
    Direct3D::{D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP, D3D11_SRV_DIMENSION_TEXTURE2D},
    Direct3D11::{
        D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BOX,
        D3D11_RENDER_TARGET_VIEW_DESC, D3D11_RENDER_TARGET_VIEW_DESC_0,
        D3D11_RTV_DIMENSION_TEXTURE2D, D3D11_SHADER_RESOURCE_VIEW_DESC,
        D3D11_SHADER_RESOURCE_VIEW_DESC_0, D3D11_TEX2D_RTV, D3D11_TEX2D_SRV, D3D11_TEXTURE2D_DESC,
        D3D11_USAGE_DEFAULT, D3D11_VIEWPORT, ID3D11BlendState, ID3D11Buffer, ID3D11Device,
        ID3D11DeviceContext, ID3D11PixelShader, ID3D11RenderTargetView, ID3D11SamplerState,
        ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11VertexShader,
    },
    Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_SAMPLE_DESC},
};

use crate::directx_renderer::{
    RENDER_TARGET_FORMAT, create_constant_buffer, create_fragment_shader,
    create_opaque_blend_state, create_vertex_shader, update_buffer,
};

/// A pane of glass.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glass {
    /// The radius of the corners, in pixels of the interface.
    pub radius: f32,
    /// The colour of the surface, which the glass leans towards.
    pub tint: Rgba,
    pub dark: bool,
    pub kind: Kind,
    /// How much can be seen through liquid glass: 0 hardly anything, 1 nearly all.
    pub clarity: f32,
    /// How light the pane is at least, or on a dark look at most, so that text on it can be read whatever
    /// lies below. 0 is no limit.
    pub limit: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Bends what lies below its rim, and lets something of it be seen sharply.
    Liquid,
    /// Without a lens, and with nothing sharp to be seen through it.
    Frosted,
    /// Frosted, and from one side of the window to the other: a strip has no rim, no light on it and no shadow.
    Strip,
}

/// The angle of a gradient that is a pane of glass.
const MARK: f32 = -7_301.0;

/// How far around a pane something lies that still shows in it: the wide blur reaches as far for all of
/// them, and large panes take on the colour of what is around them.
fn reach(shorter: f32) -> f32 {
    36. + ((shorter - 64.) * 0.6).clamp(0., 90.)
}

/// How soft the softest blur of a pane is.
fn softest(shorter: f32) -> f32 {
    if shorter > 64. { (0.34 * shorter.min(320.)).max(17.) } else { 17. }
}

impl Glass {
    /// Paints the pane at the current place of the scene: over everything that was painted before.
    pub fn paint(&self, bounds: Bounds<Pixels>, opacity: f32, window: &mut Window) {
        let scale = window.scale_factor();
        let shorter = f32::from(bounds.size.width.min(bounds.size.height));
        // A whole number of pixels of the screen, so that the pane stays where its element is.
        let margin = (reach(shorter) * scale).ceil();
        let radius = self.radius.min(shorter / 2.);
        let tint = [self.tint.r, self.tint.g, self.tint.b]
            .iter()
            .fold(0., |sum, part| sum * 256. + (part.clamp(0., 1.) * 255.).round());
        // The transparency of the element is multiplied into this one.
        let stop = |h, s, l, percentage| LinearColorStop {
            color: Hsla { h, s, l, a: opacity },
            percentage,
        };
        window.paint_quad(PaintQuad {
            bounds: bounds.dilate(px(margin / scale)),
            corner_radii: Default::default(),
            background: linear_gradient(
                MARK,
                stop(radius * scale, margin, scale, tint),
                stop(self.dark as u8 as f32, self.kind as u8 as f32, self.clarity, self.limit),
            ),
            border_widths: Default::default(),
            border_color: Default::default(),
            border_style: Default::default(),
        });
    }
}

/// A quad as the shader gets it: words, in the order of `struct Quad` in `shaders.hlsl`.
fn words(quad: &Quad) -> &[f32; 40] {
    const { assert!(size_of::<Quad>() == size_of::<[f32; 40]>()) };
    const { assert!(align_of::<Quad>() == align_of::<[f32; 40]>()) };
    // SAFETY: `Quad` is `repr(C)`, has the same size and alignment, and every bit pattern is a number.
    unsafe { &*std::ptr::from_ref(quad).cast() }
}

/// The background begins after the order, the border style, the bounds and the mask.
const ANGLE: usize = 10 + 6;
const MARGIN: usize = ANGLE + 2;
const SCALE: usize = ANGLE + 3;

/// Where the panes of a frame are among its quads.
pub(crate) fn panes(quads: &[Quad]) -> Vec<usize> {
    quads.iter().enumerate().filter(|(_, quad)| words(quad)[ANGLE] == MARK).map(|(id, _)| id).collect()
}

/// What of the window has to be copied for a pane.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Part {
    left: u32,
    top: u32,
    width: u32,
    height: u32,
    /// How often it is halved.
    halvings: usize,
}

/// As often as the pictures can be halved, whose sizes are a multiple of `GRAIN`.
const MOST: usize = 7;
const GRAIN: u32 = 1 << MOST;

impl Part {
    /// Nothing when nothing of the pane can be seen.
    fn of(pane: &Quad, window: (u32, u32)) -> Option<Self> {
        let (margin, scale) = (words(pane)[MARGIN], words(pane)[SCALE]);
        let shorter = (pane.bounds.size.width.min(pane.bounds.size.height).as_f32() - 2. * margin) / scale;
        let halvings = ((softest(shorter) * scale / 1.21).log2().ceil().max(1.) as usize).min(MOST);
        // What can be seen of it, and what shines into that from around.
        let seen = pane.bounds.intersect(&pane.content_mask.bounds.dilate(ScaledPixels(margin)));
        if seen.is_empty() {
            return None;
        }
        // The squares of the halves stay where they are while a pane moves, or its blur would tremble.
        let grain = 1u32 << halvings.min(5);
        let begin = |v: f32| v.max(0.) as u32 / grain * grain;
        let end = |v: f32, most: u32| (v.ceil().max(0.) as u32).min(most);
        let (left, top) = (begin(seen.left().as_f32()), begin(seen.top().as_f32()));
        let (right, bottom) = (end(seen.right().as_f32(), window.0), end(seen.bottom().as_f32(), window.1));
        (left < right && top < bottom).then(|| Self { left, top, width: right - left, height: bottom - top, halvings })
    }
}

#[repr(C)]
#[derive(Default)]
struct GlassParams {
    target_texel: [f32; 2],
    source_texel: [f32; 2],
    source_last: [f32; 2],
    origin: [f32; 2],
}

/// One size of the copy: what it is read and drawn with.
struct Level {
    seen: Option<ID3D11ShaderResourceView>,
    drawn: Option<ID3D11RenderTargetView>,
    width: u32,
    height: u32,
}

impl Level {
    fn texel(&self) -> [f32; 2] {
        [1. / self.width as f32, 1. / self.height as f32]
    }
}

/// The sharp copy of what lies below, and its halves.
struct Pictures {
    sharp: ID3D11Texture2D,
    /// All halves in one, the first of which is half as large as the copy.
    soft: Option<ID3D11ShaderResourceView>,
    /// The copy and then each of the halves.
    levels: Vec<Level>,
}

impl Pictures {
    fn new(device: &ID3D11Device, width: u32, height: u32) -> Result<Self> {
        let texture = |format: DXGI_FORMAT, width, height, levels, bind| -> Result<ID3D11Texture2D> {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: levels,
                ArraySize: 1,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: bind,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut texture = None;
            unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture))? };
            texture.context("no texture for the glass")
        };
        let read = D3D11_BIND_SHADER_RESOURCE.0 as u32;
        let sharp = texture(RENDER_TARGET_FORMAT, width, height, 1, read)?;
        // Finer than eight bits, or a wide blur over a dark ground shows steps.
        let format = DXGI_FORMAT_R16G16B16A16_FLOAT;
        let both = read | D3D11_BIND_RENDER_TARGET.0 as u32;
        let halves = texture(format, width / 2, height / 2, MOST as u32, both)?;

        let (mut soft, mut seen) = (None, None);
        unsafe {
            device.CreateShaderResourceView(&halves, None, Some(&mut soft))?;
            device.CreateShaderResourceView(&sharp, None, Some(&mut seen))?;
        }
        let mut levels = vec![Level { seen, drawn: None, width, height }];
        for i in 0..MOST as u32 {
            let view = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: format,
                ViewDimension: D3D11_SRV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_SRV { MostDetailedMip: i, MipLevels: 1 },
                },
            };
            let target = D3D11_RENDER_TARGET_VIEW_DESC {
                Format: format,
                ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_RENDER_TARGET_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_RTV { MipSlice: i },
                },
            };
            let (mut seen, mut drawn) = (None, None);
            unsafe {
                device.CreateShaderResourceView(&halves, Some(&view), Some(&mut seen))?;
                device.CreateRenderTargetView(&halves, Some(&target), Some(&mut drawn))?;
            }
            levels.push(Level { seen, drawn, width: width >> (i + 1), height: height >> (i + 1) });
        }
        Ok(Self { sharp, soft, levels })
    }
}

/// What the panes of a window are drawn with. It is made when the first pane is.
pub(crate) struct GlassPipeline {
    pass: ID3D11VertexShader,
    down: ID3D11PixelShader,
    pub(crate) vertex: ID3D11VertexShader,
    pub(crate) fragment: ID3D11PixelShader,
    replace: ID3D11BlendState,
    params: Option<ID3D11Buffer>,
    /// They only grow.
    pictures: Option<Pictures>,
}

/// Where the shader finds the sharp copy. The places before it belong to the paths, for the whole frame.
pub(crate) const SHARP: u32 = 4;

impl GlassPipeline {
    pub(crate) fn new(device: &ID3D11Device) -> Result<Self> {
        macro_rules! shader {
            ($name:literal) => {
                include_bytes!(concat!(env!("OUT_DIR"), "/", $name, ".cso"))
            };
        }
        Ok(Self {
            pass: create_vertex_shader(device, shader!("glass_pass_vs"))?,
            down: create_fragment_shader(device, shader!("glass_down_ps"))?,
            vertex: create_vertex_shader(device, shader!("glass_vs"))?,
            fragment: create_fragment_shader(device, shader!("glass_ps"))?,
            replace: create_opaque_blend_state(device)?,
            params: create_constant_buffer::<GlassParams>(device)?,
            pictures: None,
        })
    }

    /// Copies what lies below a pane and blurs it. Afterwards everything the pane's shader reads is bound,
    /// and nothing is bound to draw to. Says whether there is anything of the pane to draw.
    pub(crate) fn look_below(
        &mut self,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        window: &ID3D11Texture2D,
        window_size: (u32, u32),
        sampler: &Option<ID3D11SamplerState>,
        pane: &Quad,
    ) -> Result<bool> {
        let Some(part) = Part::of(pane, window_size) else {
            return Ok(false);
        };
        let has = self.pictures.as_ref().map_or((0, 0), |p| (p.levels[0].width, p.levels[0].height));
        if part.width > has.0 || part.height > has.1 {
            let grown = |v: u32, has: u32| v.next_multiple_of(GRAIN).max(has);
            self.pictures = Some(Pictures::new(device, grown(part.width, has.0), grown(part.height, has.1))?);
        }
        let pictures = self.pictures.as_ref().context("no pictures for the glass")?;
        let params = self.params.as_ref().context("no buffer for the glass")?;
        // The middle of the last pixel that holds something.
        let last = |i: usize| {
            let (level, texel) = (&pictures.levels[i], pictures.levels[i].texel());
            let end = |length: u32, most: u32| length.div_ceil(1 << i).min(most) as f32 - 0.5;
            [end(part.width, level.width) * texel[0], end(part.height, level.height) * texel[1]]
        };

        unsafe {
            let from = D3D11_BOX {
                left: part.left,
                top: part.top,
                front: 0,
                right: part.left + part.width,
                bottom: part.top + part.height,
                back: 1,
            };
            context.CopySubresourceRegion(&pictures.sharp, 0, 0, 0, 0, window, 0, Some(&from));
            context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            context.VSSetShader(&self.pass, None);
            context.PSSetShader(&self.down, None);
            context.OMSetBlendState(&self.replace, None, 0xFFFFFFFF);
            context.PSSetSamplers(0, Some(slice::from_ref(sampler)));
            context.PSSetConstantBuffers(2, Some(slice::from_ref(&self.params)));
            // What was read for the last pane is drawn to now.
            context.PSSetShaderResources(0, Some(&[None]));
        }
        for i in 1..=part.halvings {
            let (source, target) = (&pictures.levels[i - 1], &pictures.levels[i]);
            update_buffer(
                context,
                params,
                &[GlassParams {
                    target_texel: target.texel(),
                    source_texel: source.texel(),
                    source_last: last(i - 1),
                    ..Default::default()
                }],
            )?;
            // A little further than there is something, so that reading at the end finds more of the same.
            let end = |length: u32, most: u32| (length.div_ceil(1 << i) + 2).min(most) as f32;
            let viewport = D3D11_VIEWPORT {
                Width: end(part.width, target.width),
                Height: end(part.height, target.height),
                MaxDepth: 1.,
                ..Default::default()
            };
            unsafe {
                context.OMSetRenderTargets(Some(slice::from_ref(&target.drawn)), None);
                context.RSSetViewports(Some(&[viewport]));
                context.PSSetShaderResources(0, Some(slice::from_ref(&source.seen)));
                context.Draw(4, 0);
            }
        }
        update_buffer(
            context,
            params,
            &[GlassParams {
                source_texel: pictures.levels[0].texel(),
                source_last: last(0),
                origin: [part.left as f32, part.top as f32],
                ..Default::default()
            }],
        )?;
        unsafe {
            context.OMSetRenderTargets(None, None);
            context.PSSetShaderResources(0, Some(slice::from_ref(&pictures.soft)));
            context.PSSetShaderResources(SHARP, Some(slice::from_ref(&pictures.levels[0].seen)));
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{ContentMask, point, size};

    fn pane(left: f32, top: f32, width: f32, height: f32, margin: f32) -> Quad {
        let stop = |h, s, l, percentage| LinearColorStop { color: Hsla { h, s, l, a: 1. }, percentage };
        let bounds = |v: [f32; 4]| Bounds::new(point(ScaledPixels(v[0]), ScaledPixels(v[1])), size(ScaledPixels(v[2]), ScaledPixels(v[3])));
        Quad {
            bounds: bounds([left - margin, top - margin, width + 2. * margin, height + 2. * margin]),
            content_mask: ContentMask { bounds: bounds([0., 0., 1000., 800.]) },
            background: linear_gradient(MARK, stop(12., margin, 1., 0.), stop(0., 0., 0.5, 0.7)),
            ..Default::default()
        }
    }

    #[test]
    fn a_pane_is_known_by_its_angle() {
        let stop = LinearColorStop { color: Hsla { h: 3., s: 40., l: 12., a: 1. }, percentage: 1. };
        let plain = Quad { background: linear_gradient(90., stop, stop), ..Default::default() };
        let glass = pane(10., 10., 100., 40., 36.);
        assert_eq!(panes(&[plain, glass, Quad::default(), glass]), [1, 3]);
        assert_eq!((words(&glass)[MARGIN], words(&glass)[SCALE]), (36., 1.));
    }

    #[test]
    fn as_much_is_copied_as_shows() {
        // A message field at the bottom of the window: cut off there, and halved four times.
        let part = Part::of(&pane(300., 750., 600., 40., 36.), (1000, 800)).unwrap();
        assert_eq!((part.halvings, part.left % 16, part.top % 16), (4, 0, 0));
        assert!(part.left <= 264 && part.left > 264 - 16 && part.top <= 714 && part.top > 714 - 16);
        assert_eq!((part.left + part.width, part.top + part.height), (936, 800));
        // A large pane needs a softer blur, and one outside of the window nothing at all.
        assert_eq!(Part::of(&pane(300., 100., 400., 400., 126.), (1000, 800)).unwrap().halvings, 7);
        assert_eq!(Part::of(&pane(300., 900., 100., 40., 36.), (1000, 800)), None);
        // One that has been scrolled out of its list is not copied either.
        let mut hidden = pane(300., 300., 100., 40., 36.);
        hidden.content_mask.bounds.size.height = ScaledPixels(200.);
        assert_eq!(Part::of(&hidden, (1000, 800)), None);
    }

    #[test]
    fn what_is_larger_reaches_further_without_a_jump() {
        for shorter in 1..600 {
            let (now, next) = (shorter as f32, shorter as f32 + 1.);
            assert!(reach(next) >= reach(now) && reach(next) - reach(now) <= 1.);
            assert!(softest(next) >= softest(now));
        }
    }
}
