use crate::{Error, Result};

// Windows 10+ CNG pseudo-handle BCRYPT_SHA256_ALG_HANDLE. No provider
// initialization, subprocess, extra Cargo dependency or source buffering.
#[link(name = "bcrypt")]
unsafe extern "system" {
    fn BCryptHash(
        algorithm: *mut std::ffi::c_void,
        secret: *const u8,
        secret_len: u32,
        input: *const u8,
        input_len: u32,
        output: *mut u8,
        output_len: u32,
    ) -> i32;
}
pub(crate) fn digest(input: &[u8]) -> Result<[u8; 32]> {
    let mut out = [0; 32];
    let len = input.len().try_into().map_err(|_| Error::BudgetExceeded)?;
    // SAFETY: the documented pseudo-handle (0x41) has no lifetime to manage.
    // The slices live for this synchronous call and the output is disjoint.
    let status = unsafe {
        BCryptHash(
            0x41usize as *mut _,
            std::ptr::null(),
            0,
            input.as_ptr(),
            len,
            out.as_mut_ptr(),
            32,
        )
    };
    if status < 0 {
        return Err(Error::Unavailable);
    }
    Ok(out)
}
