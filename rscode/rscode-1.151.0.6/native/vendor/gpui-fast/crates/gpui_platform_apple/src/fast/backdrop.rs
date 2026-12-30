//! Backdrop blur (CSS `backdrop-filter: blur()`), ported from Wu's Metal
//! renderer: the drawable so far is cropped to the element, mirrored past it
//! and downscaled as Skia does, blurred with `MPSImageGaussianBlur`, then
//! drawn back clipped to the element's rounded rect under its tint.
//!
//! Reading the drawable ends the render pass, which loses a memoryless depth
//! buffer, so a scene with a backdrop blur is drawn in paint order without
//! the opaque quad pre-pass (see `frame.rs`).

use std::{mem, ptr::NonNull};

use anyhow::{Context as _, Result};
use gpui::{DevicePixels, PolychromeSprite, Scene, Size, backdrop_blur_radius, size};
use objc2::{
    class, msg_send,
    rc::{Allocated, Retained},
    runtime::{AnyObject, ProtocolObject},
};
use objc2_foundation::NSString;
use objc2_metal::{
    MTLCommandBuffer, MTLCommandEncoder, MTLDevice, MTLLibrary, MTLLoadAction, MTLPixelFormat,
    MTLPrimitiveType, MTLRenderCommandEncoder, MTLRenderPassDescriptor,
    MTLRenderPipelineDescriptor, MTLRenderPipelineState, MTLStorageMode, MTLStoreAction,
    MTLTexture, MTLTextureDescriptor, MTLTextureUsage, MTLViewport,
};

use crate::fast::rounded_clip::{self, Clip};
use crate::metal_renderer::{
    GlobalInputIndex, InstanceBindings, MetalRenderer, SpriteInputIndex, build_pipeline_state,
};

#[link(name = "MetalPerformanceShaders", kind = "framework")]
unsafe extern "C" {}

const SCRATCH_RELEASE_AFTER_IDLE_FRAMES: u32 = 30;
const MAX_TEXTURE_PAIRS: usize = 4;
const MAX_TEXTURE_BYTES: usize = 32 * 1024 * 1024;
const TEXTURE_SIZE_QUANTUM: usize = 64;
const MAX_KERNELS: usize = 4;
const MPS_IMAGE_EDGE_MODE_CLAMP: usize = 1;
const SOURCE_RECT_INDEX: usize = 5;

/// Skia blurs with a sigma of at most 4 (SkImageFilterTypes.cpp `FilterResult::Builder::blur`). A larger blur halves
/// the backdrop `levels` times about its center, rounds the last level out to whole pixels, blurs that and scales back
/// up bilinearly.
const MAX_SKIA_SIGMA: f32 = 4.0;
const MAX_DOWNSCALE_LEVELS: usize = 5;

/// The render pass a scene is encoded into; a backdrop blur ends it and starts the next on the same target.
pub(crate) struct Pass<'a> {
    pub(crate) encoder: Retained<ProtocolObject<dyn MTLRenderCommandEncoder>>,
    pub(crate) command_buffer: &'a ProtocolObject<dyn MTLCommandBuffer>,
    pub(crate) texture: &'a ProtocolObject<dyn MTLTexture>,
    pub(crate) depth_texture: Retained<ProtocolObject<dyn MTLTexture>>,
}

pub(crate) struct Backdrop {
    blur_pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    downscale_pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    /// Scratch and blurred textures of one size, least recently used first.
    textures: Vec<[Retained<ProtocolObject<dyn MTLTexture>>; 2]>,
    /// `MPSImageGaussianBlur` kernels by sigma, least recently used first.
    kernels: Vec<(f32, Retained<AnyObject>)>,
    idle_frames: u32,
}

impl Backdrop {
    pub(crate) fn new(
        device: &ProtocolObject<dyn MTLDevice>,
        library: &ProtocolObject<dyn MTLLibrary>,
    ) -> Result<Self> {
        let blur_pipeline = build_pipeline_state(
            device,
            library,
            "backdrop_blur",
            "polychrome_sprite_vertex",
            "backdrop_blur_fragment",
            MTLPixelFormat::BGRA8Unorm,
            true,
        )?;
        let descriptor = MTLRenderPipelineDescriptor::new();
        descriptor.setLabel(Some(&NSString::from_str("backdrop_downscale")));
        let function = |name: &str| {
            library
                .newFunctionWithName(&NSString::from_str(name))
                .with_context(|| format!("locating function {name}"))
        };
        descriptor.setVertexFunction(Some(&*function("backdrop_downscale_vertex")?));
        descriptor.setFragmentFunction(Some(&*function("backdrop_downscale_fragment")?));
        // SAFETY: Index zero is within the pipeline's color attachment array.
        unsafe { descriptor.colorAttachments().objectAtIndexedSubscript(0) }
            .setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        let downscale_pipeline = device
            .newRenderPipelineStateWithDescriptor_error(&descriptor)
            .context("creating backdrop_downscale render pipeline")?;
        Ok(Self {
            blur_pipeline,
            downscale_pipeline,
            textures: Vec::new(),
            kernels: Vec::new(),
            idle_frames: 0,
        })
    }

    /// Frees the scratch textures and kernels once frames stop blurring.
    pub(crate) fn end_frame(&mut self, blurred: bool) {
        if blurred {
            self.idle_frames = 0;
            return;
        }
        self.idle_frames = self.idle_frames.saturating_add(1);
        if self.idle_frames >= SCRATCH_RELEASE_AFTER_IDLE_FRAMES {
            self.textures.clear();
            self.kernels.clear();
        }
    }

    fn textures(
        &mut self,
        device: &ProtocolObject<dyn MTLDevice>,
        needed_width: usize,
        needed_height: usize,
        drawable: &ProtocolObject<dyn MTLTexture>,
    ) -> Result<[Retained<ProtocolObject<dyn MTLTexture>>; 2]> {
        let width = needed_width.div_ceil(TEXTURE_SIZE_QUANTUM) * TEXTURE_SIZE_QUANTUM;
        let height = needed_height.div_ceil(TEXTURE_SIZE_QUANTUM) * TEXTURE_SIZE_QUANTUM;
        let bytes = |pair: &[Retained<ProtocolObject<dyn MTLTexture>>; 2]| pair[0].width() * pair[0].height() * 8;
        if let Some(index) = self
            .textures
            .iter()
            .position(|pair| pair[0].width() == width && pair[0].height() == height)
        {
            let pair = self.textures.remove(index);
            self.textures.push(pair.clone());
            return Ok(pair);
        }
        let needed_bytes = width * height * 8;
        let budget = (drawable.width() * drawable.height() * 16)
            .min(MAX_TEXTURE_BYTES)
            .max(needed_bytes);
        while !self.textures.is_empty()
            && (self.textures.len() >= MAX_TEXTURE_PAIRS
                || self.textures.iter().map(bytes).sum::<usize>() + needed_bytes > budget)
        {
            self.textures.remove(0);
        }
        let descriptor = MTLTextureDescriptor::new();
        // SAFETY: The size is at most a quantum past a crop of an existing render target.
        unsafe {
            descriptor.setWidth(width);
            descriptor.setHeight(height);
        }
        descriptor.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        descriptor.setStorageMode(MTLStorageMode::Private);
        descriptor.setUsage(MTLTextureUsage::ShaderRead | MTLTextureUsage::RenderTarget);
        let scratch = device
            .newTextureWithDescriptor(&descriptor)
            .context("allocating backdrop scratch texture")?;
        descriptor.setUsage(MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite);
        let blurred = device
            .newTextureWithDescriptor(&descriptor)
            .context("allocating backdrop blur texture")?;
        let pair = [scratch, blurred];
        self.textures.push(pair.clone());
        Ok(pair)
    }

    fn kernel(&mut self, device: &ProtocolObject<dyn MTLDevice>, sigma: f32) -> Result<Retained<AnyObject>> {
        if let Some(index) = self.kernels.iter().position(|(cached, _)| (cached - sigma).abs() < 0.01) {
            let entry = self.kernels.remove(index);
            let kernel = entry.1.clone();
            self.kernels.push(entry);
            return Ok(kernel);
        }
        // SAFETY: MPSImageGaussianBlur's designated initializer takes a device and a float sigma.
        let kernel: Option<Retained<AnyObject>> = unsafe {
            let allocated: Allocated<AnyObject> = msg_send![class!(MPSImageGaussianBlur), alloc];
            msg_send![allocated, initWithDevice: device, sigma: sigma]
        };
        let kernel = kernel.with_context(|| format!("creating a gaussian blur kernel with sigma {sigma}"))?;
        // The default zero edge mode bleeds transparent black in from the scratch border.
        // SAFETY: `edgeMode` is an NSUInteger property of every MPSKernel.
        let _: () = unsafe { msg_send![&*kernel, setEdgeMode: MPS_IMAGE_EDGE_MODE_CLAMP] };
        if self.kernels.len() >= MAX_KERNELS {
            self.kernels.remove(0);
        }
        self.kernels.push((sigma, kernel.clone()));
        Ok(kernel)
    }
}

/// Whether `scene` or a scene nested in it paints a backdrop blur.
pub(crate) fn has_backdrop_blur(scene: &Scene) -> bool {
    scene
        .polychrome_sprites
        .iter()
        .any(|sprite| backdrop_blur_radius(sprite).is_some())
        || scene
            .layers
            .frames
            .iter()
            .filter_map(|frame| frame.content.scene())
            .any(has_backdrop_blur)
}

/// Blurs what `pass` drew so far beneath each sprite of `range`, all backdrop blurs, and draws it back.
pub(crate) fn draw(
    renderer: &mut MetalRenderer,
    sprites: &[PolychromeSprite],
    range: std::ops::Range<usize>,
    instance_bindings: &InstanceBindings,
    pass: &mut Pass,
    state: &EncoderState,
) -> Result<()> {
    // CAMetalLayer can still vend a pooled framebuffer-only drawable after the flag is cleared.
    if pass.texture.isFramebufferOnly() {
        return Ok(());
    }
    for index in range {
        let sprite = &sprites[index];
        let blur_radius = backdrop_blur_radius(sprite).context("a backdrop blur sprite")?;
        let (width, height) = (pass.texture.width() as i64, pass.texture.height() as i64);
        let bounds = sprite.bounds;
        let region = [
            (bounds.origin.x.0.round() as i64).max(0),
            (bounds.origin.y.0.round() as i64).max(0),
            ((bounds.origin.x.0 + bounds.size.width.0).round() as i64).min(width),
            ((bounds.origin.y.0 + bounds.size.height.0).round() as i64).min(height),
        ];
        let [left, top, right, bottom] = region;
        if right <= left || bottom <= top {
            continue;
        }
        let downscale = Downscale::new(blur_radius.max(1.0), region);
        // The gaussian reaches about 3 sigma: the scratch holds the image and that much mirrored around it.
        let padding = (downscale.sigma * 3.0).ceil() as i64 + 2;
        let device = renderer.device.clone();
        let kernel = renderer.backdrop.kernel(&device, downscale.sigma)?;
        let [scratch, blurred] = renderer.backdrop.textures(
            &device,
            (downscale.image[2] - downscale.image[0] + 2 * padding) as usize,
            (downscale.image[3] - downscale.image[1] + 2 * padding) as usize,
            pass.texture,
        )?;
        pass.encoder.endEncoding();

        // The whole scratch is written, so the blur never samples stale texels.
        let image = downscale.image.map(|value| value as i32);
        let origin = [image[0] - padding as i32, image[1] - padding as i32];
        let levels = downscale.levels as i32;
        let mirror = scratch_encoder(pass.command_buffer, &scratch)?;
        mirror.setRenderPipelineState(&renderer.backdrop.downscale_pipeline);
        // SAFETY: Metal copies each live value, which matches backdrop_downscale_fragment's arguments.
        unsafe {
            mirror.setFragmentBytes_length_atIndex(NonNull::from(&image).cast(), mem::size_of_val(&image), 0);
            mirror.setFragmentBytes_length_atIndex(NonNull::from(&origin).cast(), mem::size_of_val(&origin), 1);
            mirror.setFragmentBytes_length_atIndex(NonNull::from(&levels).cast(), mem::size_of_val(&levels), 2);
            mirror.setFragmentBytes_length_atIndex(
                NonNull::from(&downscale.steps).cast(),
                mem::size_of_val(&downscale.steps),
                3,
            );
            mirror.setFragmentTexture_atIndex(Some(pass.texture), 0);
            mirror.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3);
        }
        mirror.endEncoding();
        // SAFETY: MPSUnaryImageKernel's encode method takes a command buffer and two textures of one size and format.
        let _: () = unsafe {
            msg_send![
                &*kernel,
                encodeToCommandBuffer: pass.command_buffer,
                sourceTexture: &*scratch,
                destinationTexture: &*blurred
            ]
        };

        pass.encoder = crate::metal_renderer::new_command_encoder_for_texture(
            pass.command_buffer,
            pass.texture,
            &pass.depth_texture,
            state.viewport_size,
            None,
        )?;
        state.restore(renderer, &pass.encoder)?;
        // The blurred image's pixels are `downscale.scale` drawable pixels each, its image pixels start at the crop.
        let source_rect = [
            left as f32 - padding as f32 * downscale.scale[0],
            top as f32 - padding as f32 * downscale.scale[1],
            blurred.width() as f32 * downscale.scale[0],
            blurred.height() as f32 * downscale.scale[1],
        ];
        let unit_size: Size<DevicePixels> = size(DevicePixels(1), DevicePixels(1));
        let encoder = &pass.encoder;
        encoder.setRenderPipelineState(&renderer.backdrop.blur_pipeline);
        let sprites_binding = &instance_bindings.polychrome_sprites;
        // SAFETY: The sprite instances and copied values match polychrome_sprite_vertex's and
        // backdrop_blur_fragment's layouts and slots; Metal retains the buffer and texture.
        unsafe {
            encoder.setVertexBuffer_offset_atIndex(
                Some(&sprites_binding.buffer),
                sprites_binding.offset,
                SpriteInputIndex::Sprites as usize,
            );
            encoder.setVertexBytes_length_atIndex(
                NonNull::from(&unit_size).cast(),
                mem::size_of_val(&unit_size),
                SpriteInputIndex::AtlasTextureSize as usize,
            );
            encoder.setFragmentBuffer_offset_atIndex(
                Some(&sprites_binding.buffer),
                sprites_binding.offset,
                SpriteInputIndex::Sprites as usize,
            );
            encoder.setFragmentBytes_length_atIndex(
                NonNull::from(&source_rect).cast(),
                mem::size_of_val(&source_rect),
                SOURCE_RECT_INDEX,
            );
            encoder.setFragmentTexture_atIndex(Some(&blurred), SpriteInputIndex::AtlasTexture as usize);
            encoder.drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(
                MTLPrimitiveType::TriangleStrip,
                0,
                4,
                1,
                index,
            );
        }
    }
    Ok(())
}

/// What a pass's encoder is set up with between batches, set again on the encoder that resumes it.
pub(crate) struct EncoderState<'a> {
    pub(crate) viewport_size: Size<DevicePixels>,
    pub(crate) depth_scale: f32,
    pub(crate) depth: f64,
    pub(crate) clips: &'a [Clip],
}

impl EncoderState<'_> {
    fn restore(
        &self,
        renderer: &MetalRenderer,
        encoder: &ProtocolObject<dyn MTLRenderCommandEncoder>,
    ) -> Result<()> {
        // SAFETY: Metal copies both values, which match every vertex shader's
        // `GlobalInputIndex_ViewportSize` and `GlobalInputIndex_DepthScale` arguments.
        unsafe {
            encoder.setVertexBytes_length_atIndex(
                NonNull::from(&self.viewport_size).cast(),
                mem::size_of_val(&self.viewport_size),
                GlobalInputIndex::ViewportSize as usize,
            );
            encoder.setVertexBytes_length_atIndex(
                NonNull::from(&self.depth_scale).cast(),
                mem::size_of_val(&self.depth_scale),
                GlobalInputIndex::DepthScale as usize,
            );
        }
        encoder.setDepthStencilState(Some(&renderer.depth_test_state));
        encoder.setViewport(MTLViewport {
            originX: 0.0,
            originY: 0.0,
            width: i32::from(self.viewport_size.width) as f64,
            height: i32::from(self.viewport_size.height) as f64,
            znear: self.depth,
            zfar: self.depth,
        });
        rounded_clip::default_mask(encoder);
        rounded_clip::bind(encoder, self.clips, &renderer.device)
    }
}

fn scratch_encoder(
    command_buffer: &ProtocolObject<dyn MTLCommandBuffer>,
    scratch: &ProtocolObject<dyn MTLTexture>,
) -> Result<Retained<ProtocolObject<dyn MTLRenderCommandEncoder>>> {
    let descriptor = MTLRenderPassDescriptor::new();
    // SAFETY: Index zero is within the render pass's color attachment array.
    let attachment = unsafe { descriptor.colorAttachments().objectAtIndexedSubscript(0) };
    attachment.setTexture(Some(scratch));
    attachment.setLoadAction(MTLLoadAction::DontCare);
    attachment.setStoreAction(MTLStoreAction::Store);
    command_buffer
        .renderCommandEncoderWithDescriptor(&descriptor)
        .context("creating backdrop scratch encoder")
}

struct Downscale {
    levels: usize,
    /// Per level and axis: the (scale, offset, lowest texel, highest texel) mapping its texel centers onto the level above.
    steps: [[f32; 4]; 2 * MAX_DOWNSCALE_LEVELS],
    /// The crop in the pixels the blur reads: the drawable's at level 0, else the smallest level's.
    image: [i64; 4],
    /// Drawable pixels per pixel of the blurred image.
    scale: [f32; 2],
    sigma: f32,
}

impl Downscale {
    fn new(sigma: f32, region: [i64; 4]) -> Self {
        let levels = downscale_levels(MAX_SKIA_SIGMA / sigma).min(MAX_DOWNSCALE_LEVELS);
        let mut downscale = Downscale {
            levels,
            steps: [[0.0; 4]; 2 * MAX_DOWNSCALE_LEVELS],
            image: region,
            scale: [1.0, 1.0],
            sigma,
        };
        if levels == 0 {
            return downscale;
        }
        for axis in 0..2 {
            let (low, high) = (region[axis] as f32, region[axis + 2] as f32);
            let (mut left, mut right) = (low, high);
            let (mut texel_left, mut clamp) = (0.0, [low, high - 1.0]);
            for level in 1..=levels {
                // `scale_about_center` leaves every level after the first centered on 0.
                let center = (left + right) / 2.0;
                let (mut next_left, mut next_right) = ((left - center) * 0.5, (right - center) * 0.5);
                if level == levels {
                    (next_left, next_right) = (next_left.floor(), next_right.ceil());
                }
                let scale = (right - left) / (next_right - next_left);
                let next_texel_left = next_left.floor();
                let offset = (next_texel_left - next_left) * scale + left - texel_left - 0.5;
                downscale.steps[(level - 1) * 2 + axis] = [scale, offset, clamp[0], clamp[1]];
                (left, right, texel_left) = (next_left, next_right, next_texel_left);
                clamp = [0.0, next_right.ceil() - next_texel_left - 1.0];
            }
            downscale.image[axis] = 0;
            downscale.image[axis + 2] = (right - left) as i64;
            downscale.scale[axis] = (high - low) / (right - left);
        }
        downscale.sigma = (sigma / downscale.scale[0]).min(MAX_SKIA_SIGMA);
        downscale
    }
}

/// SkImageFilterTypes.cpp `downscale_step_count`: halvings until the scale is reached, the last one dropped when it
/// would barely scale.
fn downscale_levels(scale: f32) -> usize {
    if scale >= 1.0 {
        return 0;
    }
    let mut steps = (1.0 / scale).ceil().log2().ceil() as i32;
    let final_step_scale = scale * (1 << (steps - 1)) as f32;
    let limit = if steps == 1 { 1.0 - 1e-3 } else { 0.9 };
    if final_step_scale >= limit {
        steps -= 1;
    }
    steps as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blur_above_sigma_4_runs_on_a_backdrop_halved_until_it_is_at_most_4() {
        let frosted = Downscale::new(24.0, [100, 50, 302, 150]);
        assert_eq!(frosted.levels, 3);
        // 202 / 8 about the center is -12.625..12.625, rounded out to 26 pixels; 100 / 8 to 14.
        assert_eq!(frosted.image, [0, 0, 26, 14]);
        assert_eq!(frosted.scale, [202.0 / 26.0, 100.0 / 14.0]);
        assert_eq!(frosted.sigma, 24.0 * 26.0 / 202.0);
        // -50.5..50.5 starts the first level mid-pixel: its texel 0 centers on the crop's left edge, between 99 and 100.
        assert_eq!(frosted.steps[0], [2.0, 98.5, 100.0, 301.0]);
        assert_eq!(frosted.steps[2], [2.0, -1.5, 0.0, 101.0]);
        assert_eq!(Downscale::new(4.0, [0, 0, 10, 10]).levels, 0);
        assert_eq!(downscale_levels(4.0 / 8.4), 1, "a last halving that barely scales is dropped");
    }
}
