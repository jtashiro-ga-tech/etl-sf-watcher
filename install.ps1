Write-Host "🚀 Installing Salesforce ETL Watcher (Windows)..." -ForegroundColor Cyan

$ErrorActionPreference = "Stop"

$AppDir = Join-Path $env:APPDATA "ETLWatcher"
$LogDir = Join-Path $AppDir "logs"
$BinPath = Join-Path $AppDir "sf_watcher.exe"
$EnvPath = Join-Path $AppDir ".env"
$DefaultServerUrl = "https://etl.ram-service-excellence.com/api/upload"
$RunKeyPath = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run"
$RunValueName = "RAM_Service_Excellence_ETLWatcher"
$OldTaskName = "RAM_Service_Excellence_ETLWatcher"

try {
    New-Item -ItemType Directory -Path $AppDir -Force | Out-Null
    New-Item -ItemType Directory -Path $LogDir -Force | Out-Null

    Write-Host "🔐 Configuring environment variables..."
    $IncomingToken = $env:SECRET_TOKEN

    if ([string]::IsNullOrWhiteSpace($IncomingToken) -and (Test-Path $EnvPath)) {
        $ExistingEnv = Get-Content -Path $EnvPath
        $TokenLine = $ExistingEnv | Where-Object { $_ -match '^SECRET_TOKEN=' } | Select-Object -First 1
        if ($TokenLine) {
            $IncomingToken = ($TokenLine -replace '^SECRET_TOKEN=', '').Trim('"', "'")
        }
    }

    if ([string]::IsNullOrWhiteSpace($IncomingToken)) {
        Write-Host "❌ Error: SECRET_TOKEN is required." -ForegroundColor Red
        Write-Host "Run:"
        Write-Host "`$env:SECRET_TOKEN='YOUR_TOKEN'; irm https://github.com/jtashiro-ga-tech/etl-sf-watcher/raw/refs/heads/main/install.ps1 | iex"
        return
    }

    # Write .env WITHOUT UTF-8 BOM (Windows PowerShell 5.1 Out-File -Encoding UTF8 adds a BOM that breaks dotenvy)
    $EnvContent = "SERVER_URL=`"$DefaultServerUrl`"`r`nSECRET_TOKEN=`"$IncomingToken`"`r`n"
    [System.IO.File]::WriteAllText($EnvPath, $EnvContent, (New-Object System.Text.UTF8Encoding $false))

    # Stop any currently running sf_watcher.exe before overwriting it
    Get-Process -Name "sf_watcher" -ErrorAction SilentlyContinue | Stop-Process -Force

    Write-Host "⬇️ Downloading background service..."
    $DownloadUrl = "https://github.com/jtashiro-ga-tech/etl-sf-watcher/raw/refs/heads/main/sf_watcher.exe"
    Invoke-WebRequest -Uri $DownloadUrl -OutFile $BinPath -UseBasicParsing

    if (-not (Test-Path $BinPath) -or (Get-Item $BinPath).Length -eq 0) {
        throw "Downloaded executable is missing or empty."
    }
    Unblock-File -Path $BinPath -ErrorAction SilentlyContinue
    Write-Host "✅ Executable downloaded successfully." -ForegroundColor Green

    # Clean up old Scheduled Task if one existed from an earlier install
    $ExistingTask = Get-ScheduledTask -TaskName $OldTaskName -ErrorAction SilentlyContinue
    if ($ExistingTask) {
        Unregister-ScheduledTask -TaskName $OldTaskName -Confirm:$false -ErrorAction SilentlyContinue
    }

    # Register auto-start at user logon via HKCU Run (does not require admin privileges)
    Write-Host "⚙️ Configuring auto-start on login..."
    Set-ItemProperty -Path $RunKeyPath -Name $RunValueName -Value "`"$BinPath`""

    # Start hidden in the background with stdout/stderr logged
    Write-Host "▶️ Starting background service..."
    $OutLog = Join-Path $LogDir "sf_watcher.log"
    $ErrLog = Join-Path $LogDir "sf_watcher_error.log"
    Start-Process `
        -FilePath $BinPath `
        -WorkingDirectory $AppDir `
        -WindowStyle Hidden `
        -RedirectStandardOutput $OutLog `
        -RedirectStandardError $ErrLog

    Start-Sleep -Seconds 2
    $Proc = Get-Process -Name "sf_watcher" -ErrorAction SilentlyContinue
    if (-not $Proc) {
        throw "sf_watcher.exe exited immediately. Check $ErrLog"
    }

    Write-Host ""
    Write-Host "============================================" -ForegroundColor Green
    Write-Host "✅ Installation completed successfully!" -ForegroundColor Green
    Write-Host "Installation: $AppDir"
    Write-Host "Logs:         $LogDir"
    Write-Host "============================================" -ForegroundColor Green
}
catch {
    Write-Host ""
    Write-Host "❌ INSTALLATION FAILED" -ForegroundColor Red
    Write-Host "--------------------------------------------"
    Write-Host $_.Exception.Message -ForegroundColor Red
    Write-Host "--------------------------------------------"
    return
}
