//! The Kerberos ticket for a proxy on Linux, as macos.rs takes it from the GSS framework. The library is MIT's of the system,
//! loaded when a proxy asks for a login, as the npm package `kerberos` loads it: a machine without Kerberos has none.

use std::ffi::{CStr, c_void};
use std::ptr::{null, null_mut};

use anyhow::bail;
use base64::Engine;

/// `gss_buffer_desc`.
#[repr(C)]
struct Buffer {
    length: usize,
    value: *mut c_void,
}

type ImportName = unsafe extern "C" fn(minor: *mut u32, name: *const Buffer, name_type: *const c_void, output: *mut *mut c_void) -> u32;
type InitSecContext = unsafe extern "C" fn(
    minor: *mut u32,
    credential: *const c_void,
    context: *mut *mut c_void,
    target: *const c_void,
    mechanism: *const c_void,
    flags: u32,
    time: u32,
    bindings: *const c_void,
    input: *const Buffer,
    actual_mechanism: *mut *mut c_void,
    output: *mut Buffer,
    actual_flags: *mut u32,
    actual_time: *mut u32,
) -> u32;
type ReleaseBuffer = unsafe extern "C" fn(minor: *mut u32, buffer: *mut Buffer) -> u32;
type ReleaseName = unsafe extern "C" fn(minor: *mut u32, name: *mut *mut c_void) -> u32;
type DeleteSecContext = unsafe extern "C" fn(minor: *mut u32, context: *mut *mut c_void, output: *mut Buffer) -> u32;

/// kerberos's `initializeClient(spn)` then `step('')`: the first token of a context for `spn` with the default credential and
/// mechanism and `GSS_C_MUTUAL_FLAG | GSS_C_SEQUENCE_FLAG`, base64 encoded.
pub(super) fn lookup_kerberos_authorization(spn: &str) -> anyhow::Result<String> {
    const GSS_S_COMPLETE: u32 = 0;
    const GSS_S_CONTINUE_NEEDED: u32 = 1;
    const FLAGS: u32 = 2 | 8;
    // SAFETY: a NUL-terminated name. The library stays loaded: its handle is never closed.
    let library = unsafe { libc::dlopen(c"libgssapi_krb5.so.2".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    if library.is_null() {
        bail!("this system has no libgssapi_krb5.so.2");
    }
    let symbol = |name: &CStr| {
        // SAFETY: the handle is open, the name NUL-terminated.
        let symbol = unsafe { libc::dlsym(library, name.as_ptr()) };
        if symbol.is_null() { Err(anyhow::anyhow!("libgssapi_krb5.so.2 has no {}", name.to_string_lossy())) } else { Ok(symbol) }
    };
    let host_based = symbol(c"GSS_C_NT_HOSTBASED_SERVICE")?;
    let (import_name, init_sec_context) = (symbol(c"gss_import_name")?, symbol(c"gss_init_sec_context")?);
    let (release_buffer, release_name, delete_sec_context) = (symbol(c"gss_release_buffer")?, symbol(c"gss_release_name")?, symbol(c"gss_delete_sec_context")?);
    // SAFETY: the symbols are not null and have these signatures in gssapi.h; `GSS_C_NT_HOSTBASED_SERVICE` is a variable of
    // the type `gss_OID`, which the library sets when it is loaded.
    let (host_based, import_name, init_sec_context, release_buffer, release_name, delete_sec_context) = unsafe {
        (
            *host_based.cast::<*const c_void>(),
            std::mem::transmute::<*mut c_void, ImportName>(import_name),
            std::mem::transmute::<*mut c_void, InitSecContext>(init_sec_context),
            std::mem::transmute::<*mut c_void, ReleaseBuffer>(release_buffer),
            std::mem::transmute::<*mut c_void, ReleaseName>(release_name),
            std::mem::transmute::<*mut c_void, DeleteSecContext>(delete_sec_context),
        )
    };

    let mut minor = 0;
    let spn_buffer = Buffer { length: spn.len(), value: spn.as_ptr() as *mut c_void };
    let mut name = null_mut();
    // SAFETY: the library copies the name buffer, which outlives the call.
    let status = unsafe { import_name(&mut minor, &spn_buffer, host_based, &mut name) };
    if status != GSS_S_COMPLETE {
        bail!("gss_import_name: major {status:#x}, minor {minor}");
    }
    let (mut context, input) = (null_mut(), Buffer { length: 0, value: null_mut() });
    let mut output = Buffer { length: 0, value: null_mut() };
    // SAFETY: every pointer is valid or null where GSS takes null; the name, context and token are released below.
    unsafe {
        let status = init_sec_context(&mut minor, null(), &mut context, name, null(), FLAGS, 0, null(), &input, null_mut(), &mut output, null_mut(), null_mut());
        let token = match status {
            GSS_S_COMPLETE | GSS_S_CONTINUE_NEEDED if output.length > 0 => Ok(base64::engine::general_purpose::STANDARD.encode(std::slice::from_raw_parts(output.value as *const u8, output.length))),
            _ => Err(anyhow::anyhow!("gss_init_sec_context: major {status:#x}, minor {minor}")),
        };
        release_buffer(&mut minor, &mut output);
        delete_sec_context(&mut minor, &mut context, null_mut());
        release_name(&mut minor, &mut name);
        token
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kerberos_fails_for_a_service_no_realm_knows() {
        let error = lookup_kerberos_authorization("HTTP@proxy.invalid").unwrap_err().to_string();
        assert!(error.starts_with("gss_init_sec_context: major") || error == "this system has no libgssapi_krb5.so.2", "{error}");
    }

    #[test]
    #[ignore = "needs a ticket from `kinit`, and the service in KNOX_TEST_SPN (HTTP@host)"]
    fn a_ticket_gives_a_token() {
        let token = lookup_kerberos_authorization(&std::env::var("KNOX_TEST_SPN").unwrap()).unwrap();
        // An initial token: [APPLICATION 0], as RFC 2743 frames it.
        assert_eq!(base64::engine::general_purpose::STANDARD.decode(token).unwrap()[0], 0x60);
    }
}
