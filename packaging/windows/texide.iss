#ifndef MyAppVersion
  #define MyAppVersion "0.2.2"
#endif
#ifndef MyStageDir
  #define MyStageDir "..\..\dist\texide-v0.2.2-x86_64-windows"
#endif
#ifndef MyOutputDir
  #define MyOutputDir "..\..\dist"
#endif
#ifndef MyOutputBaseFilename
  #define MyOutputBaseFilename "TeXIDE-v0.2.2-x86_64-setup"
#endif

[Setup]
AppId={{7A9B2D3E-4C1F-4B56-9E8A-5F3B1D8C4E10}
AppName=TeXIDE
AppVersion={#MyAppVersion}
AppPublisher=CapDMarshal
AppPublisherURL=https://github.com/CapDMarshal/TeXIDE
AppSupportURL=https://github.com/CapDMarshal/TeXIDE/issues
DefaultDirName={autopf}\TeXIDE
DefaultGroupName=TeXIDE
PrivilegesRequired=lowest
AllowNoIcons=yes
LicenseFile=..\..\LICENSE
OutputDir={#MyOutputDir}
OutputBaseFilename={#MyOutputBaseFilename}
SetupIconFile=..\..\assets\icon.ico
UninstallDisplayIcon={app}\bin\texide.exe
Compression=lzma2/normal
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
ChangesEnvironment=yes
ChangesAssociations=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "addtopath"; Description: "Add TeXIDE to user PATH (enables 'texide' in PowerShell/CMD)"; GroupDescription: "System Integration:"
Name: "associate_tex"; Description: "Associate .tex files with TeXIDE"; GroupDescription: "System Integration:"; Flags: unchecked

[Files]
Source: "{#MyStageDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs skipifsourcedoesntexist

[Icons]
Name: "{group}\TeXIDE"; Filename: "{app}\bin\texide.exe"; IconFilename: "{app}\icon.ico"
Name: "{group}\Uninstall TeXIDE"; Filename: "{uninstallexe}"
Name: "{autodesktop}\TeXIDE"; Filename: "{app}\bin\texide.exe"; IconFilename: "{app}\icon.ico"; Tasks: desktopicon

[Registry]
; Add {app}\bin to user PATH when selected
Root: HKCU; Subkey: "Environment"; ValueType: expandsz; ValueName: "Path"; ValueData: "{olddata};{app}\bin"; Tasks: addtopath; Check: NeedsAddPath(ExpandConstant('{app}\bin'))

; Optional .tex file association under HKA (HKCU when PrivilegesRequired=lowest)
Root: HKA; Subkey: "Software\Classes\.tex\OpenWithProgids"; ValueType: string; ValueName: "TeXIDE.tex"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate_tex
Root: HKA; Subkey: "Software\Classes\TeXIDE.tex"; ValueType: string; ValueName: ""; ValueData: "LaTeX Source Document"; Flags: uninsdeletekey; Tasks: associate_tex
Root: HKA; Subkey: "Software\Classes\TeXIDE.tex\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\bin\texide.exe,0"; Tasks: associate_tex
Root: HKA; Subkey: "Software\Classes\TeXIDE.tex\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\bin\texide.exe"" ""%1"""; Tasks: associate_tex

[Run]
Filename: "{app}\bin\texide.exe"; Description: "{cm:LaunchProgram,TeXIDE}"; Flags: nowait postinstall skipifsilent

[Code]
function NeedsAddPath(Param: string): boolean;
var
  OrigPath: string;
begin
  if not RegQueryStringValue(HKEY_CURRENT_USER, 'Environment', 'Path', OrigPath) then
  begin
    Result := True;
    exit;
  end;
  Result := Pos(';' + Uppercase(Param) + ';', ';' + Uppercase(OrigPath) + ';') = 0;
end;
