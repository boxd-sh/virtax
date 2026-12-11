//! The cluster's protocol types, generated from `cluster/proto`, apart from the crate that keeps and agrees the state.

tonic::include_proto!("virtax.cluster");

pub const METHODS: &[(&str, &[&str])] = include!(concat!(env!("OUT_DIR"), "/methods.rs"));

/// The agreed state's fields as its descriptor declares them: name and field
/// number.
pub const STATE_FIELDS: &[(&str, u32)] = include!(concat!(env!("OUT_DIR"), "/state_fields.rs"));

/// The agreed state's fields held as tables by the state layer: they have no
/// field in the generated [`State`], which is only the rest.
pub const HELD_FIELDS: &[&str] = include!(concat!(env!("OUT_DIR"), "/held.rs"));

/// The agreed state's lists and maps that are not held as tables: each
/// stands in the rest in the order it was first put.
pub const LISTS_IN_THE_REST: &[&str] = include!(concat!(env!("OUT_DIR"), "/lists_in_the_rest.rs"));

/// Shadows prost's ways of reading a whole state into the rest, so that
/// calling one by this type's name fails a build that denies warnings.
impl State {
    #[deprecated(
        note = "this type is the agreed state without its kinds held as tables: read a whole state with virtax_cluster::state::State::decode"
    )]
    pub fn decode(from: impl prost::bytes::Buf) -> Result<Self, prost::DecodeError> {
        <Self as prost::Message>::decode(from)
    }

    #[deprecated(
        note = "this type is the agreed state without its kinds held as tables: read a whole state with virtax_cluster::state::State::decode"
    )]
    pub fn decode_length_delimited(
        from: impl prost::bytes::Buf,
    ) -> Result<Self, prost::DecodeError> {
        <Self as prost::Message>::decode_length_delimited(from)
    }

    #[deprecated(
        note = "this type is the agreed state without its kinds held as tables: read a whole state with virtax_cluster::state::State::decode"
    )]
    pub fn merge(&mut self, from: impl prost::bytes::Buf) -> Result<(), prost::DecodeError> {
        <Self as prost::Message>::merge(self, from)
    }

    #[deprecated(
        note = "this type is the agreed state without its kinds held as tables: read a whole state with virtax_cluster::state::State::decode"
    )]
    pub fn merge_length_delimited(
        &mut self,
        from: impl prost::bytes::Buf,
    ) -> Result<(), prost::DecodeError> {
        <Self as prost::Message>::merge_length_delimited(self, from)
    }
}
