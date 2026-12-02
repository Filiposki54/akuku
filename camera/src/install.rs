use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{CloseHandle, E_FAIL, ERROR_FILE_NOT_FOUND, HANDLE, HLOCAL, LocalFree, WAIT_OBJECT_0};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows::Win32::Media::KernelStreaming::KSCATEGORY_VIDEO_CAMERA;
use windows::Win32::Media::MediaFoundation::{
    IMFVirtualCamera, MF_VERSION, MFStartup, MFVirtualCameraAccess, MFVirtualCameraAccess_CurrentUser,
    MFVirtualCameraLifetime, MFVirtualCameraLifetime_System, MFVirtualCameraType, MFVirtualCameraType_SoftwareCameraSource,
};
use windows::Win32::Storage::FileSystem::{MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_SZ, RegCloseKey, RegCreateKeyExW,
    RegDeleteTreeW, RegGetValueW, RegSetValueExW,
};
use windows::Win32::System::Threading::{GetCurrentProcess, GetExitCodeProcess, INFINITE, OpenProcessToken, WaitForSingleObject};
use windows::Win32::UI::Shell::{
    FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, SHGetKnownFolderPath, ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
use windows::core::{Error, GUID, HRESULT, HSTRING, Interface, PCWSTR, PWSTR, Result, s, w};

use crate::users::Users;

const DLL: &str = "akuku-camera.dll";
const USERS: &str = "Users";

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

/// The Windows 11 camera that Media Foundation apps such as Discord list. The Frame Server
/// service loads its source, so the source needs a machine-wide registration, which an
/// elevated copy of this program writes. The camera itself belongs to the signed-in user.
pub struct VirtualCamera;

impl VirtualCamera {
    /// Registers the source and adds the camera. Does nothing before Windows 11.
    pub fn install(program: &Path) -> Result<()> {
        let Some(create) = Self::api() else { return Ok(()) };
        let sid = Self::current_user()?;
        let dll = program.with_file_name(DLL);
        if !Self::machine_copy_matches(&dll) || !Self::users().contains(&sid) {
            Self::elevated(program, "install", &sid)?;
        }
        unsafe { Self::camera(create)?.Start(None) }
    }

    pub fn remove(program: &Path) -> Result<()> {
        if let Some(create) = Self::api() {
            // Removing a camera that is already gone fails, which is fine.
            let _ = Self::camera(create).and_then(|camera| unsafe { camera.Remove() });
        }
        if Registry::get(&Self::class_key(), None).is_some() {
            Self::elevated(program, "remove", &Self::current_user()?)?;
        }
        Ok(())
    }

    /// The elevated half: copies the source to Program Files, registers it for the machine
    /// and adds `sid` to the users who may feed it.
    pub fn register_machine(program: &Path, sid: &str) -> Result<()> {
        let source = program.with_file_name(DLL);
        let dir = Self::machine_dir()?;
        std::fs::create_dir_all(&dir).map_err(io)?;
        Files::sweep(&dir);
        let target = dir.join(DLL);
        if target.exists() {
            Files::set_aside(&target)?;
        }
        std::fs::copy(&source, &target).map_err(io)?;
        let key = Self::class_key();
        Registry::set(&key, None, "Akuku")?;
        Registry::set(&key, Some(USERS), &Self::users().with(sid).text())?;
        Registry::set(&format!("{key}\\InprocServer32"), None, &target.to_string_lossy())?;
        Registry::set(&format!("{key}\\InprocServer32"), Some("ThreadingModel"), "Both")
    }

    /// The elevated half of removal. The source stays registered while another user has it.
    pub fn unregister_machine(sid: &str) -> Result<()> {
        let users = Self::users().without(sid);
        if !users.is_empty() {
            return Registry::set(&Self::class_key(), Some(USERS), &users.text());
        }
        Registry::delete(&Self::class_key())?;
        let dir = Self::machine_dir()?;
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

    fn current_user() -> Result<String> {
        unsafe {
            let mut token = HANDLE::default();
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
            let mut buf = [0u64; 64];
            let mut len = 0;
            let got = GetTokenInformation(token, TokenUser, Some(buf.as_mut_ptr().cast()), (buf.len() * 8) as u32, &mut len);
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
        let module = unsafe { LoadLibraryExW(w!("mfsensorgroup.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }.ok()?;
        let proc = unsafe { GetProcAddress(module, s!("MFCreateVirtualCamera")) }?;
        Some(unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, CreateVirtualCamera>(proc) })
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

    /// Program Files from the shell, not from the environment: the elevated step copies the
    /// DLL the Frame Server loads here, and a user can set environment variables.
    fn machine_dir() -> Result<PathBuf> {
        let path = unsafe { SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, None)? };
        let root = unsafe { path.to_string() };
        unsafe { CoTaskMemFree(Some(path.0 as *const _)) };
        Ok(PathBuf::from(root.map_err(|_| Error::from(E_FAIL))?).join("Akuku"))
    }

    fn class_key() -> String {
        format!("Software\\Classes\\CLSID\\{}", crate::SOURCE_CLSID_TEXT)
    }

    fn machine_dll() -> Option<PathBuf> {
        Registry::get(&format!("{}\\InprocServer32", Self::class_key()), None).map(PathBuf::from).filter(|p| p.is_file())
    }

    fn machine_copy_matches(dll: &Path) -> bool {
        let read = |path: &Path| std::fs::read(path).ok();
        Self::machine_dll().and_then(|copy| Some(read(&copy)? == read(dll)?)).unwrap_or(false)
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
                return Err(Error::new(E_FAIL, format!("the elevated camera {action} failed ({code})")));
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
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
        let aside = path.with_file_name(format!("akuku-camera-{stamp}.old"));
        std::fs::rename(path, &aside).map_err(io)?;
        Files::remove(&aside);
        Ok(())
    }

    fn sweep(dir: &Path) {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "old")) {
                Files::remove(&entry.path());
            }
        }
    }

    /// A file still in use is renamed first, so that the delete at the next restart never
    /// hits a newer copy installed at the same path.
    fn remove(path: &Path) {
        let gone = if path.is_dir() { std::fs::remove_dir(path) } else { std::fs::remove_file(path) };
        if gone.is_err() && path.is_file() && path.extension().is_none_or(|x| x != "old") {
            let _ = Files::set_aside(path);
            return;
        }
        if gone.is_err() && path.exists() {
            let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
            unsafe { MoveFileExW(PCWSTR(wide.as_ptr()), PCWSTR::null(), MOVEFILE_DELAY_UNTIL_REBOOT).ok() };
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
        rc.is_ok().then(|| String::from_utf16_lossy(&buf[..(len as usize / 2).saturating_sub(1)]))
    }

    fn set(key: &str, name: Option<&str>, value: &str) -> Result<()> {
        let key = HSTRING::from(key);
        let name = name.map(HSTRING::from);
        let data: Vec<u8> = value.encode_utf16().chain(Some(0)).flat_map(u16::to_le_bytes).collect();
        let mut handle = HKEY::default();
        unsafe {
            RegCreateKeyExW(HKEY_LOCAL_MACHINE, &key, None, None, REG_OPTION_NON_VOLATILE, KEY_WRITE, None, &mut handle, None).ok()?;
            let rc = RegSetValueExW(handle, name.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr())), None, REG_SZ, Some(&data));
            RegCloseKey(handle).ok().ok();
            rc.ok()
        }
    }

    fn delete(key: &str) -> Result<()> {
        let rc = unsafe { RegDeleteTreeW(HKEY_LOCAL_MACHINE, &HSTRING::from(key)) };
        if rc == ERROR_FILE_NOT_FOUND { Ok(()) } else { rc.ok() }
    }
}
