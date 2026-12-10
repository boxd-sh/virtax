//! What the loaded host module holds, as lines of JSON, and the one change a
//! person makes to it by hand. Run as root on a worker.
//!
//! - `held`: its totals and ABI number; changes nothing.
//! - `regions`: each region, with the machine whose memory it lies in, and
//!   each machine's pages in memory and put away; changes nothing.
//! - `layers`: each layer by name, with what it is, where its pages come
//!   from, whether it is whole, how many regions lie on it, and its bytes in
//!   all, in memory and put away; changes nothing. A module of ABI 1 or 2
//!   lists no layers.
//! - `holds LAYER...`: for each memory layer named, how many runs and bytes
//!   the module holds of it, or that it has no such layer; changes nothing.
//! - `forget LAYER...`: forgets each memory layer named; says what the module
//!   holds before and after. Only with the worker stopped: it refuses while a
//!   virtax-worker process runs here (the worker and the storage server both
//!   run it, and a stopped worker's own records name what it keeps) and while
//!   the module holds a region. The cluster's state must name the layer
//!   nowhere first (no point, no machine's region, no layer listed there):
//!   the look cannot see that, a person checks it.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;
use std::process::ExitCode;

use virtax_host_module::{
    Control, ForgetFailure, Held, Is, LayerListed, Listed, MemoryLayerName, Origin, Pages,
    module_abi,
};

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Held,
    Regions,
    Layers,
    Holds(Vec<MemoryLayerName>),
    Forget(Vec<MemoryLayerName>),
}

const USAGE: &str =
    "usage: virtax-module-look held | regions | layers | holds LAYER... | forget LAYER...";

fn names(rest: &[String]) -> Result<Vec<MemoryLayerName>, String> {
    if rest.is_empty() {
        return Err(format!("no memory layer is named\n{USAGE}"));
    }
    rest.iter()
        .map(|name| {
            MemoryLayerName::try_from(name.as_str())
                .map_err(|error| format!("{name} is not a memory layer name: {error}"))
        })
        .collect()
}

fn command(args: &[String]) -> Result<Command, String> {
    match args {
        [what] if what == "held" => Ok(Command::Held),
        [what] if what == "regions" => Ok(Command::Regions),
        [what] if what == "layers" => Ok(Command::Layers),
        [what, rest @ ..] if what == "holds" => names(rest).map(Command::Holds),
        [what, rest @ ..] if what == "forget" => names(rest).map(Command::Forget),
        _ => Err(USAGE.to_owned()),
    }
}

fn layers_line(listed: &[LayerListed]) -> String {
    let mut out = String::from("{\"layers\":[");
    for (index, layer) in listed.iter().enumerate() {
        let is = match layer.is {
            Is::Provided => "provided",
            Is::Shared => "shared",
            Is::Own => "own",
        };
        let origin = match layer.origin {
            Origin::File => "file",
            Origin::Received => "received",
            Origin::Kept => "kept",
        };
        let _ = write!(
            out,
            "{}{{\"layer\":\"{}\",\"is\":\"{is}\",\"origin\":\"{origin}\",\"whole\":{},\"regions_on\":{},\"size\":{},\"held\":{},\"away\":{}}}",
            if index == 0 { "" } else { "," },
            layer.name,
            layer.whole,
            layer.regions_on,
            layer.size.0,
            layer.held.0,
            layer.away.0
        );
    }
    out.push_str("]}");
    out
}

fn layers(control: &Control) -> Result<String, String> {
    let listed = control
        .layers()
        .map_err(|error| format!("layers: {error}"))?
        .ok_or("this module cannot list its layers (ABI 1 or 2)")?;
    Ok(layers_line(&listed))
}

fn held_line(held: &Held, abi: Option<u32>) -> String {
    format!(
        "{{\"abi\":{},\"in_memory\":{},\"put_away\":{},\"room\":{},\"layers\":{},\"regions\":{}}}",
        abi.map_or("null".into(), |abi| abi.to_string()),
        held.in_memory.0,
        held.put_away.0,
        held.room.0,
        held.layers,
        held.regions
    )
}

fn held(control: &Control) -> Result<String, String> {
    let held = control.held().map_err(|error| format!("held: {error}"))?;
    let abi = module_abi().map_err(|error| format!("abi: {error}"))?;
    Ok(held_line(&held, abi))
}

/// The machine a memory belongs to: the worker names it virtax-<machine>.
fn machine(memory: &str) -> Option<&str> {
    memory.strip_prefix("virtax-")
}

fn regions_line(listed: &[Listed]) -> String {
    let mut machines: BTreeMap<&str, (u64, u64, u64)> = BTreeMap::new();
    let mut out = String::from("{\"regions\":[");
    for (index, entry) in listed.iter().enumerate() {
        let memory = entry.memory.as_ref().map(|memory| memory.as_str());
        let owner = memory.and_then(machine);
        if let Some(owner) = owner {
            let sums = machines.entry(owner).or_default();
            sums.0 += entry.held.0;
            sums.1 += entry.away.0;
            sums.2 += entry.size.0;
        }
        let _ = write!(
            out,
            "{}{{\"region\":\"{}\",\"own\":\"{}\",\"memory\":{},\"machine\":{},\"size\":{},\"held\":{},\"away\":{},\"taken\":{},\"mapped\":{}}}",
            if index == 0 { "" } else { "," },
            entry.region,
            entry.own,
            memory.map_or("null".into(), |memory| format!("\"{memory}\"")),
            owner.map_or("null".into(), |owner| format!("\"{owner}\"")),
            entry.size.0,
            entry.held.0,
            entry.away.0,
            entry.taken,
            entry.mapped
        );
    }
    out.push_str("],\"machines\":{");
    for (index, (owner, (held, away, size))) in machines.iter().enumerate() {
        let _ = write!(
            out,
            "{}\"{owner}\":{{\"size\":{size},\"held\":{held},\"away\":{away}}}",
            if index == 0 { "" } else { "," }
        );
    }
    out.push_str("}}");
    out
}

fn regions(control: &Control) -> Result<String, String> {
    let listed = control
        .regions()
        .map_err(|error| format!("regions: {error}"))?
        .ok_or("this module cannot list its regions (ABI 1)")?;
    Ok(regions_line(&listed))
}

fn holds_line(layer: &MemoryLayerName, runs: Option<&[Pages]>) -> String {
    match runs {
        Some(runs) => format!(
            "{{\"layer\":\"{layer}\",\"held\":true,\"runs\":{},\"bytes\":{}}}",
            runs.len(),
            runs.iter().map(|run| run.size.0).sum::<u64>()
        ),
        None => format!("{{\"layer\":\"{layer}\",\"held\":false}}"),
    }
}

fn holds(control: &Control, layers: &[MemoryLayerName]) -> Result<String, String> {
    layers
        .iter()
        .map(|layer| match control.holds(layer) {
            Ok(Ok(runs)) => Ok(holds_line(layer, Some(&runs))),
            Ok(Err(_)) => Ok(holds_line(layer, None)),
            Err(error) => Err(format!("holds {layer}: {error}")),
        })
        .collect::<Result<Vec<_>, _>>()
        .map(|lines| lines.join("\n"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Forgot {
    Done,
    Missing,
    InUse,
}

impl Forgot {
    fn word(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Missing => "missing",
            Self::InUse => "in_use",
        }
    }
}

fn forget_line(layer: &MemoryLayerName, forgot: Forgot) -> String {
    format!("{{\"layer\":\"{layer}\",\"forgot\":\"{}\"}}", forgot.word())
}

fn forget_allowed(held: &Held) -> Result<(), String> {
    (held.regions == 0).then_some(()).ok_or_else(|| {
        format!(
            "the module holds {} regions: a layer is forgotten only while it holds none, and nothing is forgotten",
            held.regions
        )
    })
}

const WORKER: &str = "virtax-worker";

fn workers_running(proc: &Path) -> Result<Vec<u32>, String> {
    let entries = std::fs::read_dir(proc)
        .map_err(|error| format!("{} cannot be read: {error}", proc.display()))?;
    let mut pids: Vec<u32> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let pid = entry.file_name().to_str()?.parse::<u32>().ok()?;
            let comm = std::fs::read_to_string(entry.path().join("comm")).ok()?;
            (comm.trim_end() == WORKER).then_some(pid)
        })
        .collect();
    pids.sort_unstable();
    Ok(pids)
}

fn forget_while(running: &[u32]) -> Result<(), String> {
    running.is_empty().then_some(()).ok_or_else(|| {
        format!(
            "{WORKER} runs here (pids {}): a layer is forgotten only with the worker and its storage server stopped, and nothing is forgotten",
            running
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(" ")
        )
    })
}

fn forget(control: &Control, layers: &[MemoryLayerName]) -> Result<String, String> {
    forget_while(&workers_running(Path::new("/proc"))?)?;
    let abi = module_abi().map_err(|error| format!("abi: {error}"))?;
    let before = control.held().map_err(|error| format!("held: {error}"))?;
    println!("{}", held_line(&before, abi));
    forget_allowed(&before)?;
    let mut in_use = Vec::new();
    for layer in layers {
        let forgot = match control.forget(layer) {
            Ok(Ok(_)) => Forgot::Done,
            Ok(Err(ForgetFailure::NoSuchLayer(_))) => Forgot::Missing,
            Ok(Err(ForgetFailure::LayerInUse(_))) => Forgot::InUse,
            Err(error) => return Err(format!("forget {layer}: {error}")),
        };
        if forgot == Forgot::InUse {
            in_use.push(layer.as_str());
        }
        println!("{}", forget_line(layer, forgot));
    }
    let after = control.held().map_err(|error| format!("held: {error}"))?;
    let line = held_line(&after, abi);
    if in_use.is_empty() {
        return Ok(line);
    }
    println!("{line}");
    Err(format!(
        "layers in use, not forgotten: {}",
        in_use.join(" ")
    ))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = match command(&args) {
        Ok(command) => command,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(2);
        }
    };
    let control = match Control::open() {
        Ok(control) => control,
        Err(error) => {
            eprintln!("error: the host module's control device does not open: {error}");
            return ExitCode::FAILURE;
        }
    };
    let answer = match &command {
        Command::Held => held(&control),
        Command::Regions => regions(&control),
        Command::Layers => layers(&control),
        Command::Holds(layers) => holds(&control, layers),
        Command::Forget(layers) => forget(&control, layers),
    };
    match answer {
        Ok(lines) => {
            println!("{lines}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use virtax_machine::Bytes;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| (*word).to_owned()).collect()
    }

    fn layer(name: &str) -> MemoryLayerName {
        MemoryLayerName::try_from(name).expect("a layer name")
    }

    fn held_of(layers: u64, regions: u64) -> Held {
        Held {
            in_memory: Bytes(9_035_776),
            put_away: Bytes(0),
            room: Bytes(0),
            layers,
            regions,
        }
    }

    #[test]
    fn the_looks_and_the_forget_are_read_from_their_words_and_names() {
        assert_eq!(command(&args(&["held"])), Ok(Command::Held));
        assert_eq!(command(&args(&["regions"])), Ok(Command::Regions));
        assert_eq!(command(&args(&["layers"])), Ok(Command::Layers));
        assert_eq!(
            command(&args(&["holds", "mch_a.1", "mch_b.2"])),
            Ok(Command::Holds(vec![layer("mch_a.1"), layer("mch_b.2")]))
        );
        assert_eq!(
            command(&args(&["forget", "mch_a.1"])),
            Ok(Command::Forget(vec![layer("mch_a.1")]))
        );
    }

    #[test]
    fn a_word_it_does_not_know_or_a_holds_or_forget_with_no_name_is_refused() {
        assert!(command(&args(&[])).is_err());
        assert!(command(&args(&["layers", "extra"])).is_err());
        assert!(command(&args(&["held", "extra"])).is_err());
        assert!(command(&args(&["holds"])).is_err());
        assert!(command(&args(&["forget"])).is_err());
    }

    #[test]
    fn a_name_that_is_no_layer_name_refuses_the_whole_command() {
        let long = "x".repeat(64);
        assert!(command(&args(&["forget", "mch_a.1", &long])).is_err());
        assert!(command(&args(&["holds", ""])).is_err());
    }

    #[test]
    fn holds_says_the_runs_and_their_bytes_or_that_there_is_no_such_layer() {
        let runs = [
            Pages {
                from: Bytes(0),
                size: Bytes(4096),
            },
            Pages {
                from: Bytes(65536),
                size: Bytes(8192),
            },
        ];
        assert_eq!(
            holds_line(&layer("mch_a.1"), Some(&runs)),
            r#"{"layer":"mch_a.1","held":true,"runs":2,"bytes":12288}"#
        );
        assert_eq!(
            holds_line(&layer("mch_a.1"), None),
            r#"{"layer":"mch_a.1","held":false}"#
        );
    }

    #[test]
    fn a_forget_is_refused_while_the_module_holds_a_region_and_allowed_with_none() {
        assert!(forget_allowed(&held_of(2, 1)).is_err());
        assert_eq!(forget_allowed(&held_of(2, 0)), Ok(()));
    }

    #[test]
    fn a_forget_is_refused_while_a_worker_process_runs_and_allowed_with_none() {
        let proc = std::env::temp_dir().join(format!("virtax-look-proc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&proc);
        for (pid, comm) in [
            ("1", "systemd\n"),
            ("4242", "virtax-worker\n"),
            ("4243", "virtax-vmm\n"),
            ("4250", "virtax-worker\n"),
            ("self", "virtax-worker\n"),
        ] {
            std::fs::create_dir_all(proc.join(pid)).expect("a fake process");
            std::fs::write(proc.join(pid).join("comm"), comm).expect("its comm");
        }
        let running = workers_running(&proc).expect("the fake proc reads");
        assert_eq!(running, vec![4242, 4250]);
        let refused = forget_while(&running).expect_err("refused while a worker runs");
        assert!(refused.contains("pids 4242 4250"), "{refused}");
        std::fs::remove_dir_all(proc.join("4242")).expect("one stops");
        std::fs::remove_dir_all(proc.join("4250")).expect("the other stops");
        assert_eq!(
            forget_while(&workers_running(&proc).expect("reads")),
            Ok(())
        );
        std::fs::remove_dir_all(&proc).expect("cleaned up");
    }

    #[test]
    fn each_forget_says_what_became_of_its_layer() {
        assert_eq!(
            forget_line(&layer("mch_a.1"), Forgot::Done),
            r#"{"layer":"mch_a.1","forgot":"done"}"#
        );
        assert_eq!(
            forget_line(&layer("mch_a.1"), Forgot::Missing),
            r#"{"layer":"mch_a.1","forgot":"missing"}"#
        );
        assert_eq!(
            forget_line(&layer("mch_a.1"), Forgot::InUse),
            r#"{"layer":"mch_a.1","forgot":"in_use"}"#
        );
    }

    #[test]
    fn held_is_one_line_with_the_abi_or_null() {
        assert_eq!(
            held_line(&held_of(2, 0), Some(2)),
            r#"{"abi":2,"in_memory":9035776,"put_away":0,"room":0,"layers":2,"regions":0}"#
        );
        assert!(held_line(&held_of(0, 0), None).starts_with(r#"{"abi":null,"#));
    }
}
