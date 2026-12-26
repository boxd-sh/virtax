//! Whether a certificate made elsewhere can be taken from its two secrets:
//! they hold a certificate and the key that goes with it. The two are set
//! one after the other, so for a moment they need not go together; until
//! they do, the pair taken before goes on being shown. Each host is then
//! shown the pair that covers it. The judging itself is the program
//! crate's, so that control judges a pair as the ingress nodes do.

pub use virtax_program::pair::{names, unshowable};

#[cfg(test)]
mod tests;
