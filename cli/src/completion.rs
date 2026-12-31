use crate::inert::{Kept, inert};
use std::collections::{BTreeSet, HashMap};
use std::ffi::OsStr;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use clap::{Args, CommandFactory, ValueEnum};
use clap_complete::engine::{ArgValueCompleter, CompletionCandidate};
use clap_complete::env::{Bash, CompleteEnv, EnvCompleter, Fish, Shells, Zsh};
use serde_json::json;

use crate::Ran;
use crate::cx::{Control, Cx};
use crate::failure::Failure;
use crate::out::View;

const VARIABLE: &str = "VX_COMPLETE";
const INDEX: &str = "_CLAP_COMPLETE_INDEX";
const PATIENCE: Duration = Duration::from_secs(1);

static STARTED: OnceLock<Instant> = OnceLock::new();

const SHELLS: Shells<'static> = Shells(&[&Joining, &Keeping, &Fish, &Asking]);

/// bash's completer. bash breaks the word being completed at each character of `COMP_WORDBREAKS`, `=` and `:` among
/// them, and puts what is offered in place of the part after the last break alone; clap's script passes the parts on
/// as they are. This one joins a word again where bash broke it at `=` or `:`, asks vx for the whole word, and gives
/// bash each answer without what comes before that last break. Written for bash 3.2 as well (no associative arrays,
/// no `mapfile`, no `${var,,}`, no `=~`).
struct Joining;

const BASH: &str = r#"
_clap_complete_{name}() {
    local IFS=$'\013'
    local _CLAP_COMPLETE_COMP_TYPE=${COMP_TYPE-}
    if compopt +o nospace 2> /dev/null; then
        local _CLAP_COMPLETE_SPACE=false
    else
        local _CLAP_COMPLETE_SPACE=true
    fi
    local line=${COMP_LINE:0:COMP_POINT}
    local -a words=()
    local rest=$COMP_LINE piece stripped glued=false last_broken=false at=0 n=-1 k=0 start=0 from=0 skipped
    while [[ $k -lt ${#COMP_WORDS[@]} ]]; do
        piece=${COMP_WORDS[k]}
        stripped=${rest#"${rest%%[![:blank:]]*}"}
        skipped=$(( ${#rest} - ${#stripped} ))
        glued=false
        if [[ $n -ge 0 && $skipped -eq 0 ]]; then
            if [[ -n $piece && -z ${piece//[=:]/} ]] || [[ $last_broken == true ]]; then
                glued=true
            fi
        fi
        if [[ $glued == true ]]; then
            words[n]="${words[n]}$piece"
        else
            n=$((n + 1))
            words[n]=$piece
            start=$(( ${#COMP_LINE} - ${#stripped} ))
        fi
        if [[ -n $piece && -z ${piece//[=:]/} ]]; then
            last_broken=true
        else
            last_broken=false
        fi
        if [[ $k -eq $COMP_CWORD ]]; then
            at=$n
            from=$start
        fi
        rest=${stripped#"$piece"}
        k=$((k + 1))
    done
    if [[ $COMP_CWORD -ge ${#COMP_WORDS[@]} ]]; then
        n=$((n + 1))
        words[n]=""
        at=$n
        from=$COMP_POINT
    fi
    # The whole word up to the cursor, and what bash will put the answer in place of: the part after its last break.
    local whole=${line:from}
    if [[ $from -gt $COMP_POINT ]]; then
        whole=""
    fi
    words[at]=$whole
    local part=$2
    local before=${whole%"$part"}
    if [[ "$before$part" != "$whole" ]]; then
        before=""
    fi
    # What vx says, kept whole: never split or expanded as a path by the shell, and a vx that fails ends only this
    # completion, never a shell that stops at a command that fails.
    local said
    said=$( \
        _CLAP_IFS="$IFS" \
        _CLAP_COMPLETE_INDEX="$at" \
        _CLAP_COMPLETE_COMP_TYPE="$_CLAP_COMPLETE_COMP_TYPE" \
        _CLAP_COMPLETE_SPACE="$_CLAP_COMPLETE_SPACE" \
        {var}="bash" \
        {completer} -- "${words[@]}" \
    ) || { unset COMPREPLY; return 0; }
    # Each answer, taken from between the separators by parameter expansion alone.
    COMPREPLY=()
    local separator=$'\013' answer first="" bare=false probe
    # bash 3.2's %q leaves every ~ bare, and bash reads a bare one at a word's start or after = or : as a home.
    printf -v probe '%q' '~'
    if [[ $probe == '~' ]]; then
        bare=true
    fi
    while [[ -n $said ]]; do
        answer=${said%%"$separator"*}
        if [[ $answer == "$said" ]]; then
            said=""
        else
            said=${said#*"$separator"}
        fi
        if [[ -z $answer ]]; then
            continue
        fi
        if [[ -z $first ]]; then
            first=$answer
        fi
        # Quoted for bash, so that what is put in the line is one word, read back as the value itself, whatever it
        # holds; each ~ too where %q leaves it bare.
        case $answer in
            "$before"*)
                printf -v answer '%q' "${answer#"$before"}"
                if [[ $bare == true ]]; then
                    answer=${answer//\~/\\~}
                fi
                COMPREPLY[${#COMPREPLY[@]}]=$answer
                ;;
        esac
    done
    if [[ $_CLAP_COMPLETE_SPACE == false ]]; then
        case $first in
            *[=/:]) compopt -o nospace ;;
        esac
    fi
    return 0
}
if [[ "${BASH_VERSINFO[0]}" -eq 4 && "${BASH_VERSINFO[1]}" -ge 4 || "${BASH_VERSINFO[0]}" -gt 4 ]]; then
    complete -o nospace -o bashdefault -o nosort -F _clap_complete_{name} {bin}
else
    complete -o nospace -o bashdefault -F _clap_complete_{name} {bin}
fi
"#;

/// A word as bash reads it within single quotes.
fn bash_quoted(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

impl EnvCompleter for Joining {
    fn name(&self) -> &'static str {
        Bash.name()
    }

    fn is(&self, name: &str) -> bool {
        Bash.is(name)
    }

    fn write_registration(
        &self,
        var: &str,
        name: &str,
        bin: &str,
        completer: &str,
        buf: &mut dyn std::io::Write,
    ) -> std::io::Result<()> {
        let function: String = name
            .chars()
            .map(|character| {
                if character.is_ascii_alphanumeric() {
                    character
                } else {
                    '_'
                }
            })
            .collect();
        let script = BASH
            .trim_start()
            .replace("{name}", &function)
            .replace("{bin}", bin)
            .replace("{var}", var)
            .replace("{completer}", &bash_quoted(completer));
        buf.write_all(script.as_bytes())
    }

    fn write_complete(
        &self,
        cmd: &mut clap::Command,
        args: Vec<std::ffi::OsString>,
        current_dir: Option<&std::path::Path>,
        buf: &mut dyn std::io::Write,
    ) -> std::io::Result<()> {
        Bash.write_complete(cmd, args, current_dir, buf)
    }
}

struct Keeping;

const ZSH_KEEPING: [(&str, &str); 4] = [
    (
        "        local -a other=()\n",
        "        local -a other=()\n        local -a joined=()\n",
    ),
    (
        "            else\n                other+=(\"$completion\")\n",
        "            elif [[ \"$value\" == *= || \"$value\" == *\\\\ ]]; then\n                joined+=(\"$completion\")\n            else\n                other+=(\"$completion\")\n",
    ),
    (
        "_describe -V 'values' dirs -S '/' -r '/'\n",
        "_describe -V 'values' dirs -U -S '/' -r '/'\n",
    ),
    (
        "_describe -V 'values' other\n",
        "_describe -V 'values' other -U\n        [[ -n $joined ]] && _describe -V 'values' joined -U -S ''\n",
    ),
];

impl EnvCompleter for Keeping {
    fn name(&self) -> &'static str {
        Zsh.name()
    }

    fn is(&self, name: &str) -> bool {
        Zsh.is(name)
    }

    fn write_registration(
        &self,
        var: &str,
        name: &str,
        bin: &str,
        completer: &str,
        buf: &mut dyn std::io::Write,
    ) -> std::io::Result<()> {
        let mut script = Vec::new();
        Zsh.write_registration(var, name, bin, completer, &mut script)?;
        let mut script = String::from_utf8_lossy(&script).into_owned();
        for (from, to) in ZSH_KEEPING {
            if !script.contains(from) {
                return Err(std::io::Error::other("clap's zsh script has changed"));
            }
            script = script.replace(from, to);
        }
        buf.write_all(script.as_bytes())
    }

    fn write_complete(
        &self,
        cmd: &mut clap::Command,
        args: Vec<std::ffi::OsString>,
        current_dir: Option<&std::path::Path>,
        buf: &mut dyn std::io::Write,
    ) -> std::io::Result<()> {
        Zsh.write_complete(cmd, args, current_dir, buf)
    }
}

/// PowerShell's completer, given each word as PowerShell has parsed it and where the word being completed is. clap's own
/// writes the line back into a command for Invoke-Expression, whose empty last word PowerShell 5.1 never passes on, so
/// that it completes the word before; this one passes the words as they are, and says the word's place in a variable.
struct Asking;

const POWERSHELL: &str = r#"
Register-ArgumentCompleter -Native -CommandName {names} -ScriptBlock {
    param($wordToComplete, $commandAst, $cursorPosition)
    $words = @()
    $at = $null
    foreach ($element in $commandAst.CommandElements) {
        $extent = $element.Extent
        if ($extent.StartOffset -gt $cursorPosition) { break }
        if ($extent.EndOffset -lt $cursorPosition) {
            if ($element -is [System.Management.Automation.Language.StringConstantExpressionAst]) {
                $words += $element.Value
            } else {
                $words += $extent.Text
            }
        } else {
            $at = $words.Count
            $words += $extent.Text.Substring(0, $cursorPosition - $extent.StartOffset).TrimStart("'", '"')
            break
        }
    }
    if ($null -eq $at) { $at = $words.Count }
    $shell = $env:{var}
    $index = $env:{index}
    $encoding = [Console]::OutputEncoding
    $lines = @()
    try {
        $env:{var} = 'powershell'
        $env:{index} = "$at"
        try { [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false) } catch {}
        $lines = @(& {completer} -- @words 2>$null)
    } catch {
    } finally {
        $env:{var} = $shell
        $env:{index} = $index
        try { [Console]::OutputEncoding = $encoding } catch {}
    }
    foreach ($line in $lines) {
        if (-not $line) { continue }
        $value, $help = "$line" -split "`t", 2
        if (-not $help) { $help = $value }
        # What goes in the line is one word, read back as the value itself: the value as it is when it holds plain
        # characters alone, else a single-quoted string, each mark PowerShell reads as a single quote (' and
        # U+2018 to U+201B) doubled in it.
        # PowerShell takes --% for its stop-parsing token and passes nothing in its place, quoted or not: a value
        # that is --% alone could never reach vx, so it is not offered.
        if ($value -eq '--%') { continue }
        $text = $value
        if ($value -notmatch '^[A-Za-z0-9_./:=+-]+\z') { $text = "'" + ($value -replace '[''\u2018-\u201B]', '$0$0') + "'" }
        [System.Management.Automation.CompletionResult]::new($text, $value, 'ParameterValue', $help)
    }
}
"#;

fn quoted(word: &str) -> String {
    format!("'{}'", word.replace('\'', "''"))
}

impl EnvCompleter for Asking {
    fn name(&self) -> &'static str {
        "powershell"
    }

    fn is(&self, name: &str) -> bool {
        matches!(name, "powershell" | "pwsh" | "powershell_ise")
    }

    fn write_registration(
        &self,
        var: &str,
        _name: &str,
        bin: &str,
        completer: &str,
        buf: &mut dyn std::io::Write,
    ) -> std::io::Result<()> {
        let names = format!("{}, {}", quoted(bin), quoted(&format!("{bin}.exe")));
        let script = POWERSHELL
            .trim_start()
            .replace("{names}", &names)
            .replace("{var}", var)
            .replace("{index}", INDEX)
            .replace("{completer}", &quoted(completer));
        buf.write_all(script.as_bytes())
    }

    fn write_complete(
        &self,
        cmd: &mut clap::Command,
        mut args: Vec<std::ffi::OsString>,
        current_dir: Option<&std::path::Path>,
        buf: &mut dyn std::io::Write,
    ) -> std::io::Result<()> {
        let index = std::env::var(INDEX)
            .ok()
            .and_then(|index| index.parse().ok())
            .unwrap_or(args.len().saturating_sub(1));
        if args.len() <= index {
            args.resize(index + 1, std::ffi::OsString::new());
        }
        for candidate in clap_complete::engine::complete(cmd, args, index, current_dir)? {
            write!(buf, "{}", candidate.get_value().to_string_lossy())?;
            if let Some(help) = candidate.get_help() {
                let help = help.to_string();
                write!(buf, "\t{}", help.lines().next().unwrap_or_default())?;
            }
            writeln!(buf)?;
        }
        Ok(())
    }
}

#[derive(Args)]
#[command(
    long_about = "Print the script that teaches a shell to complete vx\n\n\
                  Turn completion on by having the shell read the script each time it starts:\n  \
                  bash: eval \"$(vx completion bash)\"\n  \
                  zsh:  source <(vx completion zsh)\n  \
                  fish: vx completion fish | source\n  \
                  powershell: vx completion powershell | Out-String | Invoke-Expression\n\n\
                  PowerShell reads its line from the profile, the file that $PROFILE names"
)]
pub struct Completion {
    #[arg(
        value_enum,
        hide_possible_values = true,
        help = "bash, zsh, fish or powershell"
    )]
    shell: Shell,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum Shell {
    Bash,
    Zsh,
    Fish,
    Powershell,
}

impl Shell {
    fn completer(self) -> &'static dyn EnvCompleter {
        match self {
            Self::Bash => &Joining,
            Self::Zsh => &Keeping,
            Self::Fish => &Fish,
            Self::Powershell => &Asking,
        }
    }
}

impl Completion {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let script = registration(self.shell)?;
        let shown = script.strip_suffix('\n').unwrap_or(&script).to_owned();
        cx.out.answer(
            json!({ "shell": self.shell.completer().name(), "script": script }),
            View::Text(shown),
        );
        Ok(0)
    }
}

fn registration(shell: Shell) -> Result<String, Failure> {
    let cannot = || Failure::unavailable("vx cannot write the script");
    let mut completer = PathBuf::from(std::env::args_os().next().ok_or_else(cannot)?);
    if completer.components().count() > 1
        && let Ok(here) = std::env::current_dir()
    {
        completer = here.join(completer);
    }
    let command = crate::Vx::command();
    let name = command.get_name();
    let bin = command.get_bin_name().unwrap_or(name);
    let mut script = Vec::new();
    shell
        .completer()
        .write_registration(
            VARIABLE,
            name,
            bin,
            &completer.to_string_lossy(),
            &mut script,
        )
        .map_err(|_| cannot())?;
    String::from_utf8(script).map_err(|_| cannot())
}

pub fn complete() {
    if std::env::var_os(VARIABLE).is_none_or(|shell| shell.is_empty() || shell == "0") {
        return;
    }
    STARTED.get_or_init(Instant::now);
    if Line::read().after_rest() {
        std::process::exit(0);
    }
    let here = std::env::current_dir().ok();
    match CompleteEnv::with_factory(command)
        .var(VARIABLE)
        .shells(SHELLS)
        .try_complete(std::env::args_os(), here.as_deref())
    {
        Ok(true) => std::process::exit(0),
        Ok(false) => {}
        Err(_) => std::process::exit(1),
    }
}

struct Line {
    words: Vec<String>,
    at: usize,
}

impl Line {
    fn read() -> Self {
        let words: Vec<String> = std::env::args_os()
            .skip_while(|word| word != "--")
            .skip(1)
            .map(|word| word.to_string_lossy().into_owned())
            .collect();
        let at = std::env::var(INDEX)
            .ok()
            .and_then(|index| index.parse().ok())
            .unwrap_or(words.len().saturating_sub(1));
        Self { words, at }
    }

    fn before(&self) -> impl Iterator<Item = &str> {
        self.words.iter().take(self.at).skip(1).map(String::as_str)
    }

    fn after_rest(&self) -> bool {
        self.before().any(|word| word == "--")
    }

    fn first_argument(&self) -> Option<String> {
        let mut root = crate::Vx::command();
        root.build();
        let mut command = &root;
        let mut words = self.before();
        while let Some(word) = words.next() {
            if let Some(flag) = word.strip_prefix("--") {
                let takes_value = !flag.contains('=')
                    && command
                        .get_arguments()
                        .find(|arg| arg.get_long() == Some(flag))
                        .is_some_and(|arg| arg.get_action().takes_values());
                if takes_value {
                    words.next();
                }
            } else if let Some(sub) = command.find_subcommand(word) {
                command = sub;
            } else {
                return Some(word.to_owned());
            }
        }
        None
    }
}

fn command() -> clap::Command {
    quiet(described(crate::Vx::command(), None))
}

fn quiet(mut command: clap::Command) -> clap::Command {
    let flags: Vec<clap::Id> = command
        .get_arguments()
        .filter(|arg| !arg.is_positional())
        .map(|arg| arg.get_id().clone())
        .collect();
    for id in flags {
        command = command.mut_arg(id, |arg| arg.hide(true));
    }
    let subs: Vec<String> = command
        .get_subcommands()
        .map(|sub| sub.get_name().to_owned())
        .collect();
    for name in subs {
        command = command.mut_subcommand(name, quiet);
    }
    command
}

#[derive(Clone, Copy)]
enum About {
    Name,
    Label,
    Tag,
}

impl About {
    fn of(long: &str) -> Option<Self> {
        match long {
            "name" => Some(Self::Name),
            "label" => Some(Self::Label),
            "tag" => Some(Self::Tag),
            _ => None,
        }
    }

    fn completer(self, thing: Thing) -> ArgValueCompleter {
        ArgValueCompleter::new(move |typed: &OsStr| {
            let typed = lossy(typed);
            match self {
                Self::Name => names(thing, &typed),
                Self::Label => labels(thing, &typed),
                Self::Tag => tags(thing, &typed),
            }
        })
    }
}

fn kind_of(group: Option<Thing>, command: &clap::Command) -> Option<Thing> {
    let name = command.get_name();
    if command.has_subcommands() {
        return Thing::named(name).or(group);
    }
    match (group, name) {
        (Some(Thing::Machine), "capture") => Some(Thing::Point),
        (Some(Thing::Gateway), "authorize") => None,
        _ => group,
    }
}

fn described(mut command: clap::Command, kind: Option<Thing>) -> clap::Command {
    if let Some(thing) = kind {
        let flags: Vec<(clap::Id, About)> = command
            .get_arguments()
            .filter(|arg| arg.get::<ArgValueCompleter>().is_none())
            .filter_map(|arg| Some((arg.get_id().clone(), About::of(arg.get_long()?)?)))
            .collect();
        for (id, about) in flags {
            command = command.mut_arg(id, |arg| arg.add(about.completer(thing)));
        }
    }
    let subs: Vec<(String, Option<Thing>)> = command
        .get_subcommands()
        .map(|sub| (sub.get_name().to_owned(), kind_of(kind, sub)))
        .collect();
    for (name, thing) in subs {
        command = command.mut_subcommand(name, |sub| described(sub, thing));
    }
    command
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Thing {
    Machine,
    Disk,
    Point,
    Network,
    Port,
    Gateway,
    Host,
    Zone,
    Certificate,
    Store,
    Key,
    RegistryCredential,
    Node,
    Range,
    Issuer,
    HostService,
    GuestService,
}

impl Thing {
    const ALL: [Self; 17] = [
        Self::Machine,
        Self::Disk,
        Self::Point,
        Self::Network,
        Self::Port,
        Self::Gateway,
        Self::Host,
        Self::Zone,
        Self::Certificate,
        Self::Store,
        Self::Key,
        Self::RegistryCredential,
        Self::Node,
        Self::Range,
        Self::Issuer,
        Self::HostService,
        Self::GuestService,
    ];

    fn word(self) -> &'static str {
        match self {
            Self::Machine => "machine",
            Self::Disk => "disk",
            Self::Point => "point",
            Self::Network => "network",
            Self::Port => "port",
            Self::Gateway => "gateway",
            Self::Host => "host",
            Self::Zone => "zone",
            Self::Certificate => "certificate",
            Self::Store => "store",
            Self::Key => "key",
            Self::RegistryCredential => "registry-credential",
            Self::Node => "node",
            Self::Range => "range",
            Self::Issuer => "issuer",
            Self::HostService => "host-service",
            Self::GuestService => "guest-service",
        }
    }

    fn named(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|thing| thing.word() == word)
    }
}

struct Known {
    id: String,
    name: Option<String>,
    labels: Vec<(String, String)>,
    tags: Vec<String>,
    beside: String,
}

impl Known {
    fn fits(&self, typed: &str) -> bool {
        self.id.starts_with(typed)
            || self
                .name
                .as_deref()
                .is_some_and(|name| name.contains(typed))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DeviceKind {
    Block,
    Net,
}

struct Device {
    name: String,
    kind: DeviceKind,
}

fn lossy(typed: &OsStr) -> String {
    typed.to_string_lossy().into_owned()
}

async fn connect() -> Option<virtax::Client> {
    let api = crate::api::api().ok()?;
    let proof = crate::api::proof(&api).ok()?;
    virtax::Client::connect(&api, proof).await.ok()
}

fn ask<T>(question: impl AsyncFnOnce(&virtax::Client) -> Result<T, Failure>) -> Option<T> {
    let deadline = *STARTED.get_or_init(Instant::now) + PATIENCE;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    let answer = runtime.block_on(async {
        tokio::time::timeout_at(deadline.into(), async {
            let client = connect().await?;
            question(&client).await.ok()
        })
        .await
        .ok()
        .flatten()
    });
    runtime.shutdown_background();
    answer
}

fn known(thing: Thing) -> Vec<Known> {
    ask(async |client: &virtax::Client| list(thing, client).await).unwrap_or_default()
}

fn described_by(
    id: String,
    name: String,
    labels: HashMap<String, String>,
    tags: Vec<String>,
    beside: Vec<String>,
) -> Known {
    Known {
        id,
        name: Some(name).filter(|name| !name.is_empty()),
        labels: labels.into_iter().collect(),
        tags,
        beside: beside
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(", "),
    }
}

fn named(name: String, beside: Vec<String>) -> Known {
    described_by(name, String::new(), HashMap::new(), Vec::new(), beside)
}

fn word(enumerated: &str, prefix: &str) -> String {
    enumerated
        .strip_prefix(prefix)
        .unwrap_or(enumerated)
        .to_lowercase()
        .replace('_', "-")
}

fn labelled(labels: std::collections::BTreeMap<String, String>) -> HashMap<String, String> {
    labels.into_iter().collect()
}

async fn list(thing: Thing, client: &virtax::Client) -> Result<Vec<Known>, Failure> {
    use virtax_control_api as api;
    let control = &mut client.services().clone();
    Ok(match thing {
        Thing::Machine => client
            .machines()
            .list()
            .await?
            .into_iter()
            .map(|machine| {
                let beside = vec![
                    machine.name.clone(),
                    machine.shape.kind.to_string(),
                    machine.phase.to_string(),
                ];
                described_by(
                    machine.id.into(),
                    machine.name,
                    labelled(machine.labels),
                    machine.tags,
                    beside,
                )
            })
            .collect(),
        Thing::Disk => client
            .disks()
            .list()
            .await?
            .into_iter()
            .map(|disk| {
                let beside = vec![disk.name.clone(), crate::shown::bytes(disk.size.get())];
                described_by(
                    disk.id.into(),
                    disk.name,
                    labelled(disk.labels),
                    disk.tags,
                    beside,
                )
            })
            .collect(),
        Thing::Point => client
            .points()
            .list()
            .await?
            .into_iter()
            .map(|point| {
                let beside = vec![point.name.clone(), point.of.into()];
                described_by(
                    point.id.into(),
                    point.name,
                    labelled(point.labels),
                    point.tags,
                    beside,
                )
            })
            .collect(),
        Thing::Network => client
            .networks()
            .list()
            .await?
            .into_iter()
            .map(|network| {
                let beside = vec![network.name.clone()];
                described_by(
                    network.id.into(),
                    network.name,
                    labelled(network.labels),
                    network.tags,
                    beside,
                )
            })
            .collect(),
        Thing::Port => client
            .ports()
            .list()
            .await?
            .into_iter()
            .map(|port| {
                let at = format!("{}:{}/{}", port.address, port.port, port.protocol);
                let beside = vec![at, port.name.clone()];
                described_by(
                    port.id.into(),
                    port.name,
                    labelled(port.labels),
                    port.tags,
                    beside,
                )
            })
            .collect(),
        Thing::Gateway => control
            .gateway
            .list(api::gateway::ListRequest::default())
            .await?
            .into_inner()
            .gateways
            .into_iter()
            .map(|gateway| {
                let at = format!("{}:{}", gateway.address, gateway.port);
                let beside = vec![at, gateway.name.clone()];
                described_by(
                    gateway.id,
                    gateway.name,
                    gateway.labels,
                    gateway.tags,
                    beside,
                )
            })
            .collect(),
        Thing::Host => client
            .hosts()
            .list()
            .await?
            .into_iter()
            .map(|host| {
                let beside = vec![host.hostname];
                described_by(
                    host.id.into(),
                    host.name,
                    labelled(host.labels),
                    host.tags,
                    beside,
                )
            })
            .collect(),
        Thing::Zone => client
            .zones()
            .list()
            .await?
            .into_iter()
            .map(|zone| {
                let beside = vec![zone.domain];
                described_by(
                    zone.id.into(),
                    zone.name,
                    labelled(zone.labels),
                    zone.tags,
                    beside,
                )
            })
            .collect(),
        Thing::Certificate => client
            .certificates()
            .list()
            .await?
            .into_iter()
            .map(|certificate| {
                let mut beside = vec![certificate.name.clone()];
                beside.extend(certificate.hostnames);
                described_by(
                    certificate.id.into(),
                    certificate.name,
                    labelled(certificate.labels),
                    certificate.tags,
                    beside,
                )
            })
            .collect(),
        Thing::Store => client
            .secrets()
            .list_stores()
            .await?
            .into_iter()
            .map(|store| {
                let beside = vec![store.name.clone()];
                described_by(
                    store.id.into(),
                    store.name,
                    labelled(store.labels),
                    store.tags,
                    beside,
                )
            })
            .collect(),
        Thing::Key => control
            .access
            .list_keys(api::access::ListKeysRequest::default())
            .await?
            .into_inner()
            .keys
            .into_iter()
            .map(|key| {
                let beside = vec![key.name.clone()];
                described_by(key.id, key.name, key.labels, key.tags, beside)
            })
            .collect(),
        Thing::RegistryCredential => client
            .registry_credentials()
            .list()
            .await?
            .into_iter()
            .map(|one| {
                let beside = vec![one.name.clone(), one.registry, one.username];
                described_by(
                    one.id.into(),
                    one.name,
                    labelled(one.labels),
                    one.tags,
                    beside,
                )
            })
            .collect(),
        Thing::Node => {
            use virtax_cluster_proto::learner::Kind;
            let nodes = control
                .cluster
                .nodes(api::cluster::NodesRequest::default())
                .await?
                .into_inner();
            let controls = nodes
                .controls
                .into_iter()
                .map(|control| named(control.name, vec!["control".to_owned()]));
            let members = nodes.members.into_iter().filter_map(|member| {
                let health = word(member.health().as_str_name(), "HEALTH_");
                let (name, kind) = match member.node?.kind? {
                    Kind::Ingress(ingress) => (ingress.name, "ingress"),
                    Kind::Worker(worker) => (worker.name, "worker"),
                };
                Some(named(name, vec![kind.to_owned(), health]))
            });
            let mut nodes: Vec<Known> = controls.chain(members).collect();
            nodes.sort_by(|one, other| one.id.cmp(&other.id));
            nodes
        }
        Thing::Range => client
            .ranges()
            .list()
            .await?
            .into_iter()
            .map(|range| named(range.name.into(), vec![range.used_for.to_string()]))
            .collect(),
        Thing::Issuer => client
            .issuers()
            .list()
            .await?
            .issuers
            .into_iter()
            .map(|issuer| match issuer {
                virtax::Issuer::Ca(ca) => named(ca.name.into(), vec!["ca".to_owned()]),
                virtax::Issuer::Acme(acme) => named(acme.name.into(), vec!["acme".to_owned()]),
            })
            .collect(),
        Thing::HostService => control
            .host_service
            .list(api::host_service::ListRequest::default())
            .await?
            .into_inner()
            .host_services
            .into_iter()
            .map(|service| named(service.name, Vec::new()))
            .collect(),
        Thing::GuestService => control
            .guest_service
            .list(api::guest_service::ListRequest::default())
            .await?
            .into_inner()
            .guest_services
            .into_iter()
            .map(|service| named(service.name, Vec::new()))
            .collect(),
    })
}

async fn secrets_of(store: &str, control: &mut Control) -> Result<Vec<String>, Failure> {
    let store = control
        .secret
        .get_store(virtax_control_api::secret::GetStoreRequest {
            store: store.to_owned(),
        })
        .await?
        .into_inner();
    Ok(store.secrets)
}

async fn devices_of(machine: &str, client: &virtax::Client) -> Result<Vec<Device>, Failure> {
    let machine = client.machines().get(machine).await?;
    Ok(machine
        .shape
        .devices
        .into_iter()
        .map(|device| match device {
            virtax::Device::Block(block) => Device {
                name: block.name,
                kind: DeviceKind::Block,
            },
            virtax::Device::Net(net) => Device {
                name: net.name,
                kind: DeviceKind::Net,
            },
        })
        .collect())
}

fn devices(machine: &str) -> Vec<Device> {
    ask(async |client: &virtax::Client| devices_of(machine, client).await).unwrap_or_default()
}

fn offered(thing: Thing, typed: &str, before: &str, after: &str) -> Vec<CompletionCandidate> {
    known(thing)
        .into_iter()
        .filter(|known| known.fits(typed))
        .map(|known| {
            CompletionCandidate::new(format!("{before}{}{after}", inert(&known.id, Kept::Cell)))
                .help(Some(inert(&known.beside, Kept::Cell).into_owned().into()))
        })
        .collect()
}

/// The words that fit what is typed, each after `before`. One that holds a control character is never offered: a shell
/// would take a newline in it for the end of the line, the separator between answers for two answers.
fn plain(words: BTreeSet<String>, typed: &str, before: &str) -> Vec<CompletionCandidate> {
    words
        .into_iter()
        .filter(|word| word.starts_with(typed))
        .map(|word| format!("{before}{word}"))
        .filter(|word| !word.chars().any(char::is_control))
        .map(CompletionCandidate::new)
        .collect()
}

fn names(thing: Thing, typed: &str) -> Vec<CompletionCandidate> {
    let names = known(thing)
        .into_iter()
        .filter_map(|known| known.name)
        .collect();
    plain(names, typed, "")
}

fn tags(thing: Thing, typed: &str) -> Vec<CompletionCandidate> {
    let tags = known(thing)
        .into_iter()
        .flat_map(|known| known.tags)
        .collect();
    plain(tags, typed, "")
}

fn labels(thing: Thing, typed: &str) -> Vec<CompletionCandidate> {
    let labels = known(thing).into_iter().flat_map(|known| known.labels);
    match typed.split_once('=') {
        Some((key, value)) => {
            let values = labels
                .filter(|(given, _)| given == key)
                .map(|(_, value)| value)
                .collect();
            plain(values, value, &format!("{key}="))
        }
        None => {
            let keys = labels.map(|(key, _)| format!("{key}=")).collect();
            plain(keys, typed, "")
        }
    }
}

pub fn thing(thing: Thing) -> ArgValueCompleter {
    ArgValueCompleter::new(move |typed: &OsStr| offered(thing, &lossy(typed), "", ""))
}

pub fn secret_word() -> ArgValueCompleter {
    ArgValueCompleter::new(|typed: &OsStr| {
        let typed = lossy(typed);
        match typed.split_once('/') {
            None => offered(Thing::Store, &typed, "", "/"),
            Some((store, name)) => {
                let secrets = ask(async |client: &virtax::Client| {
                    secrets_of(store, &mut client.services().clone()).await
                })
                .unwrap_or_default()
                .into_iter()
                .collect();
                plain(secrets, name, &format!("{store}/"))
            }
        }
    })
}

pub fn port_target() -> ArgValueCompleter {
    ArgValueCompleter::new(|typed: &OsStr| {
        let typed = lossy(typed);
        match typed.split_once(':') {
            None => offered(Thing::Machine, &typed, "", ":"),
            Some((machine, net)) if !net.contains(':') => {
                let nets = devices(machine)
                    .into_iter()
                    .filter(|device| device.kind == DeviceKind::Net)
                    .map(|device| format!("{}:", device.name))
                    .collect();
                plain(nets, net, &format!("{machine}:"))
            }
            Some(_) => Vec::new(),
        }
    })
}

pub fn host_target() -> ArgValueCompleter {
    ArgValueCompleter::new(|typed: &OsStr| {
        let typed = lossy(typed);
        if typed.contains(':') {
            return Vec::new();
        }
        offered(Thing::Machine, &typed, "", ":")
    })
}

fn after_equals(thing: Thing, typed: &str) -> Vec<CompletionCandidate> {
    match typed.split_once('=') {
        Some((name, rest)) if !rest.contains(':') => offered(thing, rest, &format!("{name}="), ""),
        _ => Vec::new(),
    }
}

pub fn block_device() -> ArgValueCompleter {
    ArgValueCompleter::new(|typed: &OsStr| after_equals(Thing::Disk, &lossy(typed)))
}

pub fn net_device() -> ArgValueCompleter {
    ArgValueCompleter::new(|typed: &OsStr| after_equals(Thing::Network, &lossy(typed)))
}

pub fn device_name() -> ArgValueCompleter {
    ArgValueCompleter::new(|typed: &OsStr| {
        let Some(machine) = Line::read().first_argument() else {
            return Vec::new();
        };
        let names = devices(&machine)
            .into_iter()
            .map(|device| device.name)
            .collect();
        plain(names, &lossy(typed), "")
    })
}
