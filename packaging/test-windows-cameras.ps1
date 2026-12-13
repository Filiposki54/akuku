param([string]$Dist = 'dist')
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$work = Join-Path ([IO.Path]::GetTempPath()) 'akuku-camera-test'
Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory $work | Out-Null
$fail = [Collections.Generic.List[string]]::new()
"windows: $([Environment]::OSVersion.Version)"

$build = Get-Content (Join-Path $PSScriptRoot 'windows.sh') -Raw
if ($build -notmatch 'fetch ffmpeg\.zip (\w+) \\\s+(\S+)') { throw 'windows.sh names no ffmpeg build' }
$sha, $url = $Matches[1], $Matches[2]
Invoke-WebRequest $url -OutFile "$work\ffmpeg.zip"
if ((Get-FileHash "$work\ffmpeg.zip" -Algorithm SHA256).Hash -ne $sha) { throw 'ffmpeg checksum mismatch' }
Expand-Archive "$work\ffmpeg.zip" "$work\ffmpeg"
$ff = (Get-ChildItem "$work\ffmpeg" -Recurse -Filter ffmpeg.exe | Select-Object -First 1).FullName

function Devices {
  cmd /c "`"$ff`" -hide_banner -f dshow -list_devices true -i dummy 2>&1" | Where-Object { $_ -match '\(video\)' }
}

$check = Join-Path $work 'camera-check.exe'
Copy-Item (Join-Path $Dist 'camera-check.exe') $check
if ($env:GITHUB_ACTIONS) {
  foreach ($k in 'HKCU:\Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\webcam', 'HKCU:\Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\webcam\NonPackaged', 'HKLM:\Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\webcam') {
    if (-not (Test-Path $k)) { New-Item -Force $k | Out-Null }
    Set-ItemProperty $k Value 'Allow'
  }
}
function Mf { (& $check @args 2>&1) -join ' ' }

function Grab($name) {
  $raw = "$work\$name.yuv"
  cmd /c "`"$ff`" -hide_banner -loglevel error -y -f dshow -video_size 640x360 -i video=Akuku -frames:v 1 -f rawvideo -pix_fmt yuyv422 `"$raw`" 2>&1" | Out-Host
  cmd /c "`"$ff`" -hide_banner -loglevel error -y -f rawvideo -pix_fmt yuyv422 -s 640x360 -i `"$raw`" `"$work\$name.png`" 2>&1" | Out-Host
  if (-not (Test-Path $raw)) { return -1 }
  $bytes = [IO.File]::ReadAllBytes($raw)
  $sum = 0
  for ($i = 0; $i -lt $bytes.Length; $i += 2) { $sum += $bytes[$i] }
  [math]::Round($sum / ($bytes.Length / 2), 1)
}

Copy-Item (Join-Path $Dist 'AkukuSetup.exe') "$work\AkukuSetup.exe"
$setup = Start-Process "$work\AkukuSetup.exe" -ArgumentList '/S', "/D=$work\akuku" -Wait -PassThru
"installer: exit=$($setup.ExitCode)"

$listed = @(Devices)
"directshow after install: $($listed -join ' ; ')"
if (-not ($listed -match '"Akuku" \(video\)')) { $fail.Add('ffmpeg lists no video device named Akuku') }
$clsid = '{8915DE76-B430-43EA-BFEB-A51F371DFB48}'
foreach ($v in 'CLSID', 'WOW6432Node\CLSID') {
  $inst = Get-ItemProperty "HKLM:\Software\Classes\$v\{860BB310-5D01-11d0-BD3B-00A0C911CE86}\Instance\$clsid" -ErrorAction SilentlyContinue
  $ok = [bool]($inst -and $inst.FriendlyName -eq 'Akuku' -and $inst.FilterData -and $inst.FilterData.Length -gt 0)
  "registry HKLM $v FilterData: $ok"
  if (-not $ok) { $fail.Add("HKLM $v missing FilterData") }
}

$idle = Grab 'without-akuku'
"frame without Akuku running: mean luma $idle (the placeholder)"
if ($idle -lt 0) { $fail.Add('no frame from the Akuku camera') }
$list = Mf list
"media foundation after install: $list"
if ($list -notmatch '"Akuku') { $fail.Add('Media Foundation lists no Akuku camera') }
$grab = Mf grab
"media foundation without Akuku running: $grab"
if ($grab -notmatch 'mean luma [\d.]+') { $fail.Add('no frame from the Media Foundation camera without Akuku running') }

$app = Start-Process "$work\akuku\akuku.exe" -ArgumentList '--no-usb' -WorkingDirectory "$work\akuku" -PassThru
$deadline = [DateTime]::UtcNow.AddSeconds(30)
$fed = -1
do {
  $fed = Grab 'with-akuku'
} while (($fed -lt 24 -or $fed -gt 40) -and -not $app.HasExited -and [DateTime]::UtcNow -lt $deadline)
"frame with Akuku running: mean luma $fed (Akuku's idle picture is 32)"
if ($fed -lt 24 -or $fed -gt 40) { $fail.Add("the camera does not show Akuku's picture (mean luma $fed)") }
$grab = Mf grab
"media foundation with Akuku running: $grab"
if ($grab -notmatch 'mean luma ([\d.]+)' -or [double]$Matches[1] -lt 24 -or [double]$Matches[1] -gt 40) { $fail.Add("the Media Foundation camera does not show Akuku's picture") }
foreach ($spec in '1280x720@30', '1280x720@60', '3840x2160@30') {
  $grab = Mf grab $spec
  "media foundation $spec with Akuku running: $grab"
  if ($grab -notmatch ([regex]::Escape($spec) + ' .*mean luma [\d.]+')) { $fail.Add("the Media Foundation camera does not deliver $spec") }
}
Stop-Process -Id $app.Id -Force -ErrorAction SilentlyContinue

Start-Process "$work\akuku\uninstall.exe" -ArgumentList '/S' -Wait
Start-Sleep 3
$left = @(Devices)
"directshow after uninstall: $($left -join ' ; ')"
if ($left -match '"Akuku" \(video\)') { $fail.Add('the Akuku camera is still listed after uninstall') }
$list = Mf list
"media foundation after uninstall: $list"
if ($list -match '"Akuku') { $fail.Add('Media Foundation still lists the Akuku camera after uninstall') }

New-Item -ItemType Directory -Force 'camera-proof' | Out-Null
Copy-Item "$work\*.png" 'camera-proof' -ErrorAction SilentlyContinue
if ($fail.Count) { "RESULT: FAIL: $($fail -join '; ')"; exit 1 }
'RESULT: PASS'
