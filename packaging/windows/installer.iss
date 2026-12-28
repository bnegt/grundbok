; Inno Setup-skript för Grundbok (fristående Windows-installer utan externa beroenden)
; Bygg först: cargo build --release -p grundbok-server --target x86_64-pc-windows-msvc

[Setup]
AppName=Grundbok
AppVersion=0.1.1
AppPublisher=Grundbok
DefaultDirName={autopf}\Grundbok
DefaultGroupName=Grundbok
OutputDir=..\..\dist
OutputBaseFilename=Grundbok-Setup-0.1.1
Compression=lzma2
SolidCompression=yes
PrivilegesRequired=lowest
UninstallDisplayIcon={app}\grundbok.exe
; Ett Grundbok som är igång stängs vid uppgradering
CloseApplications=force

[Languages]
Name: "swedish"; MessagesFile: "compiler:Languages\Swedish.isl"

[Files]
Source: "..\..\target\release\grundbok-server.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\target\release\grundbok.exe"; DestDir: "{app}"; Flags: ignoreversion

[InstallDelete]
; API-exemplet som följde med tidigare
Type: files; Name: "{app}\ui\index.html"
Type: dirifempty; Name: "{app}\ui"

[Icons]
Name: "{group}\Grundbok"; Filename: "{app}\grundbok.exe"
Name: "{group}\Byt server i Grundbok"; Filename: "{app}\grundbok.exe"; Parameters: "--valj-server"
Name: "{group}\Avinstallera Grundbok"; Filename: "{uninstallexe}"

[Run]
Filename: "{app}\grundbok.exe"; Description: "Starta Grundbok nu"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM grundbok.exe"; Flags: runhidden; RunOnceId: "StoppaGrundbok"
