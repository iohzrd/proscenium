; The Windows installer of the client (Inno Setup 6):
;
;   iscc /DVersion=<version> /DRoot=<repository> client\packaging\windows\proscenium.iss
;
; Installs target\release\proscenium.exe for the current user, without administrator
; rights, with a Start menu entry, and makes it the handler of proscenium:// links. A
; later launch for a link hands the link to the running app (windows_instance.rs).
; Writes target\packaging\Proscenium-<version>-windows-x86_64-setup.exe.

#ifndef Version
  #error Pass the version: /DVersion=<version>
#endif
#ifndef Root
  #define Root "..\..\.."
#endif

[Setup]
; Identifies the app across versions: an installer with the same AppId upgrades it.
AppId={{9414B962-E3A3-46FA-A307-D3FA1D98C246}
AppName=Proscenium
AppVersion={#Version}
AppVerName=Proscenium {#Version}
AppPublisher=Proscenium
DefaultDirName={autopf}\Proscenium
DefaultGroupName=Proscenium
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir={#Root}\target\packaging
OutputBaseFilename=Proscenium-{#Version}-windows-x86_64-setup
SetupIconFile={#Root}\client\assets\icon.ico
UninstallDisplayIcon={app}\proscenium.exe
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
; Closes a running app before replacing it.
CloseApplications=yes

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#Root}\target\release\proscenium.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Proscenium"; Filename: "{app}\proscenium.exe"
Name: "{autodesktop}\Proscenium"; Filename: "{app}\proscenium.exe"; Tasks: desktopicon

[Registry]
; proscenium:// links start the app with the link as its argument. HKA is the current
; user's classes for a per-user installation.
Root: HKA; Subkey: "Software\Classes\proscenium"; ValueType: string; ValueName: ""; ValueData: "URL:Proscenium link"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\proscenium"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\proscenium\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: """{app}\proscenium.exe"",0"
Root: HKA; Subkey: "Software\Classes\proscenium\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\proscenium.exe"" ""%1"""

[Run]
Filename: "{app}\proscenium.exe"; Description: "{cm:LaunchProgram,Proscenium}"; Flags: nowait postinstall skipifsilent
