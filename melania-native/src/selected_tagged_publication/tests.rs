use super::*;
use melania_native::{native_output_topology::ActiveOutputRoute,
    native_presentation_guard::NativePresentationGuard};

fn exact(clock:u32)->control::Mode {
    drm_ffi::drm_mode_modeinfo{clock,hdisplay:1024,hsync_start:1048,hsync_end:1184,htotal:1344,
        vdisplay:768,vsync_start:771,vsync_end:777,vtotal:806,flags:10,..Default::default()}.into()
}

#[test]
fn existing_smithay_selected_output_updates_and_spectator_drift_or_alias_fails_closed(){
    let mut lifecycle=NativePresentationGuard::default();
    lifecycle.arm_initial(true).unwrap();
    let epoch=lifecycle.ticket(true).unwrap();
    let routes=NativeOutputTopology{active:[1u32,2].into_iter().map(|id|ActiveOutputRoute{
        connector:control::from_u32(id).unwrap(),crtc:control::from_u32(10+id).unwrap(),
        original_encoder:control::from_u32(20+id).unwrap(),original_fb:control::from_u32(30+id).unwrap(),
        width:1024,height:768,
    }).collect()};
    let before=routes.active.iter().map(|route|ActiveOutputTiming{
        crtc:route.crtc,mode:exact(65000),position:(0,0),
    }).collect::<Vec<_>>();
    let mut target=before.clone();
    target[1].mode=exact(81000);
    let globals:[(u32,Output);2]=std::array::from_fn(|i|{
        let output=Output::new(format!("known-{i}"),PhysicalProperties{size:(0,0).into(),
            subpixel:Subpixel::Unknown,make:"test".into(),model:"test".into()});
        output.change_current_state(Some(wire(&before[i].mode).unwrap()),None,None,Some((1024*i as i32,0).into()));
        (u32::from(routes.active[i].connector),output)
    });
    let request=SelectedPublication{
        epoch,queue:NonZeroU64::new(77).unwrap(),cookie:NonZeroU64::new(100).unwrap(),
        selected:routes.active[1].connector,routes:&routes,before:&before,target:&target,
    };
    let mut wrong=routes.clone();
    wrong.active[0].original_fb=control::from_u32(104).unwrap();
    assert!(publish_exact_single_timing(&request,&globals,||Some(epoch),||Ok((wrong,target.clone()))).is_err());
    let alias=[globals[0].clone(),(globals[1].0,globals[0].1.clone())];
    assert!(publish_exact_single_timing(&request,&alias,||Some(epoch),||panic!("don't read aliased globals")).is_err());
    let mut checks=0;
    assert!(publish_exact_single_timing(&request,&globals,||{
        checks+=1;(checks==1).then_some(epoch)
    },||Ok((routes.clone(),target.clone()))).is_err());
    assert_eq!(globals[1].1.current_mode(),Some(wire(&before[1].mode).unwrap()));

    let (left,right)=(&globals[0].1,&globals[1].1);
    let geometry=(right.current_location(),right.current_scale().integer_scale(),right.current_scale().fractional_scale(),right.current_transform());
    let start=Instant::now();
    let ack=publish_exact_single_timing(&request,&globals,||Some(epoch),
        ||Ok((routes.clone(),target.clone()))).unwrap();
    assert_eq!((ack.epoch,ack.queue,ack.cookie),(epoch,request.queue,request.cookie));
    assert!(ack.shown>=start);
    assert_eq!(left.current_mode(),Some(wire(&before[0].mode).unwrap()));
    assert_eq!(right.current_mode(),Some(wire(&target[1].mode).unwrap()));
    assert_eq!((right.current_location(),right.current_scale().integer_scale(),right.current_scale().fractional_scale(),right.current_transform()),geometry);
}

#[test]
fn original_producers_are_moved_together_and_validate_exact_roles_and_seat_on_return(){
    let mut lifecycle=NativePresentationGuard::default();
    lifecycle.arm_initial(true).unwrap();
    let epoch=lifecycle.ticket(true).unwrap();
    let mut worker=Some("frame producer");
    let mut gpu=None::<&str>;
    let roles=[(1,10),(2,20)];
    assert!(ParkedFrameProducers::take(&mut worker,&mut gpu,roles,epoch).is_err());
    assert_eq!(worker,Some("frame producer"));
    gpu=Some("direct producer");
    let parked=ParkedFrameProducers::take(&mut worker,&mut gpu,roles,epoch).unwrap();
    assert!(worker.is_none() && gpu.is_none());
    assert!(ParkedFrameProducers::take(&mut worker,&mut gpu,roles,epoch).is_err());
    assert!(parked.validate_return(&roles,Some(epoch),false).is_err());
    assert!(parked.validate_return(&[(1,10),(2,99)],Some(epoch),true).is_err());
    assert!(parked.validate_return(&[(2,20),(1,10)],Some(epoch),true).is_err());
    assert!(parked.validate_return(&roles,None,true).is_err());
    assert!(parked.validate_return(&roles,Some(epoch),true).is_ok());
    assert_eq!((parked.worker,parked.gpu),("frame producer","direct producer"));
}
