use std::net::{IpAddr, SocketAddr};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ends {
    pub caller: SocketAddr,
    pub local: SocketAddr,
}

const SIGNATURE: [u8; 12] = *b"\r\n\r\n\0\r\nQUIT\n";
const PROXY_COMMAND: u8 = 0x21;
const TCP_OVER_IPV4: u8 = 0x11;
const TCP_OVER_IPV6: u8 = 0x21;

pub fn proxy_header(ends: Ends) -> Vec<u8> {
    let caller = ends.caller.ip().to_canonical();
    let local = ends.local.ip().to_canonical();
    let mut header = Vec::with_capacity(SIGNATURE.len() + 4 + 36);
    header.extend_from_slice(&SIGNATURE);
    header.push(PROXY_COMMAND);
    match (caller, local) {
        (IpAddr::V4(caller), IpAddr::V4(local)) => {
            header.push(TCP_OVER_IPV4);
            header.extend_from_slice(&12u16.to_be_bytes());
            header.extend_from_slice(&caller.octets());
            header.extend_from_slice(&local.octets());
        }
        (caller, local) => {
            header.push(TCP_OVER_IPV6);
            header.extend_from_slice(&36u16.to_be_bytes());
            header.extend_from_slice(&v6(caller).octets());
            header.extend_from_slice(&v6(local).octets());
        }
    }
    header.extend_from_slice(&ends.caller.port().to_be_bytes());
    header.extend_from_slice(&ends.local.port().to_be_bytes());
    header
}

fn v6(address: IpAddr) -> std::net::Ipv6Addr {
    match address {
        IpAddr::V4(address) => address.to_ipv6_mapped(),
        IpAddr::V6(address) => address,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ipv4_caller_gets_the_short_header() {
        let header = proxy_header(Ends {
            caller: "203.0.113.9:50000".parse().unwrap(),
            local: "198.51.100.1:443".parse().unwrap(),
        });
        let mut expected = SIGNATURE.to_vec();
        expected.extend_from_slice(&[0x21, 0x11, 0, 12]);
        expected.extend_from_slice(&[203, 0, 113, 9, 198, 51, 100, 1]);
        expected.extend_from_slice(&[0xc3, 0x50, 0x01, 0xbb]);
        assert_eq!(header, expected);
    }

    #[test]
    fn mixed_families_are_written_as_ipv6() {
        let header = proxy_header(Ends {
            caller: "[2001:db8::1]:1".parse().unwrap(),
            local: "198.51.100.1:443".parse().unwrap(),
        });
        assert_eq!(&header[12..16], &[0x21, 0x21, 0, 36]);
        assert_eq!(header.len(), 16 + 36);
        assert_eq!(
            &header[32..48],
            &"::ffff:198.51.100.1"
                .parse::<std::net::Ipv6Addr>()
                .unwrap()
                .octets()
        );
    }
}
