Unicode true
ManifestDPIAware true
RequestExecutionLevel user
SetCompressor /SOLID lzma
!include FileFunc.nsh
!include LogicLib.nsh

!define UNINST "Software\Microsoft\Windows\CurrentVersion\Uninstall\Akuku"
!define WINGET "$LOCALAPPDATA\Microsoft\WindowsApps\winget.exe"
!define OBS_STEPS "To use Akuku in Discord, Meet or Zoom:$\r$\n1. Open OBS Studio and add a Window Capture of the Akuku window.$\r$\n2. Click Start Virtual Camera.$\r$\n3. In your call, pick the camera OBS Virtual Camera."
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
  nsExec::Exec 'taskkill /IM akuku.exe /F'
  Pop $0
  Sleep 300
  SetOutPath "$INSTDIR"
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
SectionEnd

Function OfferObs
  ReadRegDWORD $0 HKCU "Software\Akuku" ObsOffered
  ${If} $0 == 1
    Return
  ${EndIf}
  SetRegView 64
  ReadRegStr $0 HKLM "SOFTWARE\OBS Studio" ""
  ReadRegStr $1 HKCR "CLSID\{A3FCE0F5-3493-419F-958A-ABA1250EC20B}" ""
  SetRegView 32
  ${If} "$0$1" != ""
    Return
  ${EndIf}
  WriteRegDWORD HKCU "Software\Akuku" ObsOffered 1
  ${IfNot} ${Cmd} `MessageBox MB_YESNO|MB_ICONQUESTION "Akuku is installed.$\r$\n$\r$\nTo use your phone as a webcam in Discord, Meet or Zoom, Windows also needs the free OBS Studio, which adds the OBS Virtual Camera. Without it the picture shows only in the Akuku window.$\r$\n$\r$\nInstall OBS Studio now? Windows will ask for permission." IDYES`
    Return
  ${EndIf}
  ${If} ${FileExists} "${WINGET}"
    ExecWait '"${WINGET}" install --id OBSProject.OBSStudio --exact --silent --accept-package-agreements --accept-source-agreements' $0
    ${If} $0 == 0
      MessageBox MB_OK|MB_ICONINFORMATION "OBS Studio is installed.$\r$\n$\r$\n${OBS_STEPS}"
      Return
    ${EndIf}
  ${EndIf}
  MessageBox MB_OK|MB_ICONINFORMATION "OBS Studio could not be installed automatically, so its download page opens now. Install it from there.$\r$\n$\r$\n${OBS_STEPS}"
  ExecShell open "https://obsproject.com/download"
FunctionEnd

Function .onInstSuccess
  IfSilent +3
  Call OfferObs
  Exec '"$INSTDIR\akuku.exe"'
FunctionEnd

Section Uninstall
  nsExec::Exec 'taskkill /IM akuku.exe /F'
  Pop $0
  Sleep 300
  Delete "$SMPROGRAMS\Akuku.lnk"
  Delete "$DESKTOP\Akuku.lnk"
  RMDir /r "$INSTDIR"
  DeleteRegKey HKCU "${UNINST}"
SectionEnd
