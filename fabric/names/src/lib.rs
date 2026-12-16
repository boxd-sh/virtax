//! The names a fabric gives what it carries: a routed network's number and
//! a route target, as written and as checked. Nothing here talks to a
//! fabric, so a configuration can name them without the speaker.

use std::fmt;
use std::str::FromStr;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Vni(u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("a routed network's number is a whole number from 1 to 16777215")]
pub struct NotAVni;

impl Vni {
    pub const MOST: u32 = 0x00FF_FFFF;

    /// # Errors
    ///
    /// When the number is 0 or wider than 24 bits.
    pub const fn new(number: u32) -> Result<Self, NotAVni> {
        if number == 0 || number > Self::MOST {
            return Err(NotAVni);
        }
        Ok(Self(number))
    }

    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// The number as the three bytes a route or a packet carries it in.
    #[must_use]
    pub const fn octets(self) -> [u8; 3] {
        let [_, high, middle, low] = self.0.to_be_bytes();
        [high, middle, low]
    }

    /// The routed network whose number three bytes carry, if any.
    #[must_use]
    pub fn from_octets([high, middle, low]: [u8; 3]) -> Option<Self> {
        Self::new(u32::from_be_bytes([0, high, middle, low])).ok()
    }
}

impl fmt::Display for Vni {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RouteTarget {
    TwoOctetAs { asn: u16, number: u32 },
    FourOctetAs { asn: u32, number: u16 },
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error(
    "a route target is two whole numbers with a colon between: a number up to 65535 and then one up to 4294967295, or a number up to 4294967295 and then one up to 65535: {0}"
)]
pub struct NotARouteTarget(String);

impl FromStr for RouteTarget {
    type Err = NotARouteTarget;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let wrong = || NotARouteTarget(text.to_owned());
        let (asn, number) = text.split_once(':').ok_or_else(wrong)?;
        let asn: u32 = asn.parse().map_err(|_| wrong())?;
        let number: u32 = number.parse().map_err(|_| wrong())?;
        match (u16::try_from(asn), u16::try_from(number)) {
            (Ok(asn), _) => Ok(Self::TwoOctetAs { asn, number }),
            (Err(_), Ok(number)) => Ok(Self::FourOctetAs { asn, number }),
            (Err(_), Err(_)) => Err(wrong()),
        }
    }
}

impl fmt::Display for RouteTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TwoOctetAs { asn, number } => write!(f, "{asn}:{number}"),
            Self::FourOctetAs { asn, number } => write!(f, "{asn}:{number}"),
        }
    }
}
