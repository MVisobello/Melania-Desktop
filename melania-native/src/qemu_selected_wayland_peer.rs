//! Attach the one diagnostic observer to literal live objects, never a PID
//! or app-supplied object numbers. No default protocol registration.
use super::*;
use melania_native::qemu_selected_wayland_wire::{join,split,ObservationOrder,
    server::melania_qemu_retained_observer_v1::{MelaniaQemuRetainedObserverV1 as Observer,Request}};
use wayland_server::{backend::{ClientId,GlobalId},protocol::wl_output::WlOutput,
    Client as WireClient,DataInit,Dispatch,DisplayHandle,GlobalDispatch,New,Resource};
use std::num::NonZeroU64;

pub(super) struct OriginalWirePeer {
    client:ClientId,
    roles:[WlSurface;2],
    outputs:[WlOutput;2], // [spectator, selected]
    observer:Option<Observer>,
    attached:bool,
    order:ObservationOrder,
    receipt:Option<(NonZeroU64,Instant)>,
    awaiting_release:Option<NonZeroU64>,
}

impl OriginalWirePeer {
    /// Caller supplies existing Smithay outputs in fixed proved route order,
    /// after exact retained roles have been parked and while seat is live.
    pub(super) fn register(
        state:&mut BridgeState,handle:&DisplayHandle,roles:[WlSurface;2],
        spectator:&Output,selected:&Output,
    )->Result<GlobalId,Box<dyn Error>>{
        let first=roles[0].client().ok_or("original wire lost the first client")?;
        let client=first.id();
        if !state.selected_frame_producers_parked || state.selected_wire_peer.is_some() ||
            roles[0]==roles[1] || !roles.iter().all(|role|role.is_alive() &&
                role.client().is_some_and(|that|that.id()==client)) || spectator==selected {
            return Err("retained wire requires one live original client, two actual roles and distinct outputs".into());
        }
        let unique=|output:&Output|->Result<WlOutput,Box<dyn Error>>{
            let mut resources=output.client_outputs(&first);
            let one=resources.next().ok_or("original client did not bind existing output")?;
            if !one.is_alive() || resources.next().is_some() {
                return Err("original client output resource missing or ambiguous".into());
            }
            Ok(one)
        };
        let outputs=[unique(spectator)?,unique(selected)?];
        state.selected_wire_peer=Some(Self{client:client.clone(),roles,outputs,observer:None,
            attached:false,order:ObservationOrder::default(),receipt:None,awaiting_release:None});
        Ok(handle.create_global::<BridgeState,Observer,_>(1,client))
    }

    fn exact_live(&self)->bool {
        self.roles.iter().all(|role|role.is_alive() && role.client().is_some_and(|c|c.id()==self.client)) &&
        self.outputs.iter().all(|output|output.is_alive() && output.client().is_some_and(|c|c.id()==self.client))
    }

    /// Issue only AFTER independent kernel verification and publication of
    /// the actual selected Smithay mode. The wl_output events and challenge
    /// are then ordered on the same connection. No timing authority here.
    pub(super) fn challenge(&mut self,cookie:NonZeroU64,refresh:i32)->Result<(),Box<dyn Error>>{
        if !self.attached || !self.exact_live() || self.receipt.is_some() || self.awaiting_release.is_some() {
            return Err("retained wire is not armed on the original peer".into());
        }
        let observer=self.observer.as_ref().filter(|o|o.is_alive()).ok_or("original observer disappeared")?;
        self.order.challenge(cookie.get(),refresh)?;
        let (hi,lo)=split(cookie.get());
        observer.observe(hi,lo,refresh);
        Ok(())
    }

    pub(super) fn attached(&self)->bool {self.attached && self.exact_live()}

    pub(super) fn take_receipt(&mut self,cookie:NonZeroU64)->Result<Option<Instant>,Box<dyn Error>>{
        if !self.attached || !self.exact_live(){return Err("original wire peer retired".into());}
        match self.receipt.take() {
            Some((seen,when)) if seen==cookie=>{
                self.awaiting_release=Some(seen);
                Ok(Some(when))
            },
            Some(_)=>Err("retained wire acknowledgement belongs to another cookie".into()),
            None=>Ok(None),
        }
    }

    /// Never release the final echo before the original producers rejoin;
    /// otherwise the client could submit frame 3 while still parked.
    pub(super) fn acknowledge(&mut self,cookie:NonZeroU64)->Result<(),Box<dyn Error>>{
        if self.awaiting_release!=Some(cookie) || !self.exact_live(){
            return Err("retained wire cannot release an unowned observation".into());
        }
        let observer=self.observer.as_ref().filter(|o|o.is_alive()).ok_or("retained observer already retired")?;
        self.awaiting_release=None;
        let (hi,lo)=split(cookie.get());
        observer.accepted(hi,lo);
        Ok(())
    }

}

impl GlobalDispatch<Observer,ClientId> for BridgeState {
    fn can_view(client:WireClient,expected:&ClientId)->bool {&client.id()==expected}

    fn bind(state:&mut Self,_:&DisplayHandle,client:&WireClient,
        resource:New<Observer>,expected:&ClientId,init:&mut DataInit<'_,Self>){
        let observer=init.init(resource,expected.clone());
        let Some(peer)=state.selected_wire_peer.as_mut().filter(|peer|
            &peer.client==expected && &client.id()==expected && peer.observer.is_none() && peer.exact_live())
        else {
            observer.post_error(0u32,"retained observer is not the unique original client");
            return;
        };
        peer.observer=Some(observer);
    }
}

impl Dispatch<Observer,ClientId> for BridgeState {
    fn request(state:&mut Self,client:&WireClient,resource:&Observer,request:Request,
        expected:&ClientId,_:&DisplayHandle,_:&mut DataInit<'_,Self>){
        let result=state.selected_wire_peer.as_mut().filter(|peer|
            state.selected_frame_producers_parked && &peer.client==expected && &client.id()==expected &&
            peer.observer.as_ref()==Some(resource) && peer.exact_live())
            .ok_or("retained observer lost the exact live Wayland peer").and_then(|peer|{
                match request {
                    Request::Attach{left,right,selected,spectator}
                        if !peer.attached && left==peer.roles[0] && right==peer.roles[1] &&
                            spectator==peer.outputs[0] && selected==peer.outputs[1]=>{
                            peer.attached=true;
                            resource.ready();
                        }
                    Request::Observed{cookie_high,cookie_low,selected,done_count,refresh}
                        if peer.attached && peer.receipt.is_none() && selected==peer.outputs[1]=>{
                            let raw=join(cookie_high,cookie_low);
                            let cookie=NonZeroU64::new(raw).ok_or("retained wire lacks a classified cookie")?;
                            peer.order.observe(raw,refresh,done_count)?;
                            peer.receipt=Some((cookie,Instant::now()));

                        }
                    _=>return Err("retained wire received duplicate, foreign or mismatched objects"),
                }
                Ok(())
            });
        if let Err(error)=result {
            state.continuous_submission_failure.record(error.into());
            resource.post_error(0u32,error);
        }
    }
}
