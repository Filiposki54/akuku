Unicode true
ManifestDPIAware true
RequestExecutionLevel admin
SetCompressor /SOLID lzma
!include FileFunc.nsh
!include LogicLib.nsh
!include WinVer.nsh

!define UNINST "Software\Microsoft\Windows\CurrentVersion\Uninstall\Akuku"
Name "Akuku"
Caption "Akuku ${VERSION}"
OutFile "${OUT}"
InstallDir "$PROGRAMFILES64\Akuku"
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

Function .onInit
  ${WinVerGetBuild} $0
  ${If} $0 < 10240
    MessageBox MB_OK|MB_ICONSTOP "Akuku needs Windows 10 or 11." /SD IDOK
    Abort
  ${EndIf}
  SetRegView 64
  SetShellVarContext all
  ; Always install into the ACL-protected Program Files folder so /D= cannot redirect elevated
  ; execution or camera registration to a user-writable directory.
  StrCpy $INSTDIR "$PROGRAMFILES64\Akuku"
FunctionEnd

Function un.onInit
  SetRegView 64
  SetShellVarContext all
  StrCpy $INSTDIR "$PROGRAMFILES64\Akuku"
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
  SetRegView 64
  WriteRegStr HKLM "${UNINST}" DisplayName "Akuku"
  WriteRegStr HKLM "${UNINST}" DisplayVersion "${VERSION}"
  WriteRegStr HKLM "${UNINST}" Publisher "Filiposki54"
  WriteRegStr HKLM "${UNINST}" DisplayIcon "$INSTDIR\akuku.ico"
  WriteRegStr HKLM "${UNINST}" InstallLocation "$INSTDIR"
  WriteRegStr HKLM "${UNINST}" URLInfoAbout "https://filiposki54.github.io/akuku/"
  WriteRegStr HKLM "${UNINST}" UninstallString '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKLM "${UNINST}" QuietUninstallString '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKLM "${UNINST}" EstimatedSize $0
  WriteRegDWORD HKLM "${UNINST}" NoModify 1
  WriteRegDWORD HKLM "${UNINST}" NoRepair 1
  ; Remove any legacy HKCU uninstall entry right away so the pre-0.9 uninstaller cannot be
  ; launched from Apps & features and wipe the new Program Files\Akuku install before Akuku starts.
  ; Filesystem/shortcut cleanup still runs only from non-elevated akuku.exe on first start.
  DeleteRegKey HKCU "${UNINST}"
  ; Per-user legacy cleanup (%LOCALAPPDATA%\Programs\Akuku, per-user shortcuts, HKCU uninstall
  ; and HKCU camera keys) runs from the non-elevated akuku.exe on first start so the elevated
  ; installer never deletes inside user-writable directories or targets the wrong account under
  ; over-the-shoulder UAC.
  ; ${Errors} clears the error flag when tested, and $0 is undefined when ExecWait cannot start
  ; the program, so a launch failure gets its own branch with a fixed exit code.
  ClearErrors
  ExecWait '"$INSTDIR\akuku.exe" --install-camera' $0
  ${If} ${Errors}
    SetErrorLevel 1
    Abort "Could not start Akuku to register the camera."
  ${ElseIf} $0 != 0
    SetErrorLevel $0
    Abort "Could not register the Akuku camera."
  ${EndIf}
SectionEnd

Function .onInstSuccess
  IfSilent done
  ; Video apps list cameras when they start, so one that is already open misses the new camera.
  ; Use full $SYSDIR paths and /d (disable AutoRun) because the installer runs elevated.
  nsExec::Exec '"$SYSDIR\cmd.exe" /d /c ""$SYSDIR\tasklist.exe" /NH | "$SYSDIR\findstr.exe" /I /B /C:"Discord.exe" /C:"Zoom.exe" /C:"ms-teams.exe" /C:"Teams.exe""'
  Pop $0
  ${If} $0 == 0
    MessageBox MB_OK|MB_ICONINFORMATION "Discord, Zoom or Teams is open. Quit it fully and open it again to see the Akuku camera. For Discord, right-click its icon next to the clock and choose Quit Discord."
  ${EndIf}
  ; Launch Akuku with the non-elevated desktop shell token; never leave the app running as Admin.
  nsExec::Exec '"$INSTDIR\akuku.exe" --launch-unelevated'
  Pop $0
  ${If} $0 != 0
    MessageBox MB_OK|MB_ICONINFORMATION "Akuku is installed. Open it from the Start menu or Desktop."
  ${EndIf}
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
  ClearErrors
  ExecWait '"$INSTDIR\akuku.exe" --remove-camera' $0
  ${If} ${Errors}
  ${OrIf} $0 != 0
    SetErrorLevel 1
  ${EndIf}
  RMDir /r /REBOOTOK "$INSTDIR"
  DeleteRegKey HKLM "${UNINST}"
SectionEnd
