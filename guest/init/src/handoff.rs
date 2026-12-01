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
        };
        let bytes = handoff.encode_to_vec();
        assert_eq!(Handoff::decode(bytes.as_slice()).unwrap(), handoff);
    }

    #[test]
    fn no_handoff_is_a_fresh_start() {
        assert_eq!(Handoff::decode(&[][..]).unwrap(), Handoff::default());
    }
}
