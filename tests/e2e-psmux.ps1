#Requires -Version 7.0
$ErrorActionPreference = 'Stop'

$session = 'atrophy-e2e'
$ollamaProc = $null

function Capture-Pane {
    param([string]$Target)
    (psmux capture-pane -t $Target -p) -join "`n"
}

function Wait-ForPattern {
    param(
        [string]$Target,
        [string]$Pattern,
        [int]$TimeoutSec = 30
    )
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    while ($sw.Elapsed.TotalSeconds -lt $TimeoutSec) {
        $text = Capture-Pane -Target $Target
        if ($text -match $Pattern) {
            return $text
        }
        Start-Sleep -Milliseconds 150
    }
    throw "Timed out waiting for pattern '$Pattern'. Last pane output:`n$(Capture-Pane -Target $Target)"
}

function Test-OllamaUp {
    try {
        $null = Invoke-RestMethod -Uri 'http://127.0.0.1:11434/api/tags' -TimeoutSec 2 -ErrorAction Stop
        return $true
    } catch {
        return $false
    }
}

try {
    if (-not (Test-OllamaUp)) {
        Write-Host "0. Starting temporary 'ollama serve' for E2E test..." -ForegroundColor DarkCyan
        $ollamaProc = Start-Process -FilePath 'ollama' -ArgumentList 'serve' -WindowStyle Hidden -PassThru
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        while (-not (Test-OllamaUp) -and $sw.Elapsed.TotalSeconds -lt 15) {
            Start-Sleep -Milliseconds 300
        }
        if (-not (Test-OllamaUp)) {
            throw "Ollama server did not become ready within 15s."
        }
    }

    psmux kill-session -t $session 2>$null | Out-Null

    $repoRoot = Split-Path -Parent $PSScriptRoot
    $releaseBin = Join-Path $repoRoot 'target\release\atrophy.exe'
    $debugBin = Join-Path $repoRoot 'target\debug\atrophy.exe'
    $atrophyBin = if (Test-Path -LiteralPath $releaseBin) {
        $releaseBin
    } elseif (Test-Path -LiteralPath $debugBin) {
        $debugBin
    } else {
        'atrophy'
    }

    Write-Host "1. Starting psmux session '$session' (binary: $atrophyBin)..." -ForegroundColor Cyan
    psmux new-session -d -s $session -c $PSScriptRoot -x 120 -y 30
    Start-Sleep -Seconds 2

    Write-Host "2. Initializing Atrophy in psmux via 'atrophy init powershell'..." -ForegroundColor Cyan
    $escapedBin = $atrophyBin.Replace("'", "''")
    psmux send-keys -t $session "`$env:Path = [Environment]::GetEnvironmentVariable('Path','Machine') + ';' + [Environment]::GetEnvironmentVariable('Path','User'); Invoke-Expression (& '$escapedBin' init powershell | Out-String); clear" Enter
    Start-Sleep -Seconds 1

    # --- Test 1: "list this folder" ---
    Write-Host "3. Starting 'atrophy' (Test 1: directory listing)..." -ForegroundColor Cyan
    psmux send-keys -t $session "atrophy" Enter
    $paneInput = Wait-ForPattern -Target $session -Pattern 'Name your request' -TimeoutSec 10
    Write-Host "--- Capture (Input Prompt) ---`n$($paneInput.Trim())`n" -ForegroundColor DarkGray

    Write-Host "4. Sending request: 'list this folder'..." -ForegroundColor Cyan
    psmux send-keys -t $session -l "list this folder"
    Start-Sleep -Milliseconds 250
    psmux send-keys -t $session Enter

    # Try to catch the thinking spinner briefly
    Start-Sleep -Milliseconds 350
    $paneThinking = Capture-Pane -Target $session
    if ($paneThinking -match 'thinking') {
        Write-Host "--- Capture (Thinking Spinner) ---`n$($paneThinking.Trim())`n" -ForegroundColor Magenta
    }

    $paneReady = Wait-ForPattern -Target $session -Pattern 'Enter = run' -TimeoutSec 45
    Write-Host "--- Capture (Generated Command 1 Ready) ---`n$($paneReady.Trim())`n" -ForegroundColor Green

    Write-Host "5. Pressing Enter to execute generated command 1..." -ForegroundColor Cyan
    psmux send-keys -t $session Enter
    $paneExec1 = Wait-ForPattern -Target $session -Pattern 'k8s-deployment\.yaml' -TimeoutSec 10
    Write-Host "--- Capture (After Execution 1) ---`n$($paneExec1.Trim())`n" -ForegroundColor Yellow

    # --- Test 2 (German): extract the container image from the Kubernetes YAML ---
    Write-Host "6. Starting 'atrophy' (Test 2: extract container image from Kubernetes YAML in German)..." -ForegroundColor Cyan
    psmux send-keys -t $session "clear; atrophy" Enter
    $null = Wait-ForPattern -Target $session -Pattern 'Name your request' -TimeoutSec 10

    Write-Host "7. Sending request: 'zeig mir welches Container-Image im Kubernetes-YAML steht'..." -ForegroundColor Cyan
    psmux send-keys -t $session -l "zeig mir welches Container-Image im Kubernetes-YAML steht"
    Start-Sleep -Milliseconds 250
    psmux send-keys -t $session Enter

    $paneReady2 = Wait-ForPattern -Target $session -Pattern 'Enter = run' -TimeoutSec 45
    Write-Host "--- Capture (Generated Command 2 Ready) ---`n$($paneReady2.Trim())`n" -ForegroundColor Green

    $envPathFull = [Environment]::GetEnvironmentVariable('Path', 'Machine') + ';' + [Environment]::GetEnvironmentVariable('Path', 'User')
    $hasYq = ($envPathFull -split ';' | Where-Object { $_ -and (Test-Path (Join-Path $_ 'yq.exe')) }).Count -gt 0
    if ($hasYq -and $paneReady2 -notmatch '\byq\b') {
        throw "Assertion failed: yq is installed on PATH, expected generated command to use 'yq'. Got:`n$paneReady2"
    }

    Write-Host "8. Pressing Enter to execute generated command 2..." -ForegroundColor Cyan
    psmux send-keys -t $session Enter
    $expectedImage = if ($hasYq) { 'ghcr\.io/acme/payments-api:2\.14\.0' } else { 'ghcr\.io/acme/payments-api' }
    $paneExec2 = Wait-ForPattern -Target $session -Pattern $expectedImage -TimeoutSec 10
    if ($paneExec2 -match 'HorizontalPodAutoscaler') {
        throw "Assertion failed: command dumped the entire file instead of filtering the container image:`n$paneExec2"
    }
    if ($paneExec2 -match 'Write-Error:|ParserError|CommandNotFoundException') {
        throw "Assertion failed: PowerShell error detected in Test 2 output:`n$paneExec2"
    }
    Write-Host "--- Capture (After Execution 2) ---`n$($paneExec2.Trim())`n" -ForegroundColor Yellow

    Write-Host "E2E test completed successfully!" -ForegroundColor Green
} finally {
    psmux kill-session -t $session 2>$null | Out-Null
    if ($ollamaProc -and -not $ollamaProc.HasExited) {
        Stop-Process -Id $ollamaProc.Id -Force -ErrorAction SilentlyContinue
    }
}
