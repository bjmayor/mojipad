; Inno Setup script for the Windows installer (built by CI):
;   iscc /DVersion=0.1.0 /DSource=dist\pkg packaging\windows\mojipad.iss
; Installs per user (no admin prompt), adds a Start menu entry and offers
; Mojipad in "Open with" for common text files. Windows doesn't let apps
; make themselves the default; the user picks that in "Open with".

#ifndef Version
  #define Version "0.0.0"
#endif
#ifndef Source
  #define Source "..\..\dist\pkg"
#endif

[Setup]
AppId={{6C1E3E0B-6F7B-4C55-9C1B-4D0A1F6B9E21}
AppName=Mojipad
AppVersion={#Version}
AppPublisher=Mojipad contributors
AppPublisherURL=https://github.com/bjmayor/mojipad
DefaultDirName={autopf}\Mojipad
DefaultGroupName=Mojipad
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
OutputDir=..\..\dist
OutputBaseFilename=Mojipad-{#Version}-windows-x64-setup
SetupIconFile=..\..\assets\icon.ico
UninstallDisplayIcon={app}\mojipad.exe
Compression=lzma2
SolidCompression=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
ChangesAssociations=yes
WizardStyle=modern

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#Source}\mojipad.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Source}\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Source}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\Mojipad"; Filename: "{app}\mojipad.exe"
Name: "{autodesktop}\Mojipad"; Filename: "{app}\mojipad.exe"; Tasks: desktopicon

[Registry]
; The program, so "Open with > Choose another app" lists it by name.
Root: HKA; Subkey: "Software\Classes\Applications\mojipad.exe"; ValueType: string; ValueName: "FriendlyAppName"; ValueData: "Mojipad"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\Applications\mojipad.exe\shell\open\command"; ValueType: string; ValueData: """{app}\mojipad.exe"" ""%1"""
; A ProgID for text files.
Root: HKA; Subkey: "Software\Classes\Mojipad.Text"; ValueType: string; ValueData: "Text Document"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\Mojipad.Text\DefaultIcon"; ValueType: string; ValueData: "{app}\mojipad.exe,0"
Root: HKA; Subkey: "Software\Classes\Mojipad.Text\shell\open\command"; ValueType: string; ValueData: """{app}\mojipad.exe"" ""%1"""
; Folders: right-click a folder, or inside one, → "Open with Mojipad".
Root: HKA; Subkey: "Software\Classes\Directory\shell\Mojipad"; ValueType: string; ValueData: "Open with Mojipad"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\Directory\shell\Mojipad"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\mojipad.exe,0"
Root: HKA; Subkey: "Software\Classes\Directory\shell\Mojipad\command"; ValueType: string; ValueData: """{app}\mojipad.exe"" ""%1"""
Root: HKA; Subkey: "Software\Classes\Directory\Background\shell\Mojipad"; ValueType: string; ValueData: "Open with Mojipad"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\Directory\Background\shell\Mojipad"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\mojipad.exe,0"
Root: HKA; Subkey: "Software\Classes\Directory\Background\shell\Mojipad\command"; ValueType: string; ValueData: """{app}\mojipad.exe"" ""%V"""
; Offer it in "Open with" for these extensions (doesn't change the default).
#define Ext(E) 'Root: HKA; Subkey: "Software\Classes\.' + E + '\OpenWithProgids"; ValueType: string; ValueName: "Mojipad.Text"; ValueData: ""; Flags: uninsdeletevalue'
#emit Ext("txt")
#emit Ext("log")
#emit Ext("md")
#emit Ext("csv")
#emit Ext("json")
#emit Ext("xml")
#emit Ext("yaml")
#emit Ext("yml")
#emit Ext("toml")
#emit Ext("ini")
#emit Ext("cfg")
#emit Ext("conf")
#emit Ext("srt")
#emit Ext("nfo")
#emit Ext("bat")
#emit Ext("ps1")
#emit Ext("sh")
#emit Ext("py")
#emit Ext("js")
#emit Ext("ts")
#emit Ext("rs")
#emit Ext("go")
#emit Ext("c")
#emit Ext("h")
#emit Ext("cpp")
#emit Ext("java")
#emit Ext("html")
#emit Ext("css")
#emit Ext("sql")

[Run]
Filename: "{app}\mojipad.exe"; Description: "{cm:LaunchProgram,Mojipad}"; Flags: nowait postinstall skipifsilent
