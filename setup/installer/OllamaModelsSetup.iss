; Offline Models Pack for Arch Assistant (Ollama + Nue local models)

#define MyAppName        "Arch Assistant Models"
#define MyAppVersion     "3.0.0"
#define MyAppPublisher   "Trevor Mwengi Kising'u"

[Setup]
AppId={{9F1A8B23-CDC4-4FE8-B9A5-48FD50A15A9B}}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
DefaultDirName={autopf}\Arch Assistant
DisableDirPage=yes
DisableProgramGroupPage=yes
AllowNoIcons=yes
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
DiskSpanning=yes
DiskSliceSize=1900000000
SlicesPerDisk=1
Compression=lzma2/fast
SolidCompression=no
Uninstallable=no
OutputDir=C:\Users\trevo\Downloads\Arch-Installer-Out
OutputBaseFilename=OllamaModelsSetup

[Files]
Source: "..\..\ollama\models\*"; DestDir: "{app}\ollama\models"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "..\..\Nue\runtime\models\*"; DestDir: "{app}\Nue\runtime\models"; Flags: ignoreversion recursesubdirs createallsubdirs
