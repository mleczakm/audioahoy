; Inno Setup script. Installs for the current user, so no administrator is needed.
[Setup]
AppId=@id@
AppName=@name@
AppVersion={#Version}
AppPublisher=Michał Mleczko
AppPublisherURL=https://mleczakm.github.io/aplikacje/@slug@/
DefaultDirName={autopf}\@name@
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
OutputDir=..\..\dist
OutputBaseFilename=@name@-windows-setup
SetupIconFile=..\..\brands\@slug@\icon.ico
UninstallDisplayIcon={app}\@slug@.exe
Compression=lzma2
SolidCompression=yes
WizardStyle=modern

[Tasks]
Name: desktopicon; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[Files]
Source: "..\..\target\release\@slug@.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\@name@"; Filename: "{app}\@slug@.exe"
Name: "{autodesktop}\@name@"; Filename: "{app}\@slug@.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\@slug@.exe"; Description: "{cm:LaunchProgram,@name@}"; Flags: nowait postinstall skipifsilent
