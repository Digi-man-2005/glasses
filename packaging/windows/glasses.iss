; Inno Setup script for Glasses (per-user install, no admin, no driver: CDC and HID are built into Windows).
; Build: iscc /DVersion=0.6.0 /DSrc=..\..\target\release glasses.iss      (see build.ps1)
; Signing hook: pass /DSign=1 /Ssigntool="signtool sign /f cert.pfx /p ... /tr http://timestamp.digicert.com /td sha256 /fd sha256 $f"
#ifndef Version
  #define Version "0.0.0"
#endif
#ifndef Src
  #define Src "..\..\target\release"
#endif

[Setup]
AppId={{6F3B8E4A-5D0C-4B71-9A52-2C8D1E7A40B9}
AppName=Glasses
AppVersion={#Version}
AppPublisher=Glasses
DefaultDirName={localappdata}\Programs\Glasses
DefaultGroupName=Glasses
PrivilegesRequired=lowest
OutputDir=..\..\dist\windows
OutputBaseFilename=Glasses-Setup-{#Version}
SetupIconFile=glasses.ico
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
UninstallDisplayIcon={app}\glasses-compositor.exe
ArchitecturesInstallIn64BitMode=x64compatible
#ifdef Sign
SignTool=signtool
SignedUninstaller=yes
#endif

[Files]
Source: "{#Src}\glasses-compositor.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Src}\glassesd.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Src}\glassesd-guard.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Src}\glassesctl.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Src}\glasses-sim.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\glassesd.example.toml"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\docs\*.md"; DestDir: "{app}\docs"; Flags: ignoreversion

[Icons]
Name: "{group}\Glasses"; Filename: "{app}\glasses-compositor.exe"; WorkingDir: "{app}"
Name: "{group}\Uninstall Glasses"; Filename: "{uninstallexe}"
; the daemon starts at login (minimised); the display-restore guard is started by the daemon itself
Name: "{userstartup}\Glasses daemon"; Filename: "{app}\glassesd.exe"; WorkingDir: "{app}"; Flags: runminimized

[Registry]
; put glassesctl on the user's PATH
Root: HKCU; Subkey: "Environment"; ValueType: expandsz; ValueName: "Path"; ValueData: "{olddata};{app}"; Check: NeedsPath(ExpandConstant('{app}'))

[Run]
Filename: "{app}\glassesd.exe"; Description: "Start the Glasses daemon now"; Flags: nowait postinstall skipifsilent runminimized

[UninstallRun]
; if the daemon was killed in the middle of a display mode change, put the display back before removing it
Filename: "{app}\glassesd.exe"; Parameters: "--restore-display"; Flags: runhidden; RunOnceId: "RestoreDisplay"

[Code]
function NeedsPath(Param: string): Boolean;
var
  Paths: string;
begin
  if not RegQueryStringValue(HKCU, 'Environment', 'Path', Paths) then
    Paths := '';
  Result := Pos(';' + Uppercase(Param) + ';', ';' + Uppercase(Paths) + ';') = 0;
end;
