use virtax_init_proto::init::{BeginRequest, Line, Mount};

#[derive(Clone, PartialEq, prost::Message)]
pub struct Handoff {
    #[prost(message, optional, tag = "1")]
    pub begun: Option<BeginRequest>,
    #[prost(bool, tag = "2")]
    pub dropped: bool,
    #[prost(message, optional, tag = "3")]
    pub command: Option<Command>,
    #[prost(message, repeated, tag = "4")]
    pub lines: Vec<Line>,
    #[prost(message, repeated, tag = "5")]
    pub mounted: Vec<Mount>,
    #[prost(bool, tag = "6")]
    pub stopping: bool,
    #[prost(uint32, tag = "7")]
    pub runs: u32,
    #[prost(message, repeated, tag = "8")]
    pub services: Vec<Service>,
    #[prost(int32, optional, tag = "9")]
    pub unanswered: Option<i32>,
    #[prost(message, repeated, tag = "10")]
    pub marks: Vec<Mark>,
    /// The number of the command's last end, counted since the machine was
    /// started; 0 when it has not ended, or from a library before ends were
    /// counted.
    #[prost(uint64, tag = "11")]
    pub ends: u64,
    /// How the last end went, as a wait status, when there was one.
    #[prost(int32, optional, tag = "12")]
    pub last_end: Option<i32>,
    /// Whether a worker asks how the command ends (initService.ended).
    #[prost(bool, tag = "13")]
    pub asked: bool,
    /// Whether `unanswered` is counted among the ends already: a library
    /// before ends were counted hands one over that is not.
    #[prost(bool, tag = "14")]
    pub unanswered_counted: bool,
    /// The highest end a worker has asked past, so heard.
    #[prost(uint64, tag = "15")]
    pub heard: u64,
    /// Whether the machine goes off after the last end.
    #[prost(bool, tag = "16")]
    pub last_end_goes_off: bool,
}

/// What init knows of a disk it mounted (disks::Mark), by its path.
#[derive(Clone, PartialEq, prost::Message)]
pub struct Mark {
    #[prost(string, tag = "1")]
    pub at: String,
    #[prost(uint64, tag = "2")]
    pub id: u64,
    #[prost(uint64, tag = "3")]
    pub disk: u64,
}

#[derive(Clone, PartialEq, prost::Message)]
pub struct Service {
    #[prost(string, tag = "1")]
    pub name: String,
    #[prost(string, tag = "2")]
    pub config: String,
    #[prost(int32, optional, tag = "3")]
    pub pid: Option<i32>,
    #[prost(int32, optional, tag = "4")]
    pub ended: Option<i32>,
}

#[derive(Clone, PartialEq, prost::Message)]
pub struct Command {
    #[prost(int32, tag = "1")]
    pub pid: i32,
    #[prost(int32, tag = "2")]
    pub pidfd: i32,
    #[prost(int32, tag = "3")]
    pub output: i32,
    #[prost(int32, tag = "4")]
    pub errors: i32,
    #[prost(int32, optional, tag = "5")]
    pub ended: Option<i32>,
}

#[cfg(test)]
mod tests {
    use prost::Message;
    use virtax_init_proto::init::{Run, Stream};

    use super::*;

    #[test]
    fn a_handoff_reads_back_as_it_was_written() {
        let handoff = Handoff {
            begun: Some(BeginRequest {
                run: Some(Run {
                    command: vec!["/bin/sh".into()],
                    args: vec!["-c".into(), "sleep 1".into()],
                    ..Run::default()
                }),
                machine: "m".into(),
                ..BeginRequest::default()
            }),
            dropped: true,
            command: Some(Command {
                pid: 42,
                pidfd: 7,
                output: 8,
                errors: 9,
                ended: Some(256),
            }),
            lines: vec![Line {
                at: None,
                stream: Stream::Errors.into(),
                line: "hello".into(),
            }],
            mounted: vec![Mount {
                block: "data".into(),
                at: "/data".into(),
            }],
            stopping: false,
            runs: 1,
            services: vec![Service {
                name: "agent".into(),
                config: "{}".into(),
                pid: Some(43),
                ended: None,
            }],
            unanswered: Some(127 << 8),
            marks: vec![Mark {
                at: "/data".into(),
                id: 40,
                disk: (254 << 8) | 16,
            }],
            ends: 3,
            last_end: Some(127 << 8),
            asked: true,
            unanswered_counted: true,
            heard: 2,
            last_end_goes_off: true,
        };
        let bytes = handoff.encode_to_vec();
        assert_eq!(Handoff::decode(bytes.as_slice()).unwrap(), handoff);
    }

    /// The handoff of a library from before ends were counted (fields 1 to
    /// 10 alone).
    #[derive(Clone, PartialEq, prost::Message)]
    struct Before {
        #[prost(bool, tag = "2")]
        dropped: bool,
        #[prost(uint32, tag = "7")]
        runs: u32,
        #[prost(int32, optional, tag = "9")]
        unanswered: Option<i32>,
    }

    /// An older library's handoff is read with no end counted, its
    /// unanswered end not counted yet, and no worker asking; a newer one's
    /// is read by an older library with what it knows and the rest left.
    #[test]
    fn a_handoff_reads_across_the_libraries_before_and_after_ends_were_counted() {
        let before = Before {
            dropped: true,
            runs: 2,
            unanswered: Some(3 << 8),
        };
        let read = Handoff::decode(before.encode_to_vec().as_slice()).unwrap();
        assert_eq!(
            (read.dropped, read.runs, read.unanswered),
            (true, 2, Some(3 << 8))
        );
        assert_eq!(
            (
                read.ends,
                read.last_end,
                read.asked,
                read.unanswered_counted,
                read.heard
            ),
            (0, None, false, false, 0)
        );
        assert!(!read.last_end_goes_off);
        let after = Handoff {
            dropped: true,
            runs: 2,
            unanswered: Some(3 << 8),
            ends: 2,
            last_end: Some(3 << 8),
            asked: true,
            unanswered_counted: true,
            heard: 1,
            last_end_goes_off: true,
            ..Handoff::default()
        };
        assert_eq!(
            Before::decode(after.encode_to_vec().as_slice()).unwrap(),
            before
        );
    }

    #[test]
    fn no_handoff_is_a_fresh_start() {
        assert_eq!(Handoff::decode(&[][..]).unwrap(), Handoff::default());
    }
}
