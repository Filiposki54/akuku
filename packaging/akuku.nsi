Unicode true
ManifestDPIAware true
RequestExecutionLevel user
SetCompressor /SOLID lzma
!include FileFunc.nsh
!include LogicLib.nsh
!include WinVer.nsh

!define UNINST "Software\Microsoft\Windows\CurrentVersion\Uninstall\Akuku"
!define CAMERA "Software\Classes\CLSID\${CAMERA_CLSID}"
!define CAMERA_INSTANCE "Software\Classes\CLSID\{860BB310-5D01-11d0-BD3B-00A0C911CE86}\Instance\${CAMERA_CLSID}"
Name "Akuku"
Caption "Akuku ${VERSION}"
OutFile "${OUT}"
InstallDir "$LOCALAPPDATA\Programs\Akuku"
BrandingText "Akuku ${VERSION}"
Icon "${SRC}\akuku.ico"
UninstallIcon "${SRC}\akuku.ico"
ShowInstDetails nevershow
ShowUninstDetails nevershow
AutoCloseWindow true
VIProductVersion "${VERSION}.0"
VIAddVersionKey ProductName "Akuku"
VIAddVersionKey FileDescription "Akuku setup"
VIAddVersionKey FileVersion "${VERSION}"
VIAddVersionKey ProductVersion "${VERSION}"
VIAddVersionKey LegalCopyright "Filiposki54, MIT license"

!macro RegisterCamera DLL
  WriteRegStr HKCU "${CAMERA}" "" "Akuku"
  WriteRegStr HKCU "${CAMERA}\InprocServer32" "" "$INSTDIR\${DLL}"
  WriteRegStr HKCU "${CAMERA}\InprocServer32" ThreadingModel "Both"
  WriteRegStr HKCU "${CAMERA_INSTANCE}" FriendlyName "Akuku"
  WriteRegStr HKCU "${CAMERA_INSTANCE}" CLSID "${CAMERA_CLSID}"
!macroend
Function .onInit
  ${WinVerGetBuild} $0
  ${If} $0 < 22000
    MessageBox MB_OK|MB_ICONSTOP "Akuku needs Windows 11." /SD IDOK
    Abort
  ${EndIf}
FunctionEnd

; The adb server that Akuku started keeps running after Akuku quits and holds adb.exe and its DLLs
; open, so an update could not replace them and the uninstaller could not delete them.
; Only the adb.exe in this folder is stopped: `adb kill-server` would also stop the adb server of
; another tool, such as Android Studio. The folder goes in through the environment, so a quote in
; the user name cannot break the command.
!macro StopAdb
  ${If} ${FileExists} "$INSTDIR\adb.exe"
    System::Call 'kernel32::SetEnvironmentVariable(t "AKUKU_DIR", t "$INSTDIR")'
    nsExec::Exec /TIMEOUT=15000 `"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -Command "Get-Process adb -ErrorAction SilentlyContinue | Where-Object { $$_.Path -eq (Join-Path $$env:AKUKU_DIR 'adb.exe') } | ForEach-Object { $$_.Kill(); $$_.WaitForExit(5000) | Out-Null }"`
    Pop $0
  ${EndIf}
!macroend

Page instfiles
UninstPage uninstConfirm
UninstPage instfiles

Section
  SetOutPath "$INSTDIR"
  nsExec::Exec '"$SYSDIR\taskkill.exe" /IM akuku.exe /F'
  Pop $0
  !insertmacro StopAdb
  Sleep 300
  Delete "$INSTDIR\*.old"
  System::Call 'kernel32::GetTickCount()i.r0'
  ${If} ${FileExists} "$INSTDIR\akuku-camera.dll"
    Rename "$INSTDIR\akuku-camera.dll" "$INSTDIR\akuku-camera-$0.old"
  ${EndIf}
  ${If} ${FileExists} "$INSTDIR\akuku-camera32.dll"
    Rename "$INSTDIR\akuku-camera32.dll" "$INSTDIR\akuku-camera32-$0.old"
  ${EndIf}
  File /r /x READ-ME-FIRST.txt "${SRC}\*"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  ; The shortcuts and the uninstall entry take the brand icon from the .ico, because the program
  ; file itself carries no icon resource.
  CreateShortcut "$SMPROGRAMS\Akuku.lnk" "$INSTDIR\akuku.exe" "" "$INSTDIR\akuku.ico" 0
  CreateShortcut "$DESKTOP\Akuku.lnk" "$INSTDIR\akuku.exe" "" "$INSTDIR\akuku.ico" 0
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  WriteRegStr HKCU "${UNINST}" DisplayName "Akuku"
  WriteRegStr HKCU "${UNINST}" DisplayVersion "${VERSION}"
  WriteRegStr HKCU "${UNINST}" Publisher "Filiposki54"
  WriteRegStr HKCU "${UNINST}" DisplayIcon "$INSTDIR\akuku.ico"
  WriteRegStr HKCU "${UNINST}" InstallLocation "$INSTDIR"
  WriteRegStr HKCU "${UNINST}" URLInfoAbout "https://filiposki54.github.io/akuku/"
  WriteRegStr HKCU "${UNINST}" UninstallString '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${UNINST}" QuietUninstallString '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINST}" EstimatedSize $0
  WriteRegDWORD HKCU "${UNINST}" NoModify 1
  WriteRegDWORD HKCU "${UNINST}" NoRepair 1
  DeleteRegValue HKCU "Software\Akuku" ObsOffered
  DeleteRegKey /ifempty HKCU "Software\Akuku"
  ; Remove any legacy HKCU camera keys so IFilterMapper2 writes to HKLM, not HKCU.
  SetRegView 64
  DeleteRegKey HKCU "${CAMERA_INSTANCE}"
  DeleteRegKey HKCU "${CAMERA}"
  SetRegView 32
  DeleteRegKey HKCU "${CAMERA_INSTANCE}"
  DeleteRegKey HKCU "${CAMERA}"
  ClearErrors
  ExecWait '"$INSTDIR\akuku.exe" --install-camera' $0
  ; Fall back to per-user HKCU DirectShow only if HKLM registration did not happen (e.g. UAC declined).
  SetRegView 64
  ReadRegStr $1 HKLM "${CAMERA_INSTANCE}" FriendlyName
  ${If} $1 == ""
    SetRegView 64
    !insertmacro RegisterCamera "akuku-camera.dll"
    ; 32-bit apps, such as the 32-bit Discord, read the 32-bit view and load a 32-bit DLL.
    SetRegView 32
    !insertmacro RegisterCamera "akuku-camera32.dll"
  ${EndIf}
SectionEnd

Function .onInstSuccess
  IfSilent done
  ; Video apps list cameras when they start, so one that is already open misses the new camera.
  nsExec::Exec 'cmd /c tasklist /NH | findstr /I /B /C:"Discord.exe" /C:"Zoom.exe" /C:"ms-teams.exe" /C:"Teams.exe"'
  Pop $0
  ${If} $0 == 0
    MessageBox MB_OK|MB_ICONINFORMATION "Discord, Zoom or Teams is open. Quit it fully and open it again to see the Akuku camera. For Discord, right-click its icon next to the clock and choose Quit Discord."
  ${EndIf}
  Exec '"$INSTDIR\akuku.exe"'
  done:
FunctionEnd

Section Uninstall
  SetOutPath "$INSTDIR"
  nsExec::Exec '"$SYSDIR\taskkill.exe" /IM akuku.exe /F'
  Pop $0
  !insertmacro StopAdb
  Sleep 300
  SetOutPath "$TEMP"
  Delete "$SMPROGRAMS\Akuku.lnk"
  Delete "$DESKTOP\Akuku.lnk"
  ExecWait '"$INSTDIR\akuku.exe" --remove-camera'
  SetRegView 64
  DeleteRegKey HKCU "${CAMERA_INSTANCE}"
  DeleteRegKey HKCU "${CAMERA}"
  SetRegView 32
  DeleteRegKey HKCU "${CAMERA_INSTANCE}"
  DeleteRegKey HKCU "${CAMERA}"
  RMDir /r /REBOOTOK "$INSTDIR"
  DeleteRegKey HKCU "${UNINST}"
SectionEnd
