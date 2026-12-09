//! Only a disposable Notes post-restore probe. The ordinary lock gate is
//! never reopened: a short private permit admits just the sequence below.
#[derive(Clone,Copy,Debug,PartialEq)]
pub(super) enum Sample {
    Absolute{x:f64,y:f64,time:u32},
    Left{down:bool,time:u32},
    F9{down:bool,time:u32},
    Unexpected,
}
#[derive(Clone,Copy,Debug,PartialEq)]
pub(super) enum Action {
    NoDelivery,
    OutsidePoint{x:f64,y:f64},
    OutsideClickComplete,
    NegativeComplete,
    Point{x:f64,y:f64,time:u32},
    Left{down:bool,time:u32},
    F9{down:bool,time:u32},
}
#[derive(Clone,Copy,Debug,PartialEq)]
enum Phase {OutsidePoint, OutsideDown, OutsideUp, OutsideKeyDown, OutsideKeyUp,
    CenterPoint, InsideDown, InsideUp, InsideKeyDown, InsideKeyUp, Finished, Fault}

pub(super) struct Scope { phase:Phase }
impl Scope {
    pub(super) fn new() -> Self {Self{phase:Phase::OutsidePoint}}
    pub(super) fn done(&self)->bool {self.phase==Phase::Finished}
    pub(super) fn phase(&self)->impl std::fmt::Debug{self.phase}
    pub(super) fn step(&mut self,sample:Sample)->Option<Action> {
        use Phase::*;
        let (next,action)=match (self.phase,sample) {
            (OutsidePoint,Sample::Absolute{x,y,..})
                if (0.0..128.0).contains(&x) && (0.0..128.0).contains(&y)=>
                (OutsideDown,Action::OutsidePoint{x,y}),
            (OutsideDown,Sample::Absolute{x,y,..})
                if (0.0..128.0).contains(&x) && (0.0..128.0).contains(&y)=>
                (OutsideDown,Action::NoDelivery),
            (OutsideDown,Sample::Left{down:true,..})=>(OutsideUp,Action::NoDelivery),
            (OutsideUp,Sample::Left{down:false,..})=>(OutsideKeyDown,Action::OutsideClickComplete),
            (OutsideKeyDown,Sample::F9{down:true,..})=>(OutsideKeyUp,Action::NoDelivery),
            (OutsideKeyUp,Sample::F9{down:false,..})=>(CenterPoint,Action::NegativeComplete),
            (CenterPoint,Sample::Absolute{x,y,time})
                if (624.0..657.0).contains(&x) && (384.0..417.0).contains(&y)=>
                (InsideDown,Action::Point{x,y,time}),
            (InsideDown,Sample::Absolute{x,y,..})
                if (624.0..657.0).contains(&x) && (384.0..417.0).contains(&y)=>
                (InsideDown,Action::NoDelivery),
            // Separate host motion and click. Some HID backends expose
            // the two axes in distinct reports. Never focus on a partial
            // coordinate and never accept buttons before the exact target.
            (phase@(OutsidePoint|CenterPoint),Sample::Absolute{x,y,..})
                if (0.0..1280.0).contains(&x) && (0.0..800.0).contains(&y)=>
                (phase,Action::NoDelivery),
            (InsideDown,Sample::Left{down:true,time})=>(InsideUp,Action::Left{down:true,time}),
            (InsideUp,Sample::Left{down:false,time})=>(InsideKeyDown,Action::Left{down:false,time}),
            (InsideKeyDown,Sample::F9{down:true,time})=>(InsideKeyUp,Action::F9{down:true,time}),
            (InsideKeyUp,Sample::F9{down:false,time})=>(Finished,Action::F9{down:false,time}),
            _=>{self.phase=Fault;return None;}
        };
        self.phase=next;
        Some(action)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const LEFT:Sample=Sample::Left{down:true,time:1};
    const UP:Sample=Sample::Left{down:false,time:2};
    const KEY:Sample=Sample::F9{down:true,time:3};
    const KEY_UP:Sample=Sample::F9{down:false,time:4};
    const OUT:Sample=Sample::Absolute{x:8.,y:8.,time:0};
    const IN:Sample=Sample::Absolute{x:640.,y:400.,time:5};
    #[test]
    fn only_center_target_and_ordered_input_once() {
        let mut scope=Scope::new();
        assert_eq!(scope.step(OUT),Some(Action::OutsidePoint{x:8.,y:8.}));
        assert_eq!(scope.step(LEFT),Some(Action::NoDelivery));
        assert_eq!(scope.step(UP),Some(Action::OutsideClickComplete));
        assert_eq!(scope.step(KEY),Some(Action::NoDelivery));
        assert_eq!(scope.step(KEY_UP),Some(Action::NegativeComplete));
        assert_eq!(scope.step(IN),Some(Action::Point{x:640.,y:400.,time:5}));
        assert_eq!(scope.step(LEFT),Some(Action::Left{down:true,time:1}));
        assert_eq!(scope.step(UP),Some(Action::Left{down:false,time:2}));
        assert_eq!(scope.step(KEY),Some(Action::F9{down:true,time:3}));
        assert_eq!(scope.step(KEY_UP),Some(Action::F9{down:false,time:4}));
        assert!(scope.done());
        assert_eq!(scope.step(LEFT),None);
    }
    #[test]
    fn rejects_before_target_out_of_window_and_out_of_order() {
        for first in [LEFT,KEY,Sample::Unexpected,Sample::Absolute{x:f64::NAN,y:0.,time:0}] {
            let mut scope=Scope::new();
            assert_eq!(scope.step(first),None);
            assert_eq!(scope.step(OUT),None);
        }
        let mut scope=Scope::new();
        assert_eq!(scope.step(IN),Some(Action::NoDelivery));
        for e in [OUT,LEFT,UP,KEY,KEY_UP] {assert!(scope.step(e).is_some());}
        assert_eq!(scope.step(OUT),Some(Action::NoDelivery));
        assert_eq!(scope.step(LEFT),None);
    }
    #[test]
    fn rejects_keyboard_before_physical_pointer_release_on_either_lane() {
        let mut scope=Scope::new();
        assert!(scope.step(OUT).is_some());
        assert!(scope.step(LEFT).is_some());
        assert_eq!(scope.step(KEY),None);
        let mut scope=Scope::new();
        for e in [OUT,LEFT,UP,KEY,KEY_UP,IN,LEFT] {assert!(scope.step(e).is_some());}
        assert_eq!(scope.step(KEY),None);
        assert_eq!(scope.step(UP),None);
    }
}
