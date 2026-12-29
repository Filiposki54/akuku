use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

/// A closing Akuku lets go within this time, so quitting and starting again at once works.
const HANDOVER: Duration = Duration::from_secs(3);

static OWNER: OnceLock<Owner> = OnceLock::new();

/// Whether this Akuku drives the user's virtual microphone, virtual camera and USB phone. A second
/// Akuku never does, for as long as it runs. The kernel drops the lock with the process, so a crash
/// leaves nothing locked.
pub struct Owner {
    me: bool,
    _lock: Option<File>,
}

impl Owner {
    /// Decides once, at startup.
    pub fn claim() -> bool {
        OWNER
            .get_or_init(|| match Self::lock() {
                Ok(lock) => {
                    if lock.is_none() {
                        eprintln!(
                            "Another Akuku is already running, so this one leaves the microphone, the camera and the USB phone to it"
                        );
                    }
                    Owner {
                        me: lock.is_some(),
                        _lock: lock,
                    }
                }
                // Without a lock file a lone Akuku must still work.
                Err(e) => {
                    eprintln!("Could not check for another Akuku: {e}");
                    Owner {
                        me: true,
                        _lock: None,
                    }
                }
            })
            .me
    }

    pub fn is_me() -> bool {
        OWNER.get().is_some_and(|owner| owner.me)
    }

    /// Per user, like the PipeWire server that holds the microphone.
    fn path() -> PathBuf {
        match std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from) {
            Some(dir) if dir.is_absolute() && dir.is_dir() => dir.join("akuku.lock"),
            _ => std::env::temp_dir().join(format!("akuku-{}.lock", unsafe { libc::getuid() })),
        }
    }

    fn lock() -> io::Result<Option<File>> {
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(Self::path())?;
        let deadline = Instant::now() + HANDOVER;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Some(file)),
                Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(50));
                }
                Err(TryLockError::WouldBlock) => return Ok(None),
                Err(TryLockError::Error(e)) => return Err(e),
            }
        }
    }
}
