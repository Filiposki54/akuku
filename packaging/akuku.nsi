Unicode true
ManifestDPIAware true
RequestExecutionLevel user
SetCompressor /SOLID lzma
!include FileFunc.nsh
!include LogicLib.nsh

!define UNINST "Software\Microsoft\Windows\CurrentVersion\Uninstall\Akuku"
!define CAMERA "Software\Classes\CLSID\${CAMERA_CLSID}"
!define CAMERA_INSTANCE "Software\Classes\CLSID\{860BB310-5D01-11d0-BD3B-00A0C911CE86}\Instance\${CAMERA_CLSID}"
Name "Akuku"
Caption "Akuku ${VERSION}"
OutFile "${OUT}"
InstallDir "$LOCALAPPDATA\Programs\Akuku"
BrandingText "Akuku ${VERSION}"
ShowInstDetails nevershow
ShowUninstDetails nevershow
AutoCloseWindow true
VIProductVersion "${VERSION}.0"
VIAddVersionKey ProductName "Akuku"
VIAddVersionKey FileDescription "Akuku setup"
VIAddVersionKey FileVersion "${VERSION}"
VIAddVersionKey ProductVersion "${VERSION}"
VIAddVersionKey LegalCopyright "Filiposki54, MIT license"

Page instfiles
UninstPage uninstConfirm
UninstPage instfiles

Section
  SetOutPath "$INSTDIR"
  nsExec::Exec '"$SYSDIR\taskkill.exe" /IM akuku.exe /F'
  Pop $0
  Sleep 300
  Delete "$INSTDIR\*.old"
  ${If} ${FileExists} "$INSTDIR\akuku-camera.dll"
    System::Call 'kernel32::GetTickCount()i.r0'
    Rename "$INSTDIR\akuku-camera.dll" "$INSTDIR\akuku-camera-$0.old"
  ${EndIf}
  File /r /x READ-ME-FIRST.txt "${SRC}\*"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  CreateShortcut "$SMPROGRAMS\Akuku.lnk" "$INSTDIR\akuku.exe"
  CreateShortcut "$DESKTOP\Akuku.lnk" "$INSTDIR\akuku.exe"
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  WriteRegStr HKCU "${UNINST}" DisplayName "Akuku"
  WriteRegStr HKCU "${UNINST}" DisplayVersion "${VERSION}"
  WriteRegStr HKCU "${UNINST}" Publisher "Filiposki54"
  WriteRegStr HKCU "${UNINST}" DisplayIcon "$INSTDIR\akuku.exe"
  WriteRegStr HKCU "${UNINST}" InstallLocation "$INSTDIR"
  WriteRegStr HKCU "${UNINST}" URLInfoAbout "https://filiposki54.github.io/akuku/"
  WriteRegStr HKCU "${UNINST}" UninstallString '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${UNINST}" QuietUninstallString '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINST}" EstimatedSize $0
  WriteRegDWORD HKCU "${UNINST}" NoModify 1
  WriteRegDWORD HKCU "${UNINST}" NoRepair 1
  DeleteRegValue HKCU "Software\Akuku" ObsOffered
  DeleteRegKey /ifempty HKCU "Software\Akuku"
  SetRegView 64
  WriteRegStr HKCU "${CAMERA}" "" "Akuku"
  WriteRegStr HKCU "${CAMERA}\InprocServer32" "" "$INSTDIR\akuku-camera.dll"
  WriteRegStr HKCU "${CAMERA}\InprocServer32" ThreadingModel "Both"
  WriteRegStr HKCU "${CAMERA_INSTANCE}" FriendlyName "Akuku"
  WriteRegStr HKCU "${CAMERA_INSTANCE}" CLSID "${CAMERA_CLSID}"
  SetRegView 32
SectionEnd

Function .onInstSuccess
  IfSilent +2
  Exec '"$INSTDIR\akuku.exe"'
FunctionEnd

Section Uninstall
  SetOutPath "$INSTDIR"
  nsExec::Exec '"$SYSDIR\taskkill.exe" /IM akuku.exe /F'
  Pop $0
  Sleep 300
  SetOutPath "$TEMP"
  Delete "$SMPROGRAMS\Akuku.lnk"
  Delete "$DESKTOP\Akuku.lnk"
  SetRegView 64
  DeleteRegKey HKCU "${CAMERA_INSTANCE}"
  DeleteRegKey HKCU "${CAMERA}"
  SetRegView 32
  RMDir /r /REBOOTOK "$INSTDIR"
  DeleteRegKey HKCU "${UNINST}"
SectionEnd
