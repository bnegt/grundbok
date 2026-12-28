# Installerar dist\Grundbok-Setup-*.exe, startar programmet, avslutar det från webben och avinstallerar.
# Kör bara på en dator utan egen bokföring i Grundbok, till exempel i CI.
$ErrorActionPreference = 'Stop'
$data = "$env:LOCALAPPDATA\Grundbok"
$app = "$env:LOCALAPPDATA\Programs\Grundbok"
$bas = 'http://127.0.0.1:8100'
if (Test-Path $data) { throw "$data finns redan" }

$installer = (Get-ChildItem dist\Grundbok-Setup-*.exe | Select-Object -First 1).FullName
$p = Start-Process $installer '/VERYSILENT /SUPPRESSMSGBOXES /CURRENTUSER' -Wait -PassThru
if ($p.ExitCode) { throw "Installeraren gav $($p.ExitCode)" }
if (!(Test-Path "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\Grundbok\Grundbok.lnk")) { throw 'Genvägen saknas' }

# 2 i PE-huvudet betyder ett program utan konsolfönster
$bytes = [IO.File]::ReadAllBytes("$app\grundbok.exe")
$pe = [BitConverter]::ToInt32($bytes, 0x3c)
if ([BitConverter]::ToUInt16($bytes, $pe + 24 + 68) -ne 2) { throw 'grundbok.exe öppnar ett konsolfönster' }

# Första starten frågar annars i webbläsaren var man ska arbeta. Valet sparas till de andra starterna.
$program = Start-Process "$app\grundbok.exe" '--lokal' -PassThru
$null = $program.Handle  # behövs för att läsa ExitCode efteråt
foreach ($i in 1..60) {
  try { $null = Invoke-RestMethod "$bas/api/v1/auth/session"; break } catch { if ($i -eq 60) { throw }; Start-Sleep 1 }
}
$igen = Start-Process "$app\grundbok.exe" -PassThru
$null = $igen.Handle
if (!$igen.WaitForExit(30000) -or $igen.ExitCode) { throw 'En andra start ska bara öppna webbläsaren' }

$huvuden = @{ Origin = $bas }
$ny = @{ anvandarnamn = 'prov'; losenord = 'ett-langt-losenord' } | ConvertTo-Json
$svar = Invoke-RestMethod "$bas/api/v1/auth/setup" -Method Post -Headers $huvuden -ContentType 'application/json' -Body $ny -SessionVariable webb
if (!$svar.kan_avslutas) { throw 'Går inte att avsluta från webben' }
$null = Invoke-RestMethod "$bas/api/v1/app/quit" -Method Post -Headers $huvuden -WebSession $webb
if (!$program.WaitForExit(30000) -or $program.ExitCode) { throw 'Programmet avslutades inte' }

# Avinstallera medan programmet är igång. Bokföringen ska finnas kvar.
$program = Start-Process "$app\grundbok.exe" -PassThru
Start-Sleep 5
Start-Process "$app\unins000.exe" '/VERYSILENT /SUPPRESSMSGBOXES' -Wait
foreach ($i in 1..30) { if (!(Test-Path "$app\grundbok.exe")) { break }; Start-Sleep 1 }
if (Test-Path "$app\grundbok.exe") { throw 'Programmet finns kvar efter avinstallationen' }
if (!(Test-Path "$data\grundbok.sqlite3")) { throw 'Bokföringen försvann' }
'ok'
