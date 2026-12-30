$ErrorActionPreference = 'Continue'
$dir = Split-Path -Parent $MyInvocation.MyCommand.Path
$log = Join-Path $dir 'test-windows.txt'
$work = Join-Path $env:LOCALAPPDATA 'akuku-test'
$fail = [Collections.Generic.List[string]]::new()
function Log($s) { $s | Out-File $log -Append -Encoding utf8 }
'' | Out-File $log -Encoding utf8

Get-Process akuku -ErrorAction SilentlyContinue | Stop-Process -Force
Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory "$work\cam" -Force | Out-Null
Copy-Item (Join-Path $dir 'akuku-phone.html') "$work\cam\index.html"
$installDir = Join-Path $env:ProgramFiles 'Akuku'
$exe = Join-Path $installDir 'akuku.exe'
$menu = Join-Path ([Environment]::GetFolderPath('CommonPrograms')) 'Akuku.lnk'
$uninstKey = 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Akuku'
Log "windows: $([Environment]::OSVersion.Version)"
# Windows 10 has no Media Foundation virtual cameras.
$mf = [Environment]::OSVersion.Version.Build -ge 22000
Copy-Item (Join-Path $dir 'AkukuSetup.exe') "$work\AkukuSetup.exe"
$i = Start-Process "$work\AkukuSetup.exe" -ArgumentList '/S' -Wait -PassThru
$ver = (Get-ItemProperty $uninstKey -ErrorAction SilentlyContinue).DisplayVersion
Log "installer: exit=$($i.ExitCode) start_menu=$(Test-Path $menu) registered_version=$ver"
if ($i.ExitCode -ne 0) { $fail.Add("installer exit code $($i.ExitCode)") }
if (-not (Test-Path $menu)) { $fail.Add('no Start menu shortcut') }
if (-not $ver) { $fail.Add('not registered in Apps and features') }
Log "files: $((Get-ChildItem (Split-Path $exe) -Name) -join ' ')"
$clsid = '{8915DE76-B430-43EA-BFEB-A51F371DFB48}'
# 64-bit apps read Classes\CLSID, 32-bit apps read Classes\WOW6432Node\CLSID (both in HKLM with FilterData).
$camKeys = foreach ($v in 'CLSID', 'WOW6432Node\CLSID') {
  "HKLM:\Software\Classes\$v\$clsid", "HKLM:\Software\Classes\$v\{860BB310-5D01-11d0-BD3B-00A0C911CE86}\Instance\$clsid"
}
foreach ($i in 0, 2) {
  $camDll = (Get-ItemProperty "$($camKeys[$i])\InprocServer32" -ErrorAction SilentlyContinue).'(default)'
  $inst = Get-ItemProperty $camKeys[$i + 1] -ErrorAction SilentlyContinue
  $camName = $inst.FriendlyName
  $hasFilterData = [bool]($inst.FilterData -and $inst.FilterData.Length -gt 0)
  Log "camera: view=$(('64-bit', '', '32-bit')[$i]) name=$camName dll=$(if ($camDll) { Split-Path $camDll -Leaf }) dll_exists=$([bool]($camDll -and (Test-Path $camDll))) filter_data=$hasFilterData"
  if ($camName -ne 'Akuku' -or -not ($camDll -and (Test-Path $camDll)) -or -not $hasFilterData) {
    $fail.Add("camera not registered with FilterData for $(('64-bit', '', '32-bit')[$i]) apps")
  }
}
foreach ($v in 'CLSID', 'WOW6432Node\CLSID') {
  $camKeys += "HKCU:\Software\Classes\$v\$clsid", "HKCU:\Software\Classes\$v\{860BB310-5D01-11d0-BD3B-00A0C911CE86}\Instance\$clsid"
}
$camKeys += 'HKLM:\Software\Classes\CLSID\{8363B8FA-F925-41F4-81C5-A4E562760E1E}'
$mfDll = (Get-ItemProperty 'HKLM:\Software\Classes\CLSID\{8363B8FA-F925-41F4-81C5-A4E562760E1E}\InprocServer32' -ErrorAction SilentlyContinue).'(default)'
Log "camera: mf_source_dll_exists=$([bool]($mfDll -and (Test-Path $mfDll)))"
if ($mf -and -not ($mfDll -and (Test-Path $mfDll))) { $fail.Add('Media Foundation source not registered') }

$p = Start-Process $exe -PassThru -WorkingDirectory (Split-Path $exe) -RedirectStandardOutput "$work\out.txt" -RedirectStandardError "$work\err.txt"
Start-Sleep 6
$p.Refresh()
Log "started: alive=$(-not $p.HasExited) window='$($p.MainWindowTitle)'"

Add-Type -AssemblyName System.Windows.Forms,System.Drawing
$shot = {
  param($name)
  try {
    $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
    $bmp = New-Object System.Drawing.Bitmap $b.Width,$b.Height
    [System.Drawing.Graphics]::FromImage($bmp).CopyFromScreen($b.Location,[System.Drawing.Point]::Empty,$b.Size)
    $bmp.Save((Join-Path $dir $name))
  } catch { Log "screenshot $name failed: $_" }
}
(New-Object -ComObject WScript.Shell).AppActivate($p.Id) | Out-Null
Start-Sleep 2
& $shot 'test-windows-window.png'

# Evaluates a line of JavaScript in a page, by default its text.
function Read-Page($port, $like, $js = 'document.body.innerText') {
  $t = (Invoke-RestMethod "http://127.0.0.1:$port/json") | Where-Object { $_.type -eq 'page' -and $_.url -like $like } | Select-Object -First 1
  $ws = New-Object Net.WebSockets.ClientWebSocket
  $ws.ConnectAsync([Uri]$t.webSocketDebuggerUrl,[Threading.CancellationToken]::None).Wait()
  $m = @{ id = 1; method = 'Runtime.evaluate'; params = @{ expression = $js; returnByValue = $true } } | ConvertTo-Json -Compress
  $ws.SendAsync([ArraySegment[byte]][Text.Encoding]::UTF8.GetBytes($m),'Text',$true,[Threading.CancellationToken]::None).Wait()
  $buf = New-Object byte[] 65536
  $r = $ws.ReceiveAsync([ArraySegment[byte]]$buf,[Threading.CancellationToken]::None).Result
  ([Text.Encoding]::UTF8.GetString($buf,0,$r.Count) | ConvertFrom-Json).result.result.value
}

$st = Join-Path $env:LOCALAPPDATA 'akuku'
$page = ''
if (Test-Path "$st\rtc-cert.der") {
  $b64 = { param($x) [Convert]::ToBase64String($x).TrimEnd('=').Replace('+','-').Replace('/','_') }
  $f = & $b64 ([Security.Cryptography.SHA256]::Create().ComputeHash([IO.File]::ReadAllBytes("$st\rtc-cert.der")))
  $ip = (Get-NetIPConfiguration | Where-Object { $_.IPv4DefaultGateway } | Select-Object -First 1).IPv4Address.IPAddress
  $url = "$(([Uri]"$work\cam\index.html").AbsoluteUri)#t=$((Get-Content "$st\pairing" -Raw).Trim())&d=${ip}:8443&f=$f"
  $edge = "${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe"
  $prof = Join-Path $env:TEMP 'akuku-edge'
  Remove-Item $prof -Recurse -Force -ErrorAction SilentlyContinue
  $e = Start-Process $edge -PassThru -ArgumentList "--user-data-dir=`"$prof`"",'--no-first-run','--no-default-browser-check','--use-fake-device-for-media-stream','--use-fake-ui-for-media-stream','--autoplay-policy=no-user-gesture-required','--remote-debugging-port=9333','--disable-backgrounding-occluded-windows','--disable-features=LocalNetworkAccessChecks','--window-position=0,300','--window-size=1000,420',"`"$url`""
  Start-Sleep 25
  Log "edge: $((Get-Item $edge).VersionInfo.ProductVersion)"
  try { $page = Read-Page 9333 '*akuku-test*' } catch { Log "page read failed: $_" }

  Copy-Item (Join-Path $dir 'test-camera.html') "$work\camera.html"
  $cprof = Join-Path $env:TEMP 'akuku-edge-camera'
  Remove-Item $cprof -Recurse -Force -ErrorAction SilentlyContinue
  $c = Start-Process $edge -PassThru -ArgumentList "--user-data-dir=`"$cprof`"",'--no-first-run','--no-default-browser-check','--use-fake-ui-for-media-stream','--autoplay-policy=no-user-gesture-required','--remote-debugging-port=9334','--window-position=560,0','--window-size=720,640',"`"$(([Uri]"$work\camera.html").AbsoluteUri)`""
  # What another app gets from each Akuku camera.
  function Read-Camera {
    $cam = ''
    for ($n = 0; $n -lt 20 -and $cam -notmatch '^(done|error)'; $n++) {
      Start-Sleep 2 # sleep-ok: polls the camera page until it says done, at most 20 times
      try { $cam = Read-Page 9334 '*camera.html*' } catch {}
    }
    $cam
  }

  # Akuku starts covered: the page must say so and other apps must get the cover, until Resume on the
  # phone shows them the picture. A release before 0.9 has no cover at the start.
  if ((Get-Content "$work\cam\index.html" -Raw) -match 'Others see the cover') {
    $covered = $page -match 'Others see the cover'
    Log "covered_start: $covered"
    if (-not $covered) { $fail.Add('the phone page does not say that others see the cover') }
    $cam = Read-Camera
    Log "camera_app_covered: $($cam -replace "`n",' | ')"
    if ($cam -notmatch 'cover=yes' -or $cam -match 'cover=(no|blank)') { $fail.Add('another app does not see the cover before Resume') }
    try { Read-Page 9334 '*camera.html*' "document.getElementById('out').textContent = 'running'; location.reload()" | Out-Null } catch { Log "camera reload failed: $_" }
  }
  try {
    if ($page -match 'Others see the cover') { Read-Page 9333 '*akuku-test*' "document.querySelector('#pause').click()" | Out-Null }
    for ($n = 0; $n -lt 20 -and $page -notmatch 'Live on your computer'; $n++) {
      Start-Sleep -Milliseconds 500 # sleep-ok: polls the phone page until it says live, at most 20 times
      $page = Read-Page 9333 '*akuku-test*'
    }
  } catch { Log "resume failed: $_" }
  Log "page: $($page -replace "`n",' | ')"

  $cam = Read-Camera
  Log "camera_app: $($cam -replace "`n",' | ')"
  & $shot 'test-windows-camera.png'
  if ($cam -match 'cover=(yes|blank)') { $fail.Add('another app still sees the cover after Resume') }
  $sd = { param($pattern) if ($cam -match "(?m)^${pattern}: \d+x\d+ .*sd=(?<sd>[\d.]+)") { [double]$Matches['sd'] } else { -1 } }
  if ((& $sd 'Akuku') -lt 8) { $fail.Add('the DirectShow Akuku camera shows no picture in a browser') }
  # Windows translates the suffix of the Media Foundation camera: "Akuku (Windows Virtual Camera)" in English.
  if ($mf -and (& $sd 'Akuku .+') -lt 8) { $fail.Add('the Media Foundation Akuku camera shows no picture in a browser') }
} else { $fail.Add('no rtc-cert.der in state dir') }

$q = Get-Process -Id $p.Id -ErrorAction SilentlyContinue
if (-not $q) { $fail.Add('akuku exited') }
elseif ($q.MainWindowTitle -notlike 'Akuku*') { $fail.Add("window title '$($q.MainWindowTitle)'") }
if ($q) { Log "running: ram_mb=$([int]($q.WorkingSet64/1MB))" }
if (-not (Get-NetTCPConnection -State Listen -LocalPort 8443 -OwningProcess $p.Id -ErrorAction SilentlyContinue)) { $fail.Add('no TCP 8443 listener owned by akuku') }
if (-not (Get-NetUDPEndpoint -LocalPort 8443 -OwningProcess $p.Id -ErrorAction SilentlyContinue)) { $fail.Add('no UDP 8443 endpoint owned by akuku') }
if ($page -notmatch 'Live on your computer') { $fail.Add("phone page not live") }
if ($page -notmatch 'computer: ([1-9]\d*) fps') { $fail.Add('computer received no frames') }

(New-Object -ComObject WScript.Shell).AppActivate($p.Id) | Out-Null
Start-Sleep 2
& $shot 'test-windows-picture.png'
Get-Process msedge -ErrorAction SilentlyContinue | Where-Object { $_.Path -and $e -and $_.StartTime -ge $e.StartTime } | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep 2
Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
Log "stderr: $(Get-Content "$work\err.txt" -Raw -ErrorAction SilentlyContinue)"
Start-Process "$installDir\uninstall.exe" -ArgumentList '/S' -Wait
for ($n = 0; $n -lt 20 -and ((Test-Path $exe) -or (Test-Path $menu) -or (Test-Path $uninstKey)); $n++) { Start-Sleep 1 }
$camLeft = @($camKeys | Where-Object { Test-Path $_ }).Count
Log "uninstall: removed=$(-not (Test-Path $exe)) start_menu=$(Test-Path $menu) registered=$(Test-Path $uninstKey) camera_keys=$camLeft"
if ((Test-Path $exe) -or (Test-Path $menu) -or (Test-Path $uninstKey) -or $camLeft) { $fail.Add('uninstall left Akuku behind') }
if ($fail.Count) { Log "RESULT: FAIL: $($fail -join '; ')" } else { Log 'RESULT: PASS' }
Log 'done'
