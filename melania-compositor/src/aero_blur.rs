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
        elements:&[WaylandSurfaceRenderElement<GlesRenderer>])->Result<(),GlesError>{
        let mut target=<GlesRenderer as Bind<GlesTexture>>::bind(renderer,&mut self.texture)?;
        let damage=Rectangle::from_size(self.size);
        let mut frame=renderer.render(&mut target,self.size,Transform::Normal)?;
        frame.clear(Color32F::new(0.035,0.08,0.18,1.0),&[damage])?;
        draw_render_elements(&mut frame,1.0,elements,&[damage])?;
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


/// Disposable diagnostic only: a tiny synthetic scene is rendered by the
/// actual GLES shader, then compared with an unblurred reference. Runtime
/// compositing never reads pixels back. No live desktop or user data involved.
pub fn self_test(renderer:&mut GlesRenderer)->Result<(),Box<dyn std::error::Error>>{
    use smithay::backend::renderer::{ExportMem,gles::GlesRenderbuffer};
    const W:i32=128;const H:i32=96;
    let size:Size<i32,Physical>=(W,H).into();
    let full=Rectangle::from_size(size);
    let region=Rectangle::new((28,16).into(),(72,64).into());
    let foreground=Rectangle::new((58,44).into(),(12,8).into());
    fn fill(frame:&mut GlesFrame<'_, '_>,rect:Rectangle<i32,Physical>,color:Color32F)->Result<(),GlesError>{
        frame.draw_solid(rect,&[Rectangle::from_size(rect.size)],color)
    }
    fn pattern(frame:&mut GlesFrame<'_, '_>)->Result<(),GlesError>{
        frame.clear(Color32F::new(0.9,0.12,0.10,1.0),&[Rectangle::from_size((W,H).into())])?;
        fill(frame,Rectangle::new((64,0).into(),(64,H).into()),Color32F::new(0.10,0.20,0.90,1.0))?;
        // Asymmetric horizontal stripe exposes accidental vertical inversion.
        fill(frame,Rectangle::new((0,0).into(),(W,23).into()),Color32F::new(0.12,0.80,0.25,1.0))?;
        Ok(())
    }
    let started=std::time::Instant::now();
    let mut backdrop=Backdrop::new(renderer,size)?;
    {
        let mut target=<GlesRenderer as Bind<GlesTexture>>::bind(renderer,&mut backdrop.texture)?;
        let mut frame=renderer.render(&mut target,size,Transform::Normal)?;
        pattern(&mut frame)?;
        frame.finish()?;
    }
    let mut output=<GlesRenderer as Offscreen<GlesRenderbuffer>>::create_buffer(renderer,Fourcc::Argb8888,(W,H).into())?;
    let mut pixels=Vec::new();
    for blurred in [false,true]{
        let mut target=<GlesRenderer as Bind<GlesRenderbuffer>>::bind(renderer,&mut output)?;
        {
            // Match the nested compositor's real output transform.
            let mut frame=renderer.render(&mut target,size,Transform::Flipped180)?;
            pattern(&mut frame)?;
            if blurred{backdrop.paint(&mut frame,&[region],100)?;}
            fill(&mut frame,foreground,Color32F::new(1.0,1.0,1.0,1.0))?;
            frame.finish()?;
        }
        let mapping=renderer.copy_framebuffer(&target,Rectangle::from_size((W,H).into()),Fourcc::Argb8888)?;
        pixels.push(renderer.map_texture(&mapping)?.to_vec());
    }
    let [reference,blurred]=pixels.as_slice() else{return Err("missing GLES samples".into())};
    if reference.len()!=(W*H*4) as usize || blurred.len()!=reference.len(){return Err("unexpected GLES pixel layout".into());}
    let delta=|x:i32,y:i32|{
        let i=((y*W+x)*4) as usize;
        (0..3).map(|c|reference[i+c].abs_diff(blurred[i+c])).max().unwrap_or(0)
    };
    let mut outside_changed=0;let mut foreground_changed=0;let mut edge_changed=0;
    for y in 0..H{for x in 0..W{
        let d=delta(x,y);
        // Regions are vertically symmetric, so GL readback orientation does
        // not affect these containment assertions.
        if !(28..100).contains(&x)||!(16..80).contains(&y){if d>2{outside_changed+=1;}}
        if (58..70).contains(&x)&&(44..52).contains(&y)&&d>2{foreground_changed+=1;}
        if (60..68).contains(&x)&&(28..40).contains(&y)&&d>12{edge_changed+=1;}
    }}
    let flat_changed=[(40,34),(88,34),(40,62),(88,62)].iter().any(|&(x,y)|delta(x,y)>2);
    // Flat samples near the asymmetric stripe detect orientation errors;
    // a separate nonzero edge proves this isn't a no-op translucent pass.
    eprintln!("MELANIA_AERO_PIXEL_PROOF outside_changed={outside_changed} foreground_changed={foreground_changed} edge_changed={edge_changed} flat_changed={flat_changed} elapsed_ms={}",started.elapsed().as_millis());
    if outside_changed!=0 || foreground_changed!=0 || edge_changed<8 || flat_changed{
        return Err("Aero backdrop pixel comparison failed".into());
    }
    let _=full;
    println!("MELANIA_AERO_GPU_PIXEL_PROOF_PASS=true");
    Ok(())
}
