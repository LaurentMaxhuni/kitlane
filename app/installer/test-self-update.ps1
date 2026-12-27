param([Parameter(Mandatory)][string]$Version)

$ErrorActionPreference = 'Stop'
$installDir = Join-Path $env:LOCALAPPDATA 'Programs/Kitlane'
$stateDir = Join-Path $env:LOCALAPPDATA 'Kitlane'
$stateFile = Join-Path $stateDir 'maintenance.json'
if ((Test-Path -LiteralPath $installDir) -or (Test-Path -LiteralPath $stateDir)) {
    throw 'The upgrade smoke test requires a clean Windows profile.'
}

function Get-InstalledVersion {
    (Get-Item -LiteralPath (Join-Path $installDir 'unins000.exe')).VersionInfo.ProductVersion.Trim()
}

function Wait-UpdateStatus([string]$Status) {
    $deadline = [DateTime]::UtcNow.AddMinutes(2)
    do {
        try {
            $jobs = (Get-Content -LiteralPath $stateFile -Raw | ConvertFrom-Json).jobs
        } catch [System.IO.IOException] {
            Start-Sleep -Seconds 1
            continue
        }
        $failed = $jobs | Where-Object { $_.status -in 'failed', 'unsupported', 'indeterminate', 'cancelled' } | Select-Object -First 1
        if ($failed) { throw "$($failed.kind) $($failed.status): $($failed.outcome)" }
        $update = $jobs | Where-Object { $_.kind -eq 'kitlane_update' -and $_.status -eq $Status -and $_.new_version -eq $Version }
        if ($update) { return }
        Start-Sleep -Seconds 1
    } while ([DateTime]::UtcNow -lt $deadline)
    throw "Timed out waiting for v$Version update status '$Status'."
}

# The published build predates the explicit installer restart flag.
$bootstrap = Join-Path $env:RUNNER_TEMP 'Kitlane-0.2.0-Setup-x64.exe'
$url = 'https://github.com/LaurentMaxhuni/kitlane/releases/download/v0.2.0/Kitlane-0.2.0-Setup-x64.exe'
Invoke-WebRequest -Uri $url -OutFile $bootstrap
if ((Get-FileHash -LiteralPath $bootstrap -Algorithm SHA256).Hash -ne '2486efa65b4ee1b0592abe813c31caa41ddcc8e0a216d886cbb43e9afd924035') {
    throw 'Published v0.2.0 installer checksum mismatch.'
}
$installer = Start-Process -FilePath $bootstrap -ArgumentList '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART' -WindowStyle Hidden -Wait -PassThru
if ($installer.ExitCode -ne 0 -or (Get-InstalledVersion) -ne '0.2.0') { throw 'Could not install published v0.2.0.' }

New-Item -ItemType Directory -Path $stateDir -Force | Out-Null
@{
    schema = 1; device = $null; programs = @(); kitlane_auto_update = $true
    requests = @(); jobs = @(); next_check_at = 0; agent_status = 'Upgrade smoke test'
} | ConvertTo-Json -Compress | Set-Content -LiteralPath $stateFile -Encoding utf8NoBOM

# Hold the lifetime lock used by the real desktop UI while the old agent downloads.
$lock = [IO.File]::Open((Join-Path $stateDir 'kitlane-ui.lock'), 'OpenOrCreate', 'ReadWrite', 'ReadWrite')
try {
    $lock.Lock(0, 1)
    $agent = Start-Process -FilePath (Join-Path $installDir 'kitlane-agent.exe') -ArgumentList '--background' -WindowStyle Hidden -PassThru
    Wait-UpdateStatus 'deferred'
    if ((Get-InstalledVersion) -ne '0.2.0') { throw 'Installer ran while the UI lifetime lock was held.' }
} finally {
    $lock.Dispose()
}
Wait-UpdateStatus 'succeeded'
if ((Get-InstalledVersion) -ne $Version -or !$agent.HasExited) {
    throw 'The signed update did not replace the installation and restart maintenance.'
}
Write-Host "Verified signed auto-update from v0.2.0 to v$Version, including the UI lock and agent restart."
