//! Work in the background and waiting. This program runs without tasks or timers of a runtime, so both use threads.

use std::thread;
use std::time::Duration;

use futures::channel::oneshot;
use futures::future::{self, Either};

/// Runs a task in a thread of its own.
pub fn background(task: impl Future<Output = ()> + Send + 'static) {
    thread::spawn(move || zbus::block_on(task));
}

pub async fn wait(time: Duration) {
    let (sender, receiver) = oneshot::channel();
    thread::spawn(move || {
        thread::sleep(time);
        // The program can have stopped waiting.
        let _: Result<(), ()> = sender.send(());
    });
    let _ = receiver.await;
}

/// Returns the result of a task, or nothing if the other event comes first.
pub async fn unless<T>(end: impl Future, task: impl Future<Output = T>) -> Option<T> {
    match future::select(Box::pin(end), Box::pin(task)).await {
        Either::Left(_) => None,
        Either::Right((result, _)) => Some(result),
    }
}
