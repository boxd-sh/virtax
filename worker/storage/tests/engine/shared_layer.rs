use super::*;

/// A frozen layer `img`, whole in the pool, made through volume `seed`, and
/// what it holds.
fn image(place: &Place, size: u64) -> Model {
    place
        .record
        .put("seed", size, &[], Some("img"), Some("worker-0"));
    let mut model = Model::new(size);
    {
        let engine = place.worker("worker-0");
        let disk = engine.warm(&VolumeName::from("seed")).expect("warm");
        model.write(&disk, 0, &pattern(3, size as usize));
        scribble(&mut model, &disk, 7, 200);
        disk.flush().expect("a flush");
        engine
            .freeze(&VolumeName::from("seed"), LayerName::from("seed-1"))
            .expect("a freeze");
        settle(&engine);
        let _ = engine.stop();
    }
    model
}

/// A volume dropped while another over the same image is warmed gives the
/// shared layer up only if nothing opens it meanwhile: the warm never finds
/// the layer's local copy half removed, and reads the image whole.
#[test]
fn a_drop_never_takes_a_shared_layer_from_under_a_warm_of_another_volume() {
    let place = Place::new(1024 * MIB, 4 * MIB, 64 << 10);
    let size = 32 * MIB;
    let model = image(&place, size);
    let engine = place.worker("worker-1");
    for round in 0..20 {
        let (a, b) = (format!("a-{round}"), format!("b-{round}"));
        place.record.put(
            &a,
            size,
            &["img"],
            Some(&format!("{a}-live")),
            Some("worker-1"),
        );
        place.record.put(
            &b,
            size,
            &["img"],
            Some(&format!("{b}-live")),
            Some("worker-1"),
        );
        let disk_a = engine.warm(&VolumeName::from(a.as_str())).expect("warm a");
        let mut whole = vec![0u8; size as usize];
        disk_a.read(0, &mut whole).expect("a read of a");
        drop(disk_a);
        let warmed = thread::scope(|scope| {
            let dropping = scope.spawn(|| engine.drop_volume(&VolumeName::from(a.as_str())));
            thread::sleep(Duration::from_micros((round % 40) * 250));
            let warmed = engine.warm(&VolumeName::from(b.as_str()));
            dropping.join().expect("the drop ends").expect("a dropped");
            warmed
        });
        let disk = warmed.unwrap_or_else(|error| panic!("round {round}: warm b: {error}"));
        model.check(&disk);
        engine
            .drop_volume(&VolumeName::from(b.as_str()))
            .expect("b dropped");
    }
}

/// Two volumes over the same image warmed at once on a worker that has not
/// opened the image yet open its layer once: neither finds the other's half
/// written local copy of it.
#[test]
fn two_warms_at_once_over_the_same_image_open_its_layer_once() {
    let place = Place::small();
    let size = 8 * MIB;
    let model = image(&place, size);
    for round in 0..20 {
        let node = format!("fresh-{round}");
        let (a, b) = (format!("a-{round}"), format!("b-{round}"));
        place
            .record
            .put(&a, size, &["img"], Some(&format!("{a}-live")), Some(&node));
        place
            .record
            .put(&b, size, &["img"], Some(&format!("{b}-live")), Some(&node));
        let engine = place.worker(&node);
        let (warmed_a, warmed_b) = thread::scope(|scope| {
            let other = scope.spawn(|| engine.warm(&VolumeName::from(a.as_str())));
            let warmed_b = engine.warm(&VolumeName::from(b.as_str()));
            (other.join().expect("the warm ends"), warmed_b)
        });
        for (volume, warmed) in [(&a, warmed_a), (&b, warmed_b)] {
            let disk =
                warmed.unwrap_or_else(|error| panic!("round {round}: warm {volume}: {error}"));
            model.check(&disk);
        }
        let _ = engine.stop();
    }
}
