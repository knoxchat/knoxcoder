//! The secrets in Windows Credential Manager with keytar's layout: a generic credential whose target is
//! `<service>/<account>`, user name the account and blob the UTF-8 secret.

use std::io::{Error, ErrorKind, Result};

use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, FILETIME, LocalFree};
use windows_sys::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CryptUnprotectData};
use windows_sys::Win32::Security::Credentials::{
    CRED_MAX_CREDENTIAL_BLOB_SIZE, CRED_PERSIST_ENTERPRISE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredEnumerateW, CredFree, CredReadW, CredWriteW,
};

pub fn get(service: &str, account: &str) -> Result<Option<String>> {
    let target = wide(&format!("{service}/{account}"));
    let mut credential = std::ptr::null_mut::<CREDENTIALW>();
    // SAFETY: `target` is NUL-terminated UTF-16; `credential` is a local the call fills.
    if unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut credential) } == 0 {
        return not_found_as(None);
    }
    // SAFETY: CredReadW succeeded, so `credential` points at a CREDENTIALW with a blob of the size it names.
    let secret = unsafe { blob(&*credential) };
    // SAFETY: allocated by CredReadW and not used after this.
    unsafe { CredFree(credential.cast()) };
    Ok(Some(secret))
}

/// Fails for a secret over 2560 bytes, Credential Manager's limit, as keytar does.
pub fn set(service: &str, account: &str, value: &str) -> Result<()> {
    if value.len() > CRED_MAX_CREDENTIAL_BLOB_SIZE as usize {
        return Err(Error::new(ErrorKind::InvalidInput, format!("a secret of {} bytes is over Credential Manager's limit of {CRED_MAX_CREDENTIAL_BLOB_SIZE} bytes", value.len())));
    }
    let mut target = wide(&format!("{service}/{account}"));
    let mut user_name = wide(account);
    let credential = CREDENTIALW {
        Flags: 0,
        Type: CRED_TYPE_GENERIC,
        TargetName: target.as_mut_ptr(),
        Comment: std::ptr::null_mut(),
        LastWritten: FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 },
        CredentialBlobSize: value.len() as u32,
        CredentialBlob: value.as_ptr().cast_mut(),
        Persist: CRED_PERSIST_ENTERPRISE,
        AttributeCount: 0,
        Attributes: std::ptr::null_mut(),
        TargetAlias: std::ptr::null_mut(),
        UserName: user_name.as_mut_ptr(),
    };
    // SAFETY: the strings and the blob `credential` points at are alive for the call, which only reads them.
    match unsafe { CredWriteW(&credential, 0) } {
        0 => Err(Error::last_os_error()),
        _ => Ok(()),
    }
}

/// Whether a secret was there to delete.
pub fn delete(service: &str, account: &str) -> Result<bool> {
    let target = wide(&format!("{service}/{account}"));
    // SAFETY: `target` is NUL-terminated UTF-16, alive for the call.
    match unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) } {
        0 => not_found_as(false),
        _ => Ok(true),
    }
}

/// keytar's `findCredentials`: the user name of every credential whose target starts with `<service>/` (keytar's
/// filter `<service>*` also matches services that start with this one).
pub fn accounts(service: &str) -> Result<Vec<String>> {
    let filter = wide(&format!("{service}/*"));
    let mut count = 0;
    let mut credentials = std::ptr::null_mut::<*mut CREDENTIALW>();
    // SAFETY: `filter` is NUL-terminated UTF-16; `count` and `credentials` are locals the call fills.
    if unsafe { CredEnumerateW(filter.as_ptr(), 0, &mut count, &mut credentials) } == 0 {
        return not_found_as(Vec::new());
    }
    let mut accounts = Vec::new();
    // SAFETY: CredEnumerateW succeeded, so `credentials` is an array of `count` valid pointers, alive until CredFree below.
    for credential in unsafe { std::slice::from_raw_parts(credentials, count as usize) } {
        // SAFETY: each pointer of the array is a valid CREDENTIALW.
        let user_name = unsafe { (**credential).UserName };
        if !user_name.is_null() {
            // SAFETY: a non-null `UserName` is a NUL-terminated UTF-16 string.
            accounts.push(unsafe { from_wide(user_name) });
        }
    }
    // SAFETY: allocated by CredEnumerateW and not used after this.
    unsafe { CredFree(credentials.cast()) };
    Ok(accounts)
}

/// Decrypts what DPAPI encrypted for this Windows account.
pub fn unprotect(sealed: &[u8]) -> Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB { cbData: sealed.len() as u32, pbData: sealed.as_ptr().cast_mut() };
    let mut output = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
    let null = std::ptr::null();
    // SAFETY: `input` points at `sealed`, which the call only reads; `output` is a local it fills.
    if unsafe { CryptUnprotectData(&input, std::ptr::null_mut(), null, null.cast(), null.cast(), 0, &mut output) } == 0 {
        return Err(Error::last_os_error());
    }
    // SAFETY: the call succeeded, so `output` is a buffer of `cbData` bytes, alive until LocalFree below.
    let data = unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize) }.to_vec();
    // SAFETY: allocated by CryptUnprotectData and not used after this.
    unsafe { LocalFree(output.pbData.cast()) };
    Ok(data)
}

fn not_found_as<T>(value: T) -> Result<T> {
    let error = Error::last_os_error();
    match error.raw_os_error() == Some(ERROR_NOT_FOUND as i32) {
        true => Ok(value),
        false => Err(error),
    }
}

unsafe fn blob(credential: &CREDENTIALW) -> String {
    if credential.CredentialBlobSize == 0 {
        return String::new();
    }
    // SAFETY: the caller passes a CREDENTIALW the system filled: `CredentialBlob` holds `CredentialBlobSize` bytes.
    let bytes = unsafe { std::slice::from_raw_parts(credential.CredentialBlob, credential.CredentialBlobSize as usize) };
    String::from_utf8_lossy(bytes).into_owned()
}

unsafe fn from_wide(text: *const u16) -> String {
    // SAFETY: the caller passes a NUL-terminated string, read up to its NUL.
    let length = (0..).take_while(|&index| unsafe { *text.add(index) } != 0).count();
    // SAFETY: `length` units before the NUL were just read.
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, length) })
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}
