use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

type Work = Box<dyn FnOnce() + Send>;

pub struct Workers {
    send: Option<Sender<Work>>,
    threads: Vec<JoinHandle<()>>,
}

impl Workers {
    pub fn new(count: usize) -> std::io::Result<Self> {
        let (send, receive) = channel::<Work>();
        let receive = Arc::new(Mutex::new(receive));
        let threads = (0..count)
            .map(|_| {
                let receive = receive.clone();
                std::thread::Builder::new()
                    .name("virtax-blk-io".into())
                    .spawn(move || work(&receive))
            })
            .collect::<std::io::Result<_>>()?;
        Ok(Self {
            send: Some(send),
            threads,
        })
    }

    pub fn run(&self, work: impl FnOnce() + Send + 'static) {
        if let Some(send) = &self.send
            && let Err(refused) = send.send(Box::new(work))
        {
            (refused.0)();
        }
    }
}

fn work(receive: &Mutex<Receiver<Work>>) {
    loop {
        let next = receive
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .recv();
        match next {
            Ok(work) => work(),
            Err(_) => return,
        }
    }
}

/// The pool is let go by whichever holds it last: the session that made it,
/// or the last piece of work, which runs on one of the pool's own threads
/// when the session ended while it was being answered. Each thread ends once
/// the channel is closed and it has nothing left to do; every other thread is
/// joined here. The one this runs on is not: it would wait for itself. It
/// ends as soon as this work returns, holding nothing of the session, so
/// none needs to wait for it.
impl Drop for Workers {
    fn drop(&mut self) {
        self.send = None;
        let here = std::thread::current().id();
        for thread in self.threads.drain(..) {
            if thread.thread().id() != here {
                let _ = thread.join();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::mpsc::channel;
    use std::time::Duration;

    use super::Workers;

    /// The last piece of work to let the pool go runs on one of the pool's
    /// threads, as a request's work does when its session ended while it
    /// was being answered: it lets the pool go and returns, its thread
    /// joining no thread it runs on, and the pool's other threads are
    /// joined.
    #[test]
    fn the_work_that_lets_the_pool_go_last_ends_on_its_own_thread() {
        let workers = Arc::new(Workers::new(2).expect("the pool"));
        let held = workers.clone();
        let (go, wait) = channel::<()>();
        let (ended, seen) = channel::<()>();
        workers.run(move || {
            wait.recv().expect("told to go on");
            drop(held);
            ended.send(()).expect("the test waits");
        });
        drop(workers);
        go.send(()).expect("the work waits");
        seen.recv_timeout(Duration::from_secs(10))
            .expect("the work ends, the pool let go on its own thread");
    }
}
