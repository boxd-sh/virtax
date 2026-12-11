//! Declaring a kind's indexes in a line each: [`index!`](crate::index) and
//! [`indexes!`](crate::indexes).

/// Calls `values` on `row`: the one place a declaration's closure is called,
/// so that its argument is the kind's row and what it gives may borrow it.
pub fn values<'row, R, V, I>(row: &'row R, values: impl FnOnce(&'row R) -> I) -> I
where
    I: IntoIterator<Item = V> + 'row,
{
    values(row)
}

/// The first refusal of a kind's indexes taken in at once, if any: kept
/// apart so that a kind with no unique index, whose refusal cannot be,
/// still reads the same.
pub fn refused_first<Key, Refused>(
    first: Option<(usize, Key, Refused)>,
) -> Result<(), (Key, Refused)> {
    match first {
        Some((_, key, refused)) => Err((key, refused)),
        None => Ok(()),
    }
}

/// Declares one index of a kind: its name, the kind, the type of its values,
/// and a closure from a row to the values it is found under (an `Option` for
/// none or one, an iterator for several). `unique` before the name makes it
/// a unique index.
///
/// ```ignore
/// index!(ByWorker on Machines: String = |m| Some(m.on.clone()));
/// index!(unique ByHostname on Hosts: String = |h| Some(h.hostname.clone()));
/// ```
#[macro_export]
macro_rules! index {
    ($(#[$meta:meta])* $vis:vis unique $name:ident on $kind:ty : $value:ty = $values:expr) => {
        $crate::index!(@made $(#[$meta])* $vis $name, $kind, $value, $values, true);
    };
    ($(#[$meta:meta])* $vis:vis $name:ident on $kind:ty : $value:ty = $values:expr) => {
        $crate::index!(@made $(#[$meta])* $vis $name, $kind, $value, $values, false);
    };
    (@made $(#[$meta:meta])* $vis:vis $name:ident, $kind:ty, $value:ty, $values:expr, $unique:expr) => {
        $(#[$meta])*
        $vis struct $name;

        impl $crate::state::Index<$kind> for $name {
            const NAME: &'static str = stringify!($name);
            const UNIQUE: bool = $unique;
            type Value = $value;

            fn values(
                row: &<$kind as $crate::state::Field>::Row,
            ) -> impl ::core::iter::IntoIterator<Item = $value> {
                $crate::state::declare::values::<<$kind as $crate::state::Field>::Row, $value, _>(
                    row, $values,
                )
            }
        }
    };
}

/// Declares the indexes a kind keeps, by the indexes [`index!`] declared:
/// the unique ones after `; unique`. A kind with a unique index can have a
/// put refused ([`Clash`](crate::state::Clash)); one without cannot
/// (`Infallible`).
///
/// ```ignore
/// indexes!(MachineIndexes for Machines { ByWorker, ByLabel });
/// indexes!(HostIndexes for Hosts { ByZone; unique ByHostname });
/// ```
#[macro_export]
macro_rules! indexes {
    ($(#[$meta:meta])* $vis:vis $name:ident for $kind:ty { $($index:ident),+ $(,)? }) => {
        $crate::indexes!(@made $(#[$meta])* $vis $name, $kind, [$($index),+], [], ::core::convert::Infallible);
    };
    ($(#[$meta:meta])* $vis:vis $name:ident for $kind:ty { $($index:ident),* ; unique $($unique:ident),+ $(,)? }) => {
        $crate::indexes!(@made $(#[$meta])* $vis $name, $kind, [$($index),*], [$($unique),+], $crate::state::Clash<<$kind as $crate::state::Field>::Key>);
    };
    (@made $(#[$meta:meta])* $vis:vis $name:ident, $kind:ty, [$($index:ident),*], [$($unique:ident),*], $clash:ty) => {
        $(#[$meta])*
        #[allow(non_snake_case, reason = "each field is named by its index")]
        #[derive(Debug, Clone, Default, PartialEq)]
        $vis struct $name {
            $($index: $crate::state::Entries<$kind, $index>,)*
            $($unique: $crate::state::Entries<$kind, $unique>,)*
        }

        $(
            const _: () = assert!(
                !<$index as $crate::state::Index<$kind>>::UNIQUE,
                concat!(stringify!($index), " is declared unique: list it after `; unique`"),
            );
        )*
        $(
            const _: () = assert!(
                <$unique as $crate::state::Index<$kind>>::UNIQUE,
                concat!(stringify!($unique), " is listed as unique but not declared `unique`"),
            );
        )*

        impl $crate::state::Indexes<$kind> for $name {
            type Clash = $clash;

            fn clash(
                &self,
                key: &<$kind as $crate::state::Field>::Key,
                row: &<$kind as $crate::state::Field>::Row,
            ) -> ::core::result::Result<(), $clash> {
                let _ = (key, row);
                $(self.$unique.clash(key, row)?;)*
                ::core::result::Result::Ok(())
            }

            fn of<'r, R: ::core::iter::Iterator<Item = (&'r <$kind as $crate::state::Field>::Key, &'r <$kind as $crate::state::Field>::Row)>>(
                rows: impl Fn() -> R,
            ) -> ::core::result::Result<Self, (<$kind as $crate::state::Field>::Key, $clash)>
            where
                <$kind as $crate::state::Field>::Key: 'r,
                <$kind as $crate::state::Field>::Row: 'r,
            {
                #[allow(unused_mut, reason = "a kind without a unique index never sets it")]
                let mut first: ::core::option::Option<(usize, <$kind as $crate::state::Field>::Key, $clash)> = None;
                $(
                    if let ::core::option::Option::Some((at, key, clash)) =
                        $crate::state::Entries::<$kind, $unique>::first_clash(rows())
                        && first.as_ref().is_none_or(|(before, _, _)| at < *before)
                    {
                        first = ::core::option::Option::Some((at, key, clash));
                    }
                )*
                $crate::state::declare::refused_first(first)?;
                ::core::result::Result::Ok(Self {
                    $($index: $crate::state::Entries::<$kind, $index>::of(rows()),)*
                    $($unique: $crate::state::Entries::<$kind, $unique>::of(rows()),)*
                })
            }

            fn write(
                &mut self,
                key: &<$kind as $crate::state::Field>::Key,
                before: ::core::option::Option<&<$kind as $crate::state::Field>::Row>,
                after: ::core::option::Option<&<$kind as $crate::state::Field>::Row>,
            ) {
                #[allow(non_snake_case, reason = "each field is named by its index")]
                struct Worked {
                    $($index: (
                        $crate::state::Values<<$index as $crate::state::Index<$kind>>::Value>,
                        $crate::state::Values<<$index as $crate::state::Index<$kind>>::Value>,
                    ),)*
                    $($unique: (
                        $crate::state::Values<<$unique as $crate::state::Index<$kind>>::Value>,
                        $crate::state::Values<<$unique as $crate::state::Index<$kind>>::Value>,
                    ),)*
                }
                let worked = Worked {
                    $($index: (
                        $crate::state::Entries::<$kind, $index>::values(before),
                        $crate::state::Entries::<$kind, $index>::values(after),
                    ),)*
                    $($unique: (
                        $crate::state::Entries::<$kind, $unique>::values(before),
                        $crate::state::Entries::<$kind, $unique>::values(after),
                    ),)*
                };
                $(self.$index.write(key, worked.$index.0, worked.$index.1);)*
                $(self.$unique.write(key, worked.$unique.0, worked.$unique.1);)*
            }
        }

        $(
            impl $crate::state::Has<$kind, $index> for $name {
                fn entries(&self) -> &$crate::state::Entries<$kind, $index> {
                    &self.$index
                }
            }
        )*
        $(
            impl $crate::state::Has<$kind, $unique> for $name {
                fn entries(&self) -> &$crate::state::Entries<$kind, $unique> {
                    &self.$unique
                }
            }
        )*
    };
}
