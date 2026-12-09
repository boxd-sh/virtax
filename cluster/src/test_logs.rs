#![allow(deprecated, reason = "tests build and read agreed states whole")]

use crate::proto::{self, Change, change::Change as C, reported::Reported};
use virtax_machine::proto as model;

#[path = "../tests/segments/generated.rs"]
pub(crate) mod generated;
