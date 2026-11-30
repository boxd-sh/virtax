use std::pin::Pin;
use std::task::{Context, Poll};

use tokio_stream::Stream;

use crate::{Agreed, Change, State};

pub struct Repository {}

impl Repository {
    pub(crate) fn new() -> Self {
        Self {}
    }

    pub fn register(&self, change: Change) {
        match change {}
    }

    pub fn state(&self) -> State {
        todo!("the node's copy of the state with what it registered laid over it")
    }

    pub fn changes(&self) -> Changes {
        Changes {}
    }
}

pub struct Changes {}

impl Stream for Changes {
    type Item = Agreed;

    fn poll_next(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Agreed>> {
        todo!("each agreed change as this node learns of it")
    }
}
