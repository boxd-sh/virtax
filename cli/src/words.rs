use clap::Args;

#[derive(Args, Clone, Debug, Default)]
pub struct Describe {
    #[arg(
        long,
        help = "what to call it; any number of things may have the same name"
    )]
    pub name: Option<String>,
    #[arg(long, value_parser = pair, help = "a label, key=value; give it once for each label")]
    pub label: Vec<(String, String)>,
    #[arg(long, help = "a tag; give it once for each tag")]
    pub tag: Vec<String>,
}

#[derive(Args, Clone, Debug, Default)]
pub struct Redescribe {
    #[command(flatten)]
    pub describe: Describe,
    #[arg(long, help = "take every label away")]
    pub no_labels: bool,
    #[arg(long, help = "take every tag away")]
    pub no_tags: bool,
}

#[derive(Args, Clone, Debug, Default)]
pub struct Filter {
    #[arg(long, help = "only those with this very name")]
    pub name: Option<String>,
    #[arg(long, value_parser = pair, help = "only those with this label, key=value; give it once for each label, and each must match")]
    pub label: Vec<(String, String)>,
    #[arg(
        long,
        help = "only those with this tag; give it once for each tag, and each must match"
    )]
    pub tag: Vec<String>,
}

pub fn pair(word: &str) -> Result<(String, String), String> {
    word.split_once('=')
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .ok_or_else(|| format!("'{word}' is not key=value"))
}
