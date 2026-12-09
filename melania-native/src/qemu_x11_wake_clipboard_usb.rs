//! Only real USB motion, BTN_LEFT and one expected key transaction, to the
//! exact retained fixture role. Never restore ordinary libinput dispatch.
use super::*;
use libinput::event::{
    keyboard::{KeyState as DeviceKeyState,KeyboardEvent as LibinputKeyboard,KeyboardEventTrait},
    pointer::{ButtonState as DeviceButtonState,PointerEvent as LibinputPointer},
};

pub(super) struct Usb {
    device:libinput::Libinput,
    stage:u8,
}

impl Drop for Usb {
    fn drop(&mut self){self.device.suspend();}
}

impl Usb {
    pub(super) fn resume(mut device:libinput::Libinput)->Result<Self,Box<dyn Error>> {
        if device.resume().is_err() {
            device.suspend();
            return Err("scoped clipboard failed to resume its private USB input context".into());
        }
        let mut usb=Self{device,stage:0};
        usb.drain()?;
        Ok(usb)
    }

    fn drain(&mut self)->Result<(),Box<dyn Error>> {
        self.device.dispatch()?;
        if (&mut self.device).take(65).count()>64 {
            return Err("too much pending input before clipboard USB stage".into());
        }
        Ok(())
    }

    pub(super) fn gesture(&mut self,state:&mut BridgeState,target:NativeKeyboardTarget,
        slot:u64,code:u32,offer:Option<u64>,deadline:Instant,
        pump:&mut impl FnMut(&mut BridgeState)->Result<(),Box<dyn Error>>,
    )->Result<(),Box<dyn Error>> {
        const STEPS:[(u64,u32);7]=[(1,68),(1,46),(2,68),(2,47),(2,46),(1,47),(2,87)];
        let Some(expected)=STEPS.get(usize::from(self.stage)) else {
            return Err("extra clipboard USB gesture".into());
        };
        if *expected!=(slot,code) || (offer.is_some()!=(self.stage==5)) ||
            state.known_window_surfaces.get(slot)!=Some(target.surface()) {
            return Err("clipboard USB gesture has wrong stage, role or offer".into());
        }
        self.drain()?;
        self.stage+=1;
        println!("MELANIA_NATIVE_X11_WAKE_CLIP_USB_WAIT sequence={} slot={slot} evdev={code}",self.stage);
        std::io::stdout().flush()?;
        let mut hover=false;
        let mut click=0;
        let mut keys=0;
        let chord=code==46||code==47;
        let mut control=0;
        while Instant::now()<deadline {
            pump(state)?;
            self.device.dispatch()?;
            for ev in &mut self.device {
                if Instant::now()>=deadline || !state.qemu_x11_clipboard.as_ref()
                    .is_some_and(|scope|scope.remains_pinned(state)) ||
                    state.known_window_surfaces.get(slot)!=Some(target.surface()) {
                    return Err("clipboard USB gesture lost its exact protected role or deadline".into());
                }
                match ev {
                    libinput::Event::Pointer(LibinputPointer::MotionAbsolute(motion)) if click==0=>{
                        let viewport=state.direct_gpu_layout.viewport();
                        let (width,height)=viewport.size();
                        let point=viewport.clamp_pointer(motion.absolute_x_transformed(width as u32),
                            motion.absolute_y_transformed(height as u32));
                        hover=state.direct_gpu_layout.hit_test(point.0,point.1)==Some(slot);
                    }
                    libinput::Event::Pointer(LibinputPointer::Button(button)) if button.button()==0x110=>{
                        match (click,button.button_state()) {
                            (0,DeviceButtonState::Pressed) if hover=>{
                                // Use the physical click to select the exact
                                // app. Do not send pointer.enter or motion to
                                // the proxy, so cursor traffic cannot obtain
                                // a second surface or data-device grant.
                                focus_target(state,target.clone(),offer)?;
                                click=1;
                            }
                            (1,DeviceButtonState::Released)=>{
                                let keyboard=state.seat.get_keyboard().ok_or("missing clipboard USB keyboard")?;
                                if keyboard.current_focus().as_ref()!=Some(&target) {
                                    return Err("scoped clipboard lost exact focus on physical click release".into());
                                }
                                click=2;
                                // A QMP reply is not a guest input order barrier:
                                // tablet and keyboard are separate HID devices.
                                println!("MELANIA_NATIVE_X11_WAKE_CLIP_USB_CLICK_FOCUS sequence={} slot={slot} evdev={code}",self.stage);
                                std::io::stdout().flush()?;
                            },
                            _=>return Err("unexpected clipboard USB click or wrong physical hotspot".into()),
                        }
                    }
                    libinput::Event::Keyboard(LibinputKeyboard::Key(key))=>{
                        let keyboard=state.seat.get_keyboard().ok_or("missing clipboard USB keyboard")?;
                        if click!=2 {return Err("clipboard USB key arrived before verified click release".into());}
                        if keyboard.current_focus().as_ref()!=Some(&target) {
                            return Err("scoped clipboard keyboard focus changed after click release".into());
                        }
                        let transition=if chord && key.key()==29 {
                            match (control,keys,key.key_state()) {
                                (0,0,DeviceKeyState::Pressed)=>{control=1;KeyState::Pressed},
                                (1,2,DeviceKeyState::Released)=>{control=2;KeyState::Released},
                                _=>return Err("unexpected clipboard USB Ctrl edge".into()),
                            }
                        } else if key.key()==code && (!chord || control==1) {
                            match (keys,key.key_state()) {
                                (0,DeviceKeyState::Pressed)=>{keys=1;KeyState::Pressed},
                                (1,DeviceKeyState::Released)=>{keys=2;KeyState::Released},
                                _=>return Err("wrong clipboard USB key edge".into()),
                            }
                        } else {return Err("unrelated key while scoped clipboard is armed".into());};
                        keyboard.input::<(),_>(state,(key.key()+8).into(),transition,
                            SERIAL_COUNTER.next_serial(),(key.time_usec()/1000) as u32,|_,_,_|FilterResult::Forward);
                    }
                    _=>{}
                }
            }
            if keys==2 && (!chord || control==2) {
                println!("MELANIA_NATIVE_X11_WAKE_CLIP_USB_DELIVERED sequence={} slot={slot} evdev={code}",self.stage);
                std::io::stdout().flush()?;
                pump(state)?;
                return Ok(());
            }
        }
        Err("deadline waiting for the real clipboard USB gesture".into())
    }
}
