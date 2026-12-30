; NSIS 3 script for the FennecPace Windows installer. Built by packaging/windows/build-installer.sh
; (makensis runs on Linux and on Windows, so the installer is made wherever the programs are).
;
;   makensis -DAppVersion=0.1.0 -DAppVersionNumeric=0.1.0.0 -DBinDir=<dir with the .exe files> \
;     -DOutFile=<path of the setup program> packaging/windows/fennecpace.nsi
;
; The built-in voice must be in BinDir\voice (packaging/voice/fetch.sh windows); it is installed
; to <install dir>\voice, where the app looks for it.
;
; Installs the app and the two command line tools into one directory, adds a Start menu entry
; for the app, opens workout files (*.fpworkouts, *.zwo, *.gpx) and run files (*.fprun) with the app,
; registers an uninstaller and, if the user picks the component, adds the directory to PATH. Always installs for the current user (%LOCALAPPDATA%\Programs\FennecPace): no
; administrator rights and no elevation prompt.
;
; Silent: `setup.exe /S [/PATH] [/D=<install dir>]` (/D last and unquoted, /PATH adds the
; directory to PATH); `unins000.exe /S` removes everything again.

Unicode true
ManifestDPIAware true
RequestExecutionLevel user
SetCompressor /SOLID lzma

!ifndef AppVersion
  !error "Pass -DAppVersion=... (see packaging/version.sh)"
!endif
!ifndef AppVersionNumeric
  !error "Pass -DAppVersionNumeric=X.Y.Z.0"
!endif
!ifndef BinDir
  !error "Pass -DBinDir=<directory with the built programs>"
!endif
!ifndef OutFile
  !error "Pass -DOutFile=<path of the setup program>"
!endif

!define Here "${__FILEDIR__}"
!define Product "FennecPace"
; Identifies the installation in "Installed apps". Never change it.
!define UninstallKey "Software\Microsoft\Windows\CurrentVersion\Uninstall\FennecPace"
; The entry of the setup program used up to 0.1.0, which this one replaces in place.
!define OldUninstallKey "Software\Microsoft\Windows\CurrentVersion\Uninstall\{760C5019-2D49-4BC4-A0EF-340ADB9DF71A}_is1"
!define SettingsKey "Software\FennecPace"
; Workout files: the extension and its file type (ProgID), for the current user only.
!define ClassesKey "Software\Classes"
!define WorkoutExt ".fpworkouts"
!define WorkoutProgId "FennecPace.WorkoutFile"
!define RunExt ".fprun"
!define RunProgId "FennecPace.RunFile"
!define ZwoExt ".zwo"
!define ZwoProgId "FennecPace.ZwoFile"
!define GpxExt ".gpx"
!define GpxProgId "FennecPace.GpxFile"
; SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST): Explorer reads the file types again.
!define AssocChanged 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
; The app's updater recognises an installed copy by this file name: keep it.
!define Uninstaller "unins000.exe"

!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "Sections.nsh"
!include "WinMessages.nsh"
!include "LogicLib.nsh"

Name "${Product}"
OutFile "${OutFile}"
InstallDir "$LOCALAPPDATA\Programs\${Product}"
InstallDirRegKey HKCU "${SettingsKey}" "InstallDir"
BrandingText "${Product} ${AppVersion}"

VIProductVersion "${AppVersionNumeric}"
VIAddVersionKey "ProductName" "${Product}"
VIAddVersionKey "ProductVersion" "${AppVersion}"
VIAddVersionKey "FileVersion" "${AppVersionNumeric}"
VIAddVersionKey "FileDescription" "${Product} setup"
VIAddVersionKey "CompanyName" "${Product}"
VIAddVersionKey "LegalCopyright" "GPL-3.0-or-later"

!define MUI_ICON "${Here}\..\icons\fennecpace.ico"
!define MUI_UNICON "${Here}\..\icons\fennecpace.ico"
!define MUI_ABORTWARNING
!define MUI_COMPONENTSPAGE_NODESC
!define MUI_FINISHPAGE_RUN "$INSTDIR\fennecpace.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Start ${Product}"

!insertmacro MUI_PAGE_LICENSE "${Here}\..\..\LICENSE"
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

; The PATH entry lives in the user's environment (HKCU), as the install is per user. It is
; edited by PowerShell and not with NSIS strings: those hold 1024 characters in the standard
; build, and a longer PATH would be cut. A changed value is always written as REG_EXPAND_SZ,
; whatever its type was, and its %VARIABLES% stay unexpanded. The directory is handed over in
; the environment, so nothing in it is parsed as code. `Mode` is add or
; remove; removing a directory that is not listed does nothing.
!macro EditPath Mode
  System::Call 'kernel32::SetEnvironmentVariable(t "FENNECPACE_PATH_DIR", t "$INSTDIR")'
  System::Call 'kernel32::SetEnvironmentVariable(t "FENNECPACE_PATH_MODE", t "${Mode}")'
  nsExec::Exec `"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command "$$d = $$env:FENNECPACE_PATH_DIR; $$k = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $$true); $$old = [string]$$k.GetValue('Path', '', 'DoNotExpandEnvironmentNames'); $$parts = @($$old -split ';' | Where-Object { $$_ -ne '' -and $$_ -ine $$d }); if ($$env:FENNECPACE_PATH_MODE -eq 'add') { $$parts += $$d }; $$new = $$parts -join ';'; if ($$new -cne $$old) { $$k.SetValue('Path', $$new, 'ExpandString') }"`
  Pop $0
  SendMessage ${HWND_BROADCAST} ${WM_SETTINGCHANGE} 0 "STR:Environment" /TIMEOUT=5000
!macroend

Section "${Product}" SectionApp
  SectionIn RO
  SetOutPath "$INSTDIR"
  File "${BinDir}\fennecpace.exe"
  File "${BinDir}\fennecpace-scan.exe"
  File "${BinDir}\fennecpace-dev.exe"
  File "${Here}\..\icons\fennecpace.ico"
  File "/oname=LICENSE.txt" "${Here}\..\..\LICENSE"
  File "${Here}\..\..\README.md"
  File "${Here}\..\licences\THIRD-PARTY-LICENSES.txt"
  SetOutPath "$INSTDIR\voice"
  File "${BinDir}\voice\voice.onnx"
  File "${BinDir}\voice\voice.onnx.json"
  File "${BinDir}\voice\onnxruntime.dll"
  File "${BinDir}\voice\NOTICE.txt"
  File "${BinDir}\voice\onnxruntime-ThirdPartyNotices.txt"
  SetOutPath "$INSTDIR"

  ; An installation made by the earlier setup program is taken over: its uninstaller data and
  ; its entry in "Installed apps" go, the files were just replaced.
  Delete "$INSTDIR\unins000.dat"
  DeleteRegKey HKCU "${OldUninstallKey}"

  WriteUninstaller "$INSTDIR\${Uninstaller}"
  CreateShortcut "$SMPROGRAMS\${Product}.lnk" "$INSTDIR\fennecpace.exe" "" "$INSTDIR\fennecpace.ico" 0 \
    SW_SHOWNORMAL "" "Control an FTMS treadmill over Bluetooth"

  WriteRegStr HKCU "${SettingsKey}" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "${UninstallKey}" "DisplayName" "${Product}"
  WriteRegStr HKCU "${UninstallKey}" "DisplayVersion" "${AppVersion}"
  WriteRegStr HKCU "${UninstallKey}" "DisplayIcon" "$INSTDIR\fennecpace.ico"
  WriteRegStr HKCU "${UninstallKey}" "Publisher" "${Product}"
  WriteRegStr HKCU "${UninstallKey}" "URLInfoAbout" "https://github.com/FennecPace/FennecPace"
  WriteRegStr HKCU "${UninstallKey}" "HelpLink" "https://github.com/FennecPace/FennecPace/issues"
  WriteRegStr HKCU "${UninstallKey}" "URLUpdateInfo" "https://github.com/FennecPace/FennecPace/releases"
  WriteRegStr HKCU "${UninstallKey}" "Comments" "Controls FTMS treadmills over Bluetooth. Early development; includes a simulator."
  WriteRegStr HKCU "${UninstallKey}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UninstallKey}" "UninstallString" '"$INSTDIR\${Uninstaller}"'
  WriteRegStr HKCU "${UninstallKey}" "QuietUninstallString" '"$INSTDIR\${Uninstaller}" /S'
  WriteRegDWORD HKCU "${UninstallKey}" "NoModify" 1
  WriteRegDWORD HKCU "${UninstallKey}" "NoRepair" 1
  ; A double click on a workout file starts the app with the file (or hands it to the app that
  ; runs), which offers the import.
  WriteRegStr HKCU "${ClassesKey}\${WorkoutExt}" "" "${WorkoutProgId}"
  WriteRegStr HKCU "${ClassesKey}\${WorkoutExt}\OpenWithProgids" "${WorkoutProgId}" ""
  WriteRegStr HKCU "${ClassesKey}\${WorkoutProgId}" "" "${Product} workouts"
  WriteRegStr HKCU "${ClassesKey}\${WorkoutProgId}\DefaultIcon" "" "$INSTDIR\fennecpace.ico"
  WriteRegStr HKCU "${ClassesKey}\${WorkoutProgId}\shell\open\command" "" '"$INSTDIR\fennecpace.exe" "%1"'
  ; The same for a run file, which the app offers to add to the History.
  WriteRegStr HKCU "${ClassesKey}\${RunExt}" "" "${RunProgId}"
  WriteRegStr HKCU "${ClassesKey}\${RunExt}\OpenWithProgids" "${RunProgId}" ""
  WriteRegStr HKCU "${ClassesKey}\${RunProgId}" "" "${Product} run"
  WriteRegStr HKCU "${ClassesKey}\${RunProgId}\DefaultIcon" "" "$INSTDIR\fennecpace.ico"
  WriteRegStr HKCU "${ClassesKey}\${RunProgId}\shell\open\command" "" '"$INSTDIR\fennecpace.exe" "%1"'
  ; And for a .zwo workout file. The extension is not the app's own: a program that has it
  ; already keeps it, and the app is one of "Open with".
  WriteRegStr HKCU "${ClassesKey}\${ZwoProgId}" "" "Zwift workout"
  WriteRegStr HKCU "${ClassesKey}\${ZwoProgId}\DefaultIcon" "" "$INSTDIR\fennecpace.ico"
  WriteRegStr HKCU "${ClassesKey}\${ZwoProgId}\shell\open\command" "" '"$INSTDIR\fennecpace.exe" "%1"'
  WriteRegStr HKCU "${ClassesKey}\${ZwoExt}\OpenWithProgids" "${ZwoProgId}" ""
  ReadRegStr $0 HKCR "${ZwoExt}" ""
  ${If} $0 == ""
    WriteRegStr HKCU "${ClassesKey}\${ZwoExt}" "" "${ZwoProgId}"
  ${EndIf}
  ; A .gpx route belongs to maps and watches: the app is only ever one of "Open with".
  WriteRegStr HKCU "${ClassesKey}\${GpxProgId}" "" "GPX route"
  WriteRegStr HKCU "${ClassesKey}\${GpxProgId}\DefaultIcon" "" "$INSTDIR\fennecpace.ico"
  WriteRegStr HKCU "${ClassesKey}\${GpxProgId}\shell\open\command" "" '"$INSTDIR\fennecpace.exe" "%1"'
  WriteRegStr HKCU "${ClassesKey}\${GpxExt}\OpenWithProgids" "${GpxProgId}" ""
  System::Call '${AssocChanged}'

  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  IntFmt $0 "0x%08X" $0
  WriteRegDWORD HKCU "${UninstallKey}" "EstimatedSize" "$0"
SectionEnd

Section /o "Add the install directory to PATH (for fennecpace-scan and fennecpace-dev)" SectionPath
  !insertmacro EditPath "add"
SectionEnd

Function .onInit
  ; `/PATH` on the command line picks the PATH component (for silent installs).
  ${GetParameters} $0
  ClearErrors
  ${GetOptions} $0 "/PATH" $1
  ${IfNot} ${Errors}
    !insertmacro SelectSection ${SectionPath}
  ${EndIf}
FunctionEnd

Section "Uninstall"
  !insertmacro EditPath "remove"
  Delete "$SMPROGRAMS\${Product}.lnk"
  Delete "$INSTDIR\fennecpace.exe"
  Delete "$INSTDIR\fennecpace-scan.exe"
  Delete "$INSTDIR\fennecpace-dev.exe"
  Delete "$INSTDIR\fennecpace.ico"
  Delete "$INSTDIR\LICENSE.txt"
  Delete "$INSTDIR\README.md"
  Delete "$INSTDIR\THIRD-PARTY-LICENSES.txt"
  Delete "$INSTDIR\voice\voice.onnx"
  Delete "$INSTDIR\voice\voice.onnx.json"
  Delete "$INSTDIR\voice\onnxruntime.dll"
  Delete "$INSTDIR\voice\NOTICE.txt"
  Delete "$INSTDIR\voice\onnxruntime-ThirdPartyNotices.txt"
  Delete "$INSTDIR\${Uninstaller}"
  ; Only if empty: voices downloaded later and anything the user put there stay.
  RMDir "$INSTDIR\voice"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "${UninstallKey}"
  DeleteRegKey HKCU "${SettingsKey}"
  ; The file type goes; the extension only while it still names it (the user may have given
  ; it to another program since).
  DeleteRegKey HKCU "${ClassesKey}\${WorkoutProgId}"
  DeleteRegValue HKCU "${ClassesKey}\${WorkoutExt}\OpenWithProgids" "${WorkoutProgId}"
  DeleteRegKey /ifempty HKCU "${ClassesKey}\${WorkoutExt}\OpenWithProgids"
  ReadRegStr $0 HKCU "${ClassesKey}\${WorkoutExt}" ""
  ${If} $0 == "${WorkoutProgId}"
    DeleteRegValue HKCU "${ClassesKey}\${WorkoutExt}" ""
  ${EndIf}
  DeleteRegKey /ifempty HKCU "${ClassesKey}\${WorkoutExt}"
  DeleteRegKey HKCU "${ClassesKey}\${RunProgId}"
  DeleteRegValue HKCU "${ClassesKey}\${RunExt}\OpenWithProgids" "${RunProgId}"
  DeleteRegKey /ifempty HKCU "${ClassesKey}\${RunExt}\OpenWithProgids"
  ReadRegStr $0 HKCU "${ClassesKey}\${RunExt}" ""
  ${If} $0 == "${RunProgId}"
    DeleteRegValue HKCU "${ClassesKey}\${RunExt}" ""
  ${EndIf}
  DeleteRegKey /ifempty HKCU "${ClassesKey}\${RunExt}"
  DeleteRegKey HKCU "${ClassesKey}\${ZwoProgId}"
  DeleteRegValue HKCU "${ClassesKey}\${ZwoExt}\OpenWithProgids" "${ZwoProgId}"
  DeleteRegKey /ifempty HKCU "${ClassesKey}\${ZwoExt}\OpenWithProgids"
  ReadRegStr $0 HKCU "${ClassesKey}\${ZwoExt}" ""
  ${If} $0 == "${ZwoProgId}"
    DeleteRegValue HKCU "${ClassesKey}\${ZwoExt}" ""
  ${EndIf}
  DeleteRegKey /ifempty HKCU "${ClassesKey}\${ZwoExt}"
  DeleteRegKey HKCU "${ClassesKey}\${GpxProgId}"
  DeleteRegValue HKCU "${ClassesKey}\${GpxExt}\OpenWithProgids" "${GpxProgId}"
  DeleteRegKey /ifempty HKCU "${ClassesKey}\${GpxExt}\OpenWithProgids"
  DeleteRegKey /ifempty HKCU "${ClassesKey}\${GpxExt}"
  System::Call '${AssocChanged}'
SectionEnd
