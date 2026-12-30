# Install Alephgrid on Windows for the current user (docs/OPERATIONS.md, "Windows").
#
#   & ([scriptblock]::Create((irm https://raw.githubusercontent.com/alephgrid/alephgrid/vX.Y.Z/tools/install.ps1))) -Version X.Y.Z
#
# What it does, in this order:
#   1. downloads alephgrid-X.Y.Z-x86_64-pc-windows-msvc.zip and its .sha256 from the GitHub release;
#   2. stops, with nothing installed, unless the SHA-256 of the zip matches;
#   3. unpacks it into %LOCALAPPDATA%\Programs\Alephgrid;
#   4. adds that folder to the PATH of your user account (-NoPath leaves the PATH alone).
#
# It needs no administrator rights, starts no service and changes no Windows setting besides
# your own PATH. Your workbooks are never touched.
#
#   -Version X.Y.Z     the release to install (required to install)
#   -InstallDir DIR    another folder; use one that holds nothing else
#   -BaseUrl URL       where the release files are (https, or http on this computer)
#   -NoPath            do not change the PATH
#   -Uninstall         remove the program and its PATH entry, and nothing else
param(
    [string]$Version = "",
    [string]$InstallDir = "",
    [string]$BaseUrl = "",
    [switch]$NoPath,
    [switch]$Uninstall
)

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"   # the progress bar makes downloads very slow

if (-not $InstallDir) { $InstallDir = Join-Path $env:LOCALAPPDATA "Programs\Alephgrid" }
$InstallDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($InstallDir).TrimEnd("\")
# All the script ever puts in the folder, and all it ever removes from it. While it installs, the
# new files have ".new" at the end of their names, and the old program is alephgrid.exe.old.
$files = "alephgrid.exe", "LICENSE", "NOTICE", "THIRD-PARTY-NOTICES.md", "README.md", "CHANGELOG.md"
$exe = Join-Path $InstallDir "alephgrid.exe"
$aside = "$exe.old"

# The user's PATH as it is stored: variables such as %USERPROFILE% stay as written.
function Update-UserPath([scriptblock]$Change) {
    $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey("Environment")
    try {
        $old = [string]$key.GetValue("Path", "", [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
        $new = & $Change $old
        if ($new -ceq $old) { return }
        $kind = [Microsoft.Win32.RegistryValueKind]::ExpandString
        if ($key.GetValueNames() -contains "Path") { $kind = $key.GetValueKind("Path") }
        $key.SetValue("Path", $new, $kind)
    } finally { $key.Close() }
    # Removing a variable that does not exist tells running programs that the settings changed.
    [Environment]::SetEnvironmentVariable("ALEPHGRID_PATH_CHANGED", $null, "User")
}
function Test-SameFolder([string]$Entry) {
    [Environment]::ExpandEnvironmentVariables($Entry).Trim('"').TrimEnd("\") -eq $InstallDir
}

# The old program goes once a new one is in its place. Without a new one it gets its name back,
# also when an earlier install was stopped halfway.
function Clear-Aside {
    if (-not (Test-Path -LiteralPath $aside)) { return }
    try {
        if (Test-Path -LiteralPath $exe) { [IO.File]::Delete($aside) } else { [IO.File]::Move($aside, $exe) }
    } catch { Write-Warning "The old program is still there as $aside. ($($_.Exception.Message))" }
}

if ($Uninstall) {
    if (Test-Path -LiteralPath $exe) {
        try { [IO.File]::Delete($exe) } catch { throw "Could not remove $exe. Stop Alephgrid first, then try again. ($($_.Exception.Message))" }
    }
    # The other names are left when an install was stopped halfway.
    foreach ($path in @($files | ForEach-Object { Join-Path $InstallDir $_; Join-Path $InstallDir "$_.new" }) + $aside) {
        if (Test-Path -LiteralPath $path) { [IO.File]::Delete($path) }
    }
    if ((Test-Path -LiteralPath $InstallDir) -and -not (Get-ChildItem -LiteralPath $InstallDir -Force)) { [IO.Directory]::Delete($InstallDir) }
    Update-UserPath { param($old) (@($old -split ";" | Where-Object { -not ($_ -and (Test-SameFolder $_)) }) -join ";") }
    Write-Host "Alephgrid is removed from $InstallDir. Your data folders were left as they are."
    return
}

if (-not $Version) { throw "Say which release to install: -Version X.Y.Z (see https://github.com/alephgrid/alephgrid/releases)" }
$Version = $Version -replace "^v", ""
if ($Version -notmatch "^\d+\.\d+\.\d+(-[0-9A-Za-z.]+)?$") { throw "Not a version: $Version" }
if (-not [Environment]::Is64BitOperatingSystem) { throw "Alephgrid needs 64-bit Windows." }
if (-not $BaseUrl) { $BaseUrl = "https://github.com/alephgrid/alephgrid/releases/download/v$Version" }
$BaseUrl = $BaseUrl.TrimEnd("/")
if ($BaseUrl -notmatch "^(https://|http://(127\.0\.0\.1|localhost)(:\d+)?(/|$))") { throw "-BaseUrl must start with https:// (http:// only for this computer)" }

$name = "alephgrid-$Version-x86_64-pc-windows-msvc"
$work = Join-Path ([IO.Path]::GetTempPath()) ("alephgrid-" + [Guid]::NewGuid().ToString("N"))
[void][IO.Directory]::CreateDirectory($work)
try {
    # Older Windows PowerShell does not offer TLS 1.2 by itself.
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
    $zip = Join-Path $work "$name.zip"
    Write-Host "Downloading $BaseUrl/$name.zip"
    Invoke-WebRequest -UseBasicParsing -Uri "$BaseUrl/$name.zip" -OutFile $zip
    Invoke-WebRequest -UseBasicParsing -Uri "$BaseUrl/$name.zip.sha256" -OutFile "$zip.sha256"

    $line = ([IO.File]::ReadAllText("$zip.sha256")).Trim()
    if ($line -notmatch ("^([0-9a-fA-F]{64}) [ *]" + [regex]::Escape("$name.zip") + "$")) { throw "The release has no usable checksum for $name.zip. Nothing was installed." }
    $expected = $Matches[1].ToLowerInvariant()
    $sha = [Security.Cryptography.SHA256]::Create()
    $stream = [IO.File]::OpenRead($zip)
    try { $actual = [BitConverter]::ToString($sha.ComputeHash($stream)).Replace("-", "").ToLowerInvariant() } finally { $stream.Dispose() }
    if ($actual -ne $expected) { throw "Checksum mismatch for $name.zip: expected $expected, got $actual. Nothing was installed." }
    Write-Host "Checksum ok ($actual)"

    # .NET rather than Expand-Archive: that one does not load where scripts are turned off,
    # which is how Windows comes.
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [IO.Compression.ZipFile]::ExtractToDirectory($zip, (Join-Path $work "new"))
    $new = Join-Path $work "new\$name"
    $reported = try { & (Join-Path $new "alephgrid.exe") --version } catch { $_.Exception.Message }
    if ($reported -ne "alephgrid $Version") {
        if ("ARM64" -in $env:PROCESSOR_ARCHITECTURE, $env:PROCESSOR_ARCHITEW6432) {
            throw "This computer has an ARM processor, and Alephgrid did not start on it. It is built for Intel and AMD processors: Windows 11 on ARM can run such programs, Windows 10 on ARM cannot. Nothing was installed. ($reported)"
        }
        throw "The program reports '$reported', expected 'alephgrid $Version'. Nothing was installed."
    }

    # All new files are in the folder, under other names, before anything old goes.
    [void][IO.Directory]::CreateDirectory($InstallDir)
    foreach ($f in $files) { [IO.File]::Copy((Join-Path $new $f), (Join-Path $InstallDir "$f.new"), $true) }
    Clear-Aside
    if (Test-Path -LiteralPath $exe) {
        # Windows lets a running program be renamed, but not opened for writing.
        try { [IO.File]::Open($exe, "Open", "ReadWrite", "ReadWrite").Dispose() } catch { throw "Could not replace $exe. Stop Alephgrid first, then try again. ($($_.Exception.Message))" }
        [IO.File]::Move($exe, $aside)
    }
    foreach ($f in $files) {   # the program first
        $path = Join-Path $InstallDir $f
        [IO.File]::Delete($path)
        [IO.File]::Move("$path.new", $path)
    }
} finally {
    Clear-Aside
    foreach ($f in $files) { Remove-Item -LiteralPath (Join-Path $InstallDir "$f.new") -Force -ErrorAction SilentlyContinue }
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}

if (-not $NoPath) {
    Update-UserPath {
        param($old)
        if (@($old -split ";" | Where-Object { $_ -and (Test-SameFolder $_) }).Count) { return $old }
        if (-not $old) { return $InstallDir }
        # A ";" at the end stays at the end.
        if ($old.EndsWith(";")) { $old + $InstallDir + ";" } else { $old + ";" + $InstallDir }
    }
    if (-not @($env:Path -split ";" | Where-Object { $_ -and (Test-SameFolder $_) }).Count) { $env:Path = $env:Path.TrimEnd(";") + ";" + $InstallDir }
}

$run = if ($NoPath) { "& `"$InstallDir\alephgrid.exe`"" } else { "alephgrid" }
Write-Host ""
Write-Host "Alephgrid $Version is in $InstallDir"
Write-Host "  Start it:   $run --data-dir `"`$HOME\alephgrid-data`""
Write-Host "              It opens http://127.0.0.1:7878. Ctrl-C stops it."
if (-not $NoPath) { Write-Host "              Terminals that were open before need to be opened again." }
Write-Host "  Remove it:  run this script again with -Uninstall in place of -Version $Version"
