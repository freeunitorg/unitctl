//! `unitctl web` as an application of the type "external": unitd starts it,
//! and requests come through shared memory instead of a TCP port.  The C side
//! is libunit/shim.c.

use crate::cmd::web::{route, Request, Response, Web};
use crate::unitctl_error::UnitctlError;
use std::cell::RefCell;
use std::ffi::{c_char, c_int, c_void};

/// Bytes owned by the other side.
#[repr(C)]
struct Str {
    start: *const c_char,
    length: usize,
}

#[repr(C)]
struct Answer {
    status: u16,
    headers: Str,
    body: Str,
}

extern "C" {
    fn unitctl_libunit_run(web: *mut c_void) -> c_int;
}

impl Str {
    /// # Safety
    /// `start` must point at `length` bytes.
    unsafe fn to_text(&self) -> String {
        let bytes = std::slice::from_raw_parts(self.start.cast::<u8>(), self.length);
        String::from_utf8_lossy(bytes).into_owned()
    }

    fn of(bytes: &[u8]) -> Self {
        Str {
            start: bytes.as_ptr().cast(),
            length: bytes.len(),
        }
    }
}

thread_local! {
    /// Keeps the last answer alive while the C side sends it.
    static LAST: RefCell<Option<(String, Response)>> = const { RefCell::new(None) };
}

pub(crate) fn run(web: Web) -> Result<(), UnitctlError> {
    let web = Box::new(web);
    let pointer: *const Web = &*web;
    // SAFETY: `web` lives until the call returns, and only unitctl_answer()
    // reads it, on this thread.
    match unsafe { unitctl_libunit_run(pointer.cast_mut().cast()) } {
        0 => Ok(()),
        _ => Err(UnitctlError::ServeError {
            message: "libunit failed; the reason is in the log of unitd".to_string(),
        }),
    }
}

/// # Safety
/// Called by shim.c only: `web` is the pointer run() gave it, the strings
/// belong to the request, and `answer` is written before it is read.  What it
/// points at stays valid until the next call.
#[no_mangle]
unsafe extern "C" fn unitctl_answer(
    web: *const c_void,
    method: Str,
    path: Str,
    host: Str,
    site: Str,
    answer: *mut Answer,
) {
    let request = Request {
        method: method.to_text(),
        path: path.to_text(),
        host: Some(host.to_text()),
        cross_site: site.to_text().eq_ignore_ascii_case("cross-site"),
    };
    let web = &*web.cast::<Web>();
    // Web is made without /events here, so there is always an answer.
    let response = route(&request, web).expect("no stream under libunit");
    LAST.with(|last| {
        let mut last = last.borrow_mut();
        let (headers, response) = &*last.insert((response.headers(), response));
        let body: &[u8] = if request.method == "HEAD" { &[] } else { &response.body };
        answer.write(Answer {
            status: response.status,
            headers: Str::of(headers.as_bytes()),
            body: Str::of(body),
        });
    });
}
