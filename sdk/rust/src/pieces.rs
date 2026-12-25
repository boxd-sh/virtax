//! Bytes a caller gives to be sent, as a file's contents or a command's input, go in pieces no larger than one message
//! of the call may carry: a larger piece is cut here, however the caller cut its bytes, and they arrive whole and in
//! order.

use std::collections::VecDeque;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio_stream::Stream;

/// The most bytes a caller gave that go in one message: what the control API takes in one is larger.
pub(crate) const PIECE: usize = 1 << 20;

/// BYTES in order, in pieces of at most [`PIECE`] bytes; nothing for nothing.
pub(crate) fn cut(bytes: Vec<u8>) -> VecDeque<Vec<u8>> {
    if bytes.len() <= PIECE {
        return if bytes.is_empty() {
            VecDeque::new()
        } else {
            VecDeque::from([bytes])
        };
    }
    bytes.chunks(PIECE).map(<[u8]>::to_vec).collect()
}

/// What STREAM gives, each item as SPLIT cuts it, in order.
pub(crate) fn pieces<S, F>(stream: S, split: F) -> Pieces<S, F>
where
    S: Stream + Unpin,
    F: FnMut(S::Item) -> VecDeque<S::Item> + Unpin,
{
    Pieces {
        stream,
        split,
        pending: VecDeque::new(),
    }
}

pub(crate) struct Pieces<S: Stream, F> {
    stream: S,
    split: F,
    pending: VecDeque<S::Item>,
}

impl<S, F> Stream for Pieces<S, F>
where
    S: Stream + Unpin,
    S::Item: Unpin,
    F: FnMut(S::Item) -> VecDeque<S::Item> + Unpin,
{
    type Item = S::Item;

    fn poll_next(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<S::Item>> {
        let this = self.get_mut();
        loop {
            if let Some(next) = this.pending.pop_front() {
                return Poll::Ready(Some(next));
            }
            match Pin::new(&mut this.stream).poll_next(context) {
                Poll::Ready(Some(item)) => this.pending = (this.split)(item),
                Poll::Ready(None) => return Poll::Ready(None),
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use tokio_stream::StreamExt;

    use super::{PIECE, cut, pieces};

    #[tokio::test]
    async fn every_piece_is_at_most_a_piece_and_all_of_it_arrives_in_order() {
        let given: Vec<Vec<u8>> = vec![
            vec![1; 10],
            vec![2; 5 * PIECE + 3],
            Vec::new(),
            vec![3; PIECE],
        ];
        let sent: Vec<Vec<u8>> = pieces(tokio_stream::iter(given.clone()), cut)
            .collect()
            .await;
        assert!(
            sent.iter()
                .all(|piece| !piece.is_empty() && piece.len() <= PIECE)
        );
        assert_eq!(sent.concat(), given.concat());
        assert_eq!(sent.len(), 1 + 6 + 1);
    }
}
