use super::{
    Answer, Applied, Refusal, chain_layer, disk_at, disk_layer, malformed, model, noted, proto,
    stored, volume_at,
};
use crate::state::{Images, Makings, State};
use proto::chain_layer::Is;
use std::collections::HashSet;

use super::pool::Quickly;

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

/// The images' layers that some volume's chain names.
fn named_images(state: &State) -> HashSet<&str, Quickly> {
    let images = state.table::<Images>();
    state
        .volumes
        .iter()
        .flat_map(|volume| volume.chain.iter().map(|layer| layer.layer.as_str()))
        .filter(|layer| images.names(layer))
        .collect()
}

/// The image layers to give a fresh name, by digest, each with whether it
/// is an idle one to reset (else a stuck one whose volumes are moved to the
/// new name).
fn unsettled(state: &State) -> Vec<(String, bool)> {
    let named = named_images(state);
    let making = state.table::<Makings>();
    state
        .table::<Images>()
        .in_order()
        .filter_map(|image| {
            let named = named.contains(image.layer.as_str());
            let idle_reset = !named && (image.made || !image.maker.is_empty());
            let stuck = named
                && !image.made
                && old_name(&image.layer)
                && !super::pool::has_segments(state, &super::disk_layer(&image.layer))
                && state.volumes.iter().all(|volume| {
                    volume.chain.iter().all(|layer| layer.layer != image.layer)
                        || making.get(&volume.name).is_some()
                });
            (idle_reset || stuck).then(|| (image.digest.clone(), idle_reset))
        })
        .collect()
}

pub fn settle(state: &mut State) {
    for (digest, idle_reset) in unsettled(state) {
        let Ok(parsed) = Digest::parse(&digest) else {
            continue;
        };
        let stem = parsed.stem();
        let fresh = mint(&mut state.image_names, &stem);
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
        for volume in &mut state.volumes {
            for layer in &mut volume.chain {
                if layer.layer == old {
                    layer.layer.clone_from(&fresh);
                }
            }
        }
        super::stored(state, super::disk_layer(&fresh));
    }
}

pub fn forget_unmade(state: &mut State) {
    let making = state.table::<Makings>();
    let unsure = |image: &proto::ImageLayer| !image.made && !making.resolves(&image.digest);
    if !state.table::<Images>().in_order().any(unsure) {
        return;
    }
    let named = named_images(state);
    let gone: Vec<String> = state
        .table::<Images>()
        .in_order()
        .filter(|image| unsure(image) && !named.contains(image.layer.as_str()))
        .map(|image| image.digest.clone())
        .collect();
    for digest in gone {
        state.delete::<Images>(&digest);
    }
}

fn frozen_first<'a>(state: &'a proto::State, disk: &str) -> Option<&'a str> {
    let volume = &state.volumes[volume_at(state, disk)?];
    volume
        .chain
        .first()
        .filter(|layer| layer.is() == Is::Frozen)
        .map(|layer| layer.layer.as_str())
}

pub fn resolved(state: &mut State, resolved: proto::reported::Resolved) -> Applied {
    let at = disk_at(state, &resolved.disk)?;
    let digest = Digest::parse(&resolved.digest)?;
    let Some(making) = state.table::<Makings>().get(&resolved.disk) else {
        let named = state.table::<Images>().get(&resolved.digest).is_some()
            && frozen_first(state, &resolved.disk)
                .is_some_and(|layer| layer.starts_with(&digest.stem()));
        return match named {
            true => Ok(Answer::of(&state.disks[at])),
            false => Err(malformed("a disk that is being made from an image")),
        };
    };
    if !matches!(making.from, Some(proto::making::From::Image(_))) {
        return Err(malformed("a disk that is being made from an image"));
    }
    match making.digest.as_str() {
        "" => {}
        earlier if earlier == resolved.digest => return Ok(Answer::of(&state.disks[at])),
        _ => return Err(malformed("the digest the disk was resolved to before")),
    }
    let image = match state.table::<Images>().get(&resolved.digest).cloned() {
        Some(image) => image,
        None => {
            let image = proto::ImageLayer {
                digest: resolved.digest.clone(),
                generation: 1,
                layer: mint(&mut state.image_names, &digest.stem()),
                ..Default::default()
            };
            let Ok(_) = state.put::<Images>(image.clone());
            image
        }
    };
    let layer = image.layer.clone();
    state.update::<Makings, _>(&resolved.disk, |making| {
        making.digest.clone_from(&resolved.digest);
    });
    if let Some(volume) = volume_at(state, &resolved.disk) {
        state.volumes[volume]
            .chain
            .insert(0, chain_layer(&layer, Is::Frozen));
    }
    stored(state, disk_layer(&layer));
    if image.made {
        let (size, says) = (image.size, image.says.clone());
        return ready(state, &resolved.disk, size, says);
    }
    if image.maker.is_empty() {
        state.update::<Images, _>(&resolved.digest, |image| {
            image.maker.clone_from(&resolved.disk);
        });
    }
    Ok(Answer::of(&state.disks[at]))
}

fn ready(state: &mut State, disk: &str, size: u64, says: Option<model::ImageSays>) -> Applied {
    let at = disk_at(state, disk)?;
    state.delete::<Makings>(&disk.to_owned());
    if size != 0
        && let Some(volume) = volume_at(state, disk)
    {
        state.volumes[volume].size = size;
    }
    let disk = &mut state.disks[at];
    disk.ready = true;
    disk.failed = None;
    if size != 0 {
        disk.size = size;
    }
    if says.is_some() {
        disk.says = says;
    }
    Ok(Answer::of(disk))
}

fn failed(state: &mut State, disk: &str, why: String) -> Applied {
    let at = disk_at(state, disk)?;
    state.delete::<Makings>(&disk.to_owned());
    let disk = &mut state.disks[at];
    disk.ready = false;
    disk.failed = Some(why);
    Ok(Answer::of(disk))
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

pub fn disk_ready(state: &mut State, made: proto::ReadyDisk) -> Applied {
    let digest = digest_of(state, &made.disk);
    let answer = ready(state, &made.disk, made.size, made.says.clone())?;
    let Some(digest) = digest else {
        return Ok(answer);
    };
    let Some(Ok(true)) = state.update::<Images, _>(&digest, |image| {
        if image.maker != made.disk {
            return false;
        }
        image.made = true;
        image.size = made.size;
        image.says = made.says.clone();
        image.maker.clear();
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
    let broken: Vec<String> = state
        .volumes
        .iter()
        .filter(|volume| volume.chain.iter().any(|known| known.layer == layer))
        .map(|volume| volume.name.clone())
        .collect();
    for disk in broken {
        if let Some(at) = state.disks.iter().position(|known| known.id == disk) {
            state.disks[at].failed = Some(why.clone());
        }
    }
    noted()
}

fn give_up(state: &mut State, digest: &str, why: &str) -> Result<(), Refusal> {
    let next = mint(&mut state.image_names, &Digest::parse(digest)?.stem());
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
