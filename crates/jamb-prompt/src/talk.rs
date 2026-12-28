//! A talk of a part of this program with the user. It asks until the answer is right, and one dialog shows all its questions.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use futures::channel::mpsc::UnboundedSender;
use futures::channel::oneshot;

use crate::agent::Event;
use crate::wire::{Answer, Question};

/// Starts the talks.
#[derive(Clone, Debug)]
pub struct Talks {
    events: UnboundedSender<Event>,
    last: Arc<AtomicU64>,
}

impl Talks {
    pub fn new(events: UnboundedSender<Event>) -> Self {
        Self { events, last: Arc::default() }
    }

    pub fn start(&self) -> Talk {
        Talk { number: self.last.fetch_add(1, Ordering::Relaxed), events: self.events.clone() }
    }
}

/// A talk ends with this value, and then its dialog closes.
#[derive(Debug)]
pub struct Talk {
    number: u64,
    events: UnboundedSender<Event>,
}

/// The end of a question without an answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Silence {
    /// The user has closed the dialog.
    Refused,
    /// A later question of the same talk has taken the place of this one, or the talk has ended.
    Replaced,
}

impl Talk {
    pub async fn ask(&self, question: Question) -> Result<Answer, Silence> {
        let (answer, answered) = oneshot::channel();
        // Without a receiver, the program is about to end.
        let _ = self.events.unbounded_send(Event::Ask { talk: self.number, question, answer });
        match answered.await {
            Ok(Some(answer)) => Ok(answer),
            Ok(None) => Err(Silence::Refused),
            Err(oneshot::Canceled) => Err(Silence::Replaced),
        }
    }

    /// Waits until the user closes the dialog while the program uses the last answer.
    pub async fn closed(&self) {
        let (closed, end) = oneshot::channel();
        let _ = self.events.unbounded_send(Event::Follow { talk: self.number, closed });
        // The talk itself can also have ended, but then its owner no longer waits here.
        let _ = end.await;
    }

    /// Ends the talk before its value ends, also while a question waits for its answer.
    pub fn end(&self) {
        let _ = self.events.unbounded_send(Event::HangUp(self.number));
    }
}

impl Drop for Talk {
    fn drop(&mut self) {
        self.end();
    }
}
