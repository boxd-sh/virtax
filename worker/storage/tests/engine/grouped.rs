use super::*;

#[test]
fn writes_from_many_threads_at_once_are_appended_together_and_each_reads_back() {
    let place = Place::small();
    let size = 64 * MIB;
    place
        .record
        .put("g", size, &[], Some("g-0"), Some("worker-0"));
    let engine = place.worker("worker-0");
    let disk = engine.warm(&VolumeName::from("g")).expect("warm");
    let writers = 16u64;
    let region = size / writers;
    let models: Vec<Vec<u8>> = (0..writers)
        .map(|writer| {
            let disk = Arc::clone(&disk);
            thread::spawn(move || {
                let mut model = vec![0u8; region as usize];
                let mut seed = 1000 + writer;
                for _ in 0..1500 {
                    seed = next(seed);
                    let blocks = (seed >> 50) % 4 + 1;
                    let len = blocks * 4096;
                    let at = (seed >> 9) % ((region - len) / 4096 + 1) * 4096;
                    let data = pattern(seed, len as usize);
                    disk.write(writer * region + at, &data).expect("a write");
                    model[at as usize..(at + len) as usize].copy_from_slice(&data);
                }
                model
            })
        })
        .map(|writer| writer.join().expect("a writer"))
        .collect();
    let whole: Vec<u8> = models.concat();
    let mut read = vec![0; size as usize];
    disk.read(0, &mut read).expect("a read");
    assert!(read == whole, "what many threads wrote at once reads back");
    settle(&engine);
    let _ = engine.stop();
    drop(disk);
    place
        .record
        .put("g", size, &[], Some("g-0"), Some("worker-1"));
    let other = place.worker("worker-1");
    let disk = other
        .warm(&VolumeName::from("g"))
        .expect("warm on another worker");
    disk.read(0, &mut read).expect("a read");
    assert!(
        read == whole,
        "the log of writes appended together reads back on another worker"
    );
}
