#Requires -Version 5.1
<#
.SYNOPSIS
  Elevated acceptance for the SoulTraffic Windows service (M1).

.DESCRIPTION
  Run this ONLY from an elevated PowerShell on a Windows machine where installing the
  service is acceptable. It installs SoulTrafficService as LocalService, checks SCM state,
  the service account/DACL, the Program Files copy, the named pipe (via
  `soul-traffic-cli status --json` which sends `hello`), verifies ETW is running, runs a
  rate-limited long download while `live` samples per-process bytes, then uninstalls
  (unless -KeepService) and checks cleanup. It never touches the history database.

  Required: curl.exe (this script requires a rate-limited/long download so the app-level
  sampling window catches the traffic). All required checks call Fail(); there is no
  warning-only path that can still end in ALL CHECKS PASSED.

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File .\scripts\verify-windows-elevated.ps1
.EXAMPLE
  powershell -ExecutionPolicy Bypass -File .\scripts\verify-windows-elevated.ps1 -PlanOnly
#>
param(
  [string]$DistDir = "",
  [string]$DownloadUrl = "https://speed.cloudflare.com/__down?bytes=67108864",
  [int]$LiveSeconds = 20,
  [int]$DownloadSeconds = 12,
  [string]$RateLimit = "512k",
  [switch]$KeepService,
  [switch]$PlanOnly
)

$ErrorActionPreference = "Stop"
$script:Failures = @()
$script:TrafficPassed = $false

function Write-Step([string]$Text) { Write-Host "`n=== $Text ===" -ForegroundColor Cyan }
function Fail([string]$Text) { $script:Failures += $Text; Write-Host "FAIL: $Text" -ForegroundColor Red }
function Pass([string]$Text) { Write-Host "PASS: $Text" -ForegroundColor Green }

if ($PlanOnly) {
  Write-Host "Plan (no changes):"
  Write-Host "1. Require an elevated administrator token."
  Write-Host "2. Require curl.exe in PATH and validate timing parameters."
  Write-Host "3. Resolve build/windows-x64 (or windows/target/release) containing the three exes."
  Write-Host "4. soul-traffic-service.exe install --user <current user SID>"
  Write-Host "5. Assert sc query/qc/sdshow; registry ObjectName is LocalService; service DACL contains SYSTEM/Administrators/allowed user SID; check %ProgramFiles%\SoulTraffic\soul-traffic-service.exe"
  Write-Host "6. soul-traffic-cli.exe status --json (pipe hello, etwOk=true); wait up to 15s for ETW"
  Write-Host "7. Start 'soul-traffic-cli.exe live --seconds $LiveSeconds --json' and run curl.exe with --limit-rate $RateLimit --max-time $DownloadSeconds to $DownloadUrl; require the curl app's bytesDown to match the file size"
  Write-Host "8. soul-traffic-service.exe uninstall --user <SID>; assert service/Program Files/ETW session/registry are gone, and report pending-reboot cleanup explicitly"
  Write-Host "9. Confirm %LOCALAPPDATA%\SoulTraffic\data.sqlite is untouched"
  exit 0
}

$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
  [Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $isAdmin) {
  Write-Host "This acceptance script must run in an elevated PowerShell (Run as administrator)." -ForegroundColor Yellow
  Write-Host "Use -PlanOnly to print the steps without changing anything."
  exit 1
}

if ($LiveSeconds -lt 5 -or $DownloadSeconds -lt 2 -or $DownloadSeconds -gt ($LiveSeconds - 3)) {
  Fail "Timing parameters invalid: require LiveSeconds>=5 and 2<=DownloadSeconds<=LiveSeconds-3 (got Live=$LiveSeconds Download=$DownloadSeconds)"
  exit 1
}
$curlCmd = Get-Command curl.exe -ErrorAction SilentlyContinue
if (-not $curlCmd) {
  Fail "curl.exe was not found in PATH; it is required for the ETW per-app bytes comparison"
  exit 1
}

$root = Split-Path -Parent $PSScriptRoot
if (-not $DistDir) {
  $candidates = @(
    (Join-Path $root "build\windows-x64"),
    (Join-Path $root "windows\target\release")
  )
  foreach ($candidate in $candidates) {
    if (Test-Path (Join-Path $candidate "SoulTraffic.exe")) { $DistDir = $candidate; break }
  }
}
if (-not $DistDir -or -not (Test-Path $DistDir)) {
  Write-Error "Cannot find build/windows-x64 (run `node scripts/package-windows.mjs` first)."
  exit 1
}
$DistDir = (Resolve-Path $DistDir).Path
$cli = Join-Path $DistDir "soul-traffic-cli.exe"
$svc = Join-Path $DistDir "soul-traffic-service.exe"
foreach ($file in @($cli, $svc)) {
  if (-not (Test-Path $file)) { Write-Error "Missing $file"; exit 1 }
}

$sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$programDir = Join-Path $env:ProgramFiles "SoulTraffic"
$installedExe = Join-Path $programDir "soul-traffic-service.exe"
$dbPath = Join-Path $env:LOCALAPPDATA "SoulTraffic\data.sqlite"
$dbBefore = Test-Path $dbPath
$tmpFile = Join-Path $env:TEMP ("soul-traffic-elevated-" + [guid]::NewGuid().ToString("N") + ".bin")
$liveJson = Join-Path $env:TEMP ("soul-traffic-live-" + [guid]::NewGuid().ToString("N") + ".json")
$liveExitFile = Join-Path $env:TEMP ("soul-traffic-live-exit-" + [guid]::NewGuid().ToString("N") + ".txt")

Write-Host "DistDir: $DistDir"
Write-Host "User SID: $sid"
Write-Host "Live/Download: live -seconds $LiveSeconds; curl limit $RateLimit max-time ${DownloadSeconds}s"

# 1. Install (helper is already elevated; no nested UAC).
Write-Step "Install service"
& $svc install --user $sid
if ($LASTEXITCODE -ne 0) { Fail "service install exited $LASTEXITCODE" } else { Pass "service install" }

Write-Step "SCM state, account and DACL"
& sc.exe query SoulTrafficService
if ($LASTEXITCODE -ne 0) { Fail "sc query failed" } else { Pass "service is registered" }

# Capture all lines (not just the first) for multi-line sc output.
$qcLines = @(& sc.exe qc SoulTrafficService)
$qcExit = $LASTEXITCODE
$qcText = ($qcLines -join "`n")
Write-Host $qcText
if ($qcExit -ne 0) { Fail "sc qc failed with exit $qcExit" }

$sdLines = @(& sc.exe sdshow SoulTrafficService)
$sdExit = $LASTEXITCODE
$sdText = ($sdLines -join "`n")
Write-Host $sdText
if ($sdExit -ne 0 -or -not $sdText.Trim()) {
  Fail "sc sdshow failed (exit $sdExit)"
} elseif (($sdText -match [regex]::Escape($sid)) -and ($sdText -match ';BA\)') -and ($sdText -match ';SY\)')) {
  Pass "service DACL contains SYSTEM, Administrators and the allowed user SID"
} else {
  Fail "service DACL is missing expected entries (allowed SID / BA / SY)"
}

$serviceKey = "HKLM:\SYSTEM\CurrentControlSet\Services\SoulTrafficService"
try {
  $svcProps = Get-ItemProperty -Path $serviceKey -ErrorAction Stop
  if ($svcProps.ObjectName -match '(?i)LocalService$') {
    Pass "service account is $($svcProps.ObjectName)"
  } else {
    Fail "service account is '$($svcProps.ObjectName)', expected NT AUTHORITY\LocalService"
  }
  if ($svcProps.ImagePath -and ($svcProps.ImagePath -match 'soul-traffic-service\.exe')) {
    Pass "service ImagePath points at soul-traffic-service.exe: $($svcProps.ImagePath)"
  } else {
    Fail "service ImagePath is unexpected: '$($svcProps.ImagePath)'"
  }
} catch {
  Fail "cannot read service registry key ${serviceKey}: $($_.Exception.Message)"
}

if (-not (Test-Path $installedExe)) { Fail "service exe not installed in Program Files" } else { Pass "installed at $installedExe" }
try {
  $reg = Get-ItemProperty -Path "HKLM:\SOFTWARE\SoulTraffic" -ErrorAction Stop
  if (($reg.AllowedUserSids -contains $sid) -or ($reg.AllowedUserSid -eq $sid)) { Pass "registry records the allowed user SID" }
  else { Fail "HKLM\SOFTWARE\SoulTraffic does not record the allowed user SID" }
  if ($reg.Version) { Write-Host "Installed helper version: $($reg.Version)" }
} catch { Fail "HKLM\SOFTWARE\SoulTraffic is missing" }

# 2. Pipe hello + ETW status (status --json sends hello over the named pipe).
Write-Step "Pipe hello and ETW status"
$status = $null
for ($i = 0; $i -lt 15; $i++) {
  $rawLines = @(& $cli status --json)
  $statusExit = $LASTEXITCODE
  if ($statusExit -eq 0 -and $rawLines.Count -gt 0) {
    try {
      # Join all output lines; do not inspect only the first line of multi-line JSON.
      $status = (($rawLines -join "`n") | ConvertFrom-Json)
    } catch {
      $status = $null
    }
    if ($status -and $status.service.pipeOk -and $status.service.etwOk) { break }
  }
  Start-Sleep -Seconds 1
}
if (-not $status) {
  Fail "cli status --json failed or returned invalid JSON (last exit $statusExit)"
} else {
  $status.service | ConvertTo-Json -Depth 5
  if ($status.service.pipeOk) { Pass "named pipe hello" } else { Fail "pipe hello failed: $($status.service.pipeError)" }
  if ($status.service.etwOk) { Pass "ETW session running" } else { Fail "ETW session not running" }
  if ($status.service.eventsLost -ne $null) { Write-Host "eventsLost=$($status.service.eventsLost) unparsed=$($status.service.unparsed) unknownPid=$($status.service.unknownPid)" }
}

# 3. Rate-limited long download while `live` samples per-process bytes.
Write-Step "Download traffic comparison (live -seconds $LiveSeconds; curl limit $RateLimit, max-time ${DownloadSeconds}s)"
$trafficFailuresBefore = $script:Failures.Count
$liveJob = $null
$fileSize = 0
try {
  $liveJob = Start-Job -ScriptBlock {
    param($cliPath, $seconds, $outFile, $exitFile)
    $lines = @(& $cliPath live --seconds $seconds --json)
    $code = $LASTEXITCODE
    ($lines -join "`n") | Set-Content -Path $outFile -Encoding UTF8
    Set-Content -Path $exitFile -Value $code
  } -ArgumentList $cli, $LiveSeconds, $liveJson, $liveExitFile

  Start-Sleep -Milliseconds 1000
  $curlArgs = @("-L", "-f", "-sS", "--limit-rate", $RateLimit, "--max-time", "$DownloadSeconds", "-o", $tmpFile, $DownloadUrl)
  $downloadStarted = Get-Date
  & curl.exe @curlArgs
  $curlExit = $LASTEXITCODE
  $downloadElapsed = ((Get-Date) - $downloadStarted).TotalSeconds
  # 28 is curl's timeout exit: expected for a long download that is intentionally cut off
  # at --max-time. Any other non-zero exit is a failure.
  if ($curlExit -ne 28 -and $curlExit -ne 0) {
    Fail "curl download failed with exit code $curlExit"
  }
  if (-not (Test-Path $tmpFile)) {
    Fail "download did not create $tmpFile"
  } else {
    $fileSize = (Get-Item $tmpFile).Length
    if ($fileSize -le 0) {
      Fail "downloaded file is empty"
    } elseif ($fileSize -lt 262144 -or $downloadElapsed -lt 2) {
      Fail "download was too short for per-app sampling (bytes=$fileSize elapsed=$([math]::Round($downloadElapsed, 2))s); require >=256KiB and >=2s"
    } else {
      Pass "download produced $fileSize bytes in $([math]::Round($downloadElapsed, 2))s (curl exit $curlExit)"
    }
  }

  $finished = Wait-Job $liveJob -Timeout ($LiveSeconds + 60)
  if (-not $finished) {
    Fail "live job did not finish within $($LiveSeconds + 60)s"
    Stop-Job $liveJob -ErrorAction SilentlyContinue
  } else {
    Receive-Job $liveJob -ErrorAction SilentlyContinue | Out-Null
    if (-not (Test-Path $liveExitFile)) {
      Fail "live exit code file was not written"
    } else {
      $exitText = (Get-Content -Path $liveExitFile -Raw).Trim()
      $liveExit = $null
      if ($exitText -match '^-?\d+$') { $liveExit = [int]$exitText }
      if ($liveExit -ne 0) {
        Fail "live exit code was '$exitText' (require 0; 2 means app sampling unavailable)"
      } else {
        Pass "live exit code 0"
      }
    }
  }
} catch {
  Fail "download/live traffic step failed: $($_.Exception.Message)"
} finally {
  if ($liveJob) {
    Remove-Job $liveJob -Force -ErrorAction SilentlyContinue
  }
  Remove-Item $tmpFile -ErrorAction SilentlyContinue
}

$live = $null
if (-not (Test-Path $liveJson)) {
  Fail "live --json produced no output"
} else {
  try {
    $live = Get-Content -Path $liveJson -Raw | ConvertFrom-Json
  } catch {
    Fail "live --json output is not valid JSON: $($_.Exception.Message)"
  }
  Remove-Item $liveJson -ErrorAction SilentlyContinue
}
if (Test-Path $liveExitFile) { Remove-Item $liveExitFile -ErrorAction SilentlyContinue }

if ($live) {
  if ($live.version -ne 1) { Fail "live version is '$($live.version)', expected 1" }
  if (-not $live.appSamplingOK) { Fail "live reported appSamplingOK=false" }
  Write-Host "Top apps by bytesDown:"
  $live.apps | Sort-Object bytesDown -Descending | Select-Object -First 8 name, down, up, bytesDown, bytesUp |
    Format-Table -AutoSize | Out-String | Write-Host

  if ($fileSize -gt 0) {
    $client = $live.apps | Where-Object { $_.name -match '^curl(\.exe)?$' -and $_.bytesDown -gt 0 } |
      Sort-Object bytesDown -Descending | Select-Object -First 1
    if (-not $client) {
      Fail "curl process was not found in the live app samples (or had bytesDown=0)"
    } else {
      $ratio = [math]::Round(100.0 * $client.bytesDown / $fileSize, 1)
      Write-Host "Downloaded file: $fileSize bytes; app '$($client.name)' bytesDown=$($client.bytesDown) ($ratio%)"
      if (($ratio -ge 60 -and $ratio -le 140) -and $live.appSamplingOK -and $live.version -eq 1) {
        Pass "app bytes are within 60-140% of the downloaded file"
        $script:TrafficPassed = $true
      } else {
        Fail "app bytes ratio $ratio% is outside 60-140% (or appSamplingOK=false)"
      }
    }
  }
}

if (-not $script:TrafficPassed) {
  if ($script:Failures.Count -eq $trafficFailuresBefore) {
    Fail "ETW per-app traffic comparison did not complete (required)"
  }
}

# 4. Uninstall and cleanup.
if (-not $KeepService) {
  Write-Step "Uninstall service and verify cleanup"
  $uninstallLines = @(& $svc uninstall --user $sid)
  $uninstallExit = $LASTEXITCODE
  $uninstallText = ($uninstallLines -join "`n")
  Write-Host $uninstallText
  if ($uninstallExit -ne 0) { Fail "service uninstall exited $uninstallExit" } else { Pass "service uninstall" }
  Start-Sleep -Seconds 1
  & sc.exe query SoulTrafficService | Out-Null
  if ($LASTEXITCODE -ne 0) { Pass "service is gone" } else { Fail "service still registered" }
  Start-Sleep -Seconds 1
  if (-not (Test-Path $installedExe)) {
    Pass "Program Files exe removed"
  } elseif ($uninstallText -match '\u91cd\u542f\u540e') {
    Pass "Program Files exe is scheduled for deletion after reboot (still present now)"
  } else {
    Fail "Program Files exe still present without a pending-reboot report"
  }
  if (-not (Test-Path $programDir)) {
    Pass "Program Files directory removed"
  } elseif ($uninstallText -match '\u91cd\u542f\u540e') {
    Pass "Program Files directory is pending reboot cleanup (still present now)"
  } else {
    Fail "Program Files directory still present without a pending-reboot report"
  }
  if (Get-Command logman.exe -ErrorAction SilentlyContinue) {
    $etwLines = @(& logman.exe query -ets 2>$null)
    $etwExit = $LASTEXITCODE
    $etwText = ($etwLines -join "`n")
    if ($etwExit -ne 0) {
      Fail "logman query -ets failed with exit $etwExit; cannot verify ETW cleanup"
    } elseif ($etwText -match 'SoulTraffic-Traffic') {
      Fail "ETW session SoulTraffic-Traffic still exists"
    } else {
      Pass "ETW session cleaned up"
    }
  } else {
    Fail "logman.exe not found; cannot verify ETW session cleanup"
  }
  try {
    Get-ItemProperty -Path "HKLM:\SOFTWARE\SoulTraffic" -ErrorAction Stop | Out-Null
    Fail "HKLM\SOFTWARE\SoulTraffic still exists"
  } catch { Pass "registry key removed" }
  if ($dbBefore) {
    if (Test-Path $dbPath) { Pass "history database preserved" } else { Fail "history database was deleted" }
  } else {
    Write-Host "No history database existed before the test; nothing to preserve."
  }
} else {
  Write-Host "`n-KeepService set; leaving the service installed." -ForegroundColor Yellow
}

Write-Host "`n=== Summary ==="
if ($script:Failures.Count -eq 0) {
  Write-Host "ALL CHECKS PASSED" -ForegroundColor Green
  exit 0
}
Write-Host "$($script:Failures.Count) failure(s):" -ForegroundColor Red
$script:Failures | ForEach-Object { Write-Host " - $_" }
exit 1
