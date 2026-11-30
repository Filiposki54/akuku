use std::path::PathBuf;

use windows::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP, FILE_MAP_ALL_ACCESS, FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile,
    OpenFileMappingW, PAGE_READWRITE, UnmapViewOfFile,
};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
use windows::core::{Error, HSTRING, PCWSTR, Result, w};

use crate::frame::Slot;

const NAME: PCWSTR = w!("Local\\AkukuCamera");

pub struct Mapping {
    handle: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    slot: Slot,
}

unsafe impl Send for Mapping {}

impl Mapping {
    pub fn create() -> Result<Self> {
        let size = Slot::SIZE as u64;
        let handle =
            unsafe { CreateFileMappingW(INVALID_HANDLE_VALUE, None, PAGE_READWRITE, (size >> 32) as u32, size as u32, NAME)? };
        Self::map(handle, FILE_MAP_ALL_ACCESS)
    }

    pub fn open() -> Result<Self> {
        let handle = unsafe { OpenFileMappingW(FILE_MAP_READ.0, false, NAME)? };
        Self::map(handle, FILE_MAP_READ)
    }

    fn map(handle: HANDLE, access: FILE_MAP) -> Result<Self> {
        let view = unsafe { MapViewOfFile(handle, access, 0, 0, Slot::SIZE) };
        if view.Value.is_null() {
            let error = Error::from_thread();
            unsafe { CloseHandle(handle).ok() };
            return Err(error);
        }
        Ok(Mapping { handle, view, slot: unsafe { Slot::from_raw(view.Value.cast()) } })
    }

    pub fn slot(&self) -> &Slot {
        &self.slot
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        unsafe {
            UnmapViewOfFile(self.view).ok();
            CloseHandle(self.handle).ok();
        }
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
