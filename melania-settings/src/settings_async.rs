//! Run potentially slow NetworkManager/BlueZ subprocesses away from GTK.
//! Workers transfer only Send data; GTK widgets are touched on main context.
use gtk::glib;
use std::{io::{self,Write},sync::mpsc::{self,TryRecvError},time::{Duration,Instant}};

fn log_service_completion(service:&str,started:Instant,outcome:&str) {
    if std::env::var_os("MELANIA_PROFILE_SETTINGS").is_some() {
        // The nested desktop redirects several processes to one file. Format
        // the entire record first so another process cannot split its fields.
        let record=format!(
            "MELANIA_SETTINGS_SERVICE_MS={} service={service} outcome={outcome}\n",
            started.elapsed().as_millis(),
        );
        let _=io::stderr().lock().write_all(record.as_bytes());
    }
}

/// A user-triggered operation gets one worker and one short-lived GLib poll.
/// When a service hangs, stop waiting on the UI after four seconds; the
/// bounded worker continues independently but cannot later mutate widgets.
pub fn run<T:Send+'static>(
    service:&'static str,
    operation:impl FnOnce()->T+Send+'static,
    completed:impl FnOnce(Option<T>)+'static,
) {
    let (tx,rx)=mpsc::sync_channel(1);
    std::thread::spawn(move ||{
        let _=tx.send(operation());
    });
    let started=Instant::now();
    let mut completed=Some(completed);
    glib::timeout_add_local(Duration::from_millis(40),move ||{
        match rx.try_recv() {
            Ok(value)=>{
                log_service_completion(service,started,"ok");
                if let Some(callback)=completed.take(){callback(Some(value));}
                glib::ControlFlow::Break
            },
            Err(TryRecvError::Disconnected)=>{
                if let Some(callback)=completed.take(){callback(None);}
                glib::ControlFlow::Break
            },
            Err(TryRecvError::Empty) if started.elapsed()>=Duration::from_secs(4)=>{
                log_service_completion(service,started,"timeout");
                if let Some(callback)=completed.take(){callback(None);}
                glib::ControlFlow::Break
            },
            Err(TryRecvError::Empty)=>glib::ControlFlow::Continue,
        }
    });
}
