; Usage: iscc /DArch=<x64|arm64> /DAppVersion=<X.Y.Z> /DSourceExe=<path to deskhopper.exe> /DOutputBase=<name> deskhopper.iss

#ifndef Arch
  #error "Define Arch (x64 or arm64)"
#endif
#ifndef AppVersion
  #error "Define AppVersion"
#endif
#ifndef SourceExe
  #error "Define SourceExe"
#endif
#ifndef OutputBase
  #error "Define OutputBase"
#endif

[Setup]
AppId={{7E3C2A41-5D8B-4F6E-9A1C-3B2D4E5F6A7B}}
AppName=DeskHopper
AppVersion={#AppVersion}
AppPublisher=DeskHopper
PrivilegesRequired=lowest
DefaultDirName={localappdata}\Programs\DeskHopper
DefaultGroupName=DeskHopper
DisableProgramGroupPage=yes
DisableDirPage=yes
OutputBaseFilename={#OutputBase}
SetupIconFile=..\icon.ico
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
UninstallDisplayIcon={app}\deskhopper.exe
CloseApplications=force
RestartApplications=no
#if Arch == "arm64"
ArchitecturesAllowed=arm64
ArchitecturesInstallIn64BitMode=arm64
#else
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
#endif

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\DeskHopper"; Filename: "{app}\deskhopper.exe"
Name: "{userstartup}\DeskHopper"; Filename: "{app}\deskhopper.exe"

[Run]
; Start after a manual install; the silent entry restarts the app after an in-app update.
Filename: "{app}\deskhopper.exe"; Description: "Start DeskHopper"; Flags: nowait postinstall skipifsilent
Filename: "{app}\deskhopper.exe"; Flags: nowait; Check: WizardSilent

[UninstallRun]
Filename: "{sys}\taskkill.exe"; Parameters: "/IM deskhopper.exe /F"; Flags: runhidden; RunOnceId: "StopDeskHopper"
