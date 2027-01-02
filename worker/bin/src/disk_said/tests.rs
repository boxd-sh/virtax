use super::DiskSaid;
use crate::names::VolumeName;

fn disk() -> VolumeName {
    VolumeName::from("dsk-1")
}

fn words(said: &str) -> Option<String> {
    Some(said.to_owned())
}

#[test]
fn words_this_program_never_said_are_left_as_they_are() {
    let said = DiskSaid::default();
    assert_eq!(said.put_back(&disk(), None), None);
    assert_eq!(
        said.put_back(&disk(), words("its own, from before").as_ref()),
        None
    );
}

#[test]
fn what_the_maker_said_on_its_way_is_let_arrive() {
    let said = DiskSaid::default();
    said.said(&disk(), words("first"), None);
    said.said(&disk(), words("second"), None);
    for held in [None, words("first"), words("second")] {
        assert_eq!(said.put_back(&disk(), held.as_ref()), None, "{held:?}");
    }
}

#[test]
fn another_s_words_over_the_maker_s_are_replaced_by_its_own() {
    let said = DiskSaid::default();
    said.said(&disk(), words("fetching"), None);
    assert_eq!(said.put_back(&disk(), words("fetching").as_ref()), None);
    // Once its words were held, nothing said before them passes any more.
    assert_eq!(
        said.put_back(&disk(), words("dead").as_ref()),
        Some(words("fetching"))
    );
    assert_eq!(said.put_back(&disk(), None), Some(words("fetching")));
}

#[test]
fn a_disk_no_longer_made_here_is_forgotten() {
    let said = DiskSaid::default();
    said.said(&disk(), words("fetching"), None);
    assert_eq!(
        said.put_back(&disk(), words("dead").as_ref()),
        Some(words("fetching"))
    );
    said.keep_only(std::iter::empty());
    assert_eq!(said.put_back(&disk(), words("dead").as_ref()), None);
}
