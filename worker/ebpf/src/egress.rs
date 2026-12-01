use virtax_network_maps::{Address, Block, Egress, MOST_RULES, Rule, protocol, verdict};

pub struct Leaving {
    pub destination: Address,
    pub protocol: u8,
    pub port: Option<u16>,
}

pub fn allows(egress: Option<&Egress>, leaving: &Leaving) -> bool {
    let Some(egress) = egress else {
        return true;
    };
    match egress.verdict {
        verdict::EVERYTHING => true,
        verdict::RULES => first_match(egress, leaving),
        _ => false,
    }
}

fn first_match(egress: &Egress, leaving: &Leaving) -> bool {
    let count = usize::from(egress.count);
    let mut at = 0;
    while at < MOST_RULES && at < count {
        let rule = &egress.rules[at];
        if matches(rule, leaving) {
            return rule.allow != 0;
        }
        at += 1;
    }
    true
}

fn matches(rule: &Rule, leaving: &Leaving) -> bool {
    within(leaving.destination, &rule.block)
        && (rule.protocol == protocol::ANY || rule.protocol == leaving.protocol)
        && ports(rule, leaving.port)
}

fn within(address: Address, block: &Block) -> bool {
    let mask = u32::from_ne_bytes(block.mask);
    u32::from_ne_bytes(address) & mask == u32::from_ne_bytes(block.address) & mask
}

fn ports(rule: &Rule, port: Option<u16>) -> bool {
    if rule.first == 0 && rule.last == u16::MAX {
        return true;
    }
    port.is_some_and(|port| rule.first <= port && port <= rule.last)
}
