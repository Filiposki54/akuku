use std::ffi::c_void;

use windows::Win32::Foundation::{
    CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_POINTER, S_FALSE,
};
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize, IClassFactory, IClassFactory_Impl,
};
use windows::core::{BOOL, GUID, HRESULT, IUnknown, Interface, Ref, Result, implement};

use crate::filter::Filter;
use crate::source::Activate;

/// A COM object used from any thread. DirectShow graphs and Media Foundation are free-threaded.
#[derive(Clone)]
pub struct Agile<T>(pub T);
unsafe impl<T> Send for Agile<T> {}
unsafe impl<T> Sync for Agile<T> {}

/// RAII guard for COM initialization on a streaming thread. Only calls `CoUninitialize`
/// if `CoInitializeEx` succeeded (`S_OK` or `S_FALSE`), and drops after COM handles.
pub struct ComApartment(bool);

impl ComApartment {
    pub fn enter() -> Self {
        Self(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

#[derive(Clone, Copy)]
enum Class {
    Filter,
    Source,
}

impl Class {
    fn find(clsid: GUID) -> Option<Class> {
        match clsid.to_u128() {
            crate::CLSID => Some(Class::Filter),
            crate::SOURCE_CLSID => Some(Class::Source),
            _ => None,
        }
    }

    fn create(self) -> Result<IUnknown> {
        match self {
            Class::Filter => Filter::create().cast(),
            Class::Source => Activate::create(),
        }
    }
}

#[implement(IClassFactory)]
struct Factory(Class);

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<IUnknown>,
        iid: *const GUID,
        out: *mut *mut c_void,
    ) -> Result<()> {
        if out.is_null() || iid.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe { *out = std::ptr::null_mut() };
        if !outer.is_null() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        unsafe { self.0.create()?.query(iid, out).ok() }
    }

    fn LockServer(&self, _lock: BOOL) -> Result<()> {
        Ok(())
    }
}

#[unsafe(no_mangle)]
extern "system" fn DllGetClassObject(
    clsid: *const GUID,
    iid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    if clsid.is_null() || iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = std::ptr::null_mut() };
    let Some(class) = Class::find(unsafe { *clsid }) else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let factory: IClassFactory = Factory(class).into();
    unsafe { factory.query(iid, out) }
}

#[unsafe(no_mangle)]
extern "system" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

#[unsafe(no_mangle)]
extern "system" fn DllRegisterServer() -> HRESULT {
    match crate::install::DirectShow::register() {
        Ok(()) => windows::Win32::Foundation::S_OK,
        Err(e) => e.code(),
    }
}

#[unsafe(no_mangle)]
extern "system" fn DllUnregisterServer() -> HRESULT {
    match crate::install::DirectShow::unregister() {
        Ok(()) => windows::Win32::Foundation::S_OK,
        Err(e) => e.code(),
    }
}
