//! 玻璃背景在 GPU 中归约为四个字节，通过 PBO 与 fence 异步读取。
use super::program::{Program, Shader};
use crate::{ErrorKind, GlassAppearance};
use glow::HasContext;
use std::{
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};

const VERTEX: &str = r#"
void main() {
    vec2 position = vec2(float((gl_VertexID << 1) & 2), float(gl_VertexID & 2));
    gl_Position = vec4(position * 2.0 - 1.0, 0.0, 1.0);
}
"#;
const FRAGMENT: &str = r#"
uniform sampler2D background;
uniform vec4 bounds;
uniform vec4 sourceRect;
out vec4 result;
float luminance(vec2 position) {
    vec2 uv = (position - sourceRect.xy) / sourceRect.zw;
    uv.y = 1.0 - uv.y;
    return dot(texture(background, uv).rgb, vec3(0.2126, 0.7152, 0.0722));
}
void main() {
    float sum = 0.0;
    float detail = 0.0;
    float darkCount = 0.0;
    for (int y = 0; y < 4; ++y) {
        for (int x = 0; x < 12; ++x) {
            vec2 p = bounds.xy - bounds.zw + vec2((float(x) + 0.5) / 12.0, (float(y) + 0.5) / 4.0) * bounds.zw * 2.0;
            float l = luminance(p);
            sum += l;
            detail += abs(l - luminance(p + vec2(4.0, 0.0))) + abs(l - luminance(p + vec2(0.0, 4.0)));
            darkCount += 1.0 - step(0.32, l);
        }
    }
    result = vec4(sum / 48.0, clamp(detail / 48.0 * 4.0, 0.0, 1.0), darkCount / 48.0, 1.0);
}
"#;

#[derive(Debug)]
struct Pending {
    buffer: glow::Buffer,
    fence: glow::Fence,
}
#[derive(Debug)]
struct Surface {
    pending: Option<Pending>,
    sampled_at: Instant,
    updated_at: Instant,
    dark: bool,
    value: GlassAppearance,
}

/// 上下文私有的 1×1 分析目标，每个表面最多一个在途读取。
#[derive(Debug)]
pub struct Analysis {
    gl: Rc<glow::Context>,
    program: Program,
    framebuffer: glow::Framebuffer,
    texture: glow::Texture,
    vao: glow::VertexArray,
    surfaces: HashMap<[i32; 4], Surface>,
}

impl Analysis {
    pub fn new(gl: &Rc<glow::Context>) -> Result<Self, ErrorKind> {
        let version = gl.version();
        if version.major < 3 || (!version.is_embedded && version.major == 3 && version.minor < 3) {
            return Err(ErrorKind::UnsupportedOperation);
        }
        let prefix = if version.is_embedded {
            "#version 300 es\nprecision highp float;\n"
        } else {
            "#version 330 core\n"
        };
        let shaders = [
            Shader::new(gl, &format!("{prefix}{VERTEX}"), glow::VERTEX_SHADER)?,
            Shader::new(gl, &format!("{prefix}{FRAGMENT}"), glow::FRAGMENT_SHADER)?,
        ];
        let program = Program::new(gl, &shaders, &[])?;
        // SAFETY: 构造由渲染线程调用，GL 上下文当前且所有资源属于此上下文。
        unsafe {
            let framebuffer = gl.create_framebuffer().map_err(ErrorKind::RenderTargetError)?;
            let texture = match gl.create_texture() {
                Ok(value) => value,
                Err(error) => {
                    gl.delete_framebuffer(framebuffer);
                    return Err(ErrorKind::RenderTargetError(error));
                }
            };
            let vao = match gl.create_vertex_array() {
                Ok(value) => value,
                Err(error) => {
                    gl.delete_texture(texture);
                    gl.delete_framebuffer(framebuffer);
                    return Err(ErrorKind::RenderTargetError(error));
                }
            };
            let old_fbo = gl.get_parameter_framebuffer(glow::DRAW_FRAMEBUFFER_BINDING);
            let old_texture = gl.get_parameter_texture(glow::TEXTURE_BINDING_2D);
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                1,
                1,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(None),
            );
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::NEAREST as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::NEAREST as i32);
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(framebuffer));
            gl.framebuffer_texture_2d(
                glow::DRAW_FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(texture),
                0,
            );
            let status = gl.check_framebuffer_status(glow::DRAW_FRAMEBUFFER);
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, old_fbo);
            gl.bind_texture(glow::TEXTURE_2D, old_texture);
            if status != glow::FRAMEBUFFER_COMPLETE {
                gl.delete_vertex_array(vao);
                gl.delete_texture(texture);
                gl.delete_framebuffer(framebuffer);
                return Err(ErrorKind::RenderTargetError(format!("玻璃分析目标不完整 {status}")));
            }
            Ok(Self {
                gl: gl.clone(),
                program,
                framebuffer,
                texture,
                vao,
                surfaces: HashMap::new(),
            })
        }
    }

    pub fn update(
        &mut self,
        texture: glow::Texture,
        bounds: [f32; 4],
        source: [f32; 4],
        theme_dark: bool,
        adaptive: bool,
        reduced_motion: bool,
    ) -> GlassAppearance {
        let now = Instant::now();
        let key = bounds.map(|value| value.round() as i32);
        if !self.surfaces.contains_key(&key) && self.surfaces.len() >= 32 {
            let oldest = self
                .surfaces
                .iter()
                .min_by_key(|(_, surface)| surface.updated_at)
                .map(|(key, _)| *key);
            if let Some(mut removed) = oldest.and_then(|key| self.surfaces.remove(&key)) {
                self.release_pending(removed.pending.take());
            }
        }
        let mut surface = self.surfaces.remove(&key).unwrap_or_else(|| Surface {
            pending: None,
            sampled_at: now - Duration::from_secs(1),
            updated_at: now,
            dark: theme_dark,
            value: GlassAppearance {
                bounds,
                darkness: f32::from(u8::from(theme_dark)),
                luminance: if theme_dark { 0.1 } else { 0.9 },
                ..Default::default()
            },
        });
        let reading_sample = surface.pending.is_some();
        if let Some(pending) = surface.pending.take() {
            // SAFETY: fence 与 PBO 均在此上下文创建，超时设为零，只读取已完成的四字节结果。
            let status = unsafe { self.gl.client_wait_sync(pending.fence, 0, 0) };
            if matches!(status, glow::ALREADY_SIGNALED | glow::CONDITION_SATISFIED) {
                let mut pixel = [0u8; 4];
                let mut valid = false;
                unsafe {
                    let old = self.gl.get_parameter_buffer(glow::PIXEL_PACK_BUFFER_BINDING);
                    self.gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(pending.buffer));
                    let mapped = self
                        .gl
                        .map_buffer_range(glow::PIXEL_PACK_BUFFER, 0, 4, glow::MAP_READ_BIT);
                    if mapped.is_null() {
                        log::warn!("玻璃统计缓冲无法映射");
                    } else {
                        std::ptr::copy_nonoverlapping(mapped, pixel.as_mut_ptr(), 4);
                        self.gl.unmap_buffer(glow::PIXEL_PACK_BUFFER);
                        valid = true;
                    }
                    self.gl.bind_buffer(glow::PIXEL_PACK_BUFFER, old);
                }
                self.release_pending(Some(pending));
                if valid {
                    surface.value.luminance = f32::from(pixel[0]) / 255.;
                    surface.value.detail = f32::from(pixel[1]) / 255.;
                    let dark_fraction = f32::from(pixel[2]) / 255.;
                    surface.value.dark_fraction = dark_fraction;
                    if adaptive {
                        if surface.value.luminance < 0.26 && dark_fraction > 0.75 {
                            surface.dark = true;
                        } else if surface.value.luminance > 0.35 || dark_fraction < 0.40 {
                            surface.dark = false;
                        }
                    } else {
                        surface.dark = theme_dark;
                    }
                }
            } else if status == glow::WAIT_FAILED {
                self.release_pending(Some(pending));
                log::warn!("玻璃分析同步失败");
            } else {
                surface.pending = Some(pending);
            }
        }
        if !adaptive {
            surface.dark = theme_dark;
        }
        let elapsed = now.duration_since(surface.updated_at).as_secs_f32();
        let target = f32::from(u8::from(surface.dark));
        let amount = if reduced_motion {
            1.
        } else {
            1. - (-elapsed / 0.16).exp()
        };
        surface.value.darkness += (target - surface.value.darkness) * amount;
        if (target - surface.value.darkness).abs() < 0.003 {
            surface.value.darkness = target;
        }
        surface.updated_at = now;
        // A frame requested to finish an asynchronous read must be able to settle.
        // On a slow renderer, immediately sampling again would keep requesting frames forever.
        if !reading_sample && now.duration_since(surface.sampled_at) >= Duration::from_millis(80) {
            match self.sample(texture, bounds, source) {
                Ok(pending) => {
                    surface.pending = Some(pending);
                    surface.sampled_at = now;
                }
                Err(error) => log::warn!("玻璃背景采样失败: {error}"),
            }
        }
        surface.value.animating =
            surface.pending.is_some() || (target - surface.value.darkness).abs() > 0.003;
        let value = surface.value;
        self.surfaces.insert(key, surface);
        crate::glass::publish(value);
        value
    }

    fn sample(&self, texture: glow::Texture, bounds: [f32; 4], source: [f32; 4]) -> Result<Pending, String> {
        let gl = &self.gl;
        // SAFETY: 分析发生于渲染命令执行期间，保存并恢复所有修改的 GL 状态。
        unsafe {
            let old_draw = gl.get_parameter_framebuffer(glow::DRAW_FRAMEBUFFER_BINDING);
            let old_read = gl.get_parameter_framebuffer(glow::READ_FRAMEBUFFER_BINDING);
            let old_program = gl.get_parameter_program(glow::CURRENT_PROGRAM);
            let old_vao = gl.get_parameter_vertex_array(glow::VERTEX_ARRAY_BINDING);
            let old_pack = gl.get_parameter_buffer(glow::PIXEL_PACK_BUFFER_BINDING);
            let old_active = gl.get_parameter_i32(glow::ACTIVE_TEXTURE) as u32;
            gl.active_texture(glow::TEXTURE0 + 3);
            let old_texture = gl.get_parameter_texture(glow::TEXTURE_BINDING_2D);
            let mut viewport = [0; 4];
            gl.get_parameter_i32_slice(glow::VIEWPORT, &mut viewport);
            let caps = [
                glow::BLEND,
                glow::SCISSOR_TEST,
                glow::DEPTH_TEST,
                glow::STENCIL_TEST,
                glow::CULL_FACE,
            ]
            .map(|cap| (cap, gl.is_enabled(cap)));
            let result = (|| {
                let buffer = gl.create_buffer()?;
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.framebuffer));
                gl.viewport(0, 0, 1, 1);
                for (cap, _) in caps {
                    gl.disable(cap);
                }
                self.program.bind();
                gl.bind_vertex_array(Some(self.vao));
                gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                gl.uniform_1_i32(self.program.uniform_location("background").as_ref(), 3);
                gl.uniform_4_f32_slice(self.program.uniform_location("bounds").as_ref(), &bounds);
                gl.uniform_4_f32_slice(self.program.uniform_location("sourceRect").as_ref(), &source);
                gl.draw_arrays(glow::TRIANGLES, 0, 3);
                gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(buffer));
                gl.buffer_data_size(glow::PIXEL_PACK_BUFFER, 4, glow::STREAM_READ);
                gl.read_pixels(
                    0,
                    0,
                    1,
                    1,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelPackData::BufferOffset(0),
                );
                match gl.fence_sync(glow::SYNC_GPU_COMMANDS_COMPLETE, 0) {
                    Ok(fence) => Ok(Pending { buffer, fence }),
                    Err(error) => {
                        gl.delete_buffer(buffer);
                        Err(error)
                    }
                }
            })();
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, old_pack);
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, old_draw);
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, old_read);
            gl.viewport(viewport[0], viewport[1], viewport[2], viewport[3]);
            gl.use_program(old_program);
            gl.bind_vertex_array(old_vao);
            gl.bind_texture(glow::TEXTURE_2D, old_texture);
            gl.active_texture(old_active);
            for (cap, enabled) in caps {
                if enabled {
                    gl.enable(cap);
                } else {
                    gl.disable(cap);
                }
            }
            result
        }
    }
    fn release_pending(&self, pending: Option<Pending>) {
        if let Some(pending) = pending {
            // SAFETY: 资源属于当前 renderer，尚未被其它对象释放。
            unsafe {
                self.gl.delete_sync(pending.fence);
                self.gl.delete_buffer(pending.buffer);
            }
        }
    }
}
impl Drop for Analysis {
    fn drop(&mut self) {
        let entries = std::mem::take(&mut self.surfaces);
        for (_, surface) in entries {
            self.release_pending(surface.pending);
        }
        // SAFETY: 与 renderer 一起在当前上下文销毁。
        unsafe {
            self.gl.delete_framebuffer(self.framebuffer);
            self.gl.delete_texture(self.texture);
            self.gl.delete_vertex_array(self.vao);
        }
    }
}
