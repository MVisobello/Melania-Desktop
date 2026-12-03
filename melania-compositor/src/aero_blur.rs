//! Experimental GPU-only backdrop for the nested compositor.
//! No screenshots, CPU readback or host compositor access. Keep opt-in
//! until actual pixel orientation, masking and frame cost are verified.
use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            Bind, Color32F, Frame, Offscreen, Renderer,
            element::surface::WaylandSurfaceRenderElement,
            gles::{GlesError, GlesFrame, GlesRenderer, GlesTexProgram, GlesTexture,
                   Uniform, UniformName, UniformType},
            utils::draw_render_elements,
        },
    },
    utils::{Physical, Rectangle, Size, Transform},
};

const SHADER: &str = r#"
//_DEFINES
#ifdef EXTERNAL
#extension GL_OES_EGL_image_external : require
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif
precision mediump float;
varying vec2 v_coords;
uniform float alpha;
uniform float dx;
uniform float dy;
#ifdef DEBUG_FLAGS
uniform float tint;
#endif
void main() {
    // Symmetric 3x3 binomial kernel; sample actual underlying scene pixels.
    vec2 p = v_coords;
    vec4 c = texture2D(tex, p) * 4.0;
    c += 2.0 * (texture2D(tex, p + vec2(dx, 0.0)) +
                texture2D(tex, p - vec2(dx, 0.0)) +
                texture2D(tex, p + vec2(0.0, dy)) +
                texture2D(tex, p - vec2(0.0, dy)));
    c += texture2D(tex, p + vec2(dx, dy)) +
         texture2D(tex, p + vec2(dx, -dy)) +
         texture2D(tex, p + vec2(-dx, dy)) +
         texture2D(tex, p - vec2(dx, dy));
    c /= 16.0;
#ifdef NO_ALPHA
    c.a = 1.0;
#endif
#ifdef DEBUG_FLAGS
    c.rgb = mix(c.rgb, vec3(0.0, c.a, 0.0), tint * 0.2);
#endif
    gl_FragColor = c * alpha;
}
"#;

pub fn enabled(prefs:&melania_config::Preferences, size:Size<i32,Physical>) -> bool {
    std::env::var("MELANIA_EXPERIMENTAL_AERO_BLUR").as_deref()==Ok("1")
        && std::env::var("LIBGL_ALWAYS_SOFTWARE").as_deref()!=Ok("1")
        && !std::env::var("GALLIUM_DRIVER").is_ok_and(|v|v=="llvmpipe"||v=="softpipe")
        && prefs.aero_glass_band().is_some() && prefs.blur_strength>0
        && size.w>0 && size.h>0
        && i64::from(size.w)*i64::from(size.h)<=1920*1080
}

pub struct Backdrop {
    program: GlesTexProgram,
    texture: GlesTexture,
    size: Size<i32,Physical>,
}
impl Backdrop {
    pub fn new(renderer:&mut GlesRenderer,size:Size<i32,Physical>)->Result<Self,GlesError>{
        let program=renderer.compile_custom_texture_shader(SHADER,&[
            UniformName::new("dx",UniformType::_1f),
            UniformName::new("dy",UniformType::_1f),
        ])?;
        let texture=<GlesRenderer as Offscreen<GlesTexture>>::create_buffer(
            renderer,Fourcc::Argb8888,(size.w,size.h).into())?;
        Ok(Self{program,texture,size})
    }
    pub fn size(&self)->Size<i32,Physical>{self.size}
    pub fn capture(&mut self,renderer:&mut GlesRenderer,
        elements:&[WaylandSurfaceRenderElement<GlesRenderer>],output_scale:f64)->Result<(),GlesError>{
        let mut target=<GlesRenderer as Bind<GlesTexture>>::bind(renderer,&mut self.texture)?;
        let damage=Rectangle::from_size(self.size);
        let mut frame=renderer.render(&mut target,self.size,Transform::Normal)?;
        frame.clear(Color32F::new(0.035,0.08,0.18,1.0),&[damage])?;
        draw_render_elements(&mut frame,output_scale,elements,&[damage])?;
        frame.finish()?;
        Ok(())
    }
    pub fn paint(&self,frame:&mut GlesFrame<'_, '_>,regions:&[Rectangle<i32,Physical>],
        strength:u8)->Result<(),GlesError>{
        let radius=1.0+f32::from(strength.min(100))*0.075;
        let src=Rectangle::from_size((f64::from(self.size.w),f64::from(self.size.h)).into());
        let dst=Rectangle::from_size(self.size);
        frame.render_texture_from_to(&self.texture,src,dst,regions,&[],
            Transform::Normal,1.0,Some(&self.program),&[
                Uniform::new("dx",radius/self.size.w as f32),
                Uniform::new("dy",radius/self.size.h as f32),
            ])?;
        Ok(())
    }
}
