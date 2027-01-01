# Installs the public release with the Scoop or winget files of this checkout, uses it, removes it,
# and shows what is left (the jobs of `tools/ci.sh windows-packages-check`).
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File tools/release/windows_packages_test.ps1 scoop
#   powershell -NoProfile -ExecutionPolicy Bypass -File tools/release/windows_packages_test.ps1 winget
#
# For a throwaway machine only, as an administrator: it installs Scoop or winget, and it changes
# settings of winget and the PATH. Run it from the repository root. It publishes nothing.
param([Parameter(Mandatory = $true)][ValidateSet("scoop", "winget")][string]$With)

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"   # the progress bar makes downloads very slow
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
$repo = (Get-Location).Path
$version = (Get-Content -Raw "packaging\scoop\alephgrid.json" | ConvertFrom-Json).version
# What a person would have: a folder of their own, where they start the program.
$person = Join-Path $env:USERPROFILE "my-work"

function Check($Ok, $What) { if ($Ok) { Write-Host "ok  $What" } else { Write-Host "FAILED  $What"; exit 1 } }
# Programs and scripts of others: what they print is shown and returned, and errors do not stop us.
# What counts is checked afterwards.
function Run([scriptblock]$Command) {
    $ErrorActionPreference = "Continue"
    $global:LASTEXITCODE = 0
    $script:said = (& $Command 2>&1 | Out-String)
    $script:code = $global:LASTEXITCODE
    Write-Host $script:said
}
function Stored-Path { [string][Environment]::GetEnvironmentVariable("Path", "User") }
# A new terminal reads the PATH again; so do we.
function Update-Path { $env:Path = [Environment]::GetEnvironmentVariable("Path", "Machine") + ";" + (Stored-Path) }
function Get-Programs { @(Get-Process -Name "alephgrid" -ErrorAction SilentlyContinue) }
function Find-Leftovers {
    @(Get-ChildItem $env:USERPROFILE -Recurse -Force -Filter "*alephgrid*" -ErrorAction SilentlyContinue |
        Where-Object { -not $_.FullName.StartsWith("$repo\", "OrdinalIgnoreCase") -and -not $_.FullName.StartsWith("$person\", "OrdinalIgnoreCase") } |
        ForEach-Object { $_.FullName })
}

# The program as a person uses it: from the PATH, in their own folder, without options for the data.
function Use-Program {
    Update-Path
    $found = Get-Command alephgrid -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    Check $found "alephgrid is on the PATH"
    Write-Host "    $($found.Source)"
    $reported = & $found.Source --version
    Check ($reported -eq "alephgrid $version") "it reports `"$reported`""

    Check ((Get-Programs).Count -eq 0) "no other Alephgrid runs"
    $free = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, 0)
    $free.Start(); $port = $free.LocalEndpoint.Port; $free.Stop()
    [void](New-Item -ItemType Directory -Force $person)
    $started = Start-Process $found.Source "--port $port --no-browser" -WorkingDirectory $person -PassThru -WindowStyle Hidden
    try {
        $page = $null
        foreach ($i in 1..60) {
            try { $page = Invoke-WebRequest -UseBasicParsing "http://127.0.0.1:$port/"; break } catch { Start-Sleep 1 }
        }
        Check ($page -and $page.StatusCode -eq 200 -and $page.Content -match "<html") "the server starts and serves its page"
        $config = (Invoke-WebRequest -UseBasicParsing "http://127.0.0.1:$port/api/config").Content
        Check ($config.Contains("`"version`":`"$version`"")) "the server says it is $version"
    } finally {
        # Scoop starts the program through a small one of its own, so there can be two. None ran before.
        foreach ($p in @(Get-Programs) + $started) {
            Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
            try { [void]$p.WaitForExit(20000) } catch { Write-Host "    $($_.Exception.Message)" }
        }
    }
    Check ((Get-Programs).Count -eq 0) "it is stopped"
    Check (Test-Path "$person\alephgrid-data") "its data is in the folder where it was started"
}
function Show-Data {
    Check (Test-Path "$person\alephgrid-data") "the person's data is still there"
    Get-ChildItem "$person\alephgrid-data" -Force | ForEach-Object { Write-Host "    $($_.FullName)" }
}

function Test-Scoop {
    Write-Host "== Scoop itself"
    $installer = Join-Path $env:TEMP "install-scoop.ps1"
    Invoke-WebRequest -UseBasicParsing "https://get.scoop.sh" -OutFile $installer
    Run { & $installer -RunAsAdmin }
    Update-Path
    $root = Join-Path $env:USERPROFILE "scoop"
    Check (Test-Path "$root\shims\scoop.ps1") "Scoop is installed"
    $path = Stored-Path

    Write-Host "== install packaging\scoop\alephgrid.json"
    Run { & "$root\shims\scoop.ps1" install "$repo\packaging\scoop\alephgrid.json" }
    Check (Test-Path "$root\apps\alephgrid\$version\alephgrid.exe") "Scoop installed $version"
    Use-Program

    Write-Host "== remove it"
    Run { & "$root\shims\scoop.ps1" uninstall alephgrid }
    Check (-not (Test-Path "$root\apps\alephgrid")) "the program is gone"
    Check (-not (Get-ChildItem "$root\shims" -Filter "alephgrid*")) "the command is gone"
    Check ((Stored-Path) -ceq $path) "the PATH is as it was before"
    Write-Host "Scoop keeps downloads in its cache. Before 'scoop cache rm alephgrid':"
    Find-Leftovers | ForEach-Object { Write-Host "    $_" }
    Run { & "$root\shims\scoop.ps1" cache rm alephgrid }
    $left = Find-Leftovers
    $left | ForEach-Object { Write-Host "    left: $_" }
    Check ($left.Count -eq 0) "nothing else of Alephgrid is left"
    Show-Data

    Write-Host "== a bucket can follow new releases: Scoop brings a file of an old version up to date"
    $bucket = Join-Path $env:TEMP "bucket"
    [void](New-Item -ItemType Directory -Force $bucket)
    $text = Get-Content -Raw "packaging\scoop\alephgrid.json"
    $old = $text | ConvertFrom-Json
    $text.Replace($version, "0.0.1").Replace($old.architecture."64bit".hash, "0" * 64) | Set-Content -Encoding Ascii "$bucket\alephgrid.json"
    Run { & "$root\apps\scoop\current\bin\checkver.ps1" -App alephgrid -Dir $bucket -Update }
    $new = Get-Content -Raw "$bucket\alephgrid.json" | ConvertFrom-Json
    Check ($new.version -ne "0.0.1") "Scoop found a newer release"
    Check ($new.version -eq $version) "the newest release is $version (when this fails, run tools/release/windows_packages.sh for $($new.version))"
    $a = $old.architecture."64bit"; $b = $new.architecture."64bit"
    Check ($a.url -eq $b.url -and $a.hash -eq $b.hash -and $a.extract_dir -eq $b.extract_dir) "with the same address, checksum and folder"
}

# The ways to start winget, the normal one first. Empty if none works.
function Find-Winget {
    Update-Path
    $ways = @(Get-Command winget -CommandType Application -ErrorAction SilentlyContinue | ForEach-Object { $_.Source })
    $ways += Join-Path $env:LOCALAPPDATA "Microsoft\WindowsApps\winget.exe"
    $ways += @(Get-ChildItem "$env:ProgramFiles\WindowsApps\Microsoft.DesktopAppInstaller_*_x64__8wekyb3d8bbwe\winget.exe" -ErrorAction SilentlyContinue |
        Sort-Object LastWriteTime -Descending | ForEach-Object { $_.FullName })
    foreach ($way in $ways) {
        try { $v = & $way --version } catch { Write-Host "    $way does not start: $($_.Exception.Message)"; continue }
        if ($v -match "^v\d") { Write-Host "    winget $v at $way"; return $way }
    }
}

function Test-Winget {
    Write-Host "== winget itself"
    $winget = Find-Winget
    if (-not $winget) {
        Write-Host "not on this machine; adding it with Microsoft's own module"
        Run {
            Install-PackageProvider -Name NuGet -Force | Out-Null
            Install-Module -Name Microsoft.WinGet.Client -Force -Repository PSGallery
            Repair-WinGetPackageManager -AllUsers -Force -Latest
            Add-AppxPackage -RegisterByFamilyName -MainPackage Microsoft.DesktopAppInstaller_8wekyb3d8bbwe
        }
        $winget = Find-Winget
    }
    if (-not $winget) {
        Write-Host "NOT PROVEN: winget does not run on this machine, so the install was not tried."
        Write-Host "The step before this one compared the files with the official schema and the released zip."
        exit 1
    }
    $manifest = "$repo\packaging\winget\manifests\a\Alephgrid\Alephgrid\$version"

    Write-Host "== validate and install $manifest"
    Run { & $winget validate --manifest $manifest --disable-interactivity }
    Check ($said -match "validation succeeded") "winget accepts the files"
    Run { & $winget settings --enable LocalManifestFiles }
    $path = Stored-Path
    Run { & $winget install --manifest $manifest --accept-package-agreements --accept-source-agreements --disable-interactivity }
    Check ($code -eq 0) "winget installed $version"
    Use-Program

    Write-Host "== remove it"
    Run { & $winget uninstall --manifest $manifest --accept-source-agreements --disable-interactivity }
    Check ($code -eq 0) "winget removed it"
    Update-Path
    Check (-not (Get-Command alephgrid -ErrorAction SilentlyContinue)) "the command is gone"
    $entries = @("HKCU:", "HKLM:" | ForEach-Object { Get-ChildItem "$_\Software\Microsoft\Windows\CurrentVersion\Uninstall" -ErrorAction SilentlyContinue } |
        Where-Object { $_.Name -match "Alephgrid" })
    Check ($entries.Count -eq 0) "it is no longer in the list of installed programs"
    $before = @($path -split ";")
    $added = @((Stored-Path) -split ";" | Where-Object { $_ -and $_ -notin $before })
    $added | ForEach-Object { Write-Host "    still on the PATH: $_" }
    Check (-not ($added | Where-Object { $_ -notmatch "\\Microsoft\\WinGet\\Links\\?$" })) "nothing of Alephgrid is left on the PATH (winget may keep its own folder Links there)"
    $left = Find-Leftovers
    $left | ForEach-Object { Write-Host "    left: $_" }
    Check ($left.Count -eq 0) "nothing else of Alephgrid is left"
    Show-Data
}

if ($With -eq "scoop") { Test-Scoop } else { Test-Winget }
Write-Host "PROVEN: $With installs, runs and removes Alephgrid $version from the files of this checkout"
