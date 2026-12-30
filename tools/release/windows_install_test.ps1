# Checks tools/install.ps1 as served at $env:SITE (tools/release/windows_install.sh runs this).
# Each step runs the documented line in a fresh Windows PowerShell with scripts turned off,
# which is how Windows comes.
$ErrorActionPreference = "Stop"
$site = $env:SITE; $version = $env:VERSION
$dir = Join-Path $env:LOCALAPPDATA "Programs\Alephgrid"
$exe = Join-Path $dir "alephgrid.exe"

function Stored-Path {
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey("Environment")
    [string]$key.GetValue("Path", "", [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
}
function Check($Ok, $What) { if ($Ok) { Write-Host "ok  $What" } else { Write-Host "FAILED  $What"; exit 1 } }
function Run-Installer([string]$Arguments) {
    $ErrorActionPreference = "Continue"
    $script:said = (powershell.exe -NoProfile -ExecutionPolicy Restricted -Command "& ([scriptblock]::Create((irm $site/install.ps1))) $Arguments" 2>&1 | Out-String)
    $script:code = $LASTEXITCODE
    Write-Host $script:said
}

# A PATH with a variable in it, to see that it is kept as written.
$original = Stored-Path
$before = "%USERPROFILE%\keep;C:\also keep"
$key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey("Environment")
$key.SetValue("Path", $before, [Microsoft.Win32.RegistryValueKind]::ExpandString)
try {
    Run-Installer "-Version $version -BaseUrl $site/bad"
    # PowerShell wraps an error's text at the width of the window.
    Check (($code -ne 0) -and (($said -replace "\s+", "") -match "Checksummismatch")) "a changed zip is refused"
    Run-Installer "-Version $version -BaseUrl $site/none"
    Check ($code -ne 0) "a zip without a checksum is refused"
    Run-Installer "-Version $version -BaseUrl http://example.com"
    Check ($code -ne 0) "plain http to another computer is refused"
    Check ((-not (Test-Path $dir)) -and ((Stored-Path) -ceq $before)) "a refusal installs nothing"

    Run-Installer "-Version $version -BaseUrl $site"
    Check (($code -eq 0) -and (Test-Path $exe)) "installs"
    Check ((Stored-Path) -ceq "$before;$dir") "the folder is added to the PATH, the rest is as it was"
    Check ($key.GetValueKind("Path") -eq "ExpandString") "the PATH keeps its kind"
    Check ((& $exe --version) -eq "alephgrid $version") "the program runs"
    python tools/windows_smoke.py $exe
    Check ($LASTEXITCODE -eq 0) "starts, works and stops"

    $data = Join-Path $env:TEMP "alephgrid-install-test"
    $server = Start-Process $exe "--data-dir `"$data`" --port 0 --no-browser" -PassThru -WindowStyle Hidden
    Start-Sleep 3
    Run-Installer "-Version $version -BaseUrl $site"
    Check (($code -ne 0) -and (Test-Path $exe) -and -not $server.HasExited) "a running program is left alone"
    Stop-Process -Id $server.Id; $server.WaitForExit()
    Run-Installer "-Version $version -BaseUrl $site"
    Check (($code -eq 0) -and ((Stored-Path) -ceq "$before;$dir")) "installs again over itself"

    Run-Installer "-Uninstall"
    Check (($code -eq 0) -and -not (Test-Path $dir)) "uninstalls"
    Check ((Stored-Path) -ceq $before) "the PATH is as it was before"
    Check (Test-Path $data) "data is left alone"

    $key.SetValue("Path", "$before;", [Microsoft.Win32.RegistryValueKind]::ExpandString)
    Run-Installer "-Version $version -BaseUrl $site"
    Check (($code -eq 0) -and ((Stored-Path) -ceq "$before;$dir;")) "a PATH that ends in ; still does"
    Check (-not (Get-ChildItem $dir | Where-Object { $_.Name -match "\.(new|old)$" })) "no half-copied files are left"

    # An install that was stopped between its two renames.
    Move-Item $exe "$exe.old"
    Run-Installer "-Version $version -BaseUrl $site/bad"
    Check (($code -ne 0) -and (Test-Path $exe) -and -not (Test-Path "$exe.old")) "the old program comes back when there is no new one"
    Copy-Item $exe "$exe.old"; Copy-Item $exe "$exe.new"; Set-Content (Join-Path $dir "LICENSE.new") "x"
    Run-Installer "-Uninstall"
    Check (($code -eq 0) -and ((Stored-Path) -ceq "$before;")) "and is as it was after uninstalling"
    Check (-not (Test-Path $dir)) "files of a stopped install go too"
} finally {
    if ($original) { $key.SetValue("Path", $original, [Microsoft.Win32.RegistryValueKind]::ExpandString) } else { $key.DeleteValue("Path", $false) }
    $key.Close()
}
