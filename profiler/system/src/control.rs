//! A host-only control word, shared with already-running sandbox processes.
//! It never enters replicated state or changes deterministic instruction prices.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

const MAGIC: u64 = 0x4943_5052_4f46_0001;

#[repr(C, align(64))]
struct Words {
    magic: u64,
    control: AtomicU64,
}

pub(crate) struct SharedControl {
    #[cfg(unix)]
    words: std::ptr::NonNull<Words>,
    writable: bool,
}

// SAFETY: the mapping remains valid for this object's lifetime; the immutable
// header is published before children receive its path, and the only mutable
// word is an aligned lock-free AtomicU64 accessed atomically in every process.
unsafe impl Send for SharedControl {}
unsafe impl Sync for SharedControl {}

impl SharedControl {
    pub(crate) fn create(path: &Path) -> Result<Self, String> {
        Self::map(path, true)
    }

    pub(crate) fn open(path: &Path) -> Result<Self, String> {
        Self::map(path, false)
    }

    #[cfg(unix)]
    fn map(path: &Path, writable: bool) -> Result<Self, String> {
        use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};
        #[cfg(test)]
        crate::tests::note_control_open();
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(writable)
            .create_new(writable)
            .mode(0o600)
            .open(path)
            .map_err(|error| format!("open profiler control: {error}"))?;
        let length = std::mem::size_of::<Words>();
        if writable {
            file.set_len(length as u64)
                .map_err(|error| format!("size profiler control: {error}"))?;
        } else if file.metadata().map_err(|error| error.to_string())?.len() != length as u64 {
            return Err("unsupported profiler control format".into());
        }
        // SAFETY: the file is at least length bytes; mmap returns a page-aligned
        // address (satisfying Words/AtomicU64 alignment) or MAP_FAILED.
        let address = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                length,
                libc::PROT_READ | if writable { libc::PROT_WRITE } else { 0 },
                libc::MAP_SHARED,
                file.as_raw_fd(),
                0,
            )
        };
        if address == libc::MAP_FAILED {
            return Err(format!(
                "map profiler control: {}",
                std::io::Error::last_os_error()
            ));
        }
        let words = std::ptr::NonNull::new(address.cast::<Words>()).unwrap();
        let result = Self { words, writable };
        if writable {
            // SAFETY: this new file has not been published to another process.
            unsafe {
                words.as_ptr().write(Words {
                    magic: MAGIC,
                    control: AtomicU64::new(0),
                })
            };
        // SAFETY: the header is immutable after the creator publishes the path.
        } else if unsafe { words.as_ref().magic } != MAGIC {
            return Err("unsupported profiler control format".into());
        }
        Ok(result)
    }

    #[cfg(not(unix))]
    fn map(_path: &Path, _writable: bool) -> Result<Self, String> {
        Err("shared profiling control requires Unix mmap".into())
    }

    #[inline]
    pub(crate) fn load(&self) -> u64 {
        #[cfg(unix)]
        {
            // SAFETY: the immutable mapping owns this aligned atomic's lifetime.
            unsafe { self.words.as_ref().control.load(Ordering::Acquire) }
        }
        #[cfg(not(unix))]
        {
            0
        }
    }

    pub(crate) fn store(&self, enabled: bool, epoch: u64) {
        assert!(self.writable, "read-only profiler control");
        #[cfg(unix)]
        // SAFETY: only the creator maps this control writable; all readers use
        // atomic loads. No physical measurements are published in this word.
        unsafe {
            self.words
                .as_ref()
                .control
                .store((epoch << 1) | u64::from(enabled), Ordering::Release)
        };
    }
}

#[cfg(unix)]
impl Drop for SharedControl {
    fn drop(&mut self) {
        // SAFETY: this is the exact address and length mapped above; users cannot
        // retain references to Words beyond this object's lifetime.
        unsafe { libc::munmap(self.words.as_ptr().cast(), std::mem::size_of::<Words>()) };
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn independent_read_only_mapping_observes_activation_and_epochs() {
        let path = std::env::temp_dir().join(format!(
            "ic-control-test-{}-{}",
            std::process::id(),
            crate::NEXT_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let writer = SharedControl::create(&path).unwrap();
        let reader = SharedControl::open(&path).unwrap();
        assert_eq!(reader.load(), 0);
        writer.store(true, 7);
        assert_eq!(reader.load(), 15);
        writer.store(false, 7);
        assert_eq!(reader.load(), 14);
        writer.store(true, 8);
        assert_eq!(reader.load(), 17);
        // Unlinking the private file does not invalidate inherited mappings.
        std::fs::remove_file(path).unwrap();
        writer.store(false, 8);
        assert_eq!(reader.load(), 16);
    }
}
