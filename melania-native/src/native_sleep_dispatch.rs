//! Deliver one authenticated system-sleep cycle to a calloop consumer.
//! No bus wait ever blocks the event loop, and a queued prepare keeps its
//! real inhibitor FD until the consumer has finished quiescing.
use crate::native_logind_sleep::{LogindSleepDelay, LogindSleepNotice, LogindSleepSignals};
use calloop::channel::{self, Channel, SyncSender};
use futures_lite::future;
use std::{io, thread, time::Instant};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub enum SleepDispatch {
    Armed,
    Preparing(SleepPreparation),
    Resumed(LogindSleepNotice),
    Failed(String),
}

#[must_use]
pub struct SleepPreparation {
    notice: LogindSleepNotice,
    delay: LogindSleepDelay,
    expires: Instant,
}

impl SleepPreparation {
    pub fn notice(&self) -> LogindSleepNotice { self.notice }

    /// This is a conservative local drain deadline, not a guarantee about
    /// time remaining on logind's own timer before this event was delivered.
    pub fn deadline(&self) -> Instant { self.expires }

    /// Call only after stopping ordinary input and retiring the old graphics
    /// lease. On failure keep the session closed; drop still releases the FD.
    pub fn finish_quiescing(self) -> Result<()> {
        if Instant::now() >= self.expires {
            return Err("local logind quiescence budget expired".into());
        }
        self.delay.release();
        Ok(())
    }
}

/// Keep this handle while its channel is registered. Dropping it cancels
/// the background D-Bus work without joining on the compositor's thread.
pub struct SleepDispatchLifetime(async_channel::Sender<()>);

impl Drop for SleepDispatchLifetime {
    fn drop(&mut self) { self.0.close(); }
}

pub fn spawn_system_sleep_dispatch() -> io::Result<(SleepDispatchLifetime, Channel<SleepDispatch>)> {
    let (send, source) = channel::sync_channel(3);
    let (cancel, canceled) = async_channel::bounded::<()>(1);
    thread::Builder::new().name("melania-logind-sleep".into()).spawn(move || {
        future::block_on(future::or(async {
            if let Err(err) = observe_cycle(&send).await {
                // A failed send is safe: the channel closes and any FD
                // still held by the worker is dropped. A consumer must
                // treat Closed before Resumed as an authority failure.
                let _ = send.try_send(SleepDispatch::Failed(err.to_string()));
            }
        }, async { let _ = canceled.recv().await; }));
    })?;
    Ok((SleepDispatchLifetime(cancel), source))
}

fn post(send: &SyncSender<SleepDispatch>, event: SleepDispatch) -> Result<()> {
    send.try_send(event).map_err(|_| "sleep dispatch channel closed or full".into())
}

async fn observe_cycle(send: &SyncSender<SleepDispatch>) -> Result<()> {
    let mut watch = LogindSleepSignals::connect_system().await?;
    if watch.initial().preparing {
        return Err("logind is already preparing for sleep".into());
    }
    let delay = watch.acquire_delay().await?;
    post(send, SleepDispatch::Armed)?;

    let notice = watch.next().await?;
    if !notice.preparing {
        return Err("wake arrived before the logind prepare signal".into());
    }
    let expires = Instant::now() + delay.drain_budget();
    post(send, SleepDispatch::Preparing(SleepPreparation { notice, delay, expires }))?;

    let resume = watch.next().await?;
    if resume.preparing {
        return Err("another preparation arrived before the logind wake signal".into());
    }
    post(send, SleepDispatch::Resumed(resume))
}
