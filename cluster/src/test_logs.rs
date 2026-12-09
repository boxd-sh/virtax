#![allow(deprecated, reason = "tests build and read agreed states whole")]

use crate::proto::{self, Change, change::Change as C, reported::Reported};
use virtax_machine::proto as model;

#[path = "../tests/segments/generated.rs"]
#[allow(
    dead_code,
    reason = "the crate's tests use part of the generator the integration tests share"
)]
pub(crate) mod generated;
