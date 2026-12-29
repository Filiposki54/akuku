param([string]$Dist = 'dist')
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$work = Join-Path ([IO.Path]::GetTempPath()) 'akuku-camera-test'
Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory $work | Out-Null
$fail = [Collections.Generic.List[string]]::new()
"windows: $([Environment]::OSVersion.Version)"
# Windows 10 and Server 2022 have no Media Foundation virtual cameras.
$mf = [Environment]::OSVersion.Version.Build -ge 22000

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

$installDir = Join-Path $env:ProgramFiles 'Akuku'
$clsid = '{8915DE76-B430-43EA-BFEB-A51F371DFB48}'
$legacyDir = Join-Path $env:LOCALAPPDATA 'Programs\Akuku'
$legacyCam = "HKCU:\Software\Classes\CLSID\$clsid"
$createdLegacy = $false
if ($env:GITHUB_ACTIONS -and -not (Test-Path $legacyDir)) {
  New-Item -ItemType Directory $legacyDir -Force | Out-Null
  Set-Content "$legacyDir\akuku.exe" 'legacy'
  New-Item -Path $legacyCam -Force | Out-Null
  Set-ItemProperty $legacyCam '(default)' 'Akuku'
  $createdLegacy = $true
}

Copy-Item (Join-Path $Dist 'AkukuSetup.exe') "$work\AkukuSetup.exe"
$setup = Start-Process "$work\AkukuSetup.exe" -ArgumentList '/S' -Wait -PassThru
"installer: exit=$($setup.ExitCode)"
if ($setup.ExitCode -ne 0) { $fail.Add("installer exited with $($setup.ExitCode)") }
if ($createdLegacy) {
  "elevated installer left user-writable legacy dir untouched: $(Test-Path $legacyDir)"
  "install cleared legacy HKCU camera key: $(-not (Test-Path $legacyCam))"
  if (-not (Test-Path $legacyDir)) { $fail.Add('elevated installer deleted inside user-writable legacy dir') }
  if (Test-Path $legacyCam) { $fail.Add('install did not clear legacy HKCU camera key') }
}

$untrusted = Join-Path $work 'untrusted'
Copy-Item $installDir $untrusted -Recurse -Force
$rejected = Start-Process "$untrusted\akuku.exe" -ArgumentList '--install-camera' -WorkingDirectory $untrusted -Wait -PassThru
"untrusted --install-camera exit: $($rejected.ExitCode)"
if ($rejected.ExitCode -ne 1) { $fail.Add("untrusted akuku.exe --install-camera exited with $($rejected.ExitCode) instead of 1") }

$listed = @(Devices)
"directshow after install: $($listed -join ' ; ')"
if (-not ($listed -match '"Akuku" \(video\)')) { $fail.Add('ffmpeg lists no video device named Akuku') }
foreach ($entry in @(@{ view = 'CLSID'; dll = 'akuku-camera.dll' }, @{ view = 'WOW6432Node\CLSID'; dll = 'akuku-camera32.dll' })) {
  $v = $entry.view
  $inst = Get-ItemProperty "HKLM:\Software\Classes\$v\{860BB310-5D01-11d0-BD3B-00A0C911CE86}\Instance\$clsid" -ErrorAction SilentlyContinue
  $srv = (Get-ItemProperty "HKLM:\Software\Classes\$v\$clsid\InprocServer32" -ErrorAction SilentlyContinue).'(default)'
  $wantDll = Join-Path $installDir $entry.dll
  $ok = [bool]($inst -and $inst.FriendlyName -eq 'Akuku' -and $inst.FilterData -and $inst.FilterData.Length -gt 0 -and $srv -eq $wantDll)
  "registry HKLM $v FilterData+ProgramFiles: $ok"
  if (-not $ok) { $fail.Add("HKLM $v missing FilterData or wrong DLL ($srv)") }
}

$idle = Grab 'without-akuku'
"frame without Akuku running: mean luma $idle (the placeholder)"
if ($idle -lt 0) { $fail.Add('no frame from the Akuku camera') }
if ($mf) {
  $list = Mf list
  "media foundation after install: $list"
  if ($list -notmatch '"Akuku') { $fail.Add('Media Foundation lists no Akuku camera') }
  $grab = Mf grab
  "media foundation without Akuku running: $grab"
  if ($grab -notmatch 'mean luma [\d.]+') { $fail.Add('no frame from the Media Foundation camera without Akuku running') }
}

$app = Start-Process "$installDir\akuku.exe" -ArgumentList '--no-usb' -WorkingDirectory $installDir -PassThru -RedirectStandardError "$work\akuku-stderr.txt"
$deadline = [DateTime]::UtcNow.AddSeconds(30)
$fed = -1
# Akuku starts with its lid shut, so the cameras get the yellow cover until somebody opens it.
$cover = { param($luma) $luma -ge 160 -and $luma -le 185 }
do {
  $fed = Grab 'with-akuku'
} while (-not (& $cover $fed) -and -not $app.HasExited -and [DateTime]::UtcNow -lt $deadline)
"frame with Akuku running: mean luma $fed (Akuku's cover is 173)"
if (-not (& $cover $fed)) { $fail.Add("the camera does not show Akuku's cover (mean luma $fed)") }
if ($mf) {
  $grab = Mf grab
  "media foundation with Akuku running: $grab"
  if ($grab -notmatch 'mean luma ([\d.]+)' -or -not (& $cover ([double]$Matches[1]))) { $fail.Add("the Media Foundation camera does not show Akuku's cover") }
  foreach ($spec in '1280x720@30', '1280x720@60', '3840x2160@30') {
    $grab = Mf grab $spec
    "media foundation $spec with Akuku running: $grab"
    if ($grab -notmatch ([regex]::Escape($spec) + ' .*mean luma [\d.]+')) { $fail.Add("the Media Foundation camera does not deliver $spec") }
  }
}

# #162: a phone page without H.264 sends JPEG, which the packaged program has to decode by itself.
cmd /c "`"$ff`" -hide_banner -loglevel error -y -f lavfi -i color=white:s=640x360 -pix_fmt yuvj420p -frames:v 1 `"$work\phone.jpg`" 2>&1" | Out-Host
$phone = Start-ThreadJob -ArgumentList "$work\phone.jpg", (Join-Path $env:LOCALAPPDATA 'akuku\pairing'), "$work\resume", "$work\sending" {
  param($jpeg, $pairing, $resume, $sending)
  $ErrorActionPreference = 'Stop'
  $none = [Threading.CancellationToken]::None
  $url = "ws://127.0.0.1:8765/ws?t=$((Get-Content $pairing -Raw).Trim())"
  # Akuku may draw its idle picture before the port is open.
  $deadline = [DateTime]::UtcNow.AddSeconds(15)
  while ($true) {
    $ws = [Net.WebSockets.ClientWebSocket]::new()
    $ws.Options.SetRequestHeader('Origin', 'http://localhost:8765')
    try { $ws.ConnectAsync($url, $none).Wait(); break } catch { if ([DateTime]::UtcNow -gt $deadline) { throw } }
  }
  # The first byte says what the message holds: 0 is a JPEG picture.
  $frame = [ArraySegment[byte]]::new([byte[]](@([byte]0) + [IO.File]::ReadAllBytes($jpeg)))
  $said = [ArraySegment[byte]]::new([byte[]]::new(4096))
  $heard = $ws.ReceiveAsync($said, $none)
  while ($true) {
    $ws.SendAsync($frame, [Net.WebSockets.WebSocketMessageType]::Binary, $true, $none).Wait()
    # `fps:` above zero means that Akuku has decoded pictures of this phone.
    while ($heard.IsCompleted) {
      if ([Text.Encoding]::UTF8.GetString($said.Array, 0, $heard.Result.Count) -match '^fps:[1-9]') { New-Item $sending -Force | Out-Null }
      $heard = $ws.ReceiveAsync($said, $none)
    }
    if (Test-Path $resume) {
      # Resume on the phone opens the lid.
      Remove-Item $resume
      $text = [ArraySegment[byte]]::new([Text.Encoding]::UTF8.GetBytes('pause:0'))
      $ws.SendAsync($text, [Net.WebSockets.WebSocketMessageType]::Text, $true, $none).Wait()
    }
    [Threading.Thread]::Sleep(50) # sleep-ok: 20 fps, the pace of a phone
  }
}
$deadline = [DateTime]::UtcNow.AddSeconds(30)
while (-not (Test-Path "$work\sending") -and $phone.State -in 'NotStarted', 'Running' -and [DateTime]::UtcNow -lt $deadline) {
  [Threading.Thread]::Sleep(100) # sleep-ok: polls until Akuku has decoded pictures of the phone
}
if (-not (Test-Path "$work\sending")) { $fail.Add('Akuku never said that it gets pictures from the phone') }
$covered = Grab 'phone-before-resume'
"frame while the phone sends and nobody opened the lid: mean luma $covered"
if (-not (& $cover $covered)) { $fail.Add("the camera shows a phone that nobody uncovered (mean luma $covered)") }
New-Item "$work\resume" | Out-Null
$deadline = [DateTime]::UtcNow.AddSeconds(30)
do {
  $jpegLuma = Grab 'phone-sends-jpeg'
} while ($jpegLuma -lt 200 -and $phone.State -in 'NotStarted', 'Running' -and [DateTime]::UtcNow -lt $deadline)
"frame while the phone sends white JPEG pictures: mean luma $jpegLuma, sender $($phone.State)"
if ($jpegLuma -lt 200) { $fail.Add("the packaged Akuku shows no picture from a phone that sends JPEG (mean luma $jpegLuma)") }
if ($phone.State -ne 'Running') { $fail.Add("the JPEG sender stopped: $($phone.JobStateInfo.Reason.Message)") }
Remove-Job $phone -Force
Stop-Process -Id $app.Id -Force -ErrorAction SilentlyContinue
$app.WaitForExit()
"akuku stderr: $(Get-Content "$work\akuku-stderr.txt" -Raw)"
if ($createdLegacy) {
  Remove-Item $legacyDir -Recurse -Force -ErrorAction SilentlyContinue
}

function UnexpectedLeftovers($dir) {
  if (-not (Test-Path $dir)) { return @() }
  $remaining = @(Get-ChildItem $dir -Force | ForEach-Object { $_.Name })
  if ($remaining.Count -eq 0) { return @() }
  $pending = @((Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager' -Name PendingFileRenameOperations -ErrorAction SilentlyContinue).PendingFileRenameOperations | ForEach-Object { $_ -replace '^\*\d+', '' })
  return @($remaining | Where-Object {
    $isOldDll = $_ -match '^akuku-camera(32)?-\d+\.old$'
    $scheduled = $pending -contains "\??\$(Join-Path $dir $_)"
    -not ($isOldDll -and $scheduled)
  })
}

Start-Process "$installDir\uninstall.exe" -ArgumentList '/S' -Wait
$uninstDeadline = [DateTime]::UtcNow.AddSeconds(30)
$unexpected = UnexpectedLeftovers $installDir
while ($unexpected.Count -gt 0 -and [DateTime]::UtcNow -lt $uninstDeadline) {
  [Threading.Thread]::Sleep(250)
  $unexpected = UnexpectedLeftovers $installDir
}
$left = @(Devices)
"directshow after uninstall: $($left -join ' ; ')"
if ($left -match '"Akuku" \(video\)') { $fail.Add('the Akuku camera is still listed after uninstall') }
if ($mf) {
  $list = Mf list
  "media foundation after uninstall: $list"
  if ($list -match '"Akuku') { $fail.Add('Media Foundation still lists the Akuku camera after uninstall') }
}
if (Test-Path $installDir) {
  $remaining = @(Get-ChildItem $installDir -Force | ForEach-Object { $_.Name })
  "remaining in Program Files\Akuku after uninstall: $($remaining -join ' ')"
}
if ($unexpected.Count -gt 0) {
  $pending = @((Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager' -Name PendingFileRenameOperations -ErrorAction SilentlyContinue).PendingFileRenameOperations)
  "PendingFileRenameOperations: $(($pending | ForEach-Object { "'$_'" }) -join ', ')"
  $fail.Add("uninstall left unexpected files in Program Files\Akuku: $($unexpected -join ', ')")
}

New-Item -ItemType Directory -Force 'camera-proof' | Out-Null
Copy-Item "$work\*.png" 'camera-proof' -ErrorAction SilentlyContinue
if ($fail.Count) { "RESULT: FAIL: $($fail -join '; ')"; exit 1 }
'RESULT: PASS'
