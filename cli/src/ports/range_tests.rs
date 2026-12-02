use super::*;
use crate::out::{Stream, render};

fn public() -> RangeSeen {
    RangeSeen {
        name: String::from("public"),
        used_for: String::from("ports"),
        blocks: vec![String::from("109.94.97.83/32")],
        given: vec![String::from("20000-29999"), String::from("61000-65535")],
        held: vec![Held {
            address: String::from("109.94.97.83"),
            by: String::from("ctl-0"),
        }],
    }
}

fn web() -> RangeSeen {
    RangeSeen {
        name: String::from("web"),
        used_for: String::from("hosts"),
        blocks: vec![String::from("109.94.97.83/32")],
        given: Vec::new(),
        held: Vec::new(),
    }
}

#[test]
fn a_range_shows_the_ports_it_gives_out() {
    assert_eq!(
        render(&range_item(&public()), Stream::plain()),
        "           Name: public\n            Use: ports\n         Blocks: 109.94.97.83/32\nPorts given out: 20000-29999\n                 61000-65535\n           Held: 109.94.97.83 by ctl-0\n\n"
    );
    assert!(!render(&range_item(&web()), Stream::plain()).contains("Ports given out"));
}

#[test]
fn the_list_of_ranges_has_a_column_for_the_ports_given_out() {
    assert_eq!(
        render(&range_table(&[public(), web()]), Stream::plain()),
        "NAME    USE    BLOCKS           PORTS                     HELD\npublic  ports  109.94.97.83/32  20000-29999, 61000-65535  1\nweb     hosts  109.94.97.83/32                            0\n"
    );
}
