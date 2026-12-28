# Drives real apps with winstage and writes down what happened.
# For GitHub's machines only: it starts apps. PowerShell 7.
#
#   drive.ps1 -Winstage PATH -Out FOLDER [-Label TEXT] [-Only NAME,...]
#
# For each app of apps.json: fetch it, check its SHA-256, open it, run its
# commands, close it. Every command is timed, and its answer, its pictures
# and its exit code are kept. It never fails for what an app does: the
# results are for reading, not a gate.
#
# `close` answers with exit code 1 for an app that ended with another code than 0.
# Leftover processes are listed with the process that started them: the
# machine starts some of its own while an app runs.

param(
    [Parameter(Mandatory)] [string] $Winstage,
    [Parameter(Mandatory)] [string] $Out,
    [string] $Label = 'run',
    [string[]] $Only = @()
)

$ErrorActionPreference = 'Stop'
$here = $PSScriptRoot
$Winstage = (Resolve-Path $Winstage).Path
$Out = (New-Item -ItemType Directory -Force $Out).FullName
$cache = (New-Item -ItemType Directory -Force (Join-Path $env:RUNNER_TEMP 'real-apps')).FullName
$apps = Get-Content -Raw (Join-Path $here 'apps.json') | ConvertFrom-Json

# One command, with a limit. The host that `open` starts keeps running, so
# this waits for the command alone and not for the end of its output pipe.
function Invoke-Winstage([string[]] $Arguments, [string] $Folder, [int] $LimitSeconds = 180) {
    $start = [Diagnostics.ProcessStartInfo]::new($Winstage)
    foreach ($argument in $Arguments) { $start.ArgumentList.Add($argument) }
    $start.WorkingDirectory = $Folder
    $start.UseShellExecute = $false
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    $start.StandardOutputEncoding = [Text.Encoding]::UTF8
    $start.StandardErrorEncoding = [Text.Encoding]::UTF8
    $watch = [Diagnostics.Stopwatch]::StartNew()
    $process = [Diagnostics.Process]::Start($start)
    $output = $process.StandardOutput.ReadToEndAsync()
    $errors = $process.StandardError.ReadToEndAsync()
    $ended = $process.WaitForExit($LimitSeconds * 1000)
    $watch.Stop()
    if (-not $ended) { $process.Kill() }
    [void] $output.Wait(3000)
    [void] $errors.Wait(3000)
    [pscustomobject]@{
        ms     = [int] $watch.ElapsedMilliseconds
        exit   = if ($ended) { $process.ExitCode } else { 'no answer in time' }
        output = if ($output.IsCompleted) { $output.Result } else { '' }
        errors = if ($errors.IsCompleted) { $errors.Result } else { '' }
    }
}

function Get-App($app, [string] $folder) {
    if (-not $app.url) { return $null }
    $file = Join-Path $cache (Split-Path -Leaf ([uri] $app.url).AbsolutePath)
    if (-not (Test-Path $file)) {
        curl.exe --silent --show-error --location --fail --retry 3 --max-time 600 --output $file $app.url
        if ($LASTEXITCODE -ne 0) { throw "download failed: $($app.url)" }
    }
    $sum = (Get-FileHash -Algorithm SHA256 $file).Hash.ToLower()
    if ($sum -ne $app.sha256) { throw "SHA-256 of $($app.name) is $sum, expected $($app.sha256)" }
    switch ($app.unpack) {
        'zip' { Expand-Archive -Path $file -DestinationPath $folder -Force }
        '7z' {
            7z x $file "-o$folder" -y | Out-Null
            if ($LASTEXITCODE -ne 0) { throw "7z could not unpack $file" }
        }
        'none' { }
        default { throw "unknown unpack: $($app.unpack)" }
    }
    $file
}

$rows = @()
foreach ($app in $apps) {
    if ($Only -and $Only -notcontains $app.name) { continue }
    Write-Host "::group::$($app.name) ($Label)"
    $folder = Join-Path $Out $app.name
    New-Item -ItemType Directory -Force $folder | Out-Null
    $row = [ordered]@{
        app = $app.name; kind = $app.kind; version = $app.version; label = $Label
        started = $false; commands = @(); leftover = @(); exit3 = 0; failed = 0
        hints = @(); notes = @()
    }
    try {
        # Files for the app to show, and the folder the session is known by.
        $work = Join-Path $cache "work-$Label-$($app.name)"
        Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
        New-Item -ItemType Directory -Force (Join-Path $work 'docs') | Out-Null
        Set-Content -NoNewline -Path (Join-Path $work 'notes.txt') -Value "apple pear`r`npear plum`r`n"
        Set-Content -NoNewline -Path (Join-Path $work 'docs\inner.txt') -Value 'inner'
        $dir = Join-Path $cache "app-$($app.name)"
        New-Item -ItemType Directory -Force $dir | Out-Null
        $file = Get-App $app $dir
        $fill = {
            param($text)
            $text.Replace('{dir}', $dir).Replace('{work}', $work).Replace('{file}', "$file").
                Replace('{java}', "$env:JAVA_HOME")
        }
        $exe = & $fill $app.exe
        $appArgs = @($app.args | Where-Object { $_ } | ForEach-Object { & $fill $_ })
        $before = @(Get-Process | ForEach-Object Id)
        $wait = if ($app.wait) { "$($app.wait)" } else { '30' }

        $all = [Collections.Generic.List[object]]::new()
        $all.Add(@('open', '-s', $app.name, '--wait', $wait, $exe) + $appArgs)
        foreach ($command in $app.commands) { $all.Add(@($command)) }
        $all.Add(@('close', $app.name))

        $number = 0
        foreach ($command in $all) {
            $number++
            $words = @($command)
            # `open` takes its options before the app, the others anywhere.
            $arguments = if ($words[0] -eq 'open') {
                @('open', '--json') + $words[1..($words.Count - 1)]
            } elseif ($words[0] -eq 'close') { $words }
            else { $words + @('--json', '-s', $app.name) }
            if ($words[0] -eq 'close') {
                # What the app wrote while it ran, before the session goes.
                $written = Get-ChildItem (Join-Path $env:TEMP 'winstage') -Recurse -Filter 'app-output.txt' -ErrorAction SilentlyContinue |
                    Where-Object { $_.FullName -like "*$($app.name)*" } | Select-Object -First 1
                if ($written) { Copy-Item $written.FullName (Join-Path $folder 'app-output.txt') }
            }
            $answer = Invoke-Winstage $arguments $work
            $stem = '{0:d2}-{1}' -f $number, $words[0]
            Set-Content -Path (Join-Path $folder "$stem.json") -Value $answer.output
            if ($answer.errors.Trim()) { Set-Content -Path (Join-Path $folder "$stem.stderr.txt") -Value $answer.errors }
            $json = $null
            try { $json = $answer.output | ConvertFrom-Json } catch { }
            $entry = [ordered]@{
                command = ($words -join ' ').Replace($cache, '...')
                ms = $answer.ms; exit = $answer.exit
            }
            if ($json) {
                if ($json.problems) { $entry.problems = @($json.problems) }
                if ($json.notes) { $entry.notes = @($json.notes); $row.notes += @($json.notes) }
                if ($json.hints) { $entry.hints = @($json.hints); $row.hints += @($json.hints) }
                if ($json.user_desktop) { $entry.user_desktop = $json.user_desktop }
                if ($json.controls) { $entry.controls = @($json.controls).Count }
                if ($null -ne $json.exit_code) { $entry.app_exit_code = $json.exit_code }
                $pictures = @($json.picture) + @($json.pictures | ForEach-Object picture) | Where-Object { $_ }
                foreach ($picture in $pictures) {
                    if (Test-Path $picture) {
                        Copy-Item $picture (Join-Path $folder "$stem-$(Split-Path -Leaf $picture)")
                        $entry.picture = "$stem-$(Split-Path -Leaf $picture)"
                    }
                }
            }
            if ($answer.exit -eq 3) { $row.exit3++ }
            if ($answer.exit -ne 0) { $row.failed++ }
            if ($words[0] -eq 'open') {
                $row.started = ($answer.exit -eq 0)
                # What a person or an agent reads: the same look as plain text.
                $plain = Invoke-Winstage @('look', '-s', $app.name) $work
                Set-Content -Path (Join-Path $folder '01-look.txt') -Value ($plain.output + $plain.errors)
            }
            $row.commands += [pscustomobject] $entry
            Write-Host ("{0,6} ms  exit {1}  {2}" -f $answer.ms, $answer.exit, $entry.command)
            foreach ($problem in $entry.problems) { Write-Host "          problem: $problem" }
            if ($words[0] -eq 'open' -and $answer.exit -ne 0) {
                Write-Host $answer.output; Write-Host $answer.errors
                break
            }
        }
        # A session that is still there would hold the next app up.
        [void] (Invoke-Winstage @('close', $app.name) $work 30)
        Start-Sleep -Seconds 2
        $own = $PID
        $row.leftover = @(Get-Process | Where-Object {
                $before -notcontains $_.Id -and $_.Id -ne $own -and
                $_.ProcessName -notmatch '^(conhost|svchost|WmiPrvSE|dllhost|SearchProtocolHost|SearchFilterHost|backgroundTaskHost|RuntimeBroker|taskhostw|sppsvc|TrustedInstaller|TiWorker|MpCmdRun|msiexec|WUDFHost|audiodg|sihost|ctfmon|smartscreen|CompatTelRunner|git|pwsh|powershell|cmd|node|Runner\..*)$'
            } | ForEach-Object {
                # Who started it, so that what is ours can be told from the machine's own.
                $more = Get-CimInstance Win32_Process -Filter "ProcessId = $($_.Id)" -ErrorAction SilentlyContinue
                $parent = if ($more) { (Get-Process -Id $more.ParentProcessId -ErrorAction SilentlyContinue).ProcessName } else { '' }
                "$($_.ProcessName) ($($_.Id)) from [$parent] $($more.CommandLine)".Replace($cache, '...')
            })
    }
    catch {
        $row.error = "$_"
        Write-Host "driver error: $_"
    }
    $rows += [pscustomobject] $row
    ($row | ConvertTo-Json -Depth 8) | Set-Content -Path (Join-Path $folder 'result.json')
    Write-Host "::endgroup::"
}

($rows | ConvertTo-Json -Depth 8) | Set-Content -Path (Join-Path $Out 'results.json')

$table = @("### Real apps, $Label", '',
    '| App | Kind | Started | Commands failed | Exit 3 | Hints | Leftover | Slowest command |',
    '| --- | --- | --- | --- | --- | --- | --- | --- |')
foreach ($row in $rows) {
    $slowest = $row.commands | Sort-Object ms -Descending | Select-Object -First 1
    $slow = if ($slowest) { "$($slowest.ms) ms: $($slowest.command.Split(' ')[0..1] -join ' ')" } else { '' }
    $table += "| $($row.app) | $($row.kind) | $($row.started) | $($row.failed) of $($row.commands.Count) | " +
        "$($row.exit3) | $(@($row.hints).Count) | $(@($row.leftover) -join ', ') | $slow |"
}
$table += ''
foreach ($row in $rows) {
    $table += "<details><summary>$($row.app)</summary>", '', '```'
    if ($row.error) { $table += "driver error: $($row.error)" }
    foreach ($command in $row.commands) {
        $table += ("{0,6} ms  exit {1}  {2}" -f $command.ms, $command.exit, $command.command)
        foreach ($problem in $command.problems) { $table += "          problem: $problem" }
        foreach ($hint in $command.hints) { $table += "          hint: $hint" }
        foreach ($note in $command.notes) { $table += "          note: $note" }
        if ($command.user_desktop) { $table += "          USER DESKTOP: $($command.user_desktop)" }
    }
    $table += '```', '', '</details>', ''
}
$table | Set-Content -Path (Join-Path $Out 'summary.md')
if ($env:GITHUB_STEP_SUMMARY) { $table | Add-Content -Path $env:GITHUB_STEP_SUMMARY }
