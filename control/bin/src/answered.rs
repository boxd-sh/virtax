//! A machine or a point as the control API answers it: with what it needs
//! said, x86-64 for one made before the eighth rules, which the cluster
//! keeps without it so that the state stays as older builds keep it.

use tonic::Response;
use virtax_cluster::apply::architecture::{needs_of, point_needs_of};
use virtax_cluster::proto::Placed;
use virtax_machine::proto::Point;

pub trait Answered {
    fn answered(self) -> Self;
}

impl Answered for Placed {
    fn answered(mut self) -> Self {
        self.needs = Some(needs_of(&self));
        self
    }
}

impl Answered for Point {
    fn answered(mut self) -> Self {
        self.needs = Some(point_needs_of(&self));
        self
    }
}

/// The answer to a call for one machine or one point.
pub fn answer<T: Answered>(one: T) -> Response<T> {
    Response::new(one.answered())
}

#[cfg(test)]
#[path = "answered_tests.rs"]
mod tests;
