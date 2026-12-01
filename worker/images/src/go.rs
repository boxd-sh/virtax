use std::any::Any;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::io;
use std::panic::{self, AssertUnwindSafe};
use std::ptr;

use crate::{Credentials, Sink};

type Write = unsafe extern "C" fn(
    context: *mut c_void,
    offset: u64,
    bytes: *const u8,
    length: usize,
) -> c_int;

unsafe extern "C" {
    fn virtax_images_from_image(
        image: *const c_char,
        username: *const c_char,
        password: *const c_char,
        write: Write,
        context: *mut c_void,
        size: *mut u64,
        says: *mut *mut c_char,
        reason: *mut *mut c_char,
    ) -> c_int;
    fn virtax_images_empty(
        write: Write,
        context: *mut c_void,
        size: *mut u64,
        reason: *mut *mut c_char,
    ) -> c_int;
    fn virtax_images_from_url(
        url: *const c_char,
        write: Write,
        context: *mut c_void,
        size: *mut u64,
        reason: *mut *mut c_char,
    ) -> c_int;
    fn virtax_images_free(text: *mut c_char);
    fn virtax_images_go_version(buffer: *mut c_char, size: usize) -> usize;
}

const DONE: c_int = 0;
const UNUSABLE: c_int = 1;

pub(crate) enum Outcome {
    Done { bytes: u64, text: String },
    Unusable(String),
    Refused(io::Error),
}

enum Failure {
    Refused(io::Error),
    Panicked(Box<dyn Any + Send>),
}

struct Call<'a> {
    sink: &'a mut dyn Sink,
    failure: Option<Failure>,
}

unsafe extern "C" fn write(
    context: *mut c_void,
    offset: u64,
    bytes: *const u8,
    length: usize,
) -> c_int {
    // SAFETY: `context` is the `Call` that `run` lends to Go for the length of one
    // call, and Go calls back on the thread that called it, one write at a time.
    let call = unsafe { &mut *context.cast::<Call<'_>>() };
    // SAFETY: Go hands over a slice of its own that stays alive until this returns.
    let bytes = unsafe { std::slice::from_raw_parts(bytes, length) };
    match panic::catch_unwind(AssertUnwindSafe(|| call.sink.write_at(offset, bytes))) {
        Ok(Ok(())) => 0,
        Ok(Err(error)) => {
            call.failure = Some(Failure::Refused(error));
            1
        }
        Err(panicked) => {
            call.failure = Some(Failure::Panicked(panicked));
            1
        }
    }
}

struct GoText(*mut c_char);

impl GoText {
    fn read(&self) -> String {
        if self.0.is_null() {
            return String::new();
        }
        // SAFETY: Go gives a NUL-terminated string that it allocated with malloc.
        unsafe { CStr::from_ptr(self.0) }
            .to_string_lossy()
            .into_owned()
    }
}

impl Drop for GoText {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the string came from Go's C.CString and is freed once, here.
            unsafe { virtax_images_free(self.0) };
        }
    }
}

struct Out {
    bytes: u64,
    text: GoText,
    reason: GoText,
}

fn run(sink: &mut dyn Sink, go: impl FnOnce(*mut c_void, &mut Out) -> c_int) -> Outcome {
    let mut call = Call {
        sink,
        failure: None,
    };
    let mut out = Out {
        bytes: 0,
        text: GoText(ptr::null_mut()),
        reason: GoText(ptr::null_mut()),
    };
    let code = go((&raw mut call).cast(), &mut out);
    match (code, call.failure) {
        (_, Some(Failure::Panicked(panicked))) => panic::resume_unwind(panicked),
        (DONE, None) => Outcome::Done {
            bytes: out.bytes,
            text: out.text.read(),
        },
        (UNUSABLE, None) => Outcome::Unusable(out.reason.read()),
        (_, Some(Failure::Refused(error))) => Outcome::Refused(error),
        (_, None) => Outcome::Refused(io::Error::other(out.reason.read())),
    }
}

fn text(word: &str) -> Result<CString, Outcome> {
    CString::new(word).map_err(|_| Outcome::Unusable(format!("{word:?} holds a NUL byte")))
}

pub(crate) fn from_image(
    image: &str,
    credentials: Option<&Credentials>,
    sink: &mut dyn Sink,
) -> Outcome {
    let words = (|| {
        let (username, password) = credentials.map_or(("", ""), |given| {
            (given.username.as_str(), given.password.as_str())
        });
        Ok((text(image)?, text(username)?, text(password)?))
    })();
    let (image, username, password) = match words {
        Ok(words) => words,
        Err(outcome) => return outcome,
    };
    run(sink, |context, out| {
        // SAFETY: every pointer is alive for the call; Go reads the strings, writes
        // the outputs and calls `write` only before it returns.
        unsafe {
            virtax_images_from_image(
                image.as_ptr(),
                username.as_ptr(),
                password.as_ptr(),
                write,
                context,
                &raw mut out.bytes,
                &raw mut out.text.0,
                &raw mut out.reason.0,
            )
        }
    })
}

pub(crate) fn empty(sink: &mut dyn Sink) -> Outcome {
    run(sink, |context, out| {
        // SAFETY: every pointer is alive for the call; Go writes the outputs and
        // calls `write` only before it returns.
        unsafe { virtax_images_empty(write, context, &raw mut out.bytes, &raw mut out.reason.0) }
    })
}

pub(crate) fn from_url(url: &str, sink: &mut dyn Sink) -> Outcome {
    let url = match text(url) {
        Ok(url) => url,
        Err(outcome) => return outcome,
    };
    run(sink, |context, out| {
        // SAFETY: every pointer is alive for the call; Go reads the string, writes
        // the outputs and calls `write` only before it returns.
        unsafe {
            virtax_images_from_url(
                url.as_ptr(),
                write,
                context,
                &raw mut out.bytes,
                &raw mut out.reason.0,
            )
        }
    })
}

pub(crate) fn version() -> String {
    let mut buffer = [0u8; 64];
    // SAFETY: the Go side writes at most `size` bytes into `buffer` and returns how many it wrote.
    let written = unsafe { virtax_images_go_version(buffer.as_mut_ptr().cast(), buffer.len()) };
    String::from_utf8_lossy(&buffer[..written.min(buffer.len())]).into_owned()
}
