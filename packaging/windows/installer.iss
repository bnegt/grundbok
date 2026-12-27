; Inno Setup-skript för Grundbok (fristående Windows-installer utan externa beroenden)
; Bygg först: cargo build --release -p grundbok-server --target x86_64-pc-windows-msvc

[Setup]
AppName=Grundbok
AppVersion=0.1.0
AppPublisher=Grundbok
DefaultDirName={autopf}\Grundbok
DefaultGroupName=Grundbok
OutputDir=..\..\dist
OutputBaseFilename=Grundbok-Setup-0.1.0
Compression=lzma2
SolidCompression=yes
PrivilegesRequired=lowest
UninstallDisplayIcon={app}\grundbok-server.exe

[Languages]
Name: "swedish"; MessagesFile: "compiler:Languages\Swedish.isl"

[Files]
Source: "..\..\target\release\grundbok-server.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\examples\enkel-ui\index.html"; DestDir: "{app}\ui"; Flags: ignoreversion

[Icons]
Name: "{group}\Grundbok"; Filename: "{app}\grundbok-server.exe"; Parameters: "--local --data-dir ""{localappdata}\Grundbok"""
Name: "{group}\Avinstallera Grundbok"; Filename: "{uninstallexe}"

[Run]
Filename: "{app}\grundbok-server.exe"; Parameters: "--local --data-dir ""{localappdata}\Grundbok"""; Description: "Starta Grundbok nu"; Flags: nowait postinstall skipifsilent
