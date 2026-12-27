# Build a ready-to-send installer bundle for a friend.
# Run this on YOUR PC (the one that will view/control). It asks which window your
# friend should share, bakes a private access key, and produces a zip you send them.

$ErrorActionPreference = "Stop"
Write-Host ""
Write-Host "  Window Share - build an installer for your friend" -ForegroundColor Cyan
Write-Host "  --------------------------------------------------"
Write-Host ""

# --- Find the program ---
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$candidates = @(
  (Join-Path $here "window-share.exe"),
  (Join-Path $here "..\target\release\window-share.exe"),
  (Join-Path $here "..\window-share.exe")
)
$exe = $candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $exe) {
  Write-Host "  Could not find window-share.exe next to this script." -ForegroundColor Red
  Write-Host "  Put window-share.exe in this folder and run again."
  Read-Host "  Press Enter to close"
  exit 1
}

# --- Ask which window to share ---
Write-Host "  Which app should your friend share?"
Write-Host "  Type part of its title bar text, e.g.  Code   Cursor   Chrome   Notepad"
Write-Host ""
$target = Read-Host "  App title contains"
if ([string]::IsNullOrWhiteSpace($target)) {
  Write-Host "  No app given - stopping." -ForegroundColor Red
  Read-Host "  Press Enter to close"
  exit 1
}

# --- Generate a private access key ---
$token = -join ((1..32) | ForEach-Object { '{0:x}' -f (Get-Random -Maximum 16) })
$port = 47900

# --- Assemble the bundle ---
$out = Join-Path ([Environment]::GetFolderPath("Desktop")) "WindowShare-for-friend"
if (Test-Path $out) { Remove-Item $out -Recurse -Force }
New-Item -ItemType Directory -Path $out | Out-Null

Copy-Item $exe (Join-Path $out "window-share.exe") -Force
foreach ($f in @("install.bat", "uninstall.bat", "READ ME FIRST.txt")) {
  Copy-Item (Join-Path $here $f) (Join-Path $out $f) -Force
}

$config = "{ ""token"": ""$token"", ""target"": ""$target"", ""port"": $port }"
Set-Content -Path (Join-Path $out "config.json") -Value $config -Encoding ascii

$zip = Join-Path ([Environment]::GetFolderPath("Desktop")) "WindowShare-for-friend.zip"
if (Test-Path $zip) { Remove-Item $zip -Force }
Compress-Archive -Path (Join-Path $out "*") -DestinationPath $zip -Force

Write-Host ""
Write-Host "  Done." -ForegroundColor Green
Write-Host "  Send this zip to your friend:" -ForegroundColor Green
Write-Host "      $zip"
Write-Host ""
Write-Host "  They unzip it, read 'READ ME FIRST.txt', set up Tailscale once,"
Write-Host "  then double-click install.bat. It will show them a link to send"
Write-Host "  back to you - paste that link into your browser to connect."
Write-Host ""
Write-Host "  (Sharing app: '$target'   Access key kept inside the bundle.)"
Write-Host ""
Read-Host "  Press Enter to close"
