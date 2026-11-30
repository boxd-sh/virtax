use crate::abi;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("a name of the host module is 1 to 63 bytes without a zero byte: {0:?}")]
pub struct BadName(String);

macro_rules! name {
    ($($name:ident),*) => {$(
        #[derive(Debug, Clone, PartialEq, Eq, Hash)]
        pub struct $name(pub(crate) String);

        impl $name {
            pub fn as_str(&self) -> &str {
                &self.0
            }

            pub(crate) fn encode(&self) -> abi::Name {
                let mut encoded = [0; abi::NAME_SIZE];
                encoded[..self.0.len()].copy_from_slice(self.0.as_bytes());
                encoded
            }
        }

        impl TryFrom<String> for $name {
            type Error = BadName;

            fn try_from(name: String) -> Result<Self, BadName> {
                match name.len() {
                    1..abi::NAME_SIZE if !name.as_bytes().contains(&0) => Ok(Self(name)),
                    _ => Err(BadName(name)),
                }
            }
        }

        impl TryFrom<&str> for $name {
            type Error = BadName;

            fn try_from(name: &str) -> Result<Self, BadName> {
                Self::try_from(name.to_owned())
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.0)
            }
        }
    )*};
}

name!(MemoryLayerName, RegionName, MemoryName);

pub(crate) fn decoded(encoded: &abi::Name) -> String {
    let end = encoded
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(encoded.len());
    String::from_utf8_lossy(&encoded[..end]).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_short_and_have_no_zero_byte() {
        assert!(MemoryLayerName::try_from("base").is_ok());
        assert!(MemoryLayerName::try_from("").is_err());
        assert!(MemoryLayerName::try_from("a\0b").is_err());
        assert!(MemoryLayerName::try_from("x".repeat(64)).is_err());
        let name = RegionName::try_from("x".repeat(63)).unwrap();
        assert_eq!(RegionName(decoded(&name.encode())), name);
    }
}
