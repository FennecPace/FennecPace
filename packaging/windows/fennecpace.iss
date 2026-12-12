; Inno Setup 6 script for the FennecPace Windows installer.
;
; Build (from the repository root, after `cargo build --release`):
;   ISCC.exe /DAppVersion=0.1.0 /DAppVersionNumeric=0.1.0.0 /DLabel=0.1.0 ^
;     /DBinDir=..\..\target\release /DOutputDir=..\..\target\packages ^
;     packaging\windows\fennecpace.iss
; Relative paths are relative to this file. CI passes the values from packaging/version.sh.
;
; The built-in voice must be in BinDir\voice (packaging/voice/fetch.sh windows); it is installed
; to {app}\voice, where the app looks for it.
;
; Installs the app and the two command line tools into one directory, adds a Start menu entry
; for the app, registers an uninstaller and, if the user picks the task, adds the directory to
; PATH. Always installs for the current user (%LOCALAPPDATA%\Programs\FennecPace): no administrator
; rights, no elevation prompt, and no way to switch to an install for all users.

#ifndef AppVersion
  #error Pass /DAppVersion=... (see packaging/version.sh)
#endif
#ifndef AppVersionNumeric
  #error Pass /DAppVersionNumeric=X.Y.Z.0
#endif
#ifndef Label
  #define Label AppVersion
#endif
#ifndef BinDir
  #define BinDir "..\..\target\release"
#endif
#ifndef OutputDir
  #define OutputDir "..\..\target\packages"
#endif

[Setup]
; AppId identifies the installation for upgrades and the uninstaller. Never change it.
AppId={{760C5019-2D49-4BC4-A0EF-340ADB9DF71A}
AppName=FennecPace
AppVersion={#AppVersion}
AppVerName=FennecPace {#AppVersion}
AppPublisher=FennecPace
AppPublisherURL=https://github.com/Dardrai/FennecPace
AppSupportURL=https://github.com/Dardrai/FennecPace/issues
AppUpdatesURL=https://github.com/Dardrai/FennecPace/releases
AppComments=Controls FTMS treadmills over Bluetooth. Early development; includes a simulator.
VersionInfoVersion={#AppVersionNumeric}
VersionInfoProductTextVersion={#AppVersion}
DefaultDirName={userpf}\FennecPace
DefaultGroupName=FennecPace
DisableProgramGroupPage=yes
; Per-user only. No PrivilegesRequiredOverridesAllowed: neither the wizard nor /ALLUSERS can ask
; for elevation.
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
LicenseFile=..\..\LICENSE
SetupIconFile=..\icons\fennecpace.ico
UninstallDisplayIcon={app}\fennecpace.ico
UninstallDisplayName=FennecPace
OutputDir={#OutputDir}
OutputBaseFilename=fennecpace-{#Label}-windows-x86_64-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
ChangesEnvironment=yes

[Tasks]
Name: "addtopath"; Description: "Add the install directory to PATH (for fennecpace-scan and fennecpace-dev)"; Flags: unchecked

[Files]
Source: "{#BinDir}\fennecpace.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BinDir}\fennecpace-scan.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BinDir}\fennecpace-dev.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\icons\fennecpace.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "..\..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\licences\THIRD-PARTY-LICENSES.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BinDir}\voice\voice.onnx"; DestDir: "{app}\voice"; Flags: ignoreversion
Source: "{#BinDir}\voice\voice.onnx.json"; DestDir: "{app}\voice"; Flags: ignoreversion
Source: "{#BinDir}\voice\onnxruntime.dll"; DestDir: "{app}\voice"; Flags: ignoreversion
Source: "{#BinDir}\voice\NOTICE.txt"; DestDir: "{app}\voice"; Flags: ignoreversion
Source: "{#BinDir}\voice\onnxruntime-ThirdPartyNotices.txt"; DestDir: "{app}\voice"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\FennecPace"; Filename: "{app}\fennecpace.exe"; IconFilename: "{app}\fennecpace.ico"; Comment: "Control an FTMS treadmill over Bluetooth"

[Run]
Filename: "{app}\fennecpace.exe"; Description: "Start FennecPace"; Flags: nowait postinstall skipifsilent

[Code]
const
  UserEnvKey = 'Environment';

// The install is per user, so the PATH entry lives in the user's environment (HKCU).
procedure AddToPath(Dir: String);
var
  Paths: String;
begin
  if not RegQueryStringValue(HKEY_CURRENT_USER, UserEnvKey, 'Path', Paths) then
    Paths := '';
  if Pos(';' + Uppercase(Dir) + ';', ';' + Uppercase(Paths) + ';') > 0 then
    exit;
  if (Paths <> '') and (Paths[Length(Paths)] <> ';') then
    Paths := Paths + ';';
  RegWriteExpandStringValue(HKEY_CURRENT_USER, UserEnvKey, 'Path', Paths + Dir);
end;

procedure RemoveFromPath(Dir: String);
var
  Paths: String;
  P: Integer;
begin
  if not RegQueryStringValue(HKEY_CURRENT_USER, UserEnvKey, 'Path', Paths) then
    exit;
  // P is the position of the separator in front of Dir in ';' + Paths + ';', which is the
  // position of Dir itself in Paths.
  P := Pos(';' + Uppercase(Dir) + ';', ';' + Uppercase(Paths) + ';');
  if P = 0 then
    exit;
  if P > 1 then
    Delete(Paths, P - 1, Length(Dir) + 1)
  else
    Delete(Paths, 1, Length(Dir) + 1);
  RegWriteExpandStringValue(HKEY_CURRENT_USER, UserEnvKey, 'Path', Paths);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and WizardIsTaskSelected('addtopath') then
    AddToPath(ExpandConstant('{app}'));
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
    RemoveFromPath(ExpandConstant('{app}'));
end;
