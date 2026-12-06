use std::path::PathBuf;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    CloseHandle, E_UNEXPECTED, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HLOCAL,
    INVALID_HANDLE_VALUE, LocalFree, SetLastError, WIN32_ERROR,
};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP, FILE_MAP_READ, FILE_MAP_WRITE, MEMORY_BASIC_INFORMATION,
    MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, OpenFileMappingW, PAGE_READWRITE, UnmapViewOfFile,
    VirtualQuery,
};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW,
};
use windows::core::{Error, HSTRING, PCWSTR, Result, w};

use crate::frame::{Liveness, Read, ReaderSlot, WriterSlot};
use crate::picture::Placeholder;

/// Where a camera gets Akuku's frames. A DirectShow filter runs inside the video app, in
/// the user's session. A Media Foundation source runs in the Frame Server service in
/// session 0, which cannot see the session's `Local\` names, and a standard user may not
/// create `Global\` mappings, so there the camera side creates the mapping.
///
/// The Media Foundation slot is one per machine, and its writer lease is per session. It is
/// meant for one Windows user running Akuku at a time: every user who installed the camera
/// may open the slot, and two sessions running Akuku at once would both write to it (the
/// atomic seqlock keeps that memory-safe, but a frame may mix the two pictures).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    DirectShow,
    MediaFoundation,
}

impl Channel {
    pub const ALL: [Channel; 2] = [Channel::DirectShow, Channel::MediaFoundation];

    fn name(self) -> PCWSTR {
        match self {
            Channel::DirectShow => w!("Local\\AkukuCamera"),
            // Distinct from the DirectShow name: in session 0, `Local\` and `Global\` are one namespace.
            Channel::MediaFoundation => w!("Global\\AkukuFrameServer"),
        }
    }

    /// The writer lease. Akuku, the only writer, runs in the user's session, so `Local\`
    /// works for both channels. Each channel has its own lease because one Akuku writes both.
    fn writer_lock(self) -> PCWSTR {
        match self {
            Channel::DirectShow => w!("Local\\AkukuCameraWriter"),
            Channel::MediaFoundation => w!("Local\\AkukuFrameServerWriter"),
        }
    }
}

/// Exclusive single-writer lease backed by a named section that only writers open.
/// Unlike a Win32 mutex it has no thread affinity (`Send`-safe), and Windows destroys it
/// automatically if the writer process exits or crashes, while readers holding the frame
/// section cannot block a restarted Akuku from reattaching to it.
struct WriterLease(HANDLE);

impl WriterLease {
    fn acquire(channel: Channel) -> Result<Self> {
        unsafe { SetLastError(WIN32_ERROR(0)) };
        let handle = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                None,
                PAGE_READWRITE,
                0,
                4,
                channel.writer_lock(),
            )?
        };
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            unsafe { CloseHandle(handle).ok() };
            return Err(Error::from(ERROR_ALREADY_EXISTS));
        }
        Ok(WriterLease(handle))
    }
}

impl Drop for WriterLease {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0).ok() };
    }
}

struct View {
    handle: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
}

impl View {
    fn map(handle: HANDLE, access: FILE_MAP) -> Result<Self> {
        let view = unsafe { MapViewOfFile(handle, access, 0, 0, WriterSlot::SIZE) };
        if view.Value.is_null() {
            let error = Error::from_thread();
            unsafe { CloseHandle(handle).ok() };
            return Err(error);
        }
        let mapped = View { handle, view };
        let mut info = MEMORY_BASIC_INFORMATION::default();
        let queried = unsafe {
            VirtualQuery(
                Some(mapped.view.Value),
                &mut info,
                size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if queried < size_of::<MEMORY_BASIC_INFORMATION>() {
            return Err(if queried == 0 {
                Error::from_thread()
            } else {
                Error::from(E_UNEXPECTED)
            });
        }
        if info.RegionSize < WriterSlot::SIZE {
            return Err(Error::from(E_UNEXPECTED));
        }
        Ok(mapped)
    }

    fn ptr(&self) -> *mut u8 {
        self.view.Value.cast()
    }
}

impl Drop for View {
    fn drop(&mut self) {
        unsafe {
            UnmapViewOfFile(self.view).ok();
            CloseHandle(self.handle).ok();
        }
    }
}

pub struct WriterMapping {
    slot: WriterSlot,
    _view: View,
    _lease: WriterLease,
}

unsafe impl Send for WriterMapping {}

impl WriterMapping {
    pub fn slot(&mut self) -> &mut WriterSlot {
        &mut self.slot
    }
}

pub struct ReaderMapping {
    slot: ReaderSlot,
    _view: View,
}

unsafe impl Send for ReaderMapping {}

impl ReaderMapping {
    pub fn slot(&self) -> &ReaderSlot {
        &self.slot
    }
}

pub struct Mapping;

impl Mapping {
    /// Akuku's end, which publishes frames.
    pub fn writer(channel: Channel) -> Result<WriterMapping> {
        let lease = WriterLease::acquire(channel)?;
        let handle = match channel {
            Channel::DirectShow => Self::create(channel, None)?,
            // The source creates this mapping when an app opens the camera.
            Channel::MediaFoundation => unsafe {
                OpenFileMappingW((FILE_MAP_READ | FILE_MAP_WRITE).0, false, channel.name())?
            },
        };
        let view = View::map(handle, FILE_MAP_READ | FILE_MAP_WRITE)?;
        let slot = unsafe { WriterSlot::from_raw(view.ptr()) };
        Ok(WriterMapping {
            slot,
            _view: view,
            _lease: lease,
        })
    }

    /// A camera's end, which reads frames.
    pub fn reader(channel: Channel) -> Result<ReaderMapping> {
        let handle = match channel {
            Channel::DirectShow => unsafe {
                OpenFileMappingW(FILE_MAP_READ.0, false, channel.name())?
            },
            // Only the users who installed the camera may feed it or watch it.
            Channel::MediaFoundation => {
                let sddl = HSTRING::from(crate::VirtualCamera::users().sddl());
                Self::create(channel, Some(PCWSTR(sddl.as_ptr())))?
            }
        };
        let view = View::map(handle, FILE_MAP_READ)?;
        let slot = unsafe { ReaderSlot::from_raw(view.ptr().cast_const()) };
        Ok(ReaderMapping { slot, _view: view })
    }

    fn create(channel: Channel, sddl: Option<PCWSTR>) -> Result<HANDLE> {
        let size = WriterSlot::SIZE as u64;
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        if let Some(sddl) = sddl {
            unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    sddl,
                    SDDL_REVISION_1,
                    &mut descriptor,
                    None,
                )?
            };
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: false.into(),
        };
        let handle = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                sddl.map(|_| &attributes as *const _),
                PAGE_READWRITE,
                (size >> 32) as u32,
                size as u32,
                channel.name(),
            )
        };
        if !descriptor.0.is_null() {
            unsafe { LocalFree(Some(HLOCAL(descriptor.0))) };
        }
        handle
    }
}

/// Where a camera's pictures come from: Akuku's frames while it runs, the placeholder while
/// it does not. A torn read repeats the last frame instead of flashing the placeholder.
pub struct Reader {
    channel: Channel,
    width: usize,
    height: usize,
    mapping: Option<ReaderMapping>,
    retry: Instant,
    live: Liveness,
    showing_live: bool,
    frame: Vec<u8>,
    next: Vec<u8>,
    placeholder: Vec<u8>,
}

impl Reader {
    pub fn new(channel: Channel, width: usize, height: usize) -> Self {
        let now = Instant::now();
        let mut placeholder = vec![0u8; width * height * 2];
        Placeholder::draw(&mut placeholder, width, height);
        Reader {
            channel,
            width,
            height,
            mapping: None,
            retry: now,
            live: Liveness::new(now),
            showing_live: false,
            frame: vec![0u8; width * height * 2],
            next: vec![0u8; width * height * 2],
            placeholder,
        }
    }

    /// The picture to send now, in YUY2 at the size given to `new`.
    pub fn next(&mut self) -> &[u8] {
        let now = Instant::now();
        if self.mapping.is_none() && now >= self.retry {
            self.mapping = Mapping::reader(self.channel).ok();
            self.retry = now + Duration::from_secs(1);
        }
        if let Some(mapping) = &self.mapping {
            let read = (0..3).find_map(|_| {
                match mapping.slot().read(&mut self.next, self.width, self.height) {
                    Read::Frame { seq } => Some(Some(seq)),
                    Read::Torn => None,
                    Read::Empty => Some(None),
                }
            });
            match read {
                Some(Some(seq)) => {
                    std::mem::swap(&mut self.frame, &mut self.next);
                    self.showing_live = self.live.is_live(seq, now);
                }
                Some(None) => self.showing_live = false,
                None => {}
            }
        }
        if self.showing_live {
            &self.frame
        } else {
            &self.placeholder
        }
    }
}

pub struct Registration;

impl Registration {
    pub fn dll() -> Option<PathBuf> {
        let key = HSTRING::from(format!(
            "Software\\Classes\\CLSID\\{}\\InprocServer32",
            crate::CLSID_TEXT
        ));
        for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
            let mut buf = [0u16; 1024];
            let mut len = (buf.len() * 2) as u32;
            let rc = unsafe {
                RegGetValueW(
                    root,
                    &key,
                    PCWSTR::null(),
                    RRF_RT_REG_SZ,
                    None,
                    Some(buf.as_mut_ptr().cast()),
                    Some(&mut len),
                )
            };
            if rc.is_ok() {
                let text = String::from_utf16_lossy(&buf[..(len as usize / 2).saturating_sub(1)]);
                let path = PathBuf::from(text);
                if path.is_file() {
                    return Some(path);
                }
            }
        }
        None
    }
}
