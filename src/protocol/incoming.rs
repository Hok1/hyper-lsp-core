//! Bounded framing for both stdio entry points. A declared size never drives
//! allocation: serde reads only received bytes through the same exact fence.
use serde_json::Value;
use std::{
    io::{self, BufRead, BufReader, Read},
    sync::mpsc,
};

pub(super) type Message = (Value, crate::Cancellation, Option<mpsc::Sender<()>>);

const QUEUE_THRESHOLD: u64 = 1 << 20;

#[derive(Default)]
pub(super) struct Frames {
    previous_large: Option<mpsc::Receiver<()>>,
}

impl Frames {
    pub(super) fn next(&mut self, input: &mut impl BufRead) -> io::Result<Message> {
        let size = length(input)?;
        let mut checked = Checked {
            body: input.take(size),
            cost: Cost::default(),
            previous_large: &mut self.previous_large,
            permit: None,
        };
        let value = serde_json::from_reader(BufReader::new(&mut checked))?;
        // A complete JSON value followed by premature EOF is still truncated.
        if checked.body.limit() != 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok((value, crate::Cancellation::default(), checked.permit))
    }
}

fn length(input: &mut impl BufRead) -> io::Result<u64> {
    let mut size = None;
    let mut header = input.take(8192);
    loop {
        let mut line = String::new();
        if header.read_line(&mut line)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if line == "\r\n" {
            break;
        }
        let (name, value) = line.split_once(':').ok_or(io::ErrorKind::InvalidData)?;
        if name.eq_ignore_ascii_case("Content-Length") {
            let value = value.trim();
            if size.is_some() || !value.bytes().all(|b| b.is_ascii_digit()) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            size = Some(
                value
                    .parse::<u64>()
                    .map_err(|_| io::ErrorKind::InvalidData)?,
            );
        }
    }
    size.filter(|n| *n != 0)
        .ok_or(io::ErrorKind::InvalidData.into())
}

struct Checked<'a, R> {
    previous_large: &'a mut Option<mpsc::Receiver<()>>,
    permit: Option<mpsc::Sender<()>>,
    body: R,
    cost: Cost,
}

#[derive(Default)]
struct Cost {
    quoted: bool,
    escape: bool,
    bytes: u64,
}

impl<R: Read> Read for Checked<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.body.read(buf)?;
        self.cost.account(&buf[..n]);
        if n != 0 && self.cost.bytes > QUEUE_THRESHOLD {
            // Do not trust Content-Length as a measure of JSON expansion.
            // Gate only expensive messages. The worker drops the sender as
            // soon as it takes the preceding message, before provider work.
            if self.permit.is_none() {
                if let Some(rx) = self.previous_large.take() {
                    let _ = rx.recv();
                }
                let (tx, rx) = mpsc::channel();
                *self.previous_large = Some(rx);
                self.permit = Some(tx);
            }
            if self.cost.bytes > available()? {
                return Err(io::ErrorKind::OutOfMemory.into());
            }
        }
        Ok(n)
    }
}

impl Cost {
    // Estimate headroom for text copies and growing containers. Count structure
    // outside strings only: punctuation inside source is ordinary text.
    fn account(&mut self, bytes: &[u8]) {
        let mut slots = 0u64;
        for &byte in bytes {
            if self.escape {
                self.escape = false;
            } else if self.quoted && byte == b'\\' {
                self.escape = true;
            } else if byte == b'"' {
                self.quoted = !self.quoted;
            } else if !self.quoted && matches!(byte, b'[' | b'{' | b',' | b':') {
                slots += 1;
            }
        }
        self.bytes = self
            .bytes
            .saturating_add((bytes.len() as u64).saturating_mul(2))
            .saturating_add(slots.saturating_mul(2 * size_of::<Value>() as u64));
    }
}

#[cfg(windows)]
fn available() -> io::Result<u64> {
    #[repr(C)]
    #[derive(Default)]
    struct Memory {
        size: u32,
        load: u32,
        physical: u64,
        free_physical: u64,
        commit: u64,
        free_commit: u64,
        address: u64,
        free_address: u64,
        extended: u64,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalMemoryStatusEx(status: *mut Memory) -> i32;
    }
    let mut status = Memory {
        size: size_of::<Memory>() as u32,
        ..Default::default()
    };
    // SAFETY: MEMORYSTATUSEX has this C layout and the call fills it synchronously.
    if unsafe { GlobalMemoryStatusEx(&mut status) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(status
        .free_physical
        .min(status.free_commit)
        .min(status.free_address))
}

#[cfg(not(windows))]
fn available() -> io::Result<u64> {
    Ok(usize::MAX as u64)
}
