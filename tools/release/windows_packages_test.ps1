# Installs the public release with the Scoop or winget files of this checkout, uses it, removes it,
# and shows what is left (the jobs of `tools/ci.sh windows-packages-check`).
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File tools/release/windows_packages_test.ps1 scoop
#   powershell -NoProfile -ExecutionPolicy Bypass -File tools/release/windows_packages_test.ps1 winget
#
# For a throwaway machine only, as an administrator: it installs Scoop or winget, and it changes
# settings of winget and the PATH. Run it from the repository root. It publishes nothing.
#
# winget is tested twice: as in a normal terminal, and as in an administrator's terminal. For the first,
# the script starts itself again without administrator rights, as `winget-person`.
param([Parameter(Mandatory = $true)][ValidateSet("scoop", "winget", "winget-person")][string]$With)

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"   # the progress bar makes downloads very slow
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
$repo = (Get-Location).Path
$version = (Get-Content -Raw "packaging\scoop\alephgrid.json" | ConvertFrom-Json).version
# What a person would have: a folder of their own, where they start the program.
$person = Join-Path $env:USERPROFILE "my-work"
# From 0.7.1 on, the program keeps no workbooks in a folder that a package manager deletes: started there, it
# uses this folder (docs/RELEASING.md, "winget and Scoop").
$homeData = Join-Path $env:USERPROFILE "alephgrid-data"
$keepsAway = [version]($version -replace "-.*") -ge [version]"0.7.1"

function Check($Ok, $What) {
    if ($Ok) { Write-Host "ok  $What"; return }
    Write-Host "FAILED  $What"
    if ($With -ne "scoop") { Show-WingetLog }
    exit 1
}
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
        Where-Object { -not $_.FullName.StartsWith("$repo\", "OrdinalIgnoreCase") -and -not $_.FullName.StartsWith("$env:USERPROFILE\my-work", "OrdinalIgnoreCase") } |
        ForEach-Object { $_.FullName })
}

# Windows marks files from the internet (the stream Zone.Identifier), and then asks before it opens them.
# This is a fact to know, not a failure.
function Show-Mark($Path) {
    $target = (Get-Item -LiteralPath $Path).Target | Select-Object -First 1
    if ($target) { Write-Host "    a link to $target"; $Path = $target }
    if (Get-Item -LiteralPath $Path -Stream Zone.Identifier -ErrorAction SilentlyContinue) {
        Write-Host "    mark of the web: YES. It says:"
        Get-Content -LiteralPath $Path -Stream Zone.Identifier | ForEach-Object { Write-Host "        $_" }
    } else { Write-Host "    mark of the web: none" }
}

# The program as a person uses it: from the PATH, in their own folder, without options for the data.
# $Work gets the address while the server runs, and throws when something is wrong. The program is started
# in $Folder, and its workbooks must be in $Data.
function Use-Program([scriptblock]$Work, $Folder = $script:person, $Data = "$Folder\alephgrid-data") {
    Update-Path
    $found = Get-Command alephgrid -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    Check $found "alephgrid is on the PATH"
    Write-Host "    $($found.Source)"
    if ($With -ne "scoop") { Show-Mark $found.Source }
    $reported = & $found.Source --version
    Check ($reported -eq "alephgrid $version") "it reports `"$reported`""

    Check ((Get-Programs).Count -eq 0) "no other Alephgrid runs"
    $free = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, 0)
    $free.Start(); $port = $free.LocalEndpoint.Port; $free.Stop()
    [void](New-Item -ItemType Directory -Force $Folder)
    # As a terminal starts it: without the Windows shell, which can open a window with a question and wait.
    $how = New-Object Diagnostics.ProcessStartInfo($found.Source, "--port $port --no-browser$(if ($Work) { ' --unsafe-trust-loopback' })")
    $how.WorkingDirectory = $Folder
    $how.UseShellExecute = $false
    $how.CreateNoWindow = $true
    $how.RedirectStandardOutput = $true
    $how.RedirectStandardError = $true
    $outputs = @("out", "err" | ForEach-Object { Join-Path $env:TEMP "server-$With-$_.txt" })
    $files = @($outputs | ForEach-Object { [IO.File]::Create($_) })
    $page = $null; $config = ""; $why = "no answer"; $copies = @(); $problem = $null
    $started = [Diagnostics.Process]::Start($how)
    try {
        $copies = @($started.StandardOutput.BaseStream.CopyToAsync($files[0]), $started.StandardError.BaseStream.CopyToAsync($files[1]))
        $until = (Get-Date).AddSeconds(45)
        while (-not $config -and (Get-Date) -lt $until) {
            try {
                $page = Invoke-WebRequest -UseBasicParsing -TimeoutSec 5 "http://127.0.0.1:$port/"
                $config = (Invoke-WebRequest -UseBasicParsing -TimeoutSec 5 "http://127.0.0.1:$port/api/config").Content
            } catch { $why = $_.Exception.Message; Start-Sleep 1 }
        }
        if ($config -and $Work) { try { & $Work "http://127.0.0.1:$port" } catch { $problem = $_.Exception.Message } }
        if (-not $config) {
            Write-Host "    the last request: $why"
            if ($started.HasExited) { Write-Host "    the program ended by itself, with exit code $($started.ExitCode)" }
            Write-Host "    open windows:"
            Get-Process | Where-Object { $_.MainWindowTitle } | ForEach-Object { Write-Host "        $($_.ProcessName): $($_.MainWindowTitle)" }
        }
    } finally {
        # Scoop starts the program through a small one of its own, so there can be two. None ran before.
        foreach ($p in @(Get-Programs) + $started) {
            Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
            try { [void]$p.WaitForExit(20000) } catch { Write-Host "    $($_.Exception.Message)" }
        }
        foreach ($copy in $copies) { try { [void]$copy.Wait(5000) } catch { Write-Host "    $($_.Exception.Message)" } }
        $files | ForEach-Object { $_.Dispose() }
    }
    $served = $page -and $page.StatusCode -eq 200 -and $page.Content -match "<html"
    $right = $config.Contains("`"version`":`"$version`"")
    if (-not ($served -and $right) -or $problem) {
        Write-Host "    what the program printed:"
        Get-Content $outputs | ForEach-Object { Write-Host "        $_" }
    }
    Check $served "the server starts and serves its page"
    Check $right "the server says it is $version"
    if ($Work) {
        Check (-not $problem) "the work in it succeeded $problem"
        Get-Content $outputs | Where-Object { $_ -match "alephgrid-data" } | ForEach-Object { Write-Host "    it said: $_" }
    }
    Check ((Get-Programs).Count -eq 0) "it is stopped"
    Check (Test-Path $Data) "its data is in $Data"
}
function Show-Data {
    Check (Test-Path "$person\alephgrid-data") "the person's data is still there"
    Get-ChildItem "$person\alephgrid-data" -Force | ForEach-Object { Write-Host "    $($_.FullName)" }
}

# A workbook with two rows, and the same rows read again later.
$makeWorkbook = {
    param($Base)
    $made = Invoke-WebRequest -UseBasicParsing -TimeoutSec 30 -Method Post -ContentType "application/json" -Body '{"name":"my cities"}' "$Base/api/workbooks"
    $script:workbook = ($made.Content | ConvertFrom-Json).id
    [void](Invoke-WebRequest -UseBasicParsing -TimeoutSec 30 -Method Post -ContentType "text/csv" -Body "city,people`nPune,7`nOslo,1`n" "$Base/api/workbooks/$script:workbook/import?filename=cities.csv")
    & $readWorkbook $Base
}
$readWorkbook = {
    param($Base)
    $list = (Invoke-WebRequest -UseBasicParsing -TimeoutSec 30 "$Base/api/workbooks").Content
    if (-not $list.Contains($script:workbook)) { throw "the workbook $script:workbook is not in the list: $list" }
    $spec = [Uri]::EscapeDataString('{"table":"cities"}')
    $reply = Invoke-WebRequest -UseBasicParsing -TimeoutSec 30 "$Base/api/workbooks/$script:workbook/export?spec=$spec&format=csv"
    $rows = [Text.Encoding]::UTF8.GetString($reply.RawContentStream.ToArray())
    if (-not ($rows.Contains("Pune,7") -and $rows.Contains("Oslo,1"))) { throw "the rows are not as they were: $rows" }
    Write-Host "    the workbook `"my cities`" has its two rows"
}

# A person can start the program inside its own folder, which Scoop and winget delete. This makes a workbook
# there and looks for it after each step. A lost workbook is a failure from 0.7.1 on. 0.7.0 does lose it: then
# this only says what it has SEEN.
function Test-OwnFolder($Folder, $Package, $Steps) {
    Write-Host "== started inside its own folder, $Folder"
    Check (-not (Test-Path $homeData)) "there is no $homeData yet"
    $data = if ($keepsAway) { $homeData } else { "$Folder\alephgrid-data" }
    Use-Program $makeWorkbook $Folder $data
    if ($keepsAway) { Run { icacls.exe $homeData } }   # who can read it
    Find-Workbook $Package "start"
    foreach ($step in $Steps.GetEnumerator()) {
        Write-Host "-- $($step.Key)"
        & $step.Value
        Find-Workbook $Package $step.Key
        if ($keepsAway -and (Test-Path "$Folder\alephgrid.exe")) { Use-Program $readWorkbook $Folder $data }
    }
    # The next test starts without it.
    if (Test-Path $homeData) { Remove-Item $homeData -Recurse -Force }
}
function Find-Workbook($Package, $Step) {
    if ($keepsAway) {
        Check (Test-Path "$homeData\$workbook\data.duckdb") "after the $Step the workbook is in $homeData"
        Check (-not (Get-ChildItem $Package -Recurse -Force -Filter "alephgrid-data" -ErrorAction SilentlyContinue)) "and nothing of it is in $Package"
    } else {
        $at = @(Get-ChildItem $Package -Recurse -Force -Filter $workbook -ErrorAction SilentlyContinue | ForEach-Object { $_.FullName })
        Write-Host "SEEN: after the $Step the workbook is $(if ($at) { "in $($at -join ', ')" } else { 'gone' })"
    }
}

# Scoop and its buckets brought up to date. Scoop goes on after some errors of git, and then calls an old
# version the latest one. So the errors are looked for here. Scoop writes its messages straight to the screen:
# only *>&1 catches those.
function Update-Scoop($Root) {
    Run { & "$Root\shims\scoop.ps1" update *>&1 }
    Check ($said -match "Scoop was updated successfully" -and $said -notmatch "fatal:|error:|Permission denied|download failed|update failed|Update aborted") "Scoop updated itself and its buckets (if not, the reason is above)"
}

function Test-Scoop {
    Write-Host "== Scoop itself"
    $installer = Join-Path $env:TEMP "install-scoop.ps1"
    # The installer of one commit, with its checksum. Scoop then fetches its own newest version.
    Invoke-WebRequest -UseBasicParsing "https://raw.githubusercontent.com/ScoopInstaller/Install/e983215f03f87e63e341337fe106fb5fc9c35bd1/install.ps1" -OutFile $installer
    Check ((Get-FileHash -Algorithm SHA256 $installer).Hash -eq "4d2e09ddc6deba5268dc8125f5234c16327cc3f39b104172e91fe3838ac9c639") "Scoop's installer has the expected checksum"
    Run { & $installer -RunAsAdmin }
    Update-Path
    $root = Join-Path $env:USERPROFILE "scoop"
    Check (Test-Path "$root\shims\scoop.ps1") "Scoop is installed"
    Update-Scoop $root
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

    Write-Host "== a bucket"
    # An old version is invented: the same zip as 0.0.1. The bucket is a repository on this machine.
    $source = Join-Path $env:TEMP "scoop-bucket"
    [void](New-Item -ItemType Directory -Force "$source\bucket")
    $now = Get-Content -Raw "packaging\scoop\alephgrid.json"
    $first = $now.Replace("`"version`": `"$version`"", "`"version`": `"0.0.1`"")
    Check ($first -cne $now) "the invented version is another one"
    $git = @("-C", $source, "-c", "user.name=test", "-c", "user.email=test@example.invalid")
    $first | Set-Content -Encoding Ascii "$source\bucket\alephgrid.json"
    Run { git init $source; git @git add bucket; git @git commit -m "0.0.1" }
    Check ($code -eq 0) "the bucket has the invented version 0.0.1"
    Run { & "$root\shims\scoop.ps1" bucket add ours ("file:///" + $source.Replace("\", "/")) }
    $listed = "$root\buckets\ours\bucket\alephgrid.json"
    Check ((Test-Path $listed) -and (Get-Content -Raw $listed | ConvertFrom-Json).version -eq "0.0.1") "Scoop has the bucket with 0.0.1"
    Run { & "$root\shims\scoop.ps1" install ours/alephgrid }
    Check (Test-Path "$root\apps\alephgrid\0.0.1\alephgrid.exe") "Scoop installed 0.0.1 from the bucket"

    $remove = {
        Run { & "$root\shims\scoop.ps1" uninstall alephgrid }
        Check (-not (Test-Path "$root\apps\alephgrid")) "the program is gone"
    }
    Test-OwnFolder "$root\apps\alephgrid\current" "$root\apps\alephgrid" ([ordered]@{
        "update" = {
            $now | Set-Content -Encoding Ascii "$source\bucket\alephgrid.json"
            Run { git @git commit -a -m $version }
            Check ($code -eq 0) "the bucket has $version"
            Update-Scoop $root
            Check ((Get-Content -Raw $listed | ConvertFrom-Json).version -eq $version) "Scoop's copy of the bucket has $version"
            Run { & "$root\shims\scoop.ps1" update alephgrid }
            Check (Test-Path "$root\apps\alephgrid\$version\alephgrid.exe") "Scoop updated to $version"
            $uses = [string](Get-Item "$root\apps\alephgrid\current").Target
            Check ($uses.TrimEnd("\").EndsWith("\$version")) "and uses it: current is $uses"
        }
        "removal" = $remove
        "new install" = {
            Run { & "$root\shims\scoop.ps1" install ours/alephgrid }
            Check (Test-Path "$root\apps\alephgrid\$version\alephgrid.exe") "Scoop installed $version again"
        }
        "last removal" = $remove
    })

    Write-Host "== a bucket can follow new releases: Scoop brings a file of an old version up to date"
    $bucket = Join-Path $env:TEMP "bucket"
    [void](New-Item -ItemType Directory -Force $bucket)
    $text = Get-Content -Raw "packaging\scoop\alephgrid.json"
    $old = $text | ConvertFrom-Json
    $text.Replace($version, "0.0.1").Replace($old.architecture."64bit".hash, "0" * 64) | Set-Content -Encoding Ascii "$bucket\alephgrid.json"
    Run { & "$root\apps\scoop\current\bin\checkver.ps1" -App alephgrid -Dir $bucket -Update }
    $new = Get-Content -Raw "$bucket\alephgrid.json" | ConvertFrom-Json
    Check ($new.version -ne "0.0.1") "Scoop found a newer release"
    if ($version -match "-") { Write-Host "    it is $($new.version): Scoop does not look for a release candidate like $version"; return }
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

# winget writes a log for each command. The newest one belongs to the command that failed.
function Show-WingetLog {
    $logs = @(Get-ChildItem "$env:LOCALAPPDATA\Packages\Microsoft.DesktopAppInstaller_8wekyb3d8bbwe\LocalState\DiagOutputDir" -Filter "*.log" -ErrorAction SilentlyContinue |
        Sort-Object LastWriteTime -Descending)
    if ($logs.Count -eq 0) { Write-Host "    (winget wrote no log)"; return }
    Write-Host "---- the last 60 lines of winget's log $($logs[0].FullName)"
    Get-Content $logs[0].FullName -Tail 60 -ErrorAction SilentlyContinue | ForEach-Object { Write-Host "    $_" }
    Write-Host "----"
}
function Check-Code($What) { Check ($code -eq 0) ("$What (exit code 0x{0:X8})" -f $code) }

# With which rights this process runs. winget looks at the elevation type: 2 is the full half of an
# administrator's two tokens, and there it refuses to install for one user.
function Show-Rights {
    if (-not ("Native.Token" -as [type])) {
        Add-Type -Namespace Native -Name Token -MemberDefinition '[DllImport("advapi32.dll", SetLastError = true)] public static extern bool GetTokenInformation(IntPtr token, int kind, out int value, int size, out int needed);'
    }
    $me = [Security.Principal.WindowsIdentity]::GetCurrent()
    $type = 0; $needed = 0
    if (-not [Native.Token]::GetTokenInformation($me.Token, 18, [ref]$type, 4, [ref]$needed)) { $type = 0 }
    $script:elevationType = $type
    $script:label = [string](& "$env:SystemRoot\System32\whoami.exe" /groups | Where-Object { $_ -match "S-1-16-" } | Select-Object -First 1)
    $script:administrator = (New-Object Security.Principal.WindowsPrincipal($me)).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
    Write-Host "    user $($me.Name), administrator rights: $administrator, elevation type: $type (1 default, 2 full, 3 limited)"
    Write-Host "    $label"
}
# The same user without administrator rights, as in a terminal that was opened the normal way.
function Assert-Normal {
    Show-Rights
    Check ($label -match "S-1-16-8192\b") "this process has the medium label of a normal terminal"
    Check (-not $administrator) "it has no administrator rights"
    Check ($elevationType -in 1, 3) "its token is not the full one of an administrator"
}

# Installs for one user or for the machine, uses the program, removes it and looks for remains.
function Test-Package($Winget, $Scope) {
    $manifest = "$repo\packaging\winget\manifests\a\Alephgrid\Alephgrid\$version"
    $options = @("--manifest", $manifest, "--accept-source-agreements", "--disable-interactivity")
    $root = "$env:LOCALAPPDATA\Microsoft\WinGet"
    if ($Scope -eq "machine") { $options += @("--scope", "machine"); $root = "$env:ProgramFiles\WinGet" }
    $before = @{}
    foreach ($t in "User", "Machine") { $before[$t] = @([string][Environment]::GetEnvironmentVariable("Path", $t) -split ";") }

    Run { & $Winget install @options --accept-package-agreements }
    Check-Code "winget installed $version"
    Use-Program
    # A link needs administrator rights or developer mode. Without it winget puts the folder of the
    # package on the PATH. Both are fine.
    $at = (Get-Command alephgrid -CommandType Application | Select-Object -First 1).Source
    $how = if ($at -like "$root\Links\*") { "a link in $root\Links" } elseif ($at -like "$root\Packages\Alephgrid*") { "the package's own folder on the PATH" }
    Check $how "the command is where winget puts it: $how"

    Write-Host "== remove it"
    Run { & $Winget uninstall @options }
    Check-Code "winget removed it"
    Update-Path
    Check (-not (Get-Command alephgrid -ErrorAction SilentlyContinue)) "the command is gone"
    $entries = @("HKCU:", "HKLM:" | ForEach-Object { Get-ChildItem "$_\Software\Microsoft\Windows\CurrentVersion\Uninstall" -ErrorAction SilentlyContinue } |
        Where-Object { $_.Name -match "Alephgrid" })
    $entries | ForEach-Object { Write-Host "    left: $($_.Name)" }
    Check ($entries.Count -eq 0) "it is no longer in the list of installed programs"

    $added = @()
    foreach ($t in "User", "Machine") {
        $added += @([string][Environment]::GetEnvironmentVariable("Path", $t) -split ";" | Where-Object { $_ -and $_ -notin $before[$t] })
    }
    $added | ForEach-Object { Write-Host "    still on the PATH: $_" }
    Check (-not ($added | Where-Object { $_.TrimEnd("\") -ne "$root\Links" })) "nothing of Alephgrid is left on the PATH (winget may keep its own folder Links there)"
    $links = @(Get-ChildItem "$root\Links" -Force -ErrorAction SilentlyContinue)
    $links | ForEach-Object { Write-Host "    left: $($_.FullName)" }
    Check ($links.Count -eq 0) "the folder Links is empty or absent"
    $packages = @(Get-ChildItem "$root\Packages" -Force -Filter "*alephgrid*" -ErrorAction SilentlyContinue)
    $packages | ForEach-Object { Write-Host "    left: $($_.FullName)" }
    Check ($packages.Count -eq 0) "nothing of Alephgrid is left in $root\Packages"

    # winget's own downloads and logs are shown, but they are not a part of the installed program.
    $own = "\\(Temp(\\\d+)?\\WinGet|LocalState\\DiagOutputDir)\\"
    $found = Find-Leftovers
    $found | Where-Object { $_ -match $own } | ForEach-Object { Write-Host "    winget's own temporary file or log: $_" }
    $left = @($found | Where-Object { $_ -notmatch $own })
    $left | ForEach-Object { Write-Host "    left: $_" }
    Check ($left.Count -eq 0) "nothing else of Alephgrid is left"
    Show-Data
}

# Starts this script again as `winget-person`, without administrator rights, waits for it and shows what
# it said. Returns its exit code, or nothing if it did not start or did not end in time. Only a task in
# the session of the desktop has the rights of a normal terminal on this machine: a task without a
# session (S4U) and `runas /trustlevel` keep the high label (pipeline 575).
function Invoke-Normal($Seconds) {
    $dir = Join-Path $env:TEMP "normal-terminal"
    [void](New-Item -ItemType Directory -Force $dir)
    # A task does not give back the output, so a small command file writes it and the exit code to files.
    @"
@echo off
cd /d "$repo"
set "PACKAGES_TEST_DIR=$dir"
powershell.exe -NoProfile -ExecutionPolicy Bypass -File tools\release\windows_packages_test.ps1 winget-person > "$dir\said.txt" 2>&1
>"$dir\code.tmp" echo %errorlevel%
move /y "$dir\code.tmp" "$dir\code.txt" >nul
"@ -replace "`r?`n", "`r`n" | Set-Content -Encoding Ascii "$dir\run.cmd"

    $task = "packages-test"
    $start = Get-Date
    try {
        $who = New-ScheduledTaskPrincipal -UserId ([Security.Principal.WindowsIdentity]::GetCurrent().Name) -LogonType Interactive -RunLevel Limited
        $action = New-ScheduledTaskAction -Execute "cmd.exe" -Argument "/c $dir\run.cmd"
        [void](Register-ScheduledTask -TaskName $task -Action $action -Principal $who -Force)
        Start-ScheduledTask -TaskName $task
        while (-not (Test-Path "$dir\code.txt") -and ((Get-Date) - $start).TotalSeconds -lt $Seconds) { Start-Sleep 1 }
    } catch { Write-Host "    $($_.Exception.Message)" }

    $ended = Test-Path "$dir\code.txt"
    if (-not $ended -and (Test-Path "$dir\pid.txt")) { Run { taskkill.exe /F /T /PID ([int](Get-Content "$dir\pid.txt")) } }
    if (Test-Path "$dir\said.txt") { Get-Content "$dir\said.txt" | ForEach-Object { Write-Host "  | $_" } } else { Write-Host "    it did not start (is the user logged on to the desktop?)" }
    $info = Get-ScheduledTaskInfo -TaskName $task -ErrorAction SilentlyContinue
    if ($info) { Write-Host ("    the task's last result: 0x{0:X8}" -f $info.LastTaskResult) }
    Unregister-ScheduledTask -TaskName $task -Confirm:$false -ErrorAction SilentlyContinue
    Write-Host ("    {0:N0} seconds, of at most $Seconds" -f ((Get-Date) - $start).TotalSeconds)
    if ($ended) { return [int](Get-Content "$dir\code.txt" | Select-Object -First 1) }
    Write-Host "    it did not end in time"
}

function Test-Winget {
    Write-Host "== winget itself"
    $winget = Find-Winget
    if (-not $winget) {
        Write-Host "not on this machine; adding it with Microsoft's own module"
        Run {
            Install-PackageProvider -Name NuGet -Force | Out-Null
            Install-Module -Name Microsoft.WinGet.Client -RequiredVersion 1.30.320 -Force -Repository PSGallery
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
    Run { & $winget validate --manifest "$repo\packaging\winget\manifests\a\Alephgrid\Alephgrid\$version" --disable-interactivity }
    Check ($said -match "validation succeeded") "winget accepts the files"
    Run { & $winget settings --enable LocalManifestFiles }

    Write-Host "== 1. a normal terminal, without administrator rights"
    Write-Host "this job itself:"
    Show-Rights
    # One install with its use and removal took 16 seconds in pipeline 579. This does it twice.
    if ((Invoke-Normal 240) -ne 0) {
        Write-Host "FAILED  the normal terminal (the cause is above, in the lines with |)"
        Show-WingetLog
        exit 1
    }
    Write-Host "ok  the normal terminal"

    Write-Host "== 2. an administrator's terminal, with --scope machine"
    Show-Rights
    Check $administrator "this process has administrator rights"
    $script:person = Join-Path $env:USERPROFILE "my-work-machine"
    Test-Package $winget "machine"
}

if ($env:PACKAGES_TEST_DIR) { Set-Content -Encoding Ascii "$env:PACKAGES_TEST_DIR\pid.txt" $PID }
switch ($With) {
    "scoop" { Test-Scoop }
    "winget" { Test-Winget }
    "winget-person" {
        Assert-Normal
        $winget = Find-Winget
        Check $winget "winget starts"
        Test-Package $winget "user"
        $options = @("--manifest", "$repo\packaging\winget\manifests\a\Alephgrid\Alephgrid\$version", "--accept-source-agreements", "--disable-interactivity")
        $install = { Run { & $winget install @options --accept-package-agreements }; Check-Code "winget installed it again" }
        $remove = { Run { & $winget uninstall @options }; Check-Code "winget removed it again" }
        & $install
        $package = "$env:LOCALAPPDATA\Microsoft\WinGet\Packages\Alephgrid.Alephgrid__DefaultSource"
        $program = Get-ChildItem $package -Recurse -Filter "alephgrid.exe" | Select-Object -First 1
        Check $program "the program is in $package"
        Test-OwnFolder $program.DirectoryName $package ([ordered]@{ "removal" = $remove; "new install" = $install; "last removal" = $remove })
        exit 0
    }
}
Write-Host "PROVEN: $With installs, runs and removes Alephgrid $version from the files of this checkout"
