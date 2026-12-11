//! powercut: does the keeper keep every state it said was kept when the
//! power is cut at any point, and does its store open afterwards? Built
//! only with the cluster crate's feature `keeper-rig`; run by `run` beside
//! it, as root, which makes the devices and drives the three commands:
//!
//!   powercut write  --dir D [--mark DM_NAME] --acks FILE [plan]
//!   powercut verify --dir D --acked N [plan]
//!   powercut check  --log LOG.img --data-size BYTES --work DIR
//!                   --results FILE [--cuts N] [--lying N [--lying-in SUFFIX]] [--fsck] [plan]
//!   plan: [--seed N] [--rules N] [--ops N] [--fault nosync]
//!
//! cargo build --release -p virtax-cluster --features keeper-rig --example powercut

#[allow(
    dead_code,
    reason = "the harness's canonical form: this tool uses only its unordered compare"
)]
#[path = "../../tests/same_state/canonical.rs"]
mod canonical;
#[allow(
    dead_code,
    reason = "the harness's generator: this tool uses only its logs and starts"
)]
#[path = "../../tests/same_state/generator.rs"]
mod generator;
mod keeper;
mod logwrites;

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use keeper::{Dice, Fault, Plan};
use logwrites::{FLUSH, FUA, Log};
use virtax_cluster::proto;
use virtax_machine::proto as model;

struct Args(BTreeMap<String, String>, Vec<String>);

impl Args {
    fn parse() -> (String, Self) {
        let mut all = std::env::args().skip(1);
        let command = all.next().unwrap_or_default();
        let mut named = BTreeMap::new();
        let mut flags = Vec::new();
        let rest: Vec<String> = all.collect();
        let mut at = 0;
        while at < rest.len() {
            let name = rest[at].trim_start_matches("--").to_owned();
            if name == "fsck" {
                flags.push(name);
                at += 1;
            } else {
                named.insert(name, rest.get(at + 1).cloned().unwrap_or_default());
                at += 2;
            }
        }
        (command, Self(named, flags))
    }

    fn get(&self, name: &str) -> Result<&str, String> {
        self.0
            .get(name)
            .map(String::as_str)
            .ok_or_else(|| format!("--{name} is needed"))
    }

    fn number(&self, name: &str, default: u64) -> Result<u64, String> {
        self.0.get(name).map_or(Ok(default), |value| {
            value
                .parse()
                .map_err(|_| format!("--{name} takes a number"))
        })
    }

    fn fault(&self) -> Result<Fault, String> {
        match self.0.get("fault").map(String::as_str) {
            None | Some("none") => Ok(Fault::None),
            Some("nosync") => Ok(Fault::NoSync),
            Some(_) => Err("--fault is none or nosync".into()),
        }
    }

    fn the_plan(&self) -> Result<Plan, String> {
        Ok(Plan {
            seed: self.number("seed", 1)?,
            rules: u32::try_from(self.number("rules", 4)?).map_err(|error| error.to_string())?,
            ops: usize::try_from(self.number("ops", 1500)?).map_err(|error| error.to_string())?,
            fault: self.fault()?,
        })
    }

    fn plan(&self) -> Result<Vec<String>, String> {
        let mut out = Vec::new();
        for name in ["seed", "rules", "ops", "fault"] {
            if let Some(value) = self.0.get(name) {
                out.push(format!("--{name}"));
                out.push(value.clone());
            }
        }
        Ok(out)
    }
}

fn main() -> ExitCode {
    let (command, args) = Args::parse();
    let done = match command.as_str() {
        "write" => write(&args),
        "verify" => verify(&args),
        "check" => check(&args),
        _ => Err("powercut write | verify | check (see the source's head)".into()),
    };
    match done {
        Ok(code) => code,
        Err(error) => {
            eprintln!("powercut {command}: {error}");
            ExitCode::from(2)
        }
    }
}

fn mark(device: Option<&str>, name: &str) -> Result<(), String> {
    let Some(device) = device else {
        return Ok(());
    };
    let status = Command::new("dmsetup")
        .args(["message", device, "0", "mark", name])
        .status()
        .map_err(|error| format!("dmsetup: {error}"))?;
    status
        .success()
        .then_some(())
        .ok_or_else(|| format!("dmsetup message {device} 0 mark {name} failed"))
}

fn write(args: &Args) -> Result<ExitCode, String> {
    let dir = PathBuf::from(args.get("dir")?);
    let device = args.0.get("mark").map(String::as_str);
    let mut acks = OpenOptions::new()
        .create(true)
        .append(true)
        .open(args.get("acks")?)
        .map_err(|error| error.to_string())?;
    let plan = args.the_plan()?;
    let started = Instant::now();
    mark(device, "start")?;
    keeper::write(&dir, &plan, |n| {
        mark(device, &format!("ack-{n}"))?;
        writeln!(acks, "{n}").map_err(|error| error.to_string())
    })?;
    mark(device, "end")?;
    eprintln!(
        "powercut write: {} changes kept in {} in {:.1} s",
        plan.ops,
        dir.display(),
        started.elapsed().as_secs_f64()
    );
    Ok(ExitCode::SUCCESS)
}

fn verify(args: &Args) -> Result<ExitCode, String> {
    let found = keeper::check(
        Path::new(args.get("dir")?),
        &args.the_plan()?,
        args.number("acked", 0)?,
    );
    match found {
        Ok(found) => {
            println!(
                "{}\t{:.1}\t{}",
                found.holds,
                found.open_ms,
                found.problem.as_deref().unwrap_or("OK")
            );
            Ok(ExitCode::SUCCESS)
        }
        Err(error) => {
            println!("0\t0\tNOOPEN: {}", error.replace(['\n', '\t'], " "));
            Ok(ExitCode::SUCCESS)
        }
    }
}

#[derive(Debug, Clone)]
enum Cut {
    /// The first `n` entries reached the disk.
    Prefix(usize),
    /// Every entry of `[from, to)` but `page` (a device offset) of entry
    /// `entry` reached the disk, on top of the first `from`. Honest (`lying`
    /// false): `[from, to)` is one flush group, cut before its flush, which a
    /// power cut can leave. Lying: `to` runs on past later flushes up to the
    /// next acknowledgement, which only a disk that loses a write it said was
    /// flushed can leave.
    Hole {
        from: usize,
        to: usize,
        entry: usize,
        page: u64,
        lying: bool,
    },
}

impl Cut {
    fn base(&self) -> usize {
        match self {
            Cut::Prefix(n) => *n,
            Cut::Hole { from, .. } => *from,
        }
    }

    fn last(&self) -> usize {
        match self {
            Cut::Prefix(n) => *n,
            Cut::Hole { to, .. } => *to,
        }
    }
}

fn run(program: &str, args: &[&str]) -> Result<String, String> {
    let output = Command::new(program)
        .args(args)
        .output()
        .map_err(|error| format!("{program}: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "{program} {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// A loop device on an image, mounted at a directory, both undone on drop.
struct Mounted {
    device: String,
    at: PathBuf,
    mounted: bool,
}

impl Mounted {
    fn new(image: &Path, at: &Path) -> Result<Self, String> {
        let device = run("losetup", &["--find", "--show", &image.to_string_lossy()])?;
        let mut this = Self {
            device,
            at: at.to_owned(),
            mounted: false,
        };
        run(
            "mount",
            &[
                "-t",
                "ext4",
                "-o",
                "noatime",
                &this.device,
                &at.to_string_lossy(),
            ],
        )?;
        this.mounted = true;
        Ok(this)
    }

    fn unmount(&mut self) -> Result<(), String> {
        if self.mounted {
            run("umount", &[&self.at.to_string_lossy()])?;
            self.mounted = false;
        }
        Ok(())
    }
}

impl Drop for Mounted {
    fn drop(&mut self) {
        let _ = self.unmount();
        let _ = run("losetup", &["-d", &self.device]);
    }
}

/// The file that held the 4 KiB block at device offset `page`, as the file
/// system on `image` has it (read-only, after a mount replayed its journal).
fn owner(image: &Path, page: u64) -> String {
    let image = image.to_string_lossy();
    let block = page / 4096;
    let Ok(found) = run("debugfs", &["-c", "-R", &format!("icheck {block}"), &image]) else {
        return "?".into();
    };
    let Some(inode) = found
        .lines()
        .last()
        .and_then(|line| line.split('\t').nth(1))
        .filter(|inode| inode.chars().all(|c| c.is_ascii_digit()))
    else {
        return "(no file)".into();
    };
    let Ok(named) = run("debugfs", &["-c", "-R", &format!("ncheck {inode}"), &image]) else {
        return format!("inode {inode}");
    };
    named
        .lines()
        .last()
        .and_then(|line| line.split('\t').nth(1))
        .map_or_else(|| format!("inode {inode}"), |path| path.trim().to_owned())
}

fn verify_child(args: &Args, dir: &Path, acked: u64) -> Result<String, String> {
    let mut child = Command::new(std::env::current_exe().map_err(|error| error.to_string())?)
        .arg("verify")
        .args(["--dir", &dir.to_string_lossy()])
        .args(["--acked", &acked.to_string()])
        .args(
            args.plan()?
                .iter()
                .filter(|arg| *arg != "--fault" && *arg != "nosync"),
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| error.to_string())?;
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait().map_err(|error| error.to_string())? {
            let output = child
                .wait_with_output()
                .map_err(|error| error.to_string())?;
            let said = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            if status.success() && !said.is_empty() {
                return Ok(said);
            }
            let why = String::from_utf8_lossy(&output.stderr);
            let why = why
                .lines()
                .find(|line| line.contains("panicked"))
                .unwrap_or(why.trim());
            return Ok(format!(
                "0\t0\tNOOPEN: exited {status}: {}",
                why.replace('\t', " ")
            ));
        }
        if started.elapsed() > Duration::from_secs(120) {
            let _ = child.kill();
            let _ = child.wait();
            return Ok("0\t0\tNOOPEN: still opening after 120 s".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn check(args: &Args) -> Result<ExitCode, String> {
    let log = Log::read(Path::new(args.get("log")?)).map_err(|error| error.to_string())?;
    let work = PathBuf::from(args.get("work")?);
    let size = args.number("data-size", 0)?;
    let budget = args.number("cuts", 600)? as usize;
    let mut dice = Dice::new(args.number("seed", 1)?.wrapping_mul(31));
    let entries = &log.entries;
    let marks: Vec<(usize, &str)> = entries
        .iter()
        .enumerate()
        .filter_map(|(at, entry)| entry.mark.as_deref().map(|mark| (at, mark)))
        .collect();
    let start = marks
        .iter()
        .find(|(_, mark)| *mark == "start")
        .map(|(at, _)| *at)
        .ok_or("the log has no start mark")?;
    let acks: Vec<(usize, u64)> = marks
        .iter()
        .filter_map(|(at, mark)| {
            mark.strip_prefix("ack-")
                .and_then(|n| n.parse().ok())
                .map(|n| (*at, n))
        })
        .collect();
    let acked = |cut: usize| -> u64 {
        acks.iter()
            .take_while(|(at, _)| *at < cut)
            .last()
            .map_or(0, |(_, n)| *n)
    };
    let mut groups: Vec<(usize, usize)> = Vec::new();
    let mut from = start + 1;
    for (at, entry) in entries.iter().enumerate().skip(start + 1) {
        if entry.is(FLUSH) {
            groups.push((from, at));
            from = at + 1;
        }
    }
    let first_ack = acks.first().map_or(entries.len(), |(at, _)| *at);
    let creation: Vec<Cut> = (start + 1..=first_ack).map(Cut::Prefix).collect();
    let mut clean: Vec<Cut> = groups
        .iter()
        .map(|(_, flush)| Cut::Prefix(flush + 1))
        .collect();
    clean.extend(acks.iter().map(|(at, _)| Cut::Prefix(at + 1)));
    clean.push(Cut::Prefix(start + 1));
    clean.push(Cut::Prefix(entries.len()));
    let mut inside = Vec::new();
    let mut holes = Vec::new();
    let mut lies = Vec::new();
    for (from, flush) in &groups {
        for at in *from..*flush {
            if entries[at].writes() {
                inside.push(Cut::Prefix(at));
                let pages = entries[at].length / 4096;
                if pages >= 2 && !entries[at].is(FUA) {
                    for page in 0..pages {
                        holes.push(Cut::Hole {
                            from: *from,
                            to: *flush,
                            entry: at,
                            page: entries[at].offset + page * 4096,
                            lying: false,
                        });
                        if let Some((ack, _)) = acks.iter().find(|(ack, _)| ack > flush) {
                            lies.push(Cut::Hole {
                                from: *from,
                                to: *ack,
                                entry: at,
                                page: entries[at].offset + page * 4096,
                                lying: true,
                            });
                        }
                    }
                }
            }
        }
    }
    let mut pick = |mut all: Vec<Cut>, count: usize| -> Vec<Cut> {
        let mut chosen = Vec::new();
        while chosen.len() < count && !all.is_empty() {
            let at = dice.below(all.len() as u64) as usize;
            chosen.push(all.swap_remove(at));
        }
        chosen
    };
    let (holes_found, inside_found, clean_found) = (holes.len(), inside.len(), clean.len());
    let lying_count = args.number("lying", 0)? as usize;
    let creating = creation.len();
    let mut cuts = creation;
    let lying_in = args.0.get("lying-in").cloned();
    cuts.extend(pick(
        lies,
        if lying_in.is_some() {
            lying_count * 10
        } else {
            lying_count
        },
    ));
    let mut lying_done = 0usize;
    let mut lying_skipped = 0usize;
    let honest_holes = pick(holes, budget * 2 / 5);
    let left = budget.saturating_sub(honest_holes.len());
    let honest_inside = pick(inside, left / 2);
    let left = left.saturating_sub(honest_inside.len());
    let honest_clean = pick(clean, left);
    cuts.extend(honest_holes);
    cuts.extend(honest_inside);
    cuts.extend(honest_clean);
    cuts.sort_by_key(|cut| (cut.base(), cut.last()));
    eprintln!(
        "powercut check: {} log entries of {}-byte sectors, {} acknowledged commits, {} flush groups; cuts possible: {} holes, {} inside groups, {} clean; trying {} ({budget} power cuts after the store is made, {creating} while it is made, {lying_count} lying-disk cuts)",
        entries.len(),
        log.sectorsize,
        acks.len(),
        groups.len(),
        holes_found,
        inside_found,
        clean_found,
        cuts.len()
    );

    std::fs::create_dir_all(&work).map_err(|error| error.to_string())?;
    let base_path = work.join("base.img");
    let cut_path = work.join("cut.img");
    let mount_at = work.join("mnt");
    std::fs::create_dir_all(&mount_at).map_err(|error| error.to_string())?;
    let base = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&base_path)
        .map_err(|error| error.to_string())?;
    base.set_len(size).map_err(|error| error.to_string())?;
    let mut applied = 0usize;
    let mut results = File::create(args.get("results")?).map_err(|error| error.to_string())?;
    writeln!(results, "cut\tkind\tentries\tacked\tholds\topen_ms\tresult")
        .map_err(|e| e.to_string())?;
    let mut tally: BTreeMap<String, usize> = BTreeMap::new();
    let mut opens: Vec<f64> = Vec::new();
    let mut bad = 0usize;
    let mut lied = 0usize;
    let mut tried = 0usize;
    for (number, cut) in cuts.iter().enumerate() {
        while applied < cut.base() {
            log.apply(applied, &base, None)
                .map_err(|error| error.to_string())?;
            applied += 1;
        }
        base.sync_data().map_err(|error| error.to_string())?;
        run(
            "cp",
            &[
                "--sparse=always",
                "--reflink=auto",
                &base_path.to_string_lossy(),
                &cut_path.to_string_lossy(),
            ],
        )?;
        let (kind, acked_here) = match cut {
            Cut::Prefix(n) => ("prefix".to_owned(), acked(*n)),
            Cut::Hole {
                from,
                to,
                entry,
                page,
                lying,
            } => {
                let image = File::options()
                    .write(true)
                    .open(&cut_path)
                    .map_err(|error| error.to_string())?;
                for at in *from..*to {
                    let hole = (at == *entry).then_some((*page, page + 4096));
                    log.apply(at, &image, hole)
                        .map_err(|error| error.to_string())?;
                }
                image.sync_data().map_err(|error| error.to_string())?;
                let kind = if *lying { "lying" } else { "hole" };
                (
                    format!("{kind}@{entry}+{}", page - entries[*entry].offset),
                    acked(*to),
                )
            }
        };
        let mut kind = kind;
        if let Cut::Hole { page, lying, .. } = cut {
            if *lying && lying_in.is_some() && lying_done >= lying_count {
                let _ = std::fs::remove_file(&cut_path);
                continue;
            }
            match Mounted::new(&cut_path, &mount_at) {
                Ok(mut mounted) => mounted.unmount()?,
                Err(_) => {}
            }
            let held_by = owner(&cut_path, *page);
            if *lying
                && let Some(suffix) = &lying_in
                && !held_by.ends_with(suffix.as_str())
            {
                lying_skipped += 1;
                let _ = std::fs::remove_file(&cut_path);
                continue;
            }
            if *lying {
                lying_done += 1;
            }
            kind = format!("{kind} in {held_by}");
        }
        tried += 1;
        let said = match Mounted::new(&cut_path, &mount_at) {
            Ok(mut mounted) => {
                let said = verify_child(args, &mount_at.join("store"), acked_here)?;
                mounted.unmount()?;
                if args.1.iter().any(|flag| flag == "fsck") {
                    if let Err(error) = run("e2fsck", &["-fn", &mounted.device]) {
                        format!(
                            "{said} (fsck: {})",
                            error.lines().next().unwrap_or_default()
                        )
                    } else {
                        said
                    }
                } else {
                    said
                }
            }
            Err(error) => format!("0\t0\tNOMOUNT: {}", error.replace('\t', " ")),
        };
        let fields: Vec<&str> = said.splitn(3, '\t').collect();
        let result = fields.get(2).copied().unwrap_or("?");
        let class = result.split(':').next().unwrap_or("?").to_owned();
        if class != "OK" && matches!(cut, Cut::Hole { lying: true, .. }) {
            lied += 1;
            eprintln!(
                "powercut check: lying-disk cut {number} ({kind}, {} entries, {acked_here} acknowledged): {result}",
                cut.last()
            );
        } else if class != "OK" {
            bad += 1;
            eprintln!(
                "powercut check: cut {number} ({kind}, {} entries, {acked_here} acknowledged): {result}",
                cut.last()
            );
        }
        if let Some(ms) = fields.get(1).and_then(|ms| ms.parse::<f64>().ok())
            && class == "OK"
        {
            opens.push(ms);
        }
        *tally
            .entry(format!(
                "{}/{class}",
                match cut {
                    Cut::Hole { lying: true, .. } => "lying",
                    Cut::Hole { .. } => "hole",
                    Cut::Prefix(n) if *n <= first_ack => "creation",
                    Cut::Prefix(_) => "prefix",
                }
            ))
            .or_default() += 1;
        writeln!(
            results,
            "{number}\t{kind}\t{}\t{acked_here}\t{said}",
            cut.last()
        )
        .map_err(|e| e.to_string())?;
        let _ = std::fs::remove_file(&cut_path);
    }
    opens.sort_by(f64::total_cmp);
    let at = |q: f64| {
        opens
            .get(((opens.len() as f64 - 1.0) * q).round() as usize)
            .copied()
            .unwrap_or(0.0)
    };
    eprintln!("powercut check: results by kind of cut: {tally:?}");
    eprintln!(
        "powercut check: open time over {} good opens: median {:.1} ms, p99 {:.1} ms, max {:.1} ms",
        opens.len(),
        at(0.5),
        at(0.99),
        at(1.0)
    );
    let _ = std::fs::remove_file(&base_path);
    if lying_count > 0 {
        eprintln!(
            "powercut check: lying-disk cuts (a disk losing a page it said was flushed; not a power cut): {lied} of {lying_done} did not come out OK{}",
            lying_in.as_ref().map_or(String::new(), |suffix| format!(
                " (only pages of files ending in {suffix}; {lying_skipped} others passed over)"
            ))
        );
    }
    if bad == 0 {
        eprintln!(
            "powercut check: CLEAN: every power cut opened and held every acknowledged commit, nothing torn"
        );
        Ok(ExitCode::SUCCESS)
    } else {
        eprintln!(
            "powercut check: FAILED at {bad} of {tried} cuts opened (see the lines above and the results file)"
        );
        Ok(ExitCode::from(1))
    }
}
