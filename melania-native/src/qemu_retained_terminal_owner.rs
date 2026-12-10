//! Terminal ownership fence for a separate, disposable post-READY writer.
//! It owns no kernel object. It prevents normal cleanup while a real tagged
//! MODE_ID attempt remains unresolved, including during Rust unwinding.
use std::sync::{Arc,atomic::{AtomicBool,Ordering}};

#[derive(Clone,Debug)]
#[doc(hidden)]
pub struct RetainedTerminalOwner {
    uncertain:Arc<AtomicBool>,
    live:Arc<AtomicBool>,
}

impl RetainedTerminalOwner {
    #[doc(hidden)]
    pub fn new_disposable()->Self {
        Self{uncertain:Arc::new(AtomicBool::new(false)),live:Arc::new(AtomicBool::new(true))}
    }

    /// The actual raw submitter sets this flag before its one ioctl; only
    /// exact full restoration and publication may clear it.
    #[doc(hidden)]
    pub fn uncertainty(&self)->Arc<AtomicBool> {self.uncertain.clone()}

    #[doc(hidden)]
    pub fn revoke(&self) {self.live.store(false,Ordering::Release);}

    #[doc(hidden)]
    pub fn verify_live(&self)->Result<(),String> {
        if self.live.load(Ordering::Acquire) {Ok(())}
        else {Err("retained selected worker lease revoked".into())}
    }

    #[doc(hidden)]
    pub fn terminate_if_unsettled(&self) {
        if self.uncertain.load(Ordering::Acquire) {
            // Same disposable terminal class as pre-READY, not a successful
            // console reset. No Rust destructor or libseat path is allowed.
            use std::io::Write;
            let _=std::io::stderr().write_all(
                b"MELANIA_NATIVE_QEMU_SELECTED_TAGGED_TERMINAL_DISPOSABLE=true\n");
            std::process::exit(74);
        }
    }

    #[doc(hidden)]
    pub fn before_worker_cleanup(&self)->BeforeWorkerCleanup<'_>{BeforeWorkerCleanup(self)}
}

/// Declare after operational KMS/GBM locals and before the active writer can
/// arm, so this Drop runs ahead of those owners even on a presenter panic.
#[doc(hidden)]
pub struct BeforeWorkerCleanup<'a>(&'a RetainedTerminalOwner);
impl Drop for BeforeWorkerCleanup<'_> {
    fn drop(&mut self){self.0.terminate_if_unsettled();}
}

#[cfg(test)]
#[test]
fn post_ready_terminal_owner_process_exit_precedes_operational_drop() {
    const CHILD:&str="MELANIA_INTERNAL_POST_READY_CAGE_TEST_CHILD";
    if let Some(mode)=std::env::var_os(CHILD) {
        struct Cleanup;
        impl Drop for Cleanup {fn drop(&mut self){eprintln!("RETIRE_TEST_OWNER_DROP");}}
        let owner=RetainedTerminalOwner::new_disposable();
        let _resource=Cleanup;
        let _cage=owner.before_worker_cleanup();
        owner.uncertainty().store(true,Ordering::Release);
        owner.revoke();
        assert!(owner.verify_live().is_err());
        if mode=="settled" {
            owner.uncertainty().store(false,Ordering::Release);
        } else {
            panic!("intentional isolated presenter panic");
        }
        return;
    }
    for (mode,terminal) in [("unsettled",true),("settled",false)] {
        let run=std::process::Command::new(std::env::current_exe().unwrap())
            .args(["post_ready_terminal_owner_process_exit_precedes_operational_drop","--nocapture"])
            .env(CHILD,mode).output().unwrap();
        let stderr=String::from_utf8_lossy(&run.stderr);
        assert_eq!(run.status.code(),Some(if terminal {74} else {0}),"{stderr}");
        assert_eq!(stderr.contains("TERMINAL_DISPOSABLE=true"),terminal,"{stderr}");
        assert_eq!(stderr.contains("RETIRE_TEST_OWNER_DROP"),!terminal,"{stderr}");
    }
}
