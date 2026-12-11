use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, SystemTime};

use virtax_machine::proto as model;

use crate::error::{Error, Given, Invalid, Transport};

/// How a number a caller gave goes on the wire.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Carried {
    /// A length of time, in whole seconds.
    Seconds(Duration),
    /// A length of time, in whole milliseconds.
    Millis(Duration),
    /// A number worked out from what the caller gave, such as a total.
    Total(u128),
}

/// The one way a number reaches a request when its type does not already bound it: as it was given, or refused
/// before anything is sent.
pub(crate) fn as_given<T: TryFrom<u128>>(field: &str, carried: Carried) -> Result<T, Error> {
    let refused = || {
        Error::Invalid(Invalid::NotAsGiven {
            field: field.to_owned(),
            given: match carried {
                Carried::Seconds(span) | Carried::Millis(span) => Given::Span(span),
                Carried::Total(total) => Given::Total(total),
            },
        })
    };
    let count = match carried {
        Carried::Seconds(span) if span.subsec_nanos() == 0 => u128::from(span.as_secs()),
        Carried::Millis(span) if span.subsec_nanos() % 1_000_000 == 0 => span.as_millis(),
        Carried::Seconds(_) | Carried::Millis(_) => return Err(refused()),
        Carried::Total(total) => total,
    };
    T::try_from(count).map_err(|_| refused())
}

/// A port the cluster answered: whole, or the call fails, since an answer past 65535 holds no port.
pub(crate) fn port(field: &'static str, value: u32) -> Result<u16, Error> {
    u16::try_from(value).map_err(|_| {
        Error::Transport(Transport::Broken {
            source: Box::new(NotAPort { field, value }),
        })
    })
}

#[derive(Debug)]
struct NotAPort {
    field: &'static str,
    value: u32,
}

impl std::fmt::Display for NotAPort {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the answer holds {} as {}, which is no port",
            self.value, self.field
        )
    }
}

impl std::error::Error for NotAPort {}

/// A time the cluster answered, before 1970 as after it: whole seconds from the epoch, then the nanoseconds within
/// that second, which a timestamp keeps from 0 to 999 999 999.
pub(crate) fn time(at: Option<&prost_types::Timestamp>) -> Option<SystemTime> {
    let at = at?;
    let nanos = u32::try_from(at.nanos)
        .ok()
        .filter(|nanos| *nanos < 1_000_000_000)?;
    let second = match u64::try_from(at.seconds) {
        Ok(after) => SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(after))?,
        Err(_) => {
            SystemTime::UNIX_EPOCH.checked_sub(Duration::from_secs(at.seconds.unsigned_abs()))?
        }
    };
    second.checked_add(Duration::from_nanos(u64::from(nanos)))
}

pub(crate) fn labels(labels: HashMap<String, String>) -> BTreeMap<String, String> {
    labels.into_iter().collect()
}

pub(crate) fn some(text: String) -> Option<String> {
    (!text.is_empty()).then_some(text)
}

/// What a caller puts on a thing to find it again, as a request gives it: each part that is given replaces what the
/// thing had, whole.
#[derive(Clone, Debug, Default)]
pub(crate) struct Describing {
    pub(crate) name: Option<String>,
    pub(crate) labels: Option<BTreeMap<String, String>>,
    pub(crate) tags: Option<Vec<String>>,
}

impl Describing {
    pub(crate) fn name(&mut self, name: impl Into<String>) {
        self.name = Some(name.into());
    }

    pub(crate) fn label(&mut self, key: impl Into<String>, value: impl Into<String>) {
        self.labels
            .get_or_insert_default()
            .insert(key.into(), value.into());
    }

    pub(crate) fn labels<K: Into<String>, V: Into<String>>(
        &mut self,
        labels: impl IntoIterator<Item = (K, V)>,
    ) {
        let all = self.labels.get_or_insert_default();
        all.clear();
        all.extend(
            labels
                .into_iter()
                .map(|(key, value)| (key.into(), value.into())),
        );
    }

    pub(crate) fn tag(&mut self, tag: impl Into<String>) {
        self.tags.get_or_insert_default().push(tag.into());
    }

    pub(crate) fn tags<T: Into<String>>(&mut self, tags: impl IntoIterator<Item = T>) {
        let all = self.tags.get_or_insert_default();
        all.clear();
        all.extend(tags.into_iter().map(Into::into));
    }

    pub(crate) fn wire(self) -> Option<model::Described> {
        if self.name.is_none() && self.labels.is_none() && self.tags.is_none() {
            return None;
        }
        Some(model::Described {
            name: self.name,
            labels: self.labels.map(|labels| model::Labels {
                labels: labels.into_iter().collect(),
            }),
            tags: self.tags.map(|tags| model::Tags { tags }),
        })
    }
}

/// What narrows a list: a name, labels with their values, and tags, every one of which a thing must have.
#[derive(Clone, Debug, Default)]
pub(crate) struct Matching {
    name: Option<String>,
    labels: BTreeMap<String, String>,
    tags: Vec<String>,
}

impl Matching {
    pub(crate) fn name(&mut self, name: impl Into<String>) {
        self.name = Some(name.into());
    }

    pub(crate) fn label(&mut self, key: impl Into<String>, value: impl Into<String>) {
        self.labels.insert(key.into(), value.into());
    }

    pub(crate) fn tag(&mut self, tag: impl Into<String>) {
        self.tags.push(tag.into());
    }

    pub(crate) fn wire(self) -> Option<model::Matching> {
        Some(model::Matching {
            name: self.name,
            labels: self.labels.into_iter().collect(),
            tags: self.tags,
        })
    }
}

macro_rules! describing {
    () => {
        /// Gives it this name. Any number of things can have the same name: only the id tells them apart.
        #[must_use]
        pub fn name(mut self, name: impl Into<String>) -> Self {
            self.described.name(name);
            self
        }

        /// Gives it this label, with this value.
        #[must_use]
        pub fn label(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
            self.described.label(key, value);
            self
        }

        /// Gives it exactly these labels.
        #[must_use]
        pub fn labels<K: Into<String>, V: Into<String>>(
            mut self,
            labels: impl IntoIterator<Item = (K, V)>,
        ) -> Self {
            self.described.labels(labels);
            self
        }

        /// Gives it this tag.
        #[must_use]
        pub fn tag(mut self, tag: impl Into<String>) -> Self {
            self.described.tag(tag);
            self
        }

        /// Gives it exactly these tags.
        #[must_use]
        pub fn tags<T: Into<String>>(mut self, tags: impl IntoIterator<Item = T>) -> Self {
            self.described.tags(tags);
            self
        }
    };
}

macro_rules! matching {
    () => {
        /// Only the things with exactly this name.
        #[must_use]
        pub fn name(mut self, name: impl Into<String>) -> Self {
            self.matching.name(name);
            self
        }

        /// Only the things with this label and this value; several narrow further.
        #[must_use]
        pub fn label(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
            self.matching.label(key, value);
            self
        }

        /// Only the things with this tag; several narrow further.
        #[must_use]
        pub fn tag(mut self, tag: impl Into<String>) -> Self {
            self.matching.tag(tag);
            self
        }
    };
}

macro_rules! sends {
    ($builder:ty => $output:ty, |$this:ident| $body:expr) => {
        impl ::std::future::IntoFuture for $builder {
            type Output = Result<$output, $crate::Error>;
            type IntoFuture = ::std::pin::Pin<
                Box<dyn ::std::future::Future<Output = Self::Output> + Send + 'static>,
            >;

            fn into_future(self) -> Self::IntoFuture {
                let $this = self;
                Box::pin(async move { $body })
            }
        }
    };
}

pub(crate) use {describing, matching, sends};
