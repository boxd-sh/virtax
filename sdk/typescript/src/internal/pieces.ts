/** The most bytes a caller gave that go in one message: what the control API takes in one is larger, and a larger
 * piece is cut to this, however the caller cut its bytes. */
export const piece = 1 << 20;

/** WHOLE in order, in pieces of at most `piece` bytes; nothing for nothing. */
export function* pieces(whole: Uint8Array): Iterable<Uint8Array> {
  for (let at = 0; at < whole.byteLength; at += piece) yield whole.subarray(at, at + piece);
}
