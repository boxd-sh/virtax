//! Bytes a caller gives to be sent, as a file's contents or a command's input, go in pieces no larger than one message
//! of the call may carry: a larger piece is cut here, however the caller cut its bytes, and they arrive whole and in
//! order.

use std::pin::Pin;
use std::task::{Context, Poll};

use tokio_stream::Stream;

/// The most bytes a caller gave that go in one message: what the control API takes in one is larger.
pub(crate) const PIECE: usize = 1 << 20;

/// The pieces of one caller's bytes, made one at a time as they are sent: bytes no larger than a piece go as they
/// are; of larger ones, each piece is copied out as it goes, so the bytes are never held twice over.
pub(crate) struct Cut {
    whole: Vec<u8>,
    at: usize,
}

impl Iterator for Cut {
    type Item = Vec<u8>;

    fn next(&mut self) -> Option<Vec<u8>> {
        if self.at >= self.whole.len() {
            return None;
        }
        if self.at == 0 && self.whole.len() <= PIECE {
            self.at = self.whole.len();
            return Some(std::mem::take(&mut self.whole));
        }
        let end = (self.at + PIECE).min(self.whole.len());
        let piece = self.whole.get(self.at..end).unwrap_or_default().to_vec();
        self.at = end;
        if self.at >= self.whole.len() {
            self.whole = Vec::new();
        }
        Some(piece)
    }
}

/// BYTES in order, in pieces of at most [`PIECE`] bytes; nothing for nothing.
pub(crate) fn cut(bytes: Vec<u8>) -> Cut {
    Cut {
        whole: bytes,
        at: 0,
    }
}

/// What STREAM gives, each item as SPLIT cuts it, in order.
pub(crate) fn pieces<S, F, I>(stream: S, split: F) -> Pieces<S, F, I>
where
    S: Stream + Unpin,
    F: FnMut(S::Item) -> I + Unpin,
    I: Iterator<Item = S::Item> + Unpin,
{
    Pieces {
        stream,
        split,
        pending: None,
    }
}

pub(crate) struct Pieces<S, F, I> {
    stream: S,
    split: F,
    pending: Option<I>,
}

impl<S, F, I> Stream for Pieces<S, F, I>
where
    S: Stream + Unpin,
    F: FnMut(S::Item) -> I + Unpin,
    I: Iterator<Item = S::Item> + Unpin,
{
    type Item = S::Item;

    fn poll_next(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<S::Item>> {
        let this = self.get_mut();
        loop {
            if let Some(next) = this.pending.as_mut().and_then(Iterator::next) {
                return Poll::Ready(Some(next));
            }
            this.pending = None;
            match Pin::new(&mut this.stream).poll_next(context) {
                Poll::Ready(Some(item)) => this.pending = Some((this.split)(item)),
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
            vec![4; PIECE + 1],
        ];
        let sent: Vec<Vec<u8>> = pieces(tokio_stream::iter(given.clone()), cut)
            .collect()
            .await;
        assert!(
            sent.iter()
                .all(|piece| !piece.is_empty() && piece.len() <= PIECE)
        );
        assert_eq!(sent.concat(), given.concat());
        assert_eq!(sent.len(), 1 + 6 + 1 + 2);
    }
}
