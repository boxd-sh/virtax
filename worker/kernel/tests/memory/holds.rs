use std::fs::File;

use virtax_host_module::{Control, Memory, NoSuchLayer, PAGE};
use virtax_machine::{Bytes, HostFile};

use crate::common::{base_page, layer, mapped, memory, pages, removed, try_directory};
use crate::mapping::Mapping;

#[test]
#[ignore = "needs root and the host module loaded"]
fn holds_lists_what_a_layer_has_of_its_own() {
    let run = std::process::id();
    let control = Control::open().unwrap();
    let path = try_directory().join(format!("virtax-sparse-{run}"));
    let file = File::create(&path).unwrap();
    for index in [0, 1, 2, 7, 20, 21] {
        std::os::unix::fs::FileExt::write_all_at(&file, &base_page(index), index * PAGE).unwrap();
    }
    file.set_len(32 * PAGE).unwrap();
    drop(file);
    let sparse = layer(&format!("sparse-{run}"));
    control
        .import(&sparse, &HostFile::from(path.clone()))
        .unwrap()
        .unwrap();
    let held = pages(&control.holds(&sparse).unwrap().unwrap());
    println!("virtax-try: a sparse file holds {held:?}");
    assert_eq!(held, vec![(0, 3), (7, 1), (20, 2)]);

    let (region, mapping) = mapped(
        &control,
        32,
        std::slice::from_ref(&sparse),
        &format!("sparse-{run}"),
    );
    assert_eq!(mapping.page(7), base_page(7));
    assert!(
        mapping.page(8).iter().all(|byte| *byte == 0),
        "a hole reads from below"
    );
    for index in [3, 4, 5, 9, 31] {
        mapping.write(index, 1);
    }
    assert_eq!(
        pages(&control.holds(&region.chain.own).unwrap().unwrap()),
        vec![(3, 3), (9, 1), (31, 1)]
    );
    assert!(matches!(
        control.holds(&layer(&format!("missing-{run}"))).unwrap(),
        Err(NoSuchLayer { .. })
    ));
    let many = control.create(Bytes(4096 * PAGE), &[]).unwrap().unwrap();
    let many_memory = format!("many-{run}");
    control
        .map(&many.name, &memory(&many_memory), Bytes(0))
        .unwrap()
        .unwrap();
    let scattered = Mapping::of(Memory::take(&memory(&many_memory)).unwrap().unwrap());
    for index in (0..4096).step_by(2) {
        scattered.write(index, 1);
    }
    assert_eq!(
        control.holds(&many.chain.own).unwrap().unwrap().len(),
        2048,
        "a long answer comes back whole"
    );
    removed(&control, vec![(region, mapping), (many, scattered)]);
    assert_eq!(control.forget(&sparse).unwrap(), Ok(sparse.clone()));
    std::fs::remove_file(&path).unwrap();
}
