# DBear portable ZIP update helper (modeled on DBeaver's update-windows-zip.ps1).
# Runs detached while DBear exits, replaces the application files from the prepared payload and
# starts the new version. All paths arrive through environment variables so no path is ever
# interpolated into PowerShell source or a command line.

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$updateLock = $null
$backup = $null

function Show-UpdateFailure([string]$Message) {
    Write-Output "Update failed: $Message"
    try {
        Add-Type -AssemblyName System.Windows.Forms -ErrorAction SilentlyContinue
        $title = [Environment]::GetEnvironmentVariable('DBEAR_UPDATE_MSG_TITLE')
        if ([string]::IsNullOrWhiteSpace($title)) { $title = 'DBear Update' }
        $text = [Environment]::GetEnvironmentVariable('DBEAR_UPDATE_MSG_FAILED')
        if ([string]::IsNullOrWhiteSpace($text)) {
            $text = 'The DBear update could not be completed. Please download the latest version manually.'
        }
        [System.Windows.Forms.MessageBox]::Show(
            ($text + "`r`n`r`n" + $Message),
            $title,
            [System.Windows.Forms.MessageBoxButtons]::OK,
            [System.Windows.Forms.MessageBoxIcon]::Error
        ) | Out-Null
    } catch {
    }
}

function Invoke-UpdateOperation([scriptblock]$Operation) {
    # Antivirus and the shell may keep the exiting executable locked for a moment.
    for ($attempt = 0; ; $attempt++) {
        try {
            & $Operation
            return
        } catch {
            if ($attempt -ge 10) { throw }
            Start-Sleep -Seconds 1
        }
    }
}

function Move-UpdateItem([string]$Source, [string]$Destination) {
    if ([IO.Directory]::Exists($Source)) {
        [IO.Directory]::Move($Source, $Destination)
    } else {
        [IO.File]::Move($Source, $Destination)
    }
}

try {
    foreach ($name in @('PAYLOAD', 'HOME', 'LAUNCHER', 'PID')) {
        if ([string]::IsNullOrWhiteSpace([Environment]::GetEnvironmentVariable('DBEAR_UPDATE_' + $name))) {
            throw "Missing update parameter: $name"
        }
    }
    $payload = [IO.Path]::GetFullPath($env:DBEAR_UPDATE_PAYLOAD)
    $installation = [IO.Path]::GetFullPath($env:DBEAR_UPDATE_HOME)
    if ($installation -eq [IO.Path]::GetPathRoot($installation)) {
        throw 'Cannot update an installation in a filesystem root.'
    }
    $installation = $installation.TrimEnd('\')
    $launcher = $env:DBEAR_UPDATE_LAUNCHER
    if ([IO.Path]::GetFileName($launcher) -ne $launcher) {
        throw 'Invalid installation launcher.'
    }
    if (![IO.Directory]::Exists($installation)) {
        throw "The installation folder does not exist: $installation"
    }
    $items = @(Get-ChildItem -LiteralPath $payload -Force)
    if ($items.Count -eq 0) {
        throw 'The update payload is empty.'
    }

    Write-Output "Waiting for DBear process $($env:DBEAR_UPDATE_PID) to exit."
    $process = Get-Process -Id ([int]$env:DBEAR_UPDATE_PID) -ErrorAction SilentlyContinue
    if ($null -ne $process -and !$process.WaitForExit(120000)) {
        throw 'DBear did not exit in time. The installation has not been changed.'
    }

    $lockPath = Join-Path $installation '.update.lock'
    $updateLock = [IO.File]::Open($lockPath, [IO.FileMode]::OpenOrCreate, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None)
    $processName = [IO.Path]::GetFileNameWithoutExtension($launcher)
    foreach ($running in @(Get-Process -Name $processName -ErrorAction SilentlyContinue)) {
        $executable = $null
        try { $executable = $running.Path } catch { }
        if ($executable -and $executable.StartsWith($installation + '\', [StringComparison]::OrdinalIgnoreCase)) {
            throw "Another process is using this installation: $($running.Id). Close it before updating."
        }
    }

    $backup = Join-Path $installation ('.update-backup-' + [Guid]::NewGuid().ToString('N'))
    [IO.Directory]::CreateDirectory($backup) | Out-Null
    $saved = [Collections.Generic.List[string]]::new()
    $installed = [Collections.Generic.List[string]]::new()
    try {
        Write-Output "Backing up application files to $backup"
        foreach ($item in $items) {
            $target = Join-Path $installation $item.Name
            if (Test-Path -LiteralPath $target) {
                $destination = Join-Path $backup $item.Name
                Invoke-UpdateOperation { Move-UpdateItem $target $destination }
                $saved.Add($item.Name)
            }
        }
        Write-Output 'Copying the new application files.'
        foreach ($item in $items) {
            $source = $item.FullName
            $target = Join-Path $installation $item.Name
            $installed.Add($item.Name)
            Invoke-UpdateOperation { Copy-Item -LiteralPath $source -Destination $target -Recurse -Force }
        }
    } catch {
        $failure = $_
        Write-Output "Replacement failed; restoring the backup: $failure"
        foreach ($name in $installed) {
            $target = Join-Path $installation $name
            try {
                Invoke-UpdateOperation {
                    if (Test-Path -LiteralPath $target) {
                        Remove-Item -LiteralPath $target -Recurse -Force
                    }
                }
            } catch {
                Write-Output "Cannot remove the incomplete update entry ${name}: $_"
            }
        }
        foreach ($name in $saved) {
            try {
                Invoke-UpdateOperation { Move-UpdateItem (Join-Path $backup $name) (Join-Path $installation $name) }
            } catch {
                Write-Output "Cannot restore ${name}: $_"
            }
        }
        # The rollback put everything back; drop the now-empty backup folder so a later failure
        # message does not point at leftovers. A folder that could not be emptied stays (and the
        # failure message below names it).
        try { [IO.Directory]::Delete($backup, $true) } catch { }
        throw $failure
    }

    Write-Output 'Starting DBear.'
    $targetExe = Join-Path $installation $launcher
    $startInfo = [Diagnostics.ProcessStartInfo]::new()
    $startInfo.FileName = $targetExe
    $startInfo.WorkingDirectory = $installation
    $startInfo.UseShellExecute = $false
    $startInfo.EnvironmentVariables['DBEAR_RESTARTED'] = '1'
    try {
        [Diagnostics.Process]::Start($startInfo).Dispose()
    } catch {
        throw "The update was installed, but DBear could not be restarted. Previous files: ${backup}. Error: $_"
    }

    # The new process is running; drop the backup and the downloaded archive/payload.
    foreach ($path in @($backup, $env:DBEAR_UPDATE_PAYLOAD)) {
        try {
            if ($path -and (Test-Path -LiteralPath $path)) {
                Remove-Item -LiteralPath $path -Recurse -Force
            }
        } catch {
            Write-Warning "Could not remove update staging '${path}': $_"
        }
    }
    $archive = [Environment]::GetEnvironmentVariable('DBEAR_UPDATE_ARCHIVE')
    if (![string]::IsNullOrWhiteSpace($archive)) {
        try { Remove-Item -LiteralPath $archive -Force -ErrorAction SilentlyContinue } catch { }
    }
    Write-Output 'Update complete.'
    exit 0
} catch {
    $message = $_.Exception.Message
    # A crash between "old files moved to the backup" and "new files copied" leaves the
    # installation unable to start — tell the user where the previous files are preserved so
    # they can be restored by hand.
    try {
        if ($backup -and [IO.Directory]::Exists($backup)) {
            $leftover = @(Get-ChildItem -LiteralPath $backup -Force | Select-Object -First 1)
            if ($leftover.Count -gt 0) {
                $message = "$message`r`n`r`nThe previous application files are preserved in: $backup"
            }
        }
    } catch { }
    Show-UpdateFailure $message
    exit 1
} finally {
    if ($null -ne $updateLock) {
        $updateLock.Dispose()
        Remove-Item -LiteralPath $lockPath -Force -ErrorAction SilentlyContinue
    }
}
