use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{
    CloseHandle, E_FAIL, ERROR_FILE_NOT_FOUND, FALSE, HANDLE, HLOCAL, HMODULE, LocalFree, TRUE,
    WAIT_OBJECT_0,
};
use windows::Win32::Media::DirectShow::{
    IFilterMapper2, MERIT_DO_NOT_USE, REGFILTER2, REGFILTER2_0, REGFILTER2_0_0, REGFILTERPINS,
    REGPINTYPES,
};
use windows::Win32::Media::KernelStreaming::KSCATEGORY_VIDEO_CAMERA;
use windows::Win32::Media::MediaFoundation::{
    CLSID_FilterMapper2, CLSID_VideoInputDeviceCategory, IMFVirtualCamera, MEDIATYPE_Video,
    MF_VERSION, MFStartup, MFVirtualCameraAccess, MFVirtualCameraAccess_CurrentUser,
    MFVirtualCameraLifetime, MFVirtualCameraLifetime_System, MFVirtualCameraType,
    MFVirtualCameraType_SoftwareCameraSource,
};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows::Win32::Storage::FileSystem::{MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
};
use windows::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleFileNameW, GetModuleHandleExW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32,
    LoadLibraryExW,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ,
    RRF_RT_REG_BINARY, RRF_RT_REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegGetValueW,
    RegSetValueExW,
};
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, GetCurrentProcess, GetExitCodeProcess, INFINITE, OpenProcessToken,
    WaitForSingleObject,
};
use windows::Win32::UI::Shell::{
    FOLDERID_ProgramFiles, FOLDERID_System, FOLDERID_SystemX86, KF_FLAG_DEFAULT,
    SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, SHGetKnownFolderPath, ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
use windows::core::{Error, GUID, HRESULT, HSTRING, Interface, PCWSTR, PWSTR, Result, s, w};

use crate::com::ComApartment;
use crate::users::Users;

const DLL: &str = "akuku-camera.dll";
const DLL32: &str = "akuku-camera32.dll";
const USERS: &str = "Users";
const VIDEO_INPUT_CATEGORY: &str = "{860BB310-5D01-11d0-BD3B-00A0C911CE86}";

type CreateVirtualCamera = unsafe extern "system" fn(
    MFVirtualCameraType,
    MFVirtualCameraLifetime,
    MFVirtualCameraAccess,
    PCWSTR,
    PCWSTR,
    *const GUID,
    u32,
    *mut *mut c_void,
) -> HRESULT;

/// DirectShow COM filter registration (`DllRegisterServer` / `DllUnregisterServer`).
/// Uses `IFilterMapper2::RegisterFilter` into `HKLM` so apps on Windows 10 and 11 —
/// including elevated apps and apps that require `FilterData` — see the Akuku camera.
pub struct DirectShow;

impl DirectShow {
    pub fn register() -> Result<()> {
        let dll = Self::module_path()?;
        let key = Self::class_key();
        Registry::set(&key, None, crate::NAME)?;
        Registry::set(
            &format!("{key}\\InprocServer32"),
            None,
            &dll.to_string_lossy(),
        )?;
        Registry::set(
            &format!("{key}\\InprocServer32"),
            Some("ThreadingModel"),
            "Both",
        )?;

        // regsvr32 initializes STA COM; ComApartment ignores RPC_E_CHANGED_MODE and skips CoUninitialize.
        let _com = ComApartment::enter();
        if let Err(e) = Self::map_filter(true) {
            let _ = Registry::delete(&key);
            return Err(e);
        }
        Ok(())
    }

    pub fn unregister() -> Result<()> {
        let _com = ComApartment::enter();
        let _ = Self::map_filter(false);
        Registry::delete(&Self::class_key())
    }

    /// Removes legacy per-user DirectShow keys in `HKCU` so they do not shadow `HKLM`
    /// registrations that carry `FilterData` in `HKEY_CLASSES_ROOT`.
    pub fn clear_user_keys() {
        for view in ["CLSID", "WOW6432Node\\CLSID"] {
            let _ = Registry::delete_in(
                HKEY_CURRENT_USER,
                &format!(
                    "Software\\Classes\\{view}\\{VIDEO_INPUT_CATEGORY}\\Instance\\{}",
                    crate::CLSID_TEXT
                ),
            );
            let _ = Registry::delete_in(
                HKEY_CURRENT_USER,
                &format!("Software\\Classes\\{view}\\{}", crate::CLSID_TEXT),
            );
        }
    }

    fn clear_machine_keys() {
        for view in ["CLSID", "WOW6432Node\\CLSID"] {
            let _ = Registry::delete(&format!(
                "Software\\Classes\\{view}\\{VIDEO_INPUT_CATEGORY}\\Instance\\{}",
                crate::CLSID_TEXT
            ));
            let _ = Registry::delete(&format!("Software\\Classes\\{view}\\{}", crate::CLSID_TEXT));
        }
    }

    fn map_filter(register: bool) -> Result<()> {
        unsafe {
            let mapper: IFilterMapper2 =
                CoCreateInstance(&CLSID_FilterMapper2, None, CLSCTX_INPROC_SERVER)?;
            let clsid = GUID::from_u128(crate::CLSID);
            if register {
                let name = HSTRING::from(crate::NAME);
                let mut pin_name: Vec<u16> = "Capture".encode_utf16().chain(Some(0)).collect();
                let null_subtype = GUID::zeroed();
                let media_type = REGPINTYPES {
                    clsMajorType: &MEDIATYPE_Video,
                    clsMinorType: &null_subtype,
                };
                let pin = REGFILTERPINS {
                    strName: PWSTR(pin_name.as_mut_ptr()),
                    bRendered: FALSE,
                    bOutput: TRUE,
                    bZero: FALSE,
                    bMany: FALSE,
                    clsConnectsToFilter: std::ptr::null(),
                    strConnectsToPin: PCWSTR::null(),
                    nMediaTypes: 1,
                    lpMediaType: &media_type,
                };
                let rf2 = REGFILTER2 {
                    dwVersion: 1,
                    dwMerit: MERIT_DO_NOT_USE.0 as u32,
                    Anonymous: REGFILTER2_0 {
                        Anonymous1: REGFILTER2_0_0 {
                            cPins: 1,
                            rgPins: &pin,
                        },
                    },
                };
                mapper.RegisterFilter(
                    &clsid,
                    &name,
                    None,
                    &CLSID_VideoInputDeviceCategory,
                    PCWSTR::null(),
                    &rf2,
                )
            } else {
                mapper.UnregisterFilter(&CLSID_VideoInputDeviceCategory, PCWSTR::null(), &clsid)
            }
        }
    }

    fn class_key() -> String {
        format!("Software\\Classes\\CLSID\\{}", crate::CLSID_TEXT)
    }

    fn module_path() -> Result<PathBuf> {
        let mut module = HMODULE::default();
        unsafe {
            GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS
                    | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                PCWSTR(Self::register as *const () as *const u16),
                &mut module,
            )?;
        }
        let mut buf = vec![0u16; 32768];
        let len = unsafe { GetModuleFileNameW(Some(module), &mut buf) } as usize;
        if len == 0 || len >= buf.len() {
            return Err(Error::from(E_FAIL));
        }
        Ok(PathBuf::from(String::from_utf16_lossy(&buf[..len])))
    }

    fn has_filter_data(view: &str) -> bool {
        let key = format!(
            "Software\\Classes\\{view}\\{VIDEO_INPUT_CATEGORY}\\Instance\\{}",
            crate::CLSID_TEXT
        );
        Registry::has_binary(&key, "FilterData")
    }
}

/// Machine-wide camera installation.
///
/// On Windows 10 and 11, the elevated step copies `akuku-camera.dll` (and `akuku-camera32.dll`
/// when present) to Program Files and registers the 64-bit and 32-bit DirectShow filters in
/// `HKLM` via `regsvr32` (`IFilterMapper2::RegisterFilter` with `FilterData`). On Windows 11
/// it also registers the Media Foundation source and adds the per-user virtual camera.
pub struct VirtualCamera;

impl VirtualCamera {
    /// Registers the DirectShow filters in `HKLM` and, on Windows 11, adds the Media Foundation camera.
    pub fn install(program: &Path) -> Result<()> {
        let sid = Self::current_user()?;
        let dll = program.with_file_name(DLL);
        let dll32 = program.with_file_name(DLL32);
        let need_32 = dll32.is_file();
        let dshow_ready = DirectShow::has_filter_data("CLSID")
            && (!need_32 || DirectShow::has_filter_data("WOW6432Node\\CLSID"))
            && Self::machine_copy_matches(&dll, DLL)
            && (!need_32 || Self::machine_copy_matches(&dll32, DLL32));
        let mf_ready = Self::machine_dll().is_some() && Self::users().contains(&sid);
        // Clear legacy HKCU keys before RegisterFilter runs: IFilterMapper2 writes through
        // HKEY_CLASSES_ROOT, which redirects to HKCU if the key already exists there.
        DirectShow::clear_user_keys();
        if !dshow_ready || !mf_ready {
            Self::elevated(program, "install", &sid)?;
        }
        if let Some(create) = Self::api() {
            unsafe { Self::camera(create)?.Start(None)? };
        }
        Ok(())
    }

    pub fn remove(program: &Path) -> Result<()> {
        if let Some(create) = Self::api() {
            // Removing a camera that is already gone fails, which is fine.
            let _ = Self::camera(create).and_then(|camera| unsafe { camera.Remove() });
        }
        let has_machine = Registry::get(&Self::class_key(), None).is_some()
            || Registry::get(
                &format!("Software\\Classes\\CLSID\\{}", crate::CLSID_TEXT),
                None,
            )
            .is_some()
            || Registry::get(
                &format!(
                    "Software\\Classes\\WOW6432Node\\CLSID\\{}",
                    crate::CLSID_TEXT
                ),
                None,
            )
            .is_some();
        if has_machine {
            Self::elevated(program, "remove", &Self::current_user()?)?;
        }
        DirectShow::clear_user_keys();
        Ok(())
    }

    /// The elevated half: copies the camera DLLs to Program Files, registers the 64-bit and
    /// 32-bit DirectShow filters via `regsvr32`, and registers the Media Foundation source.
    pub fn register_machine(program: &Path, sid: &str) -> Result<()> {
        let dir = Self::machine_dir()?;
        std::fs::create_dir_all(&dir).map_err(io)?;
        Files::sweep(&dir);

        let target = Self::copy_dll(&program.with_file_name(DLL), &dir, DLL)?;
        Self::regsvr32(false, false, &target)?;

        let source32 = program.with_file_name(DLL32);
        if source32.is_file() {
            let target32 = Self::copy_dll(&source32, &dir, DLL32)?;
            Self::regsvr32(true, false, &target32)?;
        }

        let key = Self::class_key();
        Registry::set(&key, None, crate::NAME)?;
        Registry::set(&key, Some(USERS), &Self::users().with(sid).text())?;
        Registry::set(
            &format!("{key}\\InprocServer32"),
            None,
            &target.to_string_lossy(),
        )?;
        Registry::set(
            &format!("{key}\\InprocServer32"),
            Some("ThreadingModel"),
            "Both",
        )
    }

    /// The elevated half of removal. The sources stay registered while another user has them.
    pub fn unregister_machine(sid: &str) -> Result<()> {
        let users = Self::users().without(sid);
        if !users.is_empty() {
            return Registry::set(&Self::class_key(), Some(USERS), &users.text());
        }
        let dir = Self::machine_dir()?;
        let dll = dir.join(DLL);
        if dll.is_file() {
            let _ = Self::regsvr32(false, true, &dll);
        }
        let dll32 = dir.join(DLL32);
        if dll32.is_file() {
            let _ = Self::regsvr32(true, true, &dll32);
        }
        DirectShow::clear_machine_keys();
        Registry::delete(&Self::class_key())?;
        Files::sweep(&dir);
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                Files::remove(&entry.path());
            }
        }
        Files::remove(&dir);
        Ok(())
    }

    /// The users who may write frames for the Media Foundation camera.
    pub fn users() -> Users {
        Users::parse(&Registry::get(&Self::class_key(), Some(USERS)).unwrap_or_default())
    }

    fn copy_dll(source: &Path, dir: &Path, name: &str) -> Result<PathBuf> {
        let target = dir.join(name);
        if target.exists() {
            Files::set_aside(&target)?;
        }
        std::fs::copy(source, &target).map_err(io)?;
        Ok(target)
    }

    fn regsvr32(wow64: bool, unregister: bool, dll: &Path) -> Result<()> {
        let folder = if wow64 {
            &FOLDERID_SystemX86
        } else {
            &FOLDERID_System
        };
        let exe = Self::known_folder(folder)?.join("regsvr32.exe");
        let mut cmd = Command::new(&exe);
        cmd.creation_flags(CREATE_NO_WINDOW.0).arg("/s");
        if unregister {
            cmd.arg("/u");
        }
        let status = cmd.arg(dll).status().map_err(io)?;
        if !status.success() {
            return Err(Error::new(
                E_FAIL,
                format!(
                    "regsvr32 ({}) exited with {:?}",
                    if wow64 { "32-bit" } else { "64-bit" },
                    status.code()
                ),
            ));
        }
        Ok(())
    }

    fn current_user() -> Result<String> {
        unsafe {
            let mut token = HANDLE::default();
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
            let mut buf = [0u64; 64];
            let mut len = 0;
            let got = GetTokenInformation(
                token,
                TokenUser,
                Some(buf.as_mut_ptr().cast()),
                (buf.len() * 8) as u32,
                &mut len,
            );
            CloseHandle(token).ok();
            got?;
            let user = &*(buf.as_ptr() as *const TOKEN_USER);
            let mut text = PWSTR::null();
            ConvertSidToStringSidW(user.User.Sid, &mut text)?;
            let sid = text.to_string().map_err(|_| Error::from(E_FAIL));
            LocalFree(Some(HLOCAL(text.0.cast())));
            sid
        }
    }

    fn api() -> Option<CreateVirtualCamera> {
        // System32 only: the install folder, next to akuku.exe, is writable by the user.
        let module =
            unsafe { LoadLibraryExW(w!("mfsensorgroup.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }
                .ok()?;
        let proc = unsafe { GetProcAddress(module, s!("MFCreateVirtualCamera")) }?;
        Some(unsafe {
            std::mem::transmute::<unsafe extern "system" fn() -> isize, CreateVirtualCamera>(proc)
        })
    }

    fn camera(create: CreateVirtualCamera) -> Result<IMFVirtualCamera> {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok();
            MFStartup(MF_VERSION, 0)?;
            let source = HSTRING::from(crate::SOURCE_CLSID_TEXT);
            let name = HSTRING::from(crate::NAME);
            let mut camera = std::ptr::null_mut();
            create(
                MFVirtualCameraType_SoftwareCameraSource,
                MFVirtualCameraLifetime_System,
                MFVirtualCameraAccess_CurrentUser,
                PCWSTR(name.as_ptr()),
                PCWSTR(source.as_ptr()),
                &KSCATEGORY_VIDEO_CAMERA,
                1,
                &mut camera,
            )
            .ok()?;
            Ok(IMFVirtualCamera::from_raw(camera))
        }
    }

    fn known_folder(id: &GUID) -> Result<PathBuf> {
        let path = unsafe { SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None)? };
        let root = unsafe { path.to_string() };
        unsafe { CoTaskMemFree(Some(path.0 as *const _)) };
        Ok(PathBuf::from(root.map_err(|_| Error::from(E_FAIL))?))
    }

    /// Program Files from the shell, not from the environment: the elevated step copies the
    /// DLLs the Frame Server and video apps load here, and a user can set environment variables.
    fn machine_dir() -> Result<PathBuf> {
        Ok(Self::known_folder(&FOLDERID_ProgramFiles)?.join("Akuku"))
    }

    fn class_key() -> String {
        format!("Software\\Classes\\CLSID\\{}", crate::SOURCE_CLSID_TEXT)
    }

    fn machine_dll() -> Option<PathBuf> {
        Registry::get(&format!("{}\\InprocServer32", Self::class_key()), None)
            .map(PathBuf::from)
            .filter(|p| p.is_file())
    }

    fn machine_copy_matches(source: &Path, name: &str) -> bool {
        let read = |path: &Path| std::fs::read(path).ok();
        let Ok(dir) = Self::machine_dir() else {
            return false;
        };
        let copy = dir.join(name);
        copy.is_file() && read(&copy).zip(read(source)).is_some_and(|(a, b)| a == b)
    }

    fn elevated(program: &Path, action: &str, sid: &str) -> Result<()> {
        let file = HSTRING::from(program.as_os_str());
        let args = HSTRING::from(format!("--camera-machine {action} {sid}"));
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS,
            lpVerb: w!("runas"),
            lpFile: PCWSTR(file.as_ptr()),
            lpParameters: PCWSTR(args.as_ptr()),
            nShow: SW_HIDE.0,
            ..Default::default()
        };
        unsafe {
            ShellExecuteExW(&mut info)?;
            let process = info.hProcess;
            let waited = WaitForSingleObject(process, INFINITE);
            let mut code = 1u32;
            GetExitCodeProcess(process, &mut code).ok();
            CloseHandle(process).ok();
            if waited != WAIT_OBJECT_0 || code != 0 {
                return Err(Error::new(
                    E_FAIL,
                    format!("the elevated camera {action} failed ({code})"),
                ));
            }
        }
        Ok(())
    }
}

fn io(e: std::io::Error) -> Error {
    Error::new(E_FAIL, e.to_string())
}

struct Files;

impl Files {
    /// A video app may hold the old DLL loaded. Windows lets a loaded DLL be renamed.
    fn set_aside(path: &Path) -> Result<()> {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("akuku-camera");
        let aside = path.with_file_name(format!("{stem}-{stamp}.old"));
        std::fs::rename(path, &aside).map_err(io)?;
        Files::remove(&aside);
        Ok(())
    }

    fn sweep(dir: &Path) {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries
                .flatten()
                .filter(|e| e.path().extension().is_some_and(|x| x == "old"))
            {
                Files::remove(&entry.path());
            }
        }
    }

    /// A file still in use is renamed first, so that the delete at the next restart never
    /// hits a newer copy installed at the same path.
    fn remove(path: &Path) {
        let gone = if path.is_dir() {
            std::fs::remove_dir(path)
        } else {
            std::fs::remove_file(path)
        };
        if gone.is_err() && path.is_file() && path.extension().is_none_or(|x| x != "old") {
            let _ = Files::set_aside(path);
            return;
        }
        if gone.is_err() && path.exists() {
            let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
            unsafe {
                MoveFileExW(
                    PCWSTR(wide.as_ptr()),
                    PCWSTR::null(),
                    MOVEFILE_DELAY_UNTIL_REBOOT,
                )
                .ok()
            };
        }
    }
}

struct Registry;

impl Registry {
    fn get(key: &str, name: Option<&str>) -> Option<String> {
        let key = HSTRING::from(key);
        let name = name.map(HSTRING::from);
        let mut buf = [0u16; 8192];
        let mut len = (buf.len() * 2) as u32;
        let rc = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                &key,
                name.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr())),
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut len),
            )
        };
        rc.is_ok()
            .then(|| String::from_utf16_lossy(&buf[..(len as usize / 2).saturating_sub(1)]))
    }

    fn has_binary(key: &str, name: &str) -> bool {
        let key = HSTRING::from(key);
        let name = HSTRING::from(name);
        let mut len = 0u32;
        let rc = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                &key,
                &name,
                RRF_RT_REG_BINARY,
                None,
                None,
                Some(&mut len),
            )
        };
        rc.is_ok() && len > 0
    }

    fn set(key: &str, name: Option<&str>, value: &str) -> Result<()> {
        let key = HSTRING::from(key);
        let name = name.map(HSTRING::from);
        let data: Vec<u8> = value
            .encode_utf16()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect();
        let mut handle = HKEY::default();
        unsafe {
            RegCreateKeyExW(
                HKEY_LOCAL_MACHINE,
                &key,
                None,
                None,
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                None,
                &mut handle,
                None,
            )
            .ok()?;
            let rc = RegSetValueExW(
                handle,
                name.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr())),
                None,
                REG_SZ,
                Some(&data),
            );
            RegCloseKey(handle).ok().ok();
            rc.ok()
        }
    }

    fn delete(key: &str) -> Result<()> {
        Self::delete_in(HKEY_LOCAL_MACHINE, key)
    }

    fn delete_in(root: HKEY, key: &str) -> Result<()> {
        let rc = unsafe { RegDeleteTreeW(root, &HSTRING::from(key)) };
        if rc == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            rc.ok()
        }
    }
}
