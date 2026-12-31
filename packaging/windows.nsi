; The Windows installer. packaging/windows.sh runs this and passes:
;   VERSION  0.0.5-alpha        NUMBERS  0.0.5.0
;   SOURCE   folder with the files to install
;   ART      folder with side.bmp
;   ICON     BaudBench.ico      OUTPUT   the installer to write
;
; It installs for the current user, so Windows asks for no administrator password.

Unicode true
ManifestDPIAware true
ManifestSupportedOS Win10
RequestExecutionLevel user
SetCompressor /SOLID lzma

!include MUI2.nsh
!include LogicLib.nsh
!include FileFunc.nsh
!include WinVer.nsh
!include x64.nsh

!define KEY "Software\BaudBench"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\BaudBench"
!define SITE "https://github.com/FiveVoltFizz/BaudBench"

Name "BaudBench"
BrandingText "BaudBench ${VERSION}"
OutFile "${OUTPUT}"
InstallDir "$LOCALAPPDATA\Programs\BaudBench"
; An update goes where the last version went.
InstallDirRegKey HKCU "${KEY}" "InstallDir"

VIProductVersion "${NUMBERS}"
VIFileVersion "${NUMBERS}"
VIAddVersionKey "ProductName" "BaudBench"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "FileDescription" "BaudBench Setup"
VIAddVersionKey "CompanyName" "FiveVoltFizz"
VIAddVersionKey "LegalCopyright" "MIT or Apache-2.0"

!define MUI_ICON "${ICON}"
!define MUI_UNICON "${ICON}"
!define MUI_ABORTWARNING
!define MUI_WELCOMEFINISHPAGE_BITMAP "${ART}\side.bmp"
!define MUI_COMPONENTSPAGE_NODESC
!define MUI_WELCOMEPAGE_TITLE "Install BaudBench ${VERSION}"
!define MUI_WELCOMEPAGE_TEXT "Serial, logic and power on one timeline.$\r$\n$\r$\nThis installs BaudBench for your Windows account. An older version is replaced, and your recordings and plugins are kept.$\r$\n$\r$\nClose BaudBench before you continue."
!define MUI_FINISHPAGE_RUN "$INSTDIR\baudbench.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Start BaudBench"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

; Windows locks a program while it runs. Ask before anything has changed.
!macro WaitUntilClosed file
  ${Do}
    ${IfNot} ${FileExists} "$INSTDIR\${file}"
      ${Break}
    ${EndIf}
    ClearErrors
    FileOpen $0 "$INSTDIR\${file}" a
    ${IfNot} ${Errors}
      FileClose $0
      ${Break}
    ${EndIf}
    MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "${file} is still running. Close BaudBench, then try again." /SD IDCANCEL IDRETRY +2
    Abort "BaudBench is still running."
  ${Loop}
!macroend

; Explorer keeps showing an old icon until it is told.
!macro RefreshIcons
  System::Call "shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)"
!macroend

Function .onInit
  ${IfNot} ${RunningX64}
  ${OrIfNot} ${AtLeastWin10}
    MessageBox MB_OK|MB_ICONSTOP "BaudBench needs 64-bit Windows 10 or later." /SD IDOK
    Abort
  ${EndIf}
FunctionEnd

Section "BaudBench" SecApp
  SectionIn RO
  !insertmacro WaitUntilClosed "baudbench.exe"
  !insertmacro WaitUntilClosed "bbench.exe"
  !insertmacro WaitUntilClosed "bbench-probe-sigrok.exe"

  SetOutPath "$INSTDIR\firmware"
  File "${SOURCE}\firmware\bbench-rp2040.uf2"
  File "${SOURCE}\firmware\bbench-rp2350.uf2"
  File "${SOURCE}\firmware\bbench-esp32s3.bin"
  File "${SOURCE}\firmware\bbench-esp32s3-uart.bin"
  ; Last, because shortcuts start in this folder.
  SetOutPath "$INSTDIR"
  File "${SOURCE}\baudbench.exe"
  File "${SOURCE}\bbench.exe"
  File "${SOURCE}\bbench-probe-sigrok.exe"
  File "${SOURCE}\bbench_probe_digilent.dll"
  File "${SOURCE}\LICENSE-MIT"
  File "${SOURCE}\LICENSE-APACHE"
  File "${SOURCE}\THIRD-PARTY-LICENSES.txt"
  WriteUninstaller "$INSTDIR\uninstall.exe"

  CreateShortcut "$SMPROGRAMS\BaudBench.lnk" "$INSTDIR\baudbench.exe"

  WriteRegStr HKCU "${KEY}" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "BaudBench"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\baudbench.exe,0"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "FiveVoltFizz"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "URLInfoAbout" "${SITE}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
  SectionGetSize ${SecApp} $0
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "EstimatedSize" $0
  !insertmacro RefreshIcons
SectionEnd

Section "Desktop shortcut"
  CreateShortcut "$DESKTOP\BaudBench.lnk" "$INSTDIR\baudbench.exe"
SectionEnd

; Only what was installed: the folder may hold something of the user's.
Section "Uninstall"
  !insertmacro WaitUntilClosed "baudbench.exe"
  !insertmacro WaitUntilClosed "bbench.exe"
  !insertmacro WaitUntilClosed "bbench-probe-sigrok.exe"

  Delete "$INSTDIR\firmware\bbench-rp2040.uf2"
  Delete "$INSTDIR\firmware\bbench-rp2350.uf2"
  Delete "$INSTDIR\firmware\bbench-esp32s3.bin"
  Delete "$INSTDIR\firmware\bbench-esp32s3-uart.bin"
  RMDir "$INSTDIR\firmware"
  Delete "$INSTDIR\baudbench.exe"
  Delete "$INSTDIR\bbench.exe"
  Delete "$INSTDIR\bbench-probe-sigrok.exe"
  Delete "$INSTDIR\bbench_probe_digilent.dll"
  Delete "$INSTDIR\LICENSE-MIT"
  Delete "$INSTDIR\LICENSE-APACHE"
  Delete "$INSTDIR\THIRD-PARTY-LICENSES.txt"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"

  Delete "$SMPROGRAMS\BaudBench.lnk"
  Delete "$DESKTOP\BaudBench.lnk"
  DeleteRegKey HKCU "${UNINSTALL_KEY}"
  DeleteRegKey HKCU "${KEY}"
  !insertmacro RefreshIcons
SectionEnd
