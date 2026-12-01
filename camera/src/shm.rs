use std::path::PathBuf;

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, E_UNEXPECTED, GetLastError, HANDLE, INVALID_HANDLE_VALUE, SetLastError, WIN32_ERROR,
};
use windows::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP, FILE_MAP_READ, FILE_MAP_WRITE, MEMORY_BASIC_INFORMATION, MEMORY_MAPPED_VIEW_ADDRESS,
    MapViewOfFile, OpenFileMappingW, PAGE_READWRITE, UnmapViewOfFile, VirtualQuery,
};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
use windows::core::{Error, HSTRING, PCWSTR, Result, w};

use crate::frame::{ReaderSlot, WriterSlot};

const NAME: PCWSTR = w!("Local\\AkukuCamera");
const WRITER_LOCK: PCWSTR = w!("Local\\AkukuCameraWriter");

/// Exclusive single-writer lease backed by a named section that only writers open.
/// Unlike a Win32 mutex it has no thread affinity (`Send`-safe), and Windows destroys it
/// automatically if the writer process exits or crashes, while readers holding `NAME`
/// cannot block a restarted Akuku from reattaching to the frame section.
struct WriterLease(HANDLE);

impl WriterLease {
    fn acquire() -> Result<Self> {
        unsafe { SetLastError(WIN32_ERROR(0)) };
        let handle = unsafe { CreateFileMappingW(INVALID_HANDLE_VALUE, None, PAGE_READWRITE, 0, 4, WRITER_LOCK)? };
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
        let queried = unsafe { VirtualQuery(Some(mapped.view.Value), &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) };
        if queried < size_of::<MEMORY_BASIC_INFORMATION>() {
            return Err(if queried == 0 { Error::from_thread() } else { Error::from(E_UNEXPECTED) });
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
    pub fn create() -> Result<WriterMapping> {
        let lease = WriterLease::acquire()?;
        let size = WriterSlot::SIZE as u64;
        let handle =
            unsafe { CreateFileMappingW(INVALID_HANDLE_VALUE, None, PAGE_READWRITE, (size >> 32) as u32, size as u32, NAME)? };
        let view = View::map(handle, FILE_MAP_READ | FILE_MAP_WRITE)?;
        let slot = unsafe { WriterSlot::from_raw(view.ptr()) };
        Ok(WriterMapping { slot, _view: view, _lease: lease })
    }

    pub fn open() -> Result<ReaderMapping> {
        let handle = unsafe { OpenFileMappingW(FILE_MAP_READ.0, false, NAME)? };
        let view = View::map(handle, FILE_MAP_READ)?;
        let slot = unsafe { ReaderSlot::from_raw(view.ptr().cast_const()) };
        Ok(ReaderMapping { slot, _view: view })
    }
}

pub struct Registration;

impl Registration {
    pub fn dll() -> Option<PathBuf> {
        let key = HSTRING::from(format!("Software\\Classes\\CLSID\\{}\\InprocServer32", crate::CLSID_TEXT));
        let mut buf = [0u16; 1024];
        let mut len = (buf.len() * 2) as u32;
        let rc = unsafe {
            RegGetValueW(HKEY_CURRENT_USER, &key, PCWSTR::null(), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut len))
        };
        if rc.is_err() {
            return None;
        }
        let text = String::from_utf16_lossy(&buf[..(len as usize / 2).saturating_sub(1)]);
        let path = PathBuf::from(text);
        path.is_file().then_some(path)
    }
}
