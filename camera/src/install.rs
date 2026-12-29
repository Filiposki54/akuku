use std::path::Path;

#[cfg(windows)]
use std::ffi::c_void;
#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
use std::path::PathBuf;
#[cfg(windows)]
use std::process::Command;
#[cfg(windows)]
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(windows)]
use windows::Win32::Foundation::{
    CloseHandle, E_ACCESSDENIED, E_FAIL, ERROR_FILE_NOT_FOUND, FALSE, HANDLE, HLOCAL, HMODULE,
    LocalFree, TRUE,
};
#[cfg(windows)]
use windows::Win32::Media::DirectShow::{
    IFilterMapper2, MERIT_DO_NOT_USE, REGFILTER2, REGFILTER2_0, REGFILTER2_0_0, REGFILTERPINS,
    REGPINTYPES,
};
#[cfg(windows)]
use windows::Win32::Media::KernelStreaming::KSCATEGORY_VIDEO_CAMERA;
#[cfg(windows)]
use windows::Win32::Media::MediaFoundation::{
    CLSID_FilterMapper2, CLSID_VideoInputDeviceCategory, IMFVirtualCamera, MEDIATYPE_Video,
    MF_VERSION, MFStartup, MFVirtualCameraAccess, MFVirtualCameraAccess_CurrentUser,
    MFVirtualCameraLifetime, MFVirtualCameraLifetime_System, MFVirtualCameraType,
    MFVirtualCameraType_SoftwareCameraSource,
};
#[cfg(windows)]
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
#[cfg(windows)]
use windows::Win32::Security::{
    DuplicateTokenEx, GetTokenInformation, SecurityImpersonation, TOKEN_ADJUST_DEFAULT,
    TOKEN_ADJUST_SESSIONID, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_ELEVATION, TOKEN_QUERY,
    TOKEN_USER, TokenElevation, TokenPrimary, TokenUser,
};
#[cfg(windows)]
use windows::Win32::Storage::FileSystem::{MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW};
#[cfg(windows)]
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
};
#[cfg(windows)]
use windows::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleFileNameW, GetModuleHandleExW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32,
    LoadLibraryExW,
};
#[cfg(windows)]
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ,
    RRF_RT_REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegGetValueW, RegSetValueExW,
};
#[cfg(windows)]
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, CreateProcessWithTokenW, GetCurrentProcess, LOGON_WITH_PROFILE, OpenProcess,
    OpenProcessToken, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION, STARTUPINFOW,
};
#[cfg(windows)]
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_LocalAppData, FOLDERID_ProgramFiles, FOLDERID_Programs,
    FOLDERID_System, FOLDERID_SystemX86, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
};
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId};
#[cfg(windows)]
use windows::core::{Error, GUID, HRESULT, HSTRING, Interface, PCWSTR, PWSTR, Result, s, w};

#[cfg(windows)]
use crate::com::ComApartment;
#[cfg(windows)]
use crate::users::Users;

const PROGRAM: &str = "akuku.exe";
#[cfg(windows)]
const DLL: &str = "akuku-camera.dll";
#[cfg(windows)]
const DLL32: &str = "akuku-camera32.dll";
#[cfg(windows)]
const USERS: &str = "Users";
/// The first Windows 11 build, and the first with Media Foundation virtual cameras.
#[cfg(windows)]
const WINDOWS_11: u32 = 22000;
#[cfg(windows)]
const LEGACY_UNINST: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Akuku";
#[cfg(windows)]
const VIDEO_INPUT_CATEGORY: &str = "{860BB310-5D01-11d0-BD3B-00A0C911CE86}";

#[cfg(windows)]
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
/// Uses `IFilterMapper2::RegisterFilter` into `HKLM` so every app, including elevated apps and
/// apps that require `FilterData`, sees the Akuku camera.
#[cfg(windows)]
pub struct DirectShow;

#[cfg(windows)]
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
}

/// Machine-wide camera installation from the ACL-protected `Program Files\Akuku` directory.
///
/// The installer runs elevated (`RequestExecutionLevel admin`) and invokes `akuku.exe` directly
/// from `Program Files\Akuku` without self-elevation (`runas`) or copying DLLs out of a
/// user-writable directory.
pub struct VirtualCamera;

impl VirtualCamera {
    /// True when `file` is directly inside `expected_dir` with exact filename `expected_name`.
    /// Expects canonicalized absolute drive paths (with or without Windows `\\?\` verbatim
    /// prefix); rejects UNC paths, relative paths, traversal segments, subdirectories, and
    /// prefix lookalikes such as `C:\Program Files\AkukuEvil`.
    pub fn is_trusted_file(file: &Path, expected_dir: &Path, expected_name: &str) -> bool {
        let Some((file_drive, file_parts)) = Self::split_drive_path(file) else {
            return false;
        };
        let Some((dir_drive, dir_parts)) = Self::split_drive_path(expected_dir) else {
            return false;
        };
        if dir_parts.is_empty()
            || !file_drive.eq_ignore_ascii_case(&dir_drive)
            || file_parts.len() != dir_parts.len() + 1
        {
            return false;
        }
        let Some((name, parent)) = file_parts.split_last() else {
            return false;
        };
        parent
            .iter()
            .zip(&dir_parts)
            .all(|(a, b)| a.eq_ignore_ascii_case(b))
            && name.eq_ignore_ascii_case(expected_name)
    }

    /// True when `program` is `akuku.exe` directly inside `expected_dir`.
    pub fn is_trusted_program(program: &Path, expected_dir: &Path) -> bool {
        Self::is_trusted_file(program, expected_dir, PROGRAM)
    }

    fn split_drive_path(path: &Path) -> Option<(u8, Vec<&str>)> {
        let raw = path.to_str()?;
        let stripped = raw.strip_prefix(r"\\?\").unwrap_or(raw);
        if stripped.starts_with(r"\\") || stripped.starts_with("//") {
            return None;
        }
        let bytes = stripped.as_bytes();
        if bytes.len() < 3
            || !bytes[0].is_ascii_alphabetic()
            || bytes[1] != b':'
            || !matches!(bytes[2], b'\\' | b'/')
        {
            return None;
        }
        let drive = bytes[0];
        let mut parts = Vec::new();
        for part in stripped[3..].split(['\\', '/']) {
            if part.is_empty() {
                continue;
            }
            if part == "." || part == ".." {
                return None;
            }
            parts.push(part);
        }
        Some((drive, parts))
    }
}

#[cfg(windows)]
impl VirtualCamera {
    /// Registers the 64-bit and 32-bit DirectShow filters in `HKLM`. On Windows 11 it also
    /// registers the Media Foundation source and starts the virtual camera; Windows 10 has no
    /// Media Foundation virtual cameras. Caller must run elevated from `Program Files\Akuku`.
    pub fn install(program: &Path) -> Result<()> {
        let create = Self::api();
        if create.is_none() && Self::windows_build() >= WINDOWS_11 {
            return Err(Error::new(E_FAIL, "Windows 11 offers no virtual cameras"));
        }
        let dir = Self::verified_machine_dir(program)?;
        let sid = Self::current_user()?;
        // Clear legacy HKCU keys before RegisterFilter runs: IFilterMapper2 writes through
        // HKEY_CLASSES_ROOT, which redirects to HKCU if the key already exists there.
        DirectShow::clear_user_keys();
        Files::sweep(&dir);

        let dll = Self::verified_dll(&dir, DLL)?;
        Self::regsvr32(false, false, &dll)?;

        if dir.join(DLL32).is_file() {
            let dll32 = Self::verified_dll(&dir, DLL32)?;
            Self::regsvr32(true, false, &dll32)?;
        }

        let Some(create) = create else {
            return Ok(());
        };
        let key = Self::class_key();
        let mut users = Self::users().with(&sid);
        if let Some(shell_sid) = Self::shell_user() {
            users = users.with(&shell_sid);
        }
        Registry::set(&key, None, crate::NAME)?;
        Registry::set(&key, Some(USERS), &users.text())?;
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
        unsafe { Self::camera(create)?.Start(None)? };
        Ok(())
    }

    /// Unregisters the virtual camera and DirectShow filters during per-machine uninstall.
    /// Caller must run elevated from `Program Files\Akuku`.
    pub fn remove(program: &Path) -> Result<()> {
        let dir = Self::verified_machine_dir(program)?;
        if let Some(create) = Self::api() {
            // Removing a camera that is already gone fails, which is fine.
            let _ = Self::camera(create).and_then(|camera| unsafe { camera.Remove() });
        }
        if let Ok(dll) = Self::verified_dll(&dir, DLL) {
            let _ = Self::regsvr32(false, true, &dll);
            Files::remove(&dll);
        }
        if let Ok(dll32) = Self::verified_dll(&dir, DLL32) {
            let _ = Self::regsvr32(true, true, &dll32);
            Files::remove(&dll32);
        }
        DirectShow::clear_machine_keys();
        let _ = Registry::delete(&Self::class_key());
        DirectShow::clear_user_keys();
        Files::sweep(&dir);
        Ok(())
    }

    /// Launches `Program Files\Akuku\akuku.exe` using the non-elevated desktop shell's primary
    /// token so an elevated installer never leaves the desktop app running as Administrator.
    pub fn launch_unelevated(program: &Path) -> Result<()> {
        let dir = Self::verified_machine_dir(program)?;
        let shell = unsafe { GetShellWindow() };
        if shell.0.is_null() {
            return Err(Error::new(E_FAIL, "no desktop shell available"));
        }
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(shell, Some(&mut pid)) };
        if pid == 0 {
            return Err(Error::new(E_FAIL, "desktop shell pid unavailable"));
        }

        let shell_proc = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)? };
        let mut shell_token = HANDLE::default();
        let opened = unsafe { OpenProcessToken(shell_proc, TOKEN_DUPLICATE, &mut shell_token) };
        let _ = unsafe { CloseHandle(shell_proc) };
        opened?;

        let mut primary = HANDLE::default();
        let duplicated = unsafe {
            DuplicateTokenEx(
                shell_token,
                TOKEN_ASSIGN_PRIMARY
                    | TOKEN_DUPLICATE
                    | TOKEN_QUERY
                    | TOKEN_ADJUST_DEFAULT
                    | TOKEN_ADJUST_SESSIONID,
                None,
                SecurityImpersonation,
                TokenPrimary,
                &mut primary,
            )
        };
        let _ = unsafe { CloseHandle(shell_token) };
        duplicated?;

        let exe = HSTRING::from(dir.join(PROGRAM).as_os_str());
        let cwd = HSTRING::from(dir.as_os_str());
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            ..Default::default()
        };
        let mut info = PROCESS_INFORMATION::default();
        let created = unsafe {
            CreateProcessWithTokenW(
                primary,
                LOGON_WITH_PROFILE,
                PCWSTR(exe.as_ptr()),
                None,
                PROCESS_CREATION_FLAGS(0),
                None,
                PCWSTR(cwd.as_ptr()),
                &startup,
                &mut info,
            )
        };
        let _ = unsafe { CloseHandle(primary) };
        created?;
        let _ = unsafe { CloseHandle(info.hProcess) };
        let _ = unsafe { CloseHandle(info.hThread) };
        Ok(())
    }

    /// The users who may write frames for the Media Foundation camera.
    pub fn users() -> Users {
        Users::parse(&Registry::get(&Self::class_key(), Some(USERS)).unwrap_or_default())
    }

    /// Cleans up a confirmed legacy per-user install (`%LOCALAPPDATA%\Programs\Akuku`, per-user
    /// shortcuts, `HKCU` uninstall entry, and `HKCU` DirectShow camera keys) from the
    /// non-elevated user process on startup.
    ///
    /// Running strictly when unprivileged and launched from `Program Files\Akuku` avoids elevated
    /// filesystem deletes inside user-writable directories (TOCTOU/junction risks) and targets the
    /// actual signed-in user even after over-the-shoulder UAC elevation.
    pub fn cleanup_legacy_user_install() {
        let Ok(program) = std::env::current_exe() else {
            return;
        };
        if Self::verified_machine_dir(&program).is_err() || Self::is_elevated() {
            return;
        }
        // Always clear legacy HKCU DirectShow keys for the signed-in user so they never shadow
        // machine-wide HKLM registrations carrying FilterData.
        DirectShow::clear_user_keys();

        let has_legacy_uninst =
            Registry::get_in(HKEY_CURRENT_USER, LEGACY_UNINST, Some("DisplayVersion")).is_some();
        let legacy_dir = Self::known_folder(&FOLDERID_LocalAppData)
            .ok()
            .map(|dir| dir.join("Programs").join("Akuku"))
            .filter(|dir| {
                std::fs::symlink_metadata(dir).is_ok_and(|meta| meta.file_type().is_dir())
                    && (dir.join(PROGRAM).is_file() || dir.join("uninstall.exe").is_file())
            });
        if !has_legacy_uninst && legacy_dir.is_none() {
            return;
        }

        let _ = Registry::delete_in(HKEY_CURRENT_USER, LEGACY_UNINST);
        if let Ok(programs) = Self::known_folder(&FOLDERID_Programs) {
            let _ = std::fs::remove_file(programs.join("Akuku.lnk"));
        }
        if let Ok(desktop) = Self::known_folder(&FOLDERID_Desktop) {
            let _ = std::fs::remove_file(desktop.join("Akuku.lnk"));
        }
        if let Some(dir) = legacy_dir {
            Self::stop_legacy_adb(&dir);
            Self::remove_legacy_files(&dir);
        }
    }

    fn stop_legacy_adb(dir: &Path) {
        if !dir.join("adb.exe").is_file() {
            return;
        }
        let Ok(system) = Self::known_folder(&FOLDERID_System) else {
            return;
        };
        let ps = system
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe");
        let _ = Command::new(ps)
            .creation_flags(CREATE_NO_WINDOW.0)
            .env("AKUKU_DIR", dir)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Get-Process adb -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq (Join-Path $env:AKUKU_DIR 'adb.exe') } | ForEach-Object { $_.Kill(); $_.WaitForExit(5000) | Out-Null }",
            ])
            .status();
    }

    /// Removes only known Akuku files from a confirmed legacy per-user folder and removes empty
    /// directories non-recursively so unrelated user files are preserved.
    /// Keep `KNOWN_FILES`, `KNOWN_PREFIXES`, and `KNOWN_LICENSES` aligned with `packaging/windows.sh`.
    fn remove_legacy_files(dir: &Path) {
        const KNOWN_FILES: &[&str] = &[
            "akuku.exe",
            "akuku-camera.dll",
            "akuku-camera32.dll",
            "uninstall.exe",
            "akuku.ico",
            "LICENSE",
            "THIRD-PARTY.md",
            "adb.exe",
            "AdbWinApi.dll",
            "AdbWinUsbApi.dll",
            "scrcpy.exe",
            "scrcpy-server",
            "SDL3.dll",
            "libusb-1.0.dll",
        ];
        const KNOWN_PREFIXES: &[&str] = &[
            "akuku-camera-",
            "akuku-camera32-",
            "avcodec-",
            "avformat-",
            "avutil-",
            "swresample-",
            "swscale-",
        ];
        const KNOWN_LICENSES: &[&str] = &[
            "GPL-3.0.txt",
            "LGPL-2.1.txt",
            "LGPL-3.0.txt",
            "scrcpy-Apache-2.0.txt",
            "SDL3-zlib.txt",
            "OFL-DelaGothicOne.txt",
            "OFL-DMMono.txt",
            "OFL-Inter.txt",
            "OFL-NotoSansJP.txt",
            "LICENSE-BlazeFace.txt",
            "LICENSE-SelfieSegmentation.txt",
            "android-platform-tools-NOTICE.txt",
            "RUST-LIBRARIES.txt",
        ];

        let licenses = dir.join("licenses");
        if std::fs::symlink_metadata(&licenses).is_ok_and(|meta| meta.file_type().is_dir()) {
            for name in KNOWN_LICENSES {
                let _ = std::fs::remove_file(licenses.join(name));
            }
            let _ = std::fs::remove_dir(&licenses);
        }
        for name in KNOWN_FILES {
            let _ = std::fs::remove_file(dir.join(name));
        }
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                    continue;
                };
                let is_known_dll = (name.ends_with(".dll") || name.ends_with(".old"))
                    && KNOWN_PREFIXES.iter().any(|prefix| name.starts_with(prefix));
                if is_known_dll {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
        let _ = std::fs::remove_dir(dir);
    }

    fn is_elevated() -> bool {
        unsafe {
            let mut token = HANDLE::default();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
                return true;
            }
            let mut elevation = TOKEN_ELEVATION::default();
            let mut len = 0u32;
            let got = GetTokenInformation(
                token,
                TokenElevation,
                Some((&mut elevation as *mut TOKEN_ELEVATION).cast()),
                size_of::<TOKEN_ELEVATION>() as u32,
                &mut len,
            );
            let _ = CloseHandle(token);
            got.is_err() || elevation.TokenIsElevated != 0
        }
    }

    /// Verifies that `program` resolves to `Program Files\Akuku\akuku.exe` (following symlinks
    /// and junctions via `canonicalize`) and returns the clean non-verbatim directory path.
    fn verified_machine_dir(program: &Path) -> Result<PathBuf> {
        let dir = Self::machine_dir()?;
        let canon_dir = std::fs::canonicalize(&dir).map_err(io)?;
        let canon_prog = std::fs::canonicalize(program).map_err(io)?;
        if !Self::is_trusted_program(&canon_prog, &canon_dir) {
            return Err(Error::new(
                E_ACCESSDENIED,
                "Akuku camera registration is only allowed from Program Files\\Akuku",
            ));
        }
        Ok(dir)
    }

    /// Verifies that `dir\name` resolves to a real file directly inside `dir` (not a symlink or
    /// junction escaping `Program Files\Akuku`) and returns the clean non-verbatim DLL path.
    fn verified_dll(dir: &Path, name: &str) -> Result<PathBuf> {
        let path = dir.join(name);
        let canon_dir = std::fs::canonicalize(dir).map_err(io)?;
        let canon_dll = std::fs::canonicalize(&path).map_err(io)?;
        if !Self::is_trusted_file(&canon_dll, &canon_dir, name) {
            return Err(Error::new(
                E_ACCESSDENIED,
                format!("refusing to register untrusted {name}"),
            ));
        }
        Ok(path)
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
            let sid = Self::token_user_sid(token);
            CloseHandle(token).ok();
            sid
        }
    }

    fn shell_user() -> Option<String> {
        unsafe {
            let shell = GetShellWindow();
            if shell.0.is_null() {
                return None;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(shell, Some(&mut pid));
            if pid == 0 {
                return None;
            }
            let proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let mut token = HANDLE::default();
            let opened = OpenProcessToken(proc, TOKEN_QUERY, &mut token);
            let _ = CloseHandle(proc);
            opened.ok()?;
            let sid = Self::token_user_sid(token).ok();
            let _ = CloseHandle(token);
            sid
        }
    }

    unsafe fn token_user_sid(token: HANDLE) -> Result<String> {
        let mut buf = [0u64; 64];
        let mut len = 0;
        unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                Some(buf.as_mut_ptr().cast()),
                (buf.len() * 8) as u32,
                &mut len,
            )?;
            let user = &*(buf.as_ptr() as *const TOKEN_USER);
            let mut text = PWSTR::null();
            ConvertSidToStringSidW(user.User.Sid, &mut text)?;
            let sid = text.to_string().map_err(|_| Error::from(E_FAIL));
            LocalFree(Some(HLOCAL(text.0.cast())));
            sid
        }
    }

    fn windows_build() -> u32 {
        let key = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
        Registry::get(key, Some("CurrentBuildNumber"))
            .and_then(|build| build.parse().ok())
            .unwrap_or(WINDOWS_11)
    }

    fn api() -> Option<CreateVirtualCamera> {
        // System32 only: never resolve system DLLs from the application directory.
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

    /// Program Files from the shell, not from the environment: a user can set environment
    /// variables, while `SHGetKnownFolderPath` resolves the real ACL-protected directory.
    fn machine_dir() -> Result<PathBuf> {
        Ok(Self::known_folder(&FOLDERID_ProgramFiles)?.join("Akuku"))
    }

    fn class_key() -> String {
        format!("Software\\Classes\\CLSID\\{}", crate::SOURCE_CLSID_TEXT)
    }
}

#[cfg(windows)]
fn io(e: std::io::Error) -> Error {
    Error::new(E_FAIL, e.to_string())
}

#[cfg(windows)]
struct Files;

#[cfg(windows)]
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
            if let Err(e) = unsafe {
                MoveFileExW(
                    PCWSTR(wide.as_ptr()),
                    PCWSTR::null(),
                    MOVEFILE_DELAY_UNTIL_REBOOT,
                )
            } {
                eprintln!("Akuku camera: MoveFileExW({}): {e}", path.display());
            }
        }
    }
}

#[cfg(windows)]
struct Registry;

#[cfg(windows)]
impl Registry {
    fn get(key: &str, name: Option<&str>) -> Option<String> {
        Self::get_in(HKEY_LOCAL_MACHINE, key, name)
    }

    fn get_in(root: HKEY, key: &str, name: Option<&str>) -> Option<String> {
        let key = HSTRING::from(key);
        let name = name.map(HSTRING::from);
        let mut buf = [0u16; 8192];
        let mut len = (buf.len() * 2) as u32;
        let rc = unsafe {
            RegGetValueW(
                root,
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

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::VirtualCamera;

    #[test]
    fn trusted_install_path_rejects_untrusted_locations_and_traversals() {
        let dir = Path::new(r"C:\Program Files\Akuku");
        let verbatim_dir = Path::new(r"\\?\C:\Program Files\Akuku");

        for ok in [
            r"C:\Program Files\Akuku\akuku.exe",
            r"\\?\C:\Program Files\Akuku\akuku.exe",
            r"c:\program files\akuku\AKUKU.EXE",
            r"C:/Program Files/Akuku/akuku.exe",
        ] {
            assert!(
                VirtualCamera::is_trusted_program(Path::new(ok), dir),
                "expected trusted: {ok}"
            );
            assert!(
                VirtualCamera::is_trusted_program(Path::new(ok), verbatim_dir),
                "expected trusted against verbatim dir: {ok}"
            );
        }

        assert!(VirtualCamera::is_trusted_file(
            Path::new(r"\\?\C:\Program Files\Akuku\akuku-camera.dll"),
            verbatim_dir,
            "akuku-camera.dll"
        ));
        assert!(!VirtualCamera::is_trusted_file(
            Path::new(r"\\?\C:\Program Files\Akuku\evil.dll"),
            verbatim_dir,
            "akuku-camera.dll"
        ));

        for bad in [
            r"C:\Temp\Programs\Akuku\akuku.exe",
            r"C:\Program Files\AkukuEvil\akuku.exe",
            r"C:\Program Files\Akuku\sub\akuku.exe",
            r"C:\Program Files\Akuku\..\Temp\akuku.exe",
            r"C:\Program Files\Akuku\.\akuku.exe",
            r"C:\Program Files\Akuku\other.exe",
            r"D:\Program Files\Akuku\akuku.exe",
            r"\\server\share\Program Files\Akuku\akuku.exe",
            r"\\?\UNC\server\share\Program Files\Akuku\akuku.exe",
            r"Program Files\Akuku\akuku.exe",
            r"C:Program Files\Akuku\akuku.exe",
            r"",
        ] {
            assert!(
                !VirtualCamera::is_trusted_program(Path::new(bad), dir),
                "expected untrusted: {bad}"
            );
        }

        assert!(!VirtualCamera::is_trusted_program(
            Path::new(r"C:\akuku.exe"),
            Path::new(r"C:\")
        ));
    }
}
