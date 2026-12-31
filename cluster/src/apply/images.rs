use super::{
    Answer, Applied, Refusal, chain_layer, changed_disk, disk_at, disk_layer, known_layer,
    malformed, model, noted, proto, update_disk, volume, volumes_with,
};
use crate::state::{ImageByLayer, Images, Makings, PoolPlaces, Rows, State, UnmadeImage, Volumes};
use proto::chain_layer::Is;
use proto::stored_layer_name::Name;
use std::collections::BTreeSet;

struct Digest<'a> {
    hex: &'a str,
}

impl<'a> Digest<'a> {
    fn parse(text: &'a str) -> Result<Self, Refusal> {
        let hex = match text.split_once(':') {
            Some(("sha256", hex)) if hex.len() == 64 => hex,
            Some(("sha512", hex)) if hex.len() == 128 => hex,
            _ => return Err(malformed("an image digest, such as sha256:<64 hex digits>")),
        };
        match hex
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        {
            true => Ok(Self { hex }),
            false => Err(malformed("an image digest, such as sha256:<64 hex digits>")),
        }
    }

    fn stem(&self) -> String {
        format!("image-{}-", &self.hex[..24])
    }
}

fn mint(count: &mut u64, stem: &str) -> String {
    *count += 1;
    format!("{stem}n{count}")
}

fn old_name(layer: &str) -> bool {
    layer
        .rsplit_once('-')
        .is_some_and(|(_, last)| !last.is_empty() && last.bytes().all(|byte| byte.is_ascii_digit()))
}

fn named(state: &State, layer: &str) -> bool {
    volumes_with(state, layer).next().is_some()
}

fn unsettled_one(state: &State, image: &proto::ImageLayer) -> Option<(String, bool)> {
    let making = state.table::<Makings>();
    let named = named(state, &image.layer);
    let idle_reset = !named && (image.made || !image.maker.is_empty());
    let stuck = named
        && !image.made
        && old_name(&image.layer)
        && !super::pool::has_segments(state, &super::disk_layer(&image.layer))
        && volumes_with(state, &image.layer).all(|volume| making.get(&volume.name).is_some());
    (idle_reset || stuck).then(|| (image.digest.clone(), idle_reset))
}

/// The images a change may have left to settle, by digest: those it wrote,
/// and those whose layer a written volume's chain names or named, a written
/// making's volume names, or a written place holds or held; `None` when a
/// kind was taken in whole, the state was not settled since it was taken
/// in, or below the fifth rules, where every image is one at every change
/// as the builds before them did.
fn touched_images(state: &State) -> Option<BTreeSet<String>> {
    if !state.is_settled() {
        return None;
    }
    let touched = state.touched();
    let mut digests = BTreeSet::new();
    let mut layers = BTreeSet::new();
    match touched.of::<Images>() {
        Some(Rows::Whole) => return None,
        Some(Rows::Changed(written)) => digests.extend(
            written
                .iter()
                .filter(|(_, wrote)| wrote.after.is_some())
                .map(|(digest, _)| digest.clone()),
        ),
        None => {}
    }
    match touched.of::<Volumes>() {
        Some(Rows::Whole) => return None,
        Some(Rows::Changed(written)) => {
            for wrote in written.values() {
                for placed in wrote.before.iter().chain(&wrote.after) {
                    layers.extend(placed.row.chain.iter().map(|layer| layer.layer.clone()));
                }
            }
        }
        None => {}
    }
    match touched.of::<Makings>() {
        Some(Rows::Whole) => return None,
        Some(Rows::Changed(written)) => {
            for disk in written.keys() {
                if let Some(volume) = state.table::<Volumes>().get(disk) {
                    layers.extend(volume.chain.iter().map(|layer| layer.layer.clone()));
                }
            }
        }
        None => {}
    }
    match touched.of::<PoolPlaces>() {
        Some(Rows::Whole) => return None,
        Some(Rows::Changed(written)) => {
            for wrote in written.values() {
                for placed in wrote.before.iter().chain(&wrote.after) {
                    if let Some(proto::StoredLayerName {
                        name: Some(Name::Disk(layer)),
                    }) = super::pool::layer_of(&placed.row)
                    {
                        layers.insert(layer.clone());
                    }
                }
            }
        }
        None => {}
    }
    let images = state.table::<Images>();
    for layer in layers {
        digests.extend(
            images
                .by::<ImageByLayer>(layer.clone()..=layer)
                .map(|image| image.digest.clone()),
        );
    }
    Some(digests)
}

fn walked(state: &State) -> Vec<(String, bool)> {
    state
        .table::<Images>()
        .in_order()
        .filter_map(|image| unsettled_one(state, image))
        .collect()
}

/// The image layers to give a fresh name, by digest, each with whether it
/// is an idle one to reset (else a stuck one whose volumes are moved to the
/// new name), in the images' order.
pub(crate) fn unsettled(state: &State) -> Vec<(String, bool)> {
    let found = match touched_images(state) {
        None => walked(state),
        Some(digests) => state
            .table::<Images>()
            .in_order_of(&digests)
            .filter_map(|image| unsettled_one(state, image))
            .collect(),
    };
    #[cfg(debug_assertions)]
    if SETTLED_BEFORE.get() {
        assert_eq!(
            found,
            walked(state),
            "the images a change touched are the walk's; touched {:?}",
            state.touched().kinds().collect::<Vec<_>>()
        );
    }
    found
}

#[cfg(debug_assertions)]
thread_local! {
    /// Whether the state was settled when the change being applied began:
    /// only then are the images a change touched all it can leave to settle.
    pub(crate) static SETTLED_BEFORE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(debug_assertions)]
pub(crate) fn settled(state: &State) -> bool {
    walked(state).is_empty()
}

pub fn settle(state: &mut State) {
    for (digest, idle_reset) in unsettled(state) {
        let Ok(parsed) = Digest::parse(&digest) else {
            continue;
        };
        let stem = parsed.stem();
        let fresh = mint(state.image_names_mut(), &stem);
        let Some(Ok(old)) = state.update::<Images, _>(&digest, |image| {
            let old = std::mem::replace(&mut image.layer, fresh.clone());
            image.generation += 1;
            if idle_reset {
                image.made = false;
                image.size = 0;
                image.says = None;
                image.maker.clear();
            }
            old
        }) else {
            continue;
        };
        if idle_reset {
            continue;
        }
        let named: Vec<String> = volumes_with(state, &old)
            .map(|volume| volume.name.clone())
            .collect();
        for name in named {
            state.update::<Volumes, _>(&String::from(&name), |volume| {
                for layer in &mut volume.chain {
                    if layer.layer == old {
                        layer.layer.clone_from(&fresh);
                    }
                }
            });
        }
        super::known_layer(state, super::disk_layer(&fresh));
    }
}

pub fn forget_unmade(state: &mut State) {
    let making = state.table::<Makings>();
    let unsure: Vec<(String, String)> = state
        .table::<Images>()
        .by::<UnmadeImage>(..)
        .filter(|image| !making.resolves(&image.digest))
        .map(|image| (image.digest.clone(), image.layer.clone()))
        .collect();
    if unsure.is_empty() {
        return;
    }
    let gone: Vec<String> = unsure
        .into_iter()
        .filter(|(_, layer)| !named(state, layer))
        .map(|(digest, _)| digest)
        .collect();
    for digest in gone {
        state.delete::<Images>(&digest);
    }
}

fn frozen_first<'a>(state: &'a State, disk: &str) -> Option<&'a str> {
    volume(state, disk)?
        .chain
        .first()
        .filter(|layer| layer.is() == Is::Frozen)
        .map(|layer| layer.layer.as_str())
}

pub fn resolved(state: &mut State, resolved: proto::reported::Resolved) -> Applied {
    disk_at(state, &resolved.disk)?;
    let digest = Digest::parse(&resolved.digest)?;
    let Some(making) = state.table::<Makings>().get(&resolved.disk) else {
        let named = state.table::<Images>().get(&resolved.digest).is_some()
            && frozen_first(state, &resolved.disk)
                .is_some_and(|layer| layer.starts_with(&digest.stem()));
        return match named {
            true => Ok(Answer::of(disk_at(state, &resolved.disk)?)),
            false => Err(malformed("a disk that is being made from an image")),
        };
    };
    if !matches!(making.from, Some(proto::making::From::Image(_))) {
        return Err(malformed("a disk that is being made from an image"));
    }
    match making.digest.as_str() {
        "" => {}
        earlier if earlier == resolved.digest => {
            return Ok(Answer::of(disk_at(state, &resolved.disk)?));
        }
        _ => return Err(malformed("the digest the disk was resolved to before")),
    }
    let image = match state.table::<Images>().get(&resolved.digest).cloned() {
        Some(image) => image,
        None => {
            let layer = mint(state.image_names_mut(), &digest.stem());
            let image = proto::ImageLayer {
                digest: resolved.digest.clone(),
                generation: 1,
                layer,
                ..Default::default()
            };
            let Ok(_) = state.put::<Images>(image.clone());
            image
        }
    };
    let image = match crate::rules::seventeenth(state)
        && image.made
        && image.conversion < resolved.conversion
    {
        true => made_anew(state, &resolved.digest, &digest)?,
        false => image,
    };
    let layer = image.layer.clone();
    state.update::<Makings, _>(&resolved.disk, |making| {
        making.digest.clone_from(&resolved.digest);
    });
    state.update::<Volumes, _>(&String::from(&resolved.disk), |volume| {
        volume.chain.insert(0, chain_layer(&layer, Is::Frozen));
    });
    known_layer(state, disk_layer(&layer));
    if image.made {
        let (size, says) = (image.size, image.says.clone());
        return ready(state, &resolved.disk, size, says);
    }
    if image.maker.is_empty() {
        state.update::<Images, _>(&resolved.digest, |image| {
            image.maker.clone_from(&resolved.disk);
        });
    }
    Ok(Answer::of(disk_at(state, &resolved.disk)?))
}

fn ready(state: &mut State, disk: &str, size: u64, says: Option<model::ImageSays>) -> Applied {
    disk_at(state, disk)?;
    state.delete::<Makings>(&disk.to_owned());
    if size != 0 {
        state.update::<Volumes, _>(&String::from(disk), |volume| volume.size = size);
    }
    changed_disk(state, disk, |row| {
        row.ready = true;
        row.failed = None;
        if size != 0 {
            row.size = size;
        }
        if says.is_some() {
            row.says = says;
        }
        Answer::of(&*row)
    })
}

fn failed(state: &mut State, disk: &str, why: String) -> Applied {
    disk_at(state, disk)?;
    state.delete::<Makings>(&disk.to_owned());
    changed_disk(state, disk, |row| {
        row.ready = false;
        row.failed = Some(why);
        Answer::of(&*row)
    })
}

fn digest_of(state: &State, disk: &str) -> Option<String> {
    state
        .table::<Makings>()
        .get(&disk.to_owned())
        .map(|making| making.digest.clone())
        .filter(|digest| !digest.is_empty())
}

fn waiting(state: &State, digest: &str) -> Vec<String> {
    state
        .table::<Makings>()
        .of_digest(digest)
        .map(|making| making.disk.clone())
        .collect()
}

/// Why a disk made from an image is not taken as ready from the tenth rules
/// on: its worker made another layer than the one the image has, or did not
/// say which.
fn not_the_image_s(made: &str, image: &str) -> String {
    match made {
        "" => format!(
            "the worker did not say which layer it made the disk into, and the image's layer is {image}: no disk is ready over a layer that was never written"
        ),
        made => format!(
            "the disk was made into the layer {made}, and the image's layer is {image}: no disk is ready over a layer that was never written"
        ),
    }
}

/// Why a disk made from the image of `digest` is not taken as ready from the
/// tenth rules on when the record has no image of that digest: no layer can
/// be the image's.
fn no_image(made: &str, digest: &str) -> String {
    let made = match made {
        "" => String::from("no layer named"),
        made => format!("the layer {made}"),
    };
    format!(
        "the disk was made from the image {digest}, which the record no longer has, into {made}: no disk is ready over a layer that was never written"
    )
}

pub fn disk_ready(state: &mut State, made: proto::ReadyDisk) -> Applied {
    let digest = digest_of(state, &made.disk);
    if crate::rules::tenth(state)
        && let Some(digest) = &digest
    {
        let why = match state.table::<Images>().get(digest) {
            None => Some(no_image(&made.layer, digest)),
            Some(image) if image.layer != made.layer => {
                Some(not_the_image_s(&made.layer, &image.layer))
            }
            Some(_) => None,
        };
        if let Some(why) = why {
            return disk_failed(
                state,
                proto::reported::Failed {
                    failed: made.disk,
                    why,
                },
            );
        }
    }
    let answer = ready(state, &made.disk, made.size, made.says.clone())?;
    let Some(digest) = digest else {
        return Ok(answer);
    };
    let seventeenth = crate::rules::seventeenth(state);
    let Some(Ok(true)) = state.update::<Images, _>(&digest, |image| {
        if image.maker != made.disk {
            return false;
        }
        image.made = true;
        image.size = made.size;
        image.says = made.says.clone();
        image.maker.clear();
        if seventeenth {
            image.conversion = made.conversion;
        }
        true
    }) else {
        return Ok(answer);
    };
    for disk in waiting(state, &digest) {
        ready(state, &disk, made.size, made.says.clone())?;
    }
    Ok(answer)
}

pub fn disk_failed(state: &mut State, report: proto::reported::Failed) -> Applied {
    let digest = digest_of(state, &report.failed);
    let answer = failed(state, &report.failed, report.why.clone())?;
    if let Some(digest) = digest
        && state
            .table::<Images>()
            .get(&digest)
            .is_some_and(|image| image.maker == report.failed)
    {
        give_up(
            state,
            &digest,
            &format!(
                "another disk of the same image could not make its layer: {}",
                report.why
            ),
        )?;
    }
    Ok(answer)
}

pub fn unreadable(state: &mut State, report: proto::reported::Unreadable) -> Applied {
    let Some(digest) = state
        .table::<Images>()
        .of_layer(&report.layer)
        .map(|image| image.digest.clone())
    else {
        return noted();
    };
    let layer = report.layer.clone();
    let why = format!(
        "the image's layer {layer} cannot be read ({}); remove the disk and make it again",
        report.why
    );
    give_up(state, &digest, &why)?;
    let broken: Vec<String> = volumes_with(state, &layer)
        .map(|volume| volume.name.clone())
        .collect();
    for disk in broken {
        update_disk(state, &disk, |known| known.failed = Some(why.clone()));
    }
    noted()
}

/// The image of `digest`, whose layer an older conversion made, under a fresh
/// layer to be made anew (from rules 17), as [`give_up`] does it but failing
/// no disk: the disks made from the old layer keep it in their chains, and
/// it goes once the last of them does. A maker under way at the raise, by a
/// worker that read its change before them, makes the row with conversion 0,
/// and the next disk resolved by a newer worker makes it anew once.
fn made_anew(
    state: &mut State,
    digest: &str,
    parsed: &Digest<'_>,
) -> Result<proto::ImageLayer, Refusal> {
    let next = mint(state.image_names_mut(), &parsed.stem());
    let Some(Ok(image)) = state.update::<Images, _>(&digest.to_owned(), |known| {
        known.generation += 1;
        known.layer = next;
        known.made = false;
        known.size = 0;
        known.says = None;
        known.maker.clear();
        known.conversion = 0;
        known.clone()
    }) else {
        return Err(malformed("an image the record has"));
    };
    Ok(image)
}

fn give_up(state: &mut State, digest: &str, why: &str) -> Result<(), Refusal> {
    let next = mint(state.image_names_mut(), &Digest::parse(digest)?.stem());
    let Some(Ok(())) = state.update::<Images, _>(&digest.to_owned(), |known| {
        known.generation += 1;
        known.layer = next;
        known.made = false;
        known.size = 0;
        known.says = None;
        known.maker.clear();
    }) else {
        return Ok(());
    };
    for disk in waiting(state, digest) {
        failed(state, &disk, String::from(why))?;
    }
    Ok(())
}

pub fn removed_disk(state: &mut State, disk: &str) {
    let Some(digest) = digest_of(state, disk) else {
        return;
    };
    if state
        .table::<Images>()
        .get(&digest)
        .is_none_or(|image| image.maker != disk)
    {
        return;
    }
    let next = state
        .table::<Makings>()
        .of_digest(&digest)
        .find(|making| making.disk != disk)
        .map(|making| making.disk.clone())
        .unwrap_or_default();
    state.update::<Images, _>(&digest, |image| image.maker = next);
}

#[cfg(test)]
mod ready_layer_tests;

#[cfg(test)]
mod conversion_tests;
