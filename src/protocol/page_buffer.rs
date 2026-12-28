//! Stage a standard LSP array until all H1 pages are verified. A frame cannot
//! start earlier: Content-Length and even success are unknown until the end.
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Seek, Write},
    path::Path,
};

const BUFFER: usize = 64 * 1024;

// No flushing Drop: a rejected response must not create a temporary file.
pub(super) struct Array {
    buffer: Vec<u8>,
    file: Option<File>,
}
impl Write for Array {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > BUFFER - self.buffer.len() {
            self.flush()?;
            if bytes.len() > BUFFER {
                return self.file.as_mut().unwrap().write(bytes);
            }
        }
        self.buffer.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        if self.file.is_none() {
            self.file = Some(scratch()?);
        }
        self.file.as_mut().unwrap().write_all(&self.buffer)?;
        self.buffer.clear();
        Ok(())
    }
}

impl Array {
    pub(super) fn new() -> Self {
        Self {
            buffer: Vec::with_capacity(BUFFER),
            file: None,
        }
    }
    pub(super) fn finish(self) -> io::Result<Body> {
        let Some(mut file) = self.file else {
            return Ok(Body::Inline(self.buffer));
        };
        file.write_all(&self.buffer)?;
        // Surface deferred allocation / disk-full errors before any frame bytes.
        file.sync_data()?;
        let len = file.stream_position()?;
        file.rewind()?;
        Ok(Body::Spilled(file, len))
    }
}

pub(super) enum Body {
    Inline(Vec<u8>),
    Spilled(File, u64),
}
impl Body {
    pub(super) fn send(self, id: &serde_json::Value, out: &mut impl Write) -> io::Result<()> {
        let prefix = format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":");
        let len = match &self {
            Self::Inline(v) => v.len() as u64,
            Self::Spilled(_, n) => *n,
        };
        let bytes = len
            .checked_add(prefix.len() as u64 + 1)
            .ok_or(io::ErrorKind::InvalidData)?;
        write!(out, "Content-Length: {bytes}\r\n\r\n{prefix}")?;
        match self {
            Self::Inline(v) => out.write_all(&v)?,
            Self::Spilled(file, n) => {
                if io::copy(&mut file.take(n), out)? != n {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
            }
        }
        out.write_all(b"}")?;
        out.flush()
    }
}

fn scratch() -> io::Result<File> {
    use std::hash::{BuildHasher, RandomState};
    let name = RandomState::new().hash_one(std::process::id());
    create(&std::env::temp_dir().join(format!("hyper-lsp-{name:016x}.tmp")))
}

#[cfg(windows)]
fn create(path: &Path) -> io::Result<File> {
    use std::ffi::c_void;
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn InitializeAcl(acl: *mut c_void, size: u32, revision: u32) -> i32;
        fn SetSecurityInfo(
            handle: *mut c_void,
            kind: u32,
            info: u32,
            owner: *mut c_void,
            group: *mut c_void,
            dacl: *mut c_void,
            sacl: *mut c_void,
        ) -> u32;
    }
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .share_mode(0)
        .access_mode(0xc0050000) // GENERIC_READ | GENERIC_WRITE | DELETE | WRITE_DAC
        .custom_flags(0x04000000) // FILE_FLAG_DELETE_ON_CLOSE
        .open(path)?;
    // Before writing, deny any new access via an empty, protected DACL.
    // The exclusive creator handle retains its already-granted rights.
    let mut acl = [0u32; 2];
    let p = acl.as_mut_ptr().cast();
    let null = std::ptr::null_mut();
    // SAFETY: ACL header is eight DWORD-aligned bytes. Both calls are
    // synchronous and borrow only this header and the live file handle.
    unsafe {
        if InitializeAcl(p, 8, 2) == 0 {
            return Err(io::Error::last_os_error());
        }
        let error = SetSecurityInfo(f.as_raw_handle(), 1, 0x80000004, null, null, p, null);
        if error != 0 {
            return Err(io::Error::from_raw_os_error(error as i32));
        }
    }
    Ok(f)
}

#[cfg(unix)]
fn create(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    std::fs::remove_file(path)?;
    Ok(f)
}
#[cfg(not(any(unix, windows)))]
fn create(_: &Path) -> io::Result<File> {
    Err(io::ErrorKind::Unsupported.into())
}
