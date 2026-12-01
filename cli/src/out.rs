use std::io::{self, IsTerminal, Write};

use serde_json::Value;

use crate::failure::Failure;

const BOLD: &str = "\x1b[1m";
const RESET: &str = "\x1b[0m";
const ACCENT: &str = "\x1b[35m";
const RED: &str = "\x1b[31m";
const GREEN: &str = "\x1b[32m";
const BLUE: &str = "\x1b[34m";
const YELLOW: &str = "\x1b[33m";
const BAR: &str = "│";
const CUT: char = '…';

#[derive(Clone, Debug, Default)]
pub enum Shown {
    #[default]
    None,
    One(String),
    Many(Vec<String>),
}

impl From<String> for Shown {
    fn from(value: String) -> Self {
        Self::One(value)
    }
}

impl From<&str> for Shown {
    fn from(value: &str) -> Self {
        Self::One(value.to_owned())
    }
}

impl From<Option<String>> for Shown {
    fn from(value: Option<String>) -> Self {
        value.map_or(Self::None, Self::One)
    }
}

impl From<Vec<String>> for Shown {
    fn from(value: Vec<String>) -> Self {
        Self::Many(value)
    }
}

impl Shown {
    fn absent(&self) -> bool {
        match self {
            Self::None => true,
            Self::One(_) => false,
            Self::Many(entries) => entries.is_empty(),
        }
    }

    fn cell(&self) -> String {
        match self {
            Self::None => String::new(),
            Self::One(value) => value.clone(),
            Self::Many(entries) => entries.join(", "),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Table {
    pub headings: Vec<&'static str>,
    pub rows: Vec<Vec<Shown>>,
    pub empty: &'static str,
}

#[derive(Clone, Debug)]
pub struct Item {
    pub fields: Vec<(&'static str, Shown)>,
}

#[derive(Clone, Debug)]
pub enum View {
    Nothing,
    Text(String),
    Item(Item),
    Table(Table),
    Column(Vec<View>),
    Row(Vec<String>),
}

#[derive(Clone, Copy, Debug)]
pub enum Status {
    Doing,
    Done,
    Warning,
}

#[derive(Clone, Copy, Debug)]
pub struct Stream {
    styled: bool,
    width: Option<usize>,
}

impl Stream {
    fn of(terminal: bool) -> Self {
        let colour = std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty());
        let styled = terminal && colour;
        let width = terminal.then(|| {
            terminal_size::terminal_size()
                .map(|(terminal_size::Width(columns), _)| usize::from(columns))
                .unwrap_or(80)
        });
        Self { styled, width }
    }

    pub fn plain() -> Self {
        Self {
            styled: false,
            width: None,
        }
    }

    pub fn styled(width: usize) -> Self {
        Self {
            styled: true,
            width: Some(width),
        }
    }

    fn style(&self, codes: &[&str], text: &str) -> String {
        if self.styled && !text.is_empty() {
            format!("{}{text}{RESET}", codes.concat())
        } else {
            text.to_owned()
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Out {
    pub json: bool,
    stdout: Stream,
    stderr: Stream,
}

impl Out {
    pub fn new(json: bool) -> Self {
        Self {
            json,
            stdout: Stream::of(io::stdout().is_terminal()),
            stderr: Stream::of(io::stderr().is_terminal()),
        }
    }

    pub fn stderr_is_terminal(&self) -> bool {
        self.stderr.width.is_some()
    }

    pub fn answer(&self, json: Value, view: View) {
        let text = if self.json {
            let mut text = serde_json::to_string_pretty(&json).unwrap_or_default();
            text.push('\n');
            text
        } else {
            render(&view, self.stdout)
        };
        write_out(text.as_bytes());
    }

    pub fn item(&self, json: Value, view: View) {
        let text = if self.json {
            let mut text = serde_json::to_string(&json).unwrap_or_default();
            text.push('\n');
            text
        } else {
            render(&view, self.stdout)
        };
        write_out(text.as_bytes());
    }

    pub fn bytes(&self, bytes: &[u8]) {
        write_out(bytes);
    }

    pub fn status(&self, status: Status, message: &str) {
        let lead = match status {
            Status::Doing => self.stderr.style(&[BLUE], BAR) + " ",
            Status::Done => self.stderr.style(&[GREEN], BAR) + " ",
            Status::Warning => self.stderr.style(&[YELLOW, BOLD], "warning:") + " ",
        };
        let mut stderr = io::stderr().lock();
        let _ = writeln!(stderr, "{lead}{message}");
    }

    pub fn problem(&self, failure: &Failure) {
        let text = if self.json {
            serde_json::to_string(&failure.json()).unwrap_or_default() + "\n"
        } else {
            problem(failure, self.stderr)
        };
        let _ = io::stderr().lock().write_all(text.as_bytes());
    }
}

fn write_out(bytes: &[u8]) {
    let mut stdout = io::stdout().lock();
    let _ = stdout.write_all(bytes);
    let _ = stdout.flush();
}

pub fn problem(failure: &Failure, stream: Stream) -> String {
    let mut text = format!(
        "{} {}\n",
        stream.style(&[RED, BOLD], "error:"),
        failure.reason
    );
    for (name, value) in &failure.details {
        let value = match value {
            Value::String(value) => value.clone(),
            other => other.to_string(),
        };
        text.push_str(&format!("  {name}: {value}\n"));
    }
    text
}

pub fn render(view: &View, stream: Stream) -> String {
    match view {
        View::Nothing => String::new(),
        View::Text(text) => format!("{text}\n"),
        View::Row(cells) => format!("{}\n", cells.join("  ")),
        View::Column(children) => children.iter().map(|child| render(child, stream)).collect(),
        View::Item(item) => render_item(item, stream),
        View::Table(table) => render_table(table, stream),
    }
}

fn render_item(item: &Item, stream: Stream) -> String {
    let present: Vec<&(&str, Shown)> = item
        .fields
        .iter()
        .filter(|(_, value)| !value.absent())
        .collect();
    let widest = present
        .iter()
        .map(|(name, _)| name.chars().count())
        .max()
        .unwrap_or(0);
    let mut text = String::new();
    for (place, (name, value)) in present.iter().enumerate() {
        let pad = " ".repeat(widest - name.chars().count());
        let label = stream.style(&[BOLD], name);
        let entries = match value {
            Shown::Many(entries) => entries.clone(),
            other => vec![other.cell()],
        };
        let indent = " ".repeat(widest + 2);
        for (line, entry) in entries.iter().enumerate() {
            let entry = if place == 0 {
                stream.style(&[ACCENT], entry)
            } else {
                entry.clone()
            };
            if line == 0 {
                text.push_str(&format!("{pad}{label}: {entry}\n"));
            } else {
                text.push_str(&format!("{indent}{entry}\n"));
            }
        }
    }
    text.push('\n');
    text
}

fn render_table(table: &Table, stream: Stream) -> String {
    if table.rows.is_empty() {
        return format!("{}\n", table.empty);
    }
    let mut cells: Vec<Vec<String>> = table
        .rows
        .iter()
        .map(|row| row.iter().map(Shown::cell).collect())
        .collect();
    let headings: Vec<String> = table
        .headings
        .iter()
        .map(|heading| heading.to_uppercase())
        .collect();
    let floor: Vec<usize> = headings
        .iter()
        .map(|heading| heading.chars().count())
        .collect();
    let mut widths: Vec<usize> = floor.clone();
    for row in &cells {
        for (column, cell) in row.iter().enumerate() {
            if let Some(width) = widths.get_mut(column) {
                *width = (*width).max(cell.chars().count());
            }
        }
    }
    if let Some(limit) = stream.width {
        fit(&mut widths, &floor, limit);
        for row in &mut cells {
            for (column, cell) in row.iter_mut().enumerate().skip(1) {
                if let Some(&width) = widths.get(column) {
                    *cell = cut(cell, width);
                }
            }
        }
    }
    let last = widths.len().saturating_sub(1);
    let line = |values: Vec<String>, styles: &dyn Fn(usize, &str) -> String| -> String {
        let mut text = String::new();
        for (column, value) in values.iter().enumerate() {
            let width = widths.get(column).copied().unwrap_or(0);
            text.push_str(&styles(column, value));
            if column < last {
                text.push_str(&" ".repeat(width.saturating_sub(value.chars().count()) + 2));
            }
        }
        text.push('\n');
        text
    };
    let mut text = line(headings, &|_, value| stream.style(&[BOLD], value));
    for row in cells {
        text.push_str(&line(row, &|column, value| {
            if column == 0 {
                stream.style(&[ACCENT], value)
            } else {
                value.to_owned()
            }
        }));
    }
    text
}

fn fit(widths: &mut [usize], floor: &[usize], limit: usize) {
    let total =
        |widths: &[usize]| widths.iter().sum::<usize>() + 2 * widths.len().saturating_sub(1);
    while total(widths) > limit {
        let widest = widths
            .iter()
            .enumerate()
            .skip(1)
            .filter(|(column, width)| **width > floor.get(*column).copied().unwrap_or(0))
            .map(|(_, width)| *width)
            .max();
        let Some(widest) = widest else { break };
        for width in widths.iter_mut().skip(1) {
            if *width == widest {
                *width -= 1;
            }
        }
    }
}

fn cut(cell: &str, width: usize) -> String {
    if cell.chars().count() <= width {
        return cell.to_owned();
    }
    let mut kept: String = cell.chars().take(width.saturating_sub(1)).collect();
    kept.push(CUT);
    kept
}
