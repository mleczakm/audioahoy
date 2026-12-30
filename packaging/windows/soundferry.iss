; Inno Setup script. Installs for the current user, so no administrator is needed.
[Setup]
AppId={{6E0B4C1E-5B0A-4A55-9B8E-2D1C7A5F9E31}
AppName=SoundFerry
AppVersion={#Version}
AppPublisher=Michał Mleczko
AppPublisherURL=https://github.com/mleczakm/soundferry
DefaultDirName={autopf}\SoundFerry
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
OutputDir=..\..\dist
OutputBaseFilename=SoundFerry-windows-setup
SetupIconFile=..\..\desktop\icon.ico
UninstallDisplayIcon={app}\soundferry.exe
Compression=lzma2
SolidCompression=yes
WizardStyle=modern

[Tasks]
Name: desktopicon; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[Files]
Source: "..\..\target\release\soundferry.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\SoundFerry"; Filename: "{app}\soundferry.exe"
Name: "{autodesktop}\SoundFerry"; Filename: "{app}\soundferry.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\soundferry.exe"; Description: "{cm:LaunchProgram,SoundFerry}"; Flags: nowait postinstall skipifsilent
