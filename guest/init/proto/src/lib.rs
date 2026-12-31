pub mod init {
    tonic::include_proto!("virtax.init");
}

pub mod files {
    tonic::include_proto!("virtax.files");
}

/// Init's windows of its connections from the vmm: what one stream may hold
/// unread, and how many streams there are at once, bound what the connection
/// holds, so that the connection's own window is never smaller than all its
/// streams' together. The vmm keeps smaller windows of its own on the same
/// rule. One stream whose input or
/// whose answers nobody reads then holds only its own share, never another
/// call's (public 3186).
pub mod windows {
    /// What one stream may send before what it sent is read: as hyper gives
    /// a stream by itself, so that no call moves slower for it.
    pub const STREAM: u32 = 1 << 20;
    /// How many streams a connection carries at once: the vmm's 1,024 calls
    /// at most, and its ask whether init is there, which so always has a
    /// stream however many calls are open. A call more waits at the vmm
    /// until one ends.
    pub const STREAMS: u32 = 1024 + 1;
    /// What a whole connection may send before what it sent is read: every
    /// stream's share at once, under HTTP/2's most of 2 GiB. A promise, not
    /// memory taken: only what a stream leaves unread is held, its share at
    /// most.
    pub const CONNECTION: u32 = STREAM * STREAMS;
}

/// What the files API's remove answers, case by case: init answers so, and
/// so does whatever stands in for init where its callers are tried, each
/// held to these same cases by a test of its own.
pub mod remove_cases {
    /// What is at the path removed.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Laid {
        File,
        /// A symlink to a directory: the link alone is removed.
        SymlinkToDirectory,
        EmptyDirectory,
        /// A directory with a file and a directory with a file in it.
        FullDirectory,
        Nothing,
    }

    /// What remove answers.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Answer {
        /// Removed, and nothing is at the path after.
        Removed,
        NotEmpty,
        NotFound,
    }

    #[derive(Clone, Copy, Debug)]
    pub struct Case {
        pub laid: Laid,
        pub recursive: bool,
        pub answer: Answer,
    }

    pub const CASES: &[Case] = &[
        Case {
            laid: Laid::File,
            recursive: false,
            answer: Answer::Removed,
        },
        Case {
            laid: Laid::File,
            recursive: true,
            answer: Answer::Removed,
        },
        Case {
            laid: Laid::SymlinkToDirectory,
            recursive: false,
            answer: Answer::Removed,
        },
        Case {
            laid: Laid::EmptyDirectory,
            recursive: false,
            answer: Answer::Removed,
        },
        Case {
            laid: Laid::EmptyDirectory,
            recursive: true,
            answer: Answer::Removed,
        },
        Case {
            laid: Laid::FullDirectory,
            recursive: false,
            answer: Answer::NotEmpty,
        },
        Case {
            laid: Laid::FullDirectory,
            recursive: true,
            answer: Answer::Removed,
        },
        Case {
            laid: Laid::Nothing,
            recursive: false,
            answer: Answer::NotFound,
        },
        Case {
            laid: Laid::Nothing,
            recursive: true,
            answer: Answer::NotFound,
        },
    ];

    /// Lays `laid` out at `at`, a path whose parent exists.
    pub fn lay(laid: Laid, at: &std::path::Path) {
        match laid {
            Laid::File => std::fs::write(at, b"x").expect("a file"),
            Laid::SymlinkToDirectory => {
                let target = at.with_extension("target");
                std::fs::create_dir(&target).expect("a directory");
                std::os::unix::fs::symlink(&target, at).expect("a symlink");
            }
            Laid::EmptyDirectory => std::fs::create_dir(at).expect("a directory"),
            Laid::FullDirectory => {
                std::fs::create_dir_all(at.join("deeper")).expect("directories");
                std::fs::write(at.join("top"), b"x").expect("a file");
                std::fs::write(at.join("deeper/leaf"), b"x").expect("a file");
            }
            Laid::Nothing => {}
        }
    }
}
