Unicode true
ManifestDPIAware true
RequestExecutionLevel user
SetCompressor /SOLID lzma
!include FileFunc.nsh

!define UNINST "Software\Microsoft\Windows\CurrentVersion\Uninstall\Akuku"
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

Function .onInstSuccess
  IfSilent +2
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
