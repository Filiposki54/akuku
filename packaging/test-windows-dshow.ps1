param([string]$Dist = 'dist')
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$work = Join-Path ([IO.Path]::GetTempPath()) 'akuku-camera-test'
Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory $work | Out-Null
$fail = [Collections.Generic.List[string]]::new()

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
"devices after install: $($listed -join ' ; ')"
if (-not ($listed -match '"Akuku" \(video\)')) { $fail.Add('ffmpeg lists no video device named Akuku') }

$idle = Grab 'without-akuku'
"frame without Akuku running: mean luma $idle (the placeholder)"
if ($idle -lt 0) { $fail.Add('no frame from the Akuku camera') }

$app = Start-Process "$work\akuku\akuku.exe" -ArgumentList '--no-usb' -WorkingDirectory "$work\akuku" -PassThru
Start-Sleep 8
$fed = Grab 'with-akuku'
"frame with Akuku running: mean luma $fed (Akuku's idle picture is 32)"
if ($fed -lt 24 -or $fed -gt 40) { $fail.Add("the camera does not show Akuku's picture (mean luma $fed)") }
Stop-Process -Id $app.Id -Force -ErrorAction SilentlyContinue

Start-Process "$work\akuku\uninstall.exe" -ArgumentList '/S' -Wait
Start-Sleep 3
$left = @(Devices)
"devices after uninstall: $($left -join ' ; ')"
if ($left -match '"Akuku" \(video\)') { $fail.Add('the Akuku camera is still listed after uninstall') }

New-Item -ItemType Directory -Force 'camera-proof' | Out-Null
Copy-Item "$work\*.png" 'camera-proof' -ErrorAction SilentlyContinue
if ($fail.Count) { "RESULT: FAIL: $($fail -join '; ')"; exit 1 }
'RESULT: PASS'
