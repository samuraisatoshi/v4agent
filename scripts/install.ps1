param(
    [string]$Version = "latest",
    [string]$InstallDir = "$env:LOCALAPPDATA\Programs\v4agent"
)

$ErrorActionPreference = "Stop"
$Repo = "samuraisatoshi/v4agent"
$Target = "x86_64-pc-windows-msvc"

if ($Version -eq "latest") {
    $Release = Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/releases/latest"
    $Tag = $Release.tag_name
} else {
    $Trimmed = $Version.TrimStart("v")
    $Tag = "v$Trimmed"
}

$Archive = "v4agent-$Tag-$Target.zip"
$BaseUrl = "https://github.com/$Repo/releases/download/$Tag"
$TmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("v4agent_install_" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $TmpDir | Out-Null

try {
    $ZipPath = Join-Path $TmpDir $Archive
    $SumsPath = Join-Path $TmpDir "SHA256SUMS.txt"
    Invoke-WebRequest -Uri "$BaseUrl/$Archive" -OutFile $ZipPath
    Invoke-WebRequest -Uri "$BaseUrl/SHA256SUMS.txt" -OutFile $SumsPath

    $Line = Get-Content $SumsPath | Where-Object { $_ -match " $Archive$" } | Select-Object -First 1
    if (-not $Line) {
        throw "Missing checksum for $Archive in SHA256SUMS.txt"
    }
    $Expected = ($Line -split "\s+")[0].ToLower()
    $Actual = (Get-FileHash -Path $ZipPath -Algorithm SHA256).Hash.ToLower()
    if ($Expected -ne $Actual) {
        throw "SHA-256 mismatch for $Archive: expected $Expected, got $Actual"
    }

    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    Expand-Archive -Path $ZipPath -DestinationPath $InstallDir -Force
    Write-Host "Installed v4agent and v4stream ($Tag) to $InstallDir"
    Write-Host "Next step: run '$InstallDir\v4agent.exe setup' to configure your AI workbenches."
} finally {
    Remove-Item -Recurse -Force $TmpDir -ErrorAction SilentlyContinue
}
