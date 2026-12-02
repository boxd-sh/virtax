use std::collections::{HashMap, VecDeque};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand, ValueEnum};
use pool::controller::{Controller, Identity};
use pool::device::{Device, Io, Options};
use pool::queue::Data;

const SUBNQN: &str = "nqn.2024-08.com.vastdata:67d8742a-30d3-5c08-80df-405e43fae9a3:storage-test-32715:storage-test-32715-block";
const HOSTNQN: &str = "nqn.2014-08.sh.latitude:id:sv-ogXka9ZxM0JdB";

#[derive(Parser)]
#[command(about = "Read and write a shared NVMe over TCP volume from user space")]
struct Cli {
    #[command(flatten)]
    target: Target,
    #[command(subcommand)]
    command: Command,
}

#[derive(Args, Clone)]
struct Target {
    #[arg(long, global = true, default_value = "10.248.213.180")]
    addr: Ipv4Addr,
    #[arg(long, global = true, default_value_t = 4420)]
    port: u16,
    #[arg(
        long,
        global = true,
        default_value_t = 1,
        help = "addresses to use, counting up from --addr"
    )]
    paths: u8,
    #[arg(long, global = true, default_value = SUBNQN)]
    subnqn: String,
    #[arg(long, global = true, default_value = HOSTNQN)]
    hostnqn: String,
    #[arg(long, global = true)]
    hostid: Option<String>,
    #[arg(long, global = true)]
    nguid: Option<String>,
    #[arg(long, global = true, default_value_t = 1)]
    queues: u16,
    #[arg(long, global = true, default_value_t = 32)]
    depth: u16,
    #[arg(long, global = true, value_parser = size, help = "largest transfer per command")]
    max_transfer: Option<u64>,
    #[arg(long, global = true, default_value_t = 10_000)]
    kato_ms: u32,
}

#[derive(Subcommand)]
enum Command {
    Identify,
    Sample {
        #[arg(long, default_value_t = 1000)]
        random: usize,
    },
    Read {
        #[arg(long, value_parser = size)]
        offset: u64,
        #[arg(long, value_parser = size, default_value = "4k")]
        len: u64,
    },
    Write {
        #[arg(long, value_parser = size)]
        offset: u64,
        #[arg(long, value_parser = size, default_value = "4k")]
        len: u64,
        #[arg(long)]
        seed: u64,
    },
    Verify {
        #[arg(long, value_parser = size)]
        offset: u64,
        #[arg(long, value_parser = size, default_value = "4k")]
        len: u64,
        #[arg(long)]
        seed: u64,
    },
    Bench {
        #[arg(long, value_enum)]
        op: Op,
        #[arg(long, value_parser = size)]
        bs: u64,
        #[arg(long, default_value_t = 1)]
        qd: usize,
        #[arg(long, default_value_t = 3.0)]
        seconds: f64,
        #[arg(long, value_parser = size)]
        area: u64,
        #[arg(long, value_parser = size)]
        area_len: u64,
        #[arg(long, value_parser = size, help = "stop after moving this much")]
        max: Option<u64>,
        #[arg(
            long,
            default_value_t = 1,
            help = "threads, each with its own controllers on the next --paths addresses"
        )]
        threads: usize,
    },
    Clear {
        #[arg(long, value_enum)]
        how: Clear,
        #[arg(long, value_parser = size, default_value = "0")]
        offset: u64,
        #[arg(long, value_parser = size, help = "default: to the end")]
        len: Option<u64>,
        #[arg(long, value_parser = size, default_value = "16m", help = "bytes per write zeroes command")]
        step: u64,
    },
    Heads {
        #[arg(long, value_parser = size, default_value = "64m", help = "bytes per segment")]
        segment: u64,
        #[arg(long, help = "write zeroes over each segment's first 4 KiB first")]
        zero: bool,
    },
    Pattern {
        #[arg(long, value_parser = size)]
        offset: u64,
        #[arg(long, value_parser = size, default_value = "4k")]
        len: u64,
        #[arg(long)]
        seed: u64,
    },
    Drop {
        #[arg(long, value_parser = size)]
        area: u64,
        #[arg(long, value_parser = size)]
        area_len: u64,
        #[arg(long, default_value_t = 4.0)]
        seconds: f64,
        #[arg(long, value_enum, default_value = "read")]
        op: Op,
    },
}

#[derive(Clone, Copy, ValueEnum, PartialEq, Eq)]
enum Op {
    Read,
    Write,
}

#[derive(Clone, Copy, ValueEnum)]
enum Clear {
    Deallocate,
    WriteZeroes,
    WriteZeroesDeallocate,
}

fn size(s: &str) -> Result<u64, String> {
    let s = s.trim().to_ascii_lowercase();
    let (n, mul) = match s.as_bytes().last() {
        Some(b'k') => (&s[..s.len() - 1], 1u64 << 10),
        Some(b'm') => (&s[..s.len() - 1], 1 << 20),
        Some(b'g') => (&s[..s.len() - 1], 1 << 30),
        Some(b't') => (&s[..s.len() - 1], 1 << 40),
        _ => (&s[..], 1),
    };
    let neg = n.starts_with('-');
    let v: u64 = n
        .trim_start_matches('-')
        .parse()
        .map_err(|e| format!("{s}: {e}"))?;
    if neg {
        return Ok(u64::MAX - v * mul + 1);
    }
    Ok(v * mul)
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

impl Target {
    fn addrs(&self) -> Vec<SocketAddr> {
        let base = u32::from(self.addr);
        (0..u32::from(self.paths))
            .map(|i| SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::from(base + i), self.port)))
            .collect()
    }

    fn identity(&self) -> Result<Identity> {
        let hostid = self.hostid.as_deref().context("--hostid is required")?;
        Ok(Identity {
            hostnqn: self.hostnqn.clone(),
            hostid: uuid(hostid)?,
        })
    }

    fn device(&self) -> Result<Device> {
        let nguid = uuid(self.nguid.as_deref().context("--nguid is required")?)?;
        let start = Instant::now();
        let d = Device::open(&Options {
            addrs: self.addrs(),
            subnqn: self.subnqn.clone(),
            identity: self.identity()?,
            nguid,
            queues_per_path: self.queues,
            depth: self.depth,
            kato_ms: self.kato_ms,
            max_transfer: self.max_transfer.map(|m| m as usize),
        })?;
        eprintln!(
            "open: nsid {} of {} GiB in {}-byte blocks, {} paths x {} queues, depth {}, largest transfer {} KiB, {:.1} ms",
            d.ns.nsid,
            d.bytes() >> 30,
            d.block(),
            d.paths.len(),
            self.queues,
            self.depth,
            d.max_bytes >> 10,
            start.elapsed().as_secs_f64() * 1e3
        );
        Ok(d)
    }
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let t = &cli.target;
    match cli.command {
        Command::Identify => identify(t),
        Command::Sample { random } => sample(t, random),
        Command::Read { offset, len } => {
            let mut d = t.device()?;
            let offset = resolve(&d, offset);
            let start = Instant::now();
            let b = d.read_at(offset, len as usize)?;
            println!(
                "read {} bytes at {offset} in {:.3} ms, fnv {:016x}",
                b.len(),
                start.elapsed().as_secs_f64() * 1e3,
                fnv(&b)
            );
            for line in b.chunks(32).take(8) {
                println!("  {}  {}", hex(line), printable(line));
            }
            d.close();
            Ok(())
        }
        Command::Write { offset, len, seed } => {
            let mut d = t.device()?;
            let offset = resolve(&d, offset);
            let data = Arc::new(pattern(seed, offset, len as usize));
            let start = Instant::now();
            d.write_at(offset, data.clone())?;
            let w = start.elapsed();
            d.run(vec![Io::Flush])?;
            let back = d.read_at(offset, len as usize)?;
            println!(
                "wrote {len} bytes at {offset} seed {seed} in {:.3} ms, fnv {:016x}; read back {}",
                w.as_secs_f64() * 1e3,
                fnv(&data),
                if back == *data { "equal" } else { "DIFFERENT" }
            );
            d.close();
            Ok(())
        }
        Command::Verify { offset, len, seed } => {
            let mut d = t.device()?;
            let offset = resolve(&d, offset);
            let back = d.read_at(offset, len as usize)?;
            let want = pattern(seed, offset, len as usize);
            let bad = back
                .chunks(4096)
                .zip(want.chunks(4096))
                .filter(|(a, b)| a != b)
                .count();
            println!(
                "verify {len} bytes at {offset} seed {seed}: fnv {:016x}, {} of {} blocks differ; first block: {}",
                fnv(&back),
                bad,
                back.len() / 4096,
                printable(&back[..64.min(back.len())])
            );
            d.close();
            if bad > 0 {
                bail!("pattern differs");
            }
            Ok(())
        }
        Command::Bench {
            op,
            bs,
            qd,
            seconds,
            area,
            area_len,
            max,
            threads,
        } => {
            let per = max.map(|m| m / threads as u64);
            let mut devices = Vec::new();
            for i in 0..threads {
                let mut ti = t.clone();
                let first = (i * usize::from(t.paths)) % 16;
                ti.addr = Ipv4Addr::from(u32::from(t.addr) + first as u32);
                devices.push(ti.device()?);
            }
            let results: Vec<Result<(Stats, Device)>> = std::thread::scope(|s| {
                let hs: Vec<_> = devices
                    .into_iter()
                    .enumerate()
                    .map(|(i, mut d)| {
                        s.spawn(move || {
                            let base = resolve(&d, area);
                            let part = area_len / threads as u64;
                            let st = bench(
                                &mut d,
                                op,
                                bs as usize,
                                qd,
                                seconds,
                                base + part * i as u64,
                                part,
                                per,
                            )?;
                            Ok((st, d))
                        })
                    })
                    .collect();
                hs.into_iter()
                    .map(|h| {
                        h.join()
                            .unwrap_or_else(|_| Err(anyhow::anyhow!("bench thread panicked")))
                    })
                    .collect()
            });
            let mut all = Vec::new();
            for r in results {
                let (st, d) = r?;
                all.push(st);
                d.close();
            }
            summary(op, bs, qd, threads, all);
            Ok(())
        }
        Command::Clear {
            how,
            offset,
            len,
            step,
        } => clear(t, how, offset, len, step),
        Command::Heads { segment, zero } => heads(t, segment, zero),
        Command::Pattern { offset, len, seed } => {
            use std::io::Write;
            std::io::stdout().write_all(&pattern(seed, offset, len as usize))?;
            Ok(())
        }
        Command::Drop {
            area,
            area_len,
            seconds,
            op,
        } => drop_test(t, area, area_len, seconds, op),
    }
}

fn resolve(d: &Device, offset: u64) -> u64 {
    if offset > d.bytes() {
        d.bytes().wrapping_add(offset)
    } else {
        offset
    }
}

fn identify(t: &Target) -> Result<()> {
    let id = t.identity()?;
    for addr in t.addrs() {
        let start = Instant::now();
        let mut c = Controller::connect(addr, &t.subnqn, &id, t.kato_ms)?;
        let took = start.elapsed();
        let cap = c.cap;
        let vs = c.prop_get(0x08, false)?;
        println!(
            "{addr}: controller {} in {:.1} ms",
            c.cntlid,
            took.as_secs_f64() * 1e3
        );
        println!(
            "  ICResp: pfv {} cpda {} digests {:#x} maxh2cdata {}",
            c.ic.pfv, c.ic.cpda, c.ic.digests, c.ic.max_h2c_data
        );
        println!(
            "  CAP {cap:#x}: mqes {} (queue depth {}), cqr {}, timeout {} ms, mpsmin {} KiB, mpsmax {} KiB; VS {:#x}",
            cap & 0xffff,
            (cap & 0xffff) + 1,
            (cap >> 16) & 1,
            ((cap >> 24) & 0xff) * 500,
            4 << ((cap >> 48) & 0xf),
            4 << ((cap >> 52) & 0xf),
            vs
        );
        let i = c.info.clone();
        println!(
            "  {:04x} {:?} {:?} fw {:?} ver {:#x}",
            i.vendor, i.model, i.serial, i.firmware, i.version
        );
        println!(
            "  mdts {} ({} KiB), maxcmd {}, nn {}, kas {} ms, oncs {:#06x} (dsm {}, write zeroes {}, compare {}, reservations {}), vwc {:#x}, sgls {:#x}, cmic {:#x}, ctratt {:#x}",
            i.mdts,
            if i.mdts == 0 { 0 } else { 4u64 << i.mdts },
            i.maxcmd,
            i.nn,
            u32::from(i.kas) * 100,
            i.oncs,
            i.oncs & 4 != 0,
            i.oncs & 8 != 0,
            i.oncs & 1 != 0,
            i.oncs & 0x20 != 0,
            i.vwc,
            i.sgls,
            i.cmic,
            i.ctratt
        );
        println!(
            "  fabrics: ioccsz {} ({} bytes in capsule), iorcsz {}, icdoff {}, msdbd {}, subnqn {}",
            i.ioccsz,
            (i.ioccsz * 16).saturating_sub(64),
            i.iorcsz,
            i.icdoff,
            i.msdbd,
            i.subnqn
        );
        match c.get_feature(0x0f) {
            Ok(v) => println!("  keep alive timer feature: {v} ms"),
            Err(e) => println!("  keep alive timer feature: {e}"),
        }
        match c.set_queues(0xffff) {
            Ok((sq, cq)) => {
                println!("  number of queues: asked 65535, given {sq} submission, {cq} completion")
            }
            Err(e) => println!("  number of queues: {e}"),
        }
        for n in c.namespaces()? {
            println!(
                "  ns {}: nguid {} eui64 {} {} blocks of {} bytes = {} GiB, nsfeat {:#x}, dlfeat {:#x}, noiob {}, npwg {} npwa {} nows {}, nmic {:#x}, rescap {:#x}",
                n.nsid,
                hex(&n.nguid),
                hex(&n.eui64),
                n.blocks,
                1u64 << n.lba_shift,
                (n.blocks << n.lba_shift) >> 30,
                n.nsfeat,
                n.dlfeat,
                n.noiob,
                n.npwg,
                n.npwa,
                n.nows,
                n.nmic,
                n.rescap
            );
        }
        match c.identify(0, 0x06, 0) {
            Ok(b) => println!(
                "  NVM command set: vsl {} wzsl {} wusl {} dmrl {} dmrsl {} dmsl {}",
                b[0],
                b[1],
                b[2],
                b[3],
                pool::pdu::le32(&b, 4),
                pool::pdu::le64(&b, 8)
            ),
            Err(e) => println!("  NVM command set identify: {e}"),
        }
        c.shutdown()?;
    }
    Ok(())
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

fn fnv(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf29ce484222325u64, |h, &x| {
        (h ^ u64::from(x)).wrapping_mul(0x100000001b3)
    })
}

fn printable(b: &[u8]) -> String {
    b.iter()
        .map(|&c| {
            if (0x20..0x7f).contains(&c) {
                c as char
            } else {
                '.'
            }
        })
        .collect()
}

fn pattern(seed: u64, offset: u64, len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    for (i, block) in out.chunks_mut(4096).enumerate() {
        let at = offset + (i as u64) * 4096;
        let mut r = Rng(seed ^ at.wrapping_mul(0x9e3779b97f4a7c15) | 1);
        for w in block.chunks_mut(8) {
            w.copy_from_slice(&r.next().to_le_bytes()[..w.len()]);
        }
        let stamp = format!("virtax-pool seed {seed} at {at} ");
        let n = stamp.len().min(block.len());
        block[..n].copy_from_slice(&stamp.as_bytes()[..n]);
    }
    out
}

fn signatures(b: &[u8]) -> Vec<&'static str> {
    let at = |o: usize, s: &[u8]| b.len() >= o + s.len() && &b[o..o + s.len()] == s;
    let mut out = Vec::new();
    if at(510, &[0x55, 0xaa]) {
        out.push("MBR boot signature");
    }
    if at(512, b"EFI PART") {
        out.push("GPT header");
    }
    if at(1024 + 56, &[0x53, 0xef]) {
        out.push("ext2/3/4 superblock");
    }
    if at(0, b"XFSB") {
        out.push("XFS superblock");
    }
    if at(512, b"LABELONE") || at(0, b"LABELONE") {
        out.push("LVM label");
    }
    if at(0x10040, b"_BHRfS_M") {
        out.push("btrfs superblock");
    }
    if at(4086, b"SWAPSPACE2") {
        out.push("swap");
    }
    if at(0, b"virtax-pool") {
        out.push("virtax-pool test pattern");
    }
    if at(0, &[0x28, 0xb5, 0x2f, 0xfd]) {
        out.push("zstd frame");
    }
    if at(0, &[0x1f, 0x8b]) {
        out.push("gzip");
    }
    if at(0, b"\x7fELF") {
        out.push("ELF");
    }
    out
}

fn entropy(b: &[u8]) -> f64 {
    let mut h = [0u64; 256];
    for &x in b {
        h[usize::from(x)] += 1;
    }
    let n = b.len() as f64;
    h.iter()
        .filter(|&&c| c > 0)
        .map(|&c| {
            let p = c as f64 / n;
            -p * p.log2()
        })
        .sum()
}

#[derive(Default)]
struct Look {
    blocks: usize,
    zero: usize,
    ones: usize,
    shown: usize,
    entropy: f64,
    signatures: HashMap<&'static str, usize>,
    heads: HashMap<String, usize>,
}

impl Look {
    fn add(&mut self, at: u64, b: &[u8]) {
        self.blocks += 1;
        if b.iter().all(|&x| x == 0) {
            self.zero += 1;
            return;
        }
        if b.iter().all(|&x| x == 0xff) {
            self.ones += 1;
            return;
        }
        self.entropy += entropy(b);
        for s in signatures(b) {
            *self.signatures.entry(s).or_default() += 1;
        }
        *self.heads.entry(hex(&b[..8])).or_default() += 1;
        if self.shown < 3 {
            self.shown += 1;
            println!(
                "    data at {at}: {}  {}",
                hex(&b[..32]),
                printable(&b[..64])
            );
        }
    }

    fn report(&self, what: &str) {
        let data = self.blocks - self.zero - self.ones;
        println!(
            "  {what}: {} blocks of 4 KiB: {} zero, {} all-ff, {} data{}",
            self.blocks,
            self.zero,
            self.ones,
            data,
            if data > 0 {
                format!(
                    " (mean entropy {:.2} bits/byte)",
                    self.entropy / data as f64
                )
            } else {
                String::new()
            }
        );
        if !self.signatures.is_empty() {
            println!("    signatures: {:?}", self.signatures);
        }
        let mut heads: Vec<_> = self.heads.iter().collect();
        heads.sort_by(|a, b| b.1.cmp(a.1));
        if !heads.is_empty() {
            println!(
                "    commonest first 8 bytes: {:?}",
                heads.iter().take(5).collect::<Vec<_>>()
            );
        }
    }
}

fn sample(t: &Target, random: usize) -> Result<()> {
    let mut d = t.device()?;
    let size = d.bytes();
    let window = 64u64 << 20;
    for (what, at) in [("first 64 MiB", 0), ("last 64 MiB", size - window)] {
        let start = Instant::now();
        let b = d.read_at(at, window as usize)?;
        let mut look = Look::default();
        if what.starts_with("first") {
            let sig = signatures(&b[..(1 << 17).min(b.len())]);
            println!("  signatures at the start of the volume: {sig:?}");
        }
        for (i, blk) in b.chunks(4096).enumerate() {
            look.add(at + i as u64 * 4096, blk);
        }
        look.report(&format!(
            "{what} ({:.0} ms)",
            start.elapsed().as_secs_f64() * 1e3
        ));
    }
    let mut rng = Rng(0x005e_ed0f_7a11 ^ size);
    let blocks = size / 4096;
    let ios: Vec<(u64, Io)> = (0..random)
        .map(|_| {
            let lba4k = rng.next() % blocks;
            let at = lba4k * 4096;
            (
                at,
                Io::Read {
                    lba: at >> d.ns.lba_shift,
                    blocks: (4096 >> d.ns.lba_shift) as u32,
                },
            )
        })
        .collect();
    let (ats, ios): (Vec<u64>, Vec<Io>) = ios.into_iter().unzip();
    let start = Instant::now();
    let datas = d.run(ios)?;
    let mut look = Look::default();
    let mut data_at = Vec::new();
    for (at, data) in ats.iter().zip(datas) {
        if let Data::Read(b) = data {
            let before = look.zero + look.ones;
            look.add(*at, &b);
            if look.zero + look.ones == before {
                data_at.push(*at);
            }
        }
    }
    look.report(&format!(
        "{random} random blocks ({:.0} ms)",
        start.elapsed().as_secs_f64() * 1e3
    ));
    data_at.sort();
    if let (Some(lo), Some(hi)) = (data_at.first(), data_at.last()) {
        println!(
            "    data blocks span {:.1} GiB to {:.1} GiB of {:.1} GiB",
            *lo as f64 / (1u64 << 30) as f64,
            *hi as f64 / (1u64 << 30) as f64,
            size as f64 / (1u64 << 30) as f64
        );
    }
    d.close();
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn bench(
    d: &mut Device,
    op: Op,
    bs: usize,
    qd: usize,
    seconds: f64,
    area: u64,
    area_len: u64,
    max: Option<u64>,
) -> Result<Stats> {
    let chunk = bs.min(d.max_bytes);
    let chunks = bs.div_ceil(chunk);
    let shift = d.ns.lba_shift;
    let slots = area_len / bs as u64;
    if slots == 0 {
        bail!("area smaller than one I/O");
    }
    let data = Arc::new({
        let mut r = Rng(0x1234_5678);
        let mut v = vec![0u8; bs];
        for w in v.chunks_mut(8) {
            w.copy_from_slice(&r.next().to_le_bytes()[..w.len()]);
        }
        v
    });
    let mut bufs: Vec<Vec<u8>> = match op {
        Op::Read => (0..qd * chunks).map(|_| vec![1u8; chunk]).collect(),
        Op::Write => Vec::new(),
    };
    let mut rng = Rng(0xbe4c_0000 ^ bs as u64);
    let deadline = Instant::now() + Duration::from_secs_f64(seconds);
    let limit = max.unwrap_or(u64::MAX);
    let mut ops: HashMap<u64, (usize, Instant)> = HashMap::new();
    let mut queue: VecDeque<Io> = VecDeque::new();
    let mut tags: VecDeque<u64> = VecDeque::new();
    let mut lat: Vec<Duration> = Vec::new();
    let mut next_op = 0u64;
    let mut seq = 0u64;
    let mut moved = 0u64;
    let mut errors = 0usize;
    let start = Instant::now();
    loop {
        let open = Instant::now() < deadline && moved + (ops.len() as u64 * bs as u64) < limit;
        while open && ops.len() < qd {
            let slot = if bs <= 4096 {
                rng.next() % slots
            } else {
                let s = seq % slots;
                seq += 1;
                s
            };
            let at = area + slot * bs as u64;
            for c in 0..chunks {
                let off = c * chunk;
                let len = (bs - off).min(chunk);
                let lba = (at + off as u64) >> shift;
                queue.push_back(match op {
                    Op::Read => Io::ReadInto {
                        lba,
                        buf: bufs.pop().map_or_else(
                            || vec![0u8; len],
                            |mut b| {
                                b.resize(len, 0);
                                b
                            },
                        ),
                    },
                    Op::Write => Io::Write {
                        lba,
                        data: data.clone(),
                        start: off,
                        len,
                        fua: false,
                    },
                });
                tags.push_back(next_op);
            }
            ops.insert(next_op, (chunks, Instant::now()));
            next_op += 1;
        }
        while d.has_room() {
            let (Some(io), Some(tag)) = (queue.pop_front(), tags.pop_front()) else {
                break;
            };
            d.submit(io, tag)?;
        }
        if d.inflight == 0 && (queue.is_empty() || !d.has_room()) {
            if !queue.is_empty() {
                errors += queue.len();
            }
            break;
        }
        let c = d.wait(Duration::from_secs(30))?;
        match c.result {
            Ok(cqe) if cqe.ok().is_ok() => {}
            _ => errors += 1,
        }
        if let Data::Read(b) = c.data {
            bufs.push(b);
        }
        let done = match ops.get_mut(&c.tag) {
            Some((left, at)) => {
                *left -= 1;
                (*left == 0).then_some(*at)
            }
            None => None,
        };
        if let Some(at) = done {
            ops.remove(&c.tag);
            lat.push(at.elapsed());
            moved += bs as u64;
        }
    }
    Ok(Stats {
        lat,
        moved,
        took: start.elapsed().as_secs_f64(),
        errors,
        queues: d.queues.len(),
    })
}

struct Stats {
    lat: Vec<Duration>,
    moved: u64,
    took: f64,
    errors: usize,
    queues: usize,
}

fn summary(op: Op, bs: u64, qd: usize, threads: usize, all: Vec<Stats>) {
    let took = all.iter().map(|s| s.took).fold(0.0, f64::max);
    let moved: u64 = all.iter().map(|s| s.moved).sum();
    let errors: usize = all.iter().map(|s| s.errors).sum();
    let queues: usize = all.iter().map(|s| s.queues).sum();
    let mut lat: Vec<Duration> = all.into_iter().flat_map(|s| s.lat).collect();
    lat.sort();
    let pct = |p: f64| {
        lat.get(((lat.len() as f64 * p) as usize).min(lat.len().saturating_sub(1)))
            .map_or(0.0, |d| d.as_secs_f64() * 1e6)
    };
    println!(
        "{} bs {} qd {}x{} streams {}: {} ops in {:.2} s = {:.0} ops/s, {:.1} MB/s; latency us p50 {:.0} p99 {:.0} p99.9 {:.0} max {:.0}; errors {}",
        match op {
            Op::Read => "read",
            Op::Write => "write",
        },
        bs,
        threads,
        qd,
        queues,
        lat.len(),
        took,
        lat.len() as f64 / took,
        moved as f64 / took / 1e6,
        pct(0.5),
        pct(0.99),
        pct(0.999),
        pct(1.0),
        errors
    );
}

fn clear(t: &Target, how: Clear, offset: u64, len: Option<u64>, step: u64) -> Result<()> {
    let mut d = t.device()?;
    let offset = resolve(&d, offset);
    let shift = d.ns.lba_shift;
    let zeroes_step = (step >> shift) as usize;
    let end = len.map_or(d.bytes(), |l| offset + l);
    let first = offset >> shift;
    let last = end >> shift;
    let start = Instant::now();
    let ios: Vec<Io> = match how {
        Clear::Deallocate => {
            let step = 8_388_606u64 & !7;
            (first..last)
                .step_by(step as usize)
                .map(|lba| Io::Deallocate {
                    ranges: vec![(lba, (last - lba).min(step) as u32)],
                })
                .collect()
        }
        Clear::WriteZeroes | Clear::WriteZeroesDeallocate => (first..last)
            .step_by(zeroes_step)
            .map(|lba| Io::WriteZeroes {
                lba,
                blocks: (last - lba).min(zeroes_step as u64) as u32,
                deallocate: matches!(how, Clear::WriteZeroesDeallocate),
            })
            .collect(),
    };
    let n = ios.len();
    d.run(ios)?;
    println!(
        "cleared bytes {offset}..{end} ({:.1} GiB) with {n} commands in {:.2} s",
        (end - offset) as f64 / (1u64 << 30) as f64,
        start.elapsed().as_secs_f64()
    );
    d.close();
    Ok(())
}

fn heads(t: &Target, segment: u64, zero: bool) -> Result<()> {
    let mut d = t.device()?;
    let size = d.bytes();
    let ats: Vec<u64> = (0..size).step_by(segment as usize).collect();
    if zero {
        let start = Instant::now();
        for batch in ats.chunks(4096) {
            let ios: Vec<Io> = batch
                .iter()
                .map(|at| Io::WriteZeroes {
                    lba: at >> d.ns.lba_shift,
                    blocks: (4096 >> d.ns.lba_shift) as u32,
                    deallocate: false,
                })
                .collect();
            d.run(ios)?;
        }
        println!(
            "segment heads zeroed: {} in {:.2} s",
            ats.len(),
            start.elapsed().as_secs_f64()
        );
    }
    let start = Instant::now();
    let mut written = Vec::new();
    for batch in ats.chunks(4096) {
        let ios: Vec<Io> = batch
            .iter()
            .map(|at| Io::Read {
                lba: at >> d.ns.lba_shift,
                blocks: (4096 >> d.ns.lba_shift) as u32,
            })
            .collect();
        for (at, data) in batch.iter().zip(d.run(ios)?) {
            if let Data::Read(b) = data
                && b.iter().any(|byte| *byte != 0)
            {
                written.push((*at, hex(&b[..32])));
            }
        }
    }
    println!(
        "segment heads read: {} of {} MiB each, {} not zero, in {:.2} s",
        ats.len(),
        segment >> 20,
        written.len(),
        start.elapsed().as_secs_f64()
    );
    for (at, head) in written.iter().take(10) {
        println!("  {at}: {head}");
    }
    d.close();
    Ok(())
}

fn drop_test(t: &Target, area: u64, area_len: u64, seconds: f64, op: Op) -> Result<()> {
    let mut d = t.device()?;
    let area = resolve(&d, area);
    let shift = d.ns.lba_shift;
    let slots = area_len / 4096;
    let mut rng = Rng(0xd20f);
    let data = Arc::new(vec![0x5au8; 4096]);
    let start = Instant::now();
    let kill_at = Duration::from_secs(1);
    let mut killed = false;
    let mut reconnected = false;
    let mut by_queue: HashMap<usize, (usize, usize)> = HashMap::new();
    let mut first_err: Option<(Duration, String)> = None;
    let mut timeline: Vec<String> = Vec::new();
    let mut last_report = Instant::now();
    let mut ok_since_kill = 0usize;
    let mut tag = 0u64;
    loop {
        let open = start.elapsed().as_secs_f64() < seconds;
        while open && d.has_room() && d.inflight < 32 {
            let at = area + (rng.next() % slots) * 4096;
            let io = match op {
                Op::Read => Io::Read {
                    lba: at >> shift,
                    blocks: (4096 >> shift) as u32,
                },
                Op::Write => Io::Write {
                    lba: at >> shift,
                    data: data.clone(),
                    start: 0,
                    len: 4096,
                    fua: false,
                },
            };
            match d.submit(io, tag) {
                Ok(_) => tag += 1,
                Err(e) => {
                    timeline.push(format!("{:?}: submit failed: {e}", start.elapsed()));
                    break;
                }
            }
        }
        if !killed && start.elapsed() >= kill_at {
            killed = true;
            d.kill_queue(0);
            timeline.push(format!(
                "{:?}: closed the socket of I/O queue 0 (path {})",
                start.elapsed(),
                d.paths[0].addr
            ));
        }
        if killed && !reconnected && start.elapsed() >= kill_at + Duration::from_millis(500) {
            reconnected = true;
            let t0 = Instant::now();
            let r = d.reconnect_queue(0);
            timeline.push(format!(
                "{:?}: reconnect of I/O queue 0 to controller {}: {} in {:.1} ms",
                start.elapsed(),
                d.paths[0].cntlid,
                match &r {
                    Ok(()) => "connected".to_string(),
                    Err(e) => e.to_string(),
                },
                t0.elapsed().as_secs_f64() * 1e3
            ));
        }
        if d.inflight == 0 {
            if !open {
                break;
            }
            if !d.has_room() {
                timeline.push(format!("{:?}: no queue left", start.elapsed()));
                break;
            }
            continue;
        }
        let c = match d.wait(Duration::from_secs(15)) {
            Ok(c) => c,
            Err(e) => {
                timeline.push(format!("{:?}: wait: {e}", start.elapsed()));
                break;
            }
        };
        let e = by_queue.entry(c.queue).or_default();
        match c.result.as_ref().map(|q| q.ok()) {
            Ok(Ok(_)) => {
                e.0 += 1;
                if killed {
                    ok_since_kill += 1;
                }
            }
            Ok(Err(s)) => {
                e.1 += 1;
                first_err.get_or_insert((start.elapsed(), format!("queue {}: {s}", c.queue)));
            }
            Err(b) => {
                e.1 += 1;
                first_err.get_or_insert((start.elapsed(), format!("queue {}: {b}", c.queue)));
            }
        }
        if last_report.elapsed() > Duration::from_millis(500) {
            last_report = Instant::now();
            let broken: Vec<usize> = (0..d.queues.len())
                .filter(|&q| d.queues[q].is_broken())
                .collect();
            let dead: Vec<String> = d
                .paths
                .iter()
                .filter(|p| !p.alive.load(std::sync::atomic::Ordering::Acquire))
                .map(|p| p.addr.to_string())
                .collect();
            timeline.push(format!(
                "{:?}: broken queues {broken:?}, paths failing keep-alive {dead:?}",
                start.elapsed()
            ));
        }
    }
    for l in &timeline {
        println!("  {l}");
    }
    if let Some((at, e)) = first_err {
        println!("  first error at {at:?}: {e}");
    }
    let mut qs: Vec<_> = by_queue.into_iter().collect();
    qs.sort();
    for (q, (ok, bad)) in qs {
        println!("  queue {q}: {ok} ok, {bad} failed");
    }
    println!("  completed after the drop: {ok_since_kill}");
    d.close();
    Ok(())
}
