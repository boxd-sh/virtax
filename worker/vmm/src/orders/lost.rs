use super::blocks_lost;
use tonic::Code;
use virtax_machine::CannotStart;

#[test]
fn a_machine_whose_block_cannot_be_had_back_cannot_start_and_the_block_is_named() {
    let status = blocks_lost(&["root".to_owned()]);
    assert_eq!(status.code(), Code::Unavailable);
    let why = "the block root cannot be had back from the storage server".to_owned();
    assert_eq!(
        status.message(),
        format!("{}: {why}", CannotStart { why: why.clone() })
    );
    assert!(
        status
            .message()
            .contains("the block root cannot be had back from the storage server"),
        "{}",
        status.message()
    );
}

#[test]
fn every_block_that_cannot_be_had_back_is_named() {
    let status = blocks_lost(&["root".to_owned(), "data".to_owned()]);
    assert!(
        status
            .message()
            .contains("the blocks root, data cannot be had back from the storage server"),
        "{}",
        status.message()
    );
}
