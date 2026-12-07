//! Saves places of the shared pool into local files, read only, and reads a
//! disk layer back out of them. Against the pool it connects one controller
//! per pool volume it reads, sends Identify to find the volume by its NGUID,
//! and Read to that volume; it sends no Write, Flush, Write Zeroes, Dataset
//! Management or reservation command to anything.

mod controller;
mod device;
mod layer;
mod pdu;
mod queue;

use std::collections::BTreeMap;
use std::fs;
use std::io::Write as _;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use controller::{Controller, Identity};
use device::{Device, Options};

const SUBNQN: &str = "nqn.2024-08.com.vastdata:67d8742a-30d3-5c08-80df-405e43fae9a3:storage-test-32715:storage-test-32715-block";
const HOSTNQN: &str = "nqn.2014-08.sh.latitude:id:sv-ogXka9ZxM0JdB";

/// The only volumes this tool reads, by the names the storage servers give
/// them: any other name, or any other namespace, is refused.
const POOLS: [(&str, &str); 2] = [
    ("storage-1", "ce523a37-6d45-4c82-8c87-26be7a23ffe0"),
    ("storage-2", "91cfa70d-b9f2-45d5-8c87-26d8c80e4e54"),
];

#[derive(Parser)]
#[command(
    about = "Save places of the pool into local files, read only, and read a disk layer out of them",
    after_help = "To see what a layer holds: list the places granted to it (from the workers' \
\"granted a segment\" lines or control's Granted changes) as POOL OFFSET lines, `dump` them on a \
worker that reaches the pool, then `segments`, `map`, `where` and `read` work on the saved files \
anywhere, without the pool."
)]
struct Cli {
    #[arg(long, default_value = "10.248.213.180")]
    addr: Ipv4Addr,
    #[arg(long, default_value_t = 4420)]
    port: u16,
    #[arg(long, default_value = SUBNQN)]
    subnqn: String,
    #[arg(long, default_value = HOSTNQN)]
    hostnqn: String,
    #[arg(
        long,
        help = "the host id of the worker this runs on, as its storage server's configuration says"
    )]
    hostid: Option<String>,
    #[arg(long, default_value_t = 8, help = "reads in flight on the one queue")]
    depth: u16,
    #[arg(long, default_value_t = 10_000)]
    kato_ms: u32,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Lists the namespaces the controller shows (Identify only).
    Identify,
    /// Reads every place named in `places` ("POOL OFFSET" per line, in the
    /// order given) into `out`/POOL-OFFSET, skipping a place already saved
    /// whole, and records each in `out`/manifest.tsv.
    Dump {
        #[arg(long)]
        places: PathBuf,
        #[arg(long)]
        out: PathBuf,
        #[arg(long, default_value_t = 64 << 20)]
        segment: u64,
    },
    /// Reads the first block of every segment of each pool volume this tool
    /// reads (Read only) and writes one line per segment to `out`: POOL, AT,
    /// then the header's kind, ordinal, segment size, own place, layer and
    /// node, or `none` and why the block is no segment header.
    Headers {
        #[arg(long)]
        out: PathBuf,
        #[arg(long, default_value_t = 64 << 20)]
        segment: u64,
    },
    /// Lists the saved files with their segment headers: kind, ordinal,
    /// layer and the node that wrote it.
    Segments {
        #[arg(long)]
        dir: PathBuf,
    },
    /// Says what a layer's map holds and which segments of its log are saved.
    Map {
        #[command(flatten)]
        layer: LayerArgs,
    },
    /// Says where each range of `len` bytes from `offset` of the layer's disk is:
    /// its log position and segment, zeros, or below the layer.
    Where {
        #[command(flatten)]
        layer: LayerArgs,
        #[arg(long)]
        offset: u64,
        #[arg(long, default_value_t = 4096)]
        len: u64,
    },
    /// Writes `len` bytes from `offset` of the layer's disk to `out`; what the
    /// layer does not have is written as zeros and counted.
    Read {
        #[command(flatten)]
        layer: LayerArgs,
        #[arg(long)]
        offset: u64,
        #[arg(long)]
        len: u64,
        #[arg(long)]
        out: PathBuf,
    },
}

#[derive(clap::Args)]
struct LayerArgs {
    #[arg(long, help = "the directory `dump` saved into")]
    dir: PathBuf,
    #[arg(long, help = "the layer's name, as segment headers carry it")]
    layer: String,
    #[arg(
        long,
        help = "read through checkpoint slot 0 or 1 instead of the map the layer was made whole with"
    )]
    checkpoint: Option<u32>,
}

impl LayerArgs {
    fn open(&self) -> Result<layer::Layer> {
        let from = match self.checkpoint {
            None => layer::MapFrom::Whole,
            Some(slot @ (0 | 1)) => layer::MapFrom::Checkpoint(slot),
            Some(other) => bail!("a layer has checkpoint slots 0 and 1, not {other}"),
        };
        layer::Layer::open(&self.dir, &self.layer, from)
    }
}

fn uuid(s: &str) -> Result<[u8; 16]> {
    let hex: String = s.chars().filter(|c| *c != '-').collect();
    if hex.len() != 32 {
        bail!("{s}: not a UUID");
    }
    let mut out = [0u8; 16];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).with_context(|| s.to_string())?;
    }
    Ok(out)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    })
}

impl Cli {
    fn target(&self) -> SocketAddr {
        SocketAddr::V4(SocketAddrV4::new(self.addr, self.port))
    }

    fn identity(&self) -> Result<Identity> {
        let hostid = self
            .hostid
            .as_deref()
            .context("--hostid is needed to reach the pool")?;
        Ok(Identity {
            hostnqn: self.hostnqn.clone(),
            hostid: uuid(hostid)?,
        })
    }
}

fn identify(cli: &Cli) -> Result<()> {
    let mut c = Controller::connect(cli.target(), &cli.subnqn, &cli.identity()?, cli.kato_ms)?;
    for ns in c.namespaces()? {
        let named = POOLS
            .iter()
            .find(|(_, nguid)| uuid(nguid).is_ok_and(|n| n == ns.nguid))
            .map_or("-", |(name, _)| *name);
        println!(
            "nsid {} nguid {} {} GiB {}-byte blocks {}",
            ns.nsid,
            hex(&ns.nguid),
            (ns.blocks << ns.lba_shift) >> 30,
            1u64 << ns.lba_shift,
            named
        );
    }
    let _ = c.shutdown();
    Ok(())
}

fn saved_whole(path: &Path, segment: u64) -> bool {
    fs::metadata(path).is_ok_and(|m| m.len() == segment)
}

fn dump(cli: &Cli, places: &Path, out: &Path, segment: u64) -> Result<()> {
    let list = fs::read_to_string(places).with_context(|| places.display().to_string())?;
    let mut wanted: Vec<(String, u64)> = Vec::new();
    for (n, line) in list.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut it = line.split_whitespace();
        let (Some(pool), Some(at), None) = (it.next(), it.next(), it.next()) else {
            bail!("line {}: expected POOL OFFSET: {line}", n + 1);
        };
        if !POOLS.iter().any(|(name, _)| *name == pool) {
            bail!(
                "line {}: {pool} is not one of the pool volumes this tool reads",
                n + 1
            );
        }
        let at: u64 = at.parse().with_context(|| format!("line {}", n + 1))?;
        if !at.is_multiple_of(segment) {
            bail!("line {}: {at} is not a segment's start", n + 1);
        }
        wanted.push((pool.to_owned(), at));
    }
    fs::create_dir_all(out)?;
    let mut manifest = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(out.join("manifest.tsv"))?;
    let mut devices: BTreeMap<String, Device> = BTreeMap::new();
    let started = Instant::now();
    let (mut read, mut skipped, mut bytes) = (0usize, 0usize, 0u64);
    for (index, (pool, at)) in wanted.iter().enumerate() {
        let path = out.join(format!("{pool}-{at}"));
        if saved_whole(&path, segment) {
            skipped += 1;
            continue;
        }
        if !devices.contains_key(pool) {
            let (_, nguid) = POOLS
                .iter()
                .find(|(name, _)| name == pool)
                .context("a pool this tool reads")?;
            let d = Device::open(&Options {
                addr: cli.target(),
                subnqn: cli.subnqn.clone(),
                identity: cli.identity()?,
                nguid: uuid(nguid)?,
                depth: cli.depth,
                kato_ms: cli.kato_ms,
            })?;
            eprintln!(
                "open {pool}: nsid {} nguid {} {} GiB, reads of {} KiB",
                d.ns.nsid,
                hex(&d.ns.nguid),
                d.bytes() >> 30,
                d.max_bytes >> 10
            );
            devices.insert(pool.clone(), d);
        }
        let d = devices.get_mut(pool).context("opened")?;
        let took = Instant::now();
        let data = d
            .read_at(*at, segment as usize)
            .with_context(|| format!("reading {pool} at {at}"))?;
        let temporary = out.join(format!(".{pool}-{at}.part"));
        let mut file = fs::File::create(&temporary)?;
        file.write_all(&data)?;
        file.sync_all()?;
        fs::rename(&temporary, &path)?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
        writeln!(
            manifest,
            "{pool}\t{at}\t{}\t{now}\t{}\t{:016x}",
            data.len(),
            took.elapsed().as_millis(),
            fnv(&data)
        )?;
        manifest.sync_data()?;
        read += 1;
        bytes += data.len() as u64;
        if read % 16 == 0 || index + 1 == wanted.len() {
            let secs = started.elapsed().as_secs_f64();
            eprintln!(
                "{}/{} places ({read} read, {skipped} already saved), {:.1} GB in {secs:.0} s, {:.0} MB/s",
                index + 1,
                wanted.len(),
                bytes as f64 / 1e9,
                bytes as f64 / 1e6 / secs.max(0.001)
            );
        }
    }
    for (_, d) in devices {
        d.close();
    }
    eprintln!("done: {read} read, {skipped} already saved");
    Ok(())
}

fn headers(cli: &Cli, out: &Path, segment: u64) -> Result<()> {
    let mut file = fs::File::create(out).with_context(|| out.display().to_string())?;
    writeln!(
        file,
        "pool\tat\theader\tkind\tordinal\tsize\tplace\tlayer\tnode"
    )?;
    for (pool, nguid) in POOLS {
        let mut d = Device::open(&Options {
            addr: cli.target(),
            subnqn: cli.subnqn.clone(),
            identity: cli.identity()?,
            nguid: uuid(nguid)?,
            depth: cli.depth,
            kato_ms: cli.kato_ms,
        })?;
        let bytes = d.bytes();
        eprintln!(
            "open {pool}: nsid {} nguid {} {} GiB, {} segments of {} MiB",
            d.ns.nsid,
            hex(&d.ns.nguid),
            bytes >> 30,
            bytes / segment,
            segment >> 20
        );
        let started = Instant::now();
        let block = 4096usize.max(1usize << d.ns.lba_shift);
        let mut at = 0u64;
        let mut count = 0u64;
        while at + block as u64 <= bytes {
            let data = d
                .read_at(at, block)
                .with_context(|| format!("reading {pool} at {at}"))?;
            match layer::header(Path::new(""), &data) {
                Ok(found) => {
                    let place =
                        u64::from_le_bytes(data[24..32].try_into().context("a header's place")?);
                    writeln!(
                        file,
                        "{pool}\t{at}\tsegment\t{}\t{}\t{}\t{place}\t{}\t{}",
                        found.kind.name(),
                        found.ordinal,
                        found.size,
                        found.layer,
                        found.node
                    )?;
                }
                Err(why) => writeln!(file, "{pool}\t{at}\tnone\t{why:?}\t\t\t\t\t")?,
            }
            count += 1;
            if count.is_multiple_of(4096) {
                eprintln!(
                    "{pool}: {count} segments read in {:.0} s",
                    started.elapsed().as_secs_f64()
                );
            }
            at += segment;
        }
        eprintln!(
            "{pool}: {count} segments read in {:.0} s",
            started.elapsed().as_secs_f64()
        );
        d.close();
    }
    file.sync_all()?;
    Ok(())
}

fn list_segments(dir: &Path) -> Result<()> {
    for (path, segment) in layer::segments(dir)? {
        let file = path
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
        match segment {
            Ok(segment) => println!(
                "{file} {} {} {} {}",
                segment.kind.name(),
                segment.ordinal,
                segment.layer,
                segment.node
            ),
            Err(why) => println!("{file} not a segment: {why:?}"),
        }
    }
    Ok(())
}

fn show_map(args: &LayerArgs) -> Result<()> {
    let read = args.open()?;
    let map = &read.map;
    let data: u64 = map
        .extents
        .iter()
        .filter(|extent| extent.place.is_some())
        .map(|extent| extent.sectors * layer::SECTOR)
        .sum();
    let needed: std::collections::BTreeSet<u32> = map
        .extents
        .iter()
        .filter_map(|extent| {
            extent
                .place
                .map(|place| (place, extent.sectors * layer::SECTOR))
        })
        .flat_map(|(place, len)| {
            let first = place / read.segment;
            let last = (place + len - 1) / read.segment;
            (first..=last).filter_map(|ordinal| u32::try_from(ordinal).ok())
        })
        .collect();
    let missing: Vec<&u32> = needed
        .iter()
        .filter(|ordinal| !read.logs().contains_key(ordinal))
        .collect();
    println!(
        "layer {}: log end {}, next batch {}, {} extents ({:.1} GB of data); log segments saved {}, the map reads {}, missing {}{}",
        read.name,
        map.log_end,
        map.next_seq,
        map.extents.len(),
        data as f64 / 1e9,
        read.logs().len(),
        needed.len(),
        missing.len(),
        if missing.is_empty() {
            String::new()
        } else {
            format!(": {missing:?}")
        }
    );
    Ok(())
}

fn show_where(args: &LayerArgs, offset: u64, len: u64) -> Result<()> {
    let read = args.open()?;
    if !offset.is_multiple_of(layer::SECTOR) || !len.is_multiple_of(layer::SECTOR) {
        bail!("{offset}+{len} is not in whole sectors");
    }
    for piece in read.pieces(offset / layer::SECTOR, len / layer::SECTOR) {
        match piece {
            layer::Piece::Log {
                sector,
                sectors,
                at,
            } => {
                let ordinal = at / read.segment;
                let file = u32::try_from(ordinal)
                    .ok()
                    .and_then(|ordinal| read.logs().get(&ordinal))
                    .map_or_else(|| "not saved".to_owned(), |path| path.display().to_string());
                println!(
                    "bytes {}..{}: log position {at} (segment {ordinal}, {file})",
                    sector * layer::SECTOR,
                    (sector + sectors) * layer::SECTOR
                );
            }
            layer::Piece::Zeros { sector, sectors } => {
                println!(
                    "bytes {}..{}: zeros",
                    sector * layer::SECTOR,
                    (sector + sectors) * layer::SECTOR
                );
            }
            layer::Piece::Below { sector, sectors } => println!(
                "bytes {}..{}: below this layer",
                sector * layer::SECTOR,
                (sector + sectors) * layer::SECTOR
            ),
        }
    }
    Ok(())
}

fn read_out(args: &LayerArgs, offset: u64, len: u64, out: &Path) -> Result<()> {
    let read = args.open()?;
    let (bytes, below) = read.read(offset, len)?;
    fs::write(out, &bytes).with_context(|| out.display().to_string())?;
    eprintln!(
        "{} bytes written to {}{}",
        bytes.len(),
        out.display(),
        if below > 0 {
            format!(
                "; {} bytes are below this layer and written as zeros",
                below * layer::SECTOR
            )
        } else {
            String::new()
        }
    );
    Ok(())
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match &cli.command {
        Command::Identify => identify(&cli),
        Command::Dump {
            places,
            out,
            segment,
        } => dump(&cli, places, out, *segment),
        Command::Headers { out, segment } => headers(&cli, out, *segment),
        Command::Segments { dir } => list_segments(dir),
        Command::Map { layer } => show_map(layer),
        Command::Where { layer, offset, len } => show_where(layer, *offset, *len),
        Command::Read {
            layer,
            offset,
            len,
            out,
        } => read_out(layer, *offset, *len, out),
    }
}
