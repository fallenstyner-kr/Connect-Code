# Connect Code — VS2022 확장 빌드 (Plan 138 §2)
#
# `dotnet build` 로는 .vsix 가 나오지 않는다. VSSDK 빌드 태스크가 .NET Framework 어셈블리라
# .NET SDK 의 MSBuild 에서 돌지 않기 때문이다. 그래서 Visual Studio 의 MSBuild 를 쓴다.
#
# VSSDK 워크로드는 필요 없다 — 타깃은 Microsoft.VSSDK.BuildTools NuGet 패키지가 준다.

param(
    [ValidateSet("Debug", "Release")]
    [string]$Configuration = "Release"
)

$ErrorActionPreference = "Stop"
$projectDir = Join-Path $PSScriptRoot "ConnectCode.Vs2022"
$project = Join-Path $projectDir "ConnectCode.Vs2022.csproj"

if (-not (Test-Path $project)) { throw "프로젝트를 찾지 못했습니다: $project" }

# vswhere 로 MSBuild 를 찾는다. 경로를 박아 두면 다른 에디션(Community/Enterprise)에서 깨진다.
$vswhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"
$msbuild = $null
if (Test-Path $vswhere) {
    $found = & $vswhere -latest -products * -requires Microsoft.Component.MSBuild -find "MSBuild\**\Bin\MSBuild.exe" 2>$null
    if ($found) { $msbuild = @($found)[0] }
}
if (-not $msbuild -or -not (Test-Path $msbuild)) {
    throw "Visual Studio 의 MSBuild 를 찾지 못했습니다. Visual Studio 2022 가 설치되어 있어야 합니다."
}

Write-Host "MSBuild: $msbuild"
Write-Host "Configuration: $Configuration"

# Plan 164: VSIX 에 담을 Node 런타임을 먼저 준비한다. 이미 있으면 체크섬만 확인하고 넘어간다.
# 여기서 하는 이유는 배포용 산출물이 **언제나** 런타임을 담게 하기 위해서다 — csproj 는
# 없으면 경고만 하고 진행하므로(F6 로 컴파일만 하는 개발자를 막지 않으려고), 강제는 이 자리다.
$repoRoot = Split-Path -Parent $PSScriptRoot
# 원본 저장소는 scripts\ 가 vs2022\ 의 형제이고, 이 Rust 워크스페이스는 vscode\scripts\ 에 있다.
$scriptsDir = Join-Path $repoRoot "scripts"
if (-not (Test-Path $scriptsDir)) { $scriptsDir = Join-Path $repoRoot "vscode\scripts" }
$prepare = Join-Path $scriptsDir "prepare-vs2022-node.mjs"
if (Test-Path $prepare) {
    Write-Host "Node 런타임 준비 중"
    & node $prepare
    if ($LASTEXITCODE -ne 0) { throw "Node 런타임 준비 실패 ($LASTEXITCODE)" }
} else {
    Write-Warning "준비 스크립트를 찾지 못했습니다: $prepare — 런타임 없이 진행합니다."
}

# Plan 165: 엔진이 require 하는 npm 패키지도 함께 담는다(undici 가 없으면 SafeFetch 의
# DNS pinning 이 꺼진다). 목록은 스크립트가 폐포에서 만든다.
$prepareModules = Join-Path $scriptsDir "prepare-vs2022-engine-modules.mjs"
if (Test-Path $prepareModules) {
    Write-Host "엔진 npm 의존성 준비 중"
    & node $prepareModules
    if ($LASTEXITCODE -ne 0) { throw "엔진 의존성 준비 실패 ($LASTEXITCODE)" }
}

# 채팅 엔진은 Rust 다(사용자 결정 2026-11-23) — VSIX 의 bin\ 에 담을 래퍼와 엔진을 먼저 릴리스로 만든다.
# 엔진은 스킬 번들(resources\skills)을 내장하므로 스킬을 바꿨다면 반드시 이 단계를 다시 거쳐야 한다.
$rustRoot = Split-Path -Parent $repoRoot
if (Test-Path (Join-Path $rustRoot "Cargo.toml")) {
    Write-Host "Rust 엔진 빌드 중 (cargo build --release)"
    Push-Location $rustRoot
    try {
        # 루트 `build.ps1` 과 같은 범위로 빌드한다 — 일부 패키지만 지정하면 의존성 기능 조합이 달라져
        # `dist\` 의 엔진과 다른 바이너리가 만들어진다.
        & cargo build --release --workspace
        if ($LASTEXITCODE -ne 0) { throw "Rust 엔진 빌드 실패 ($LASTEXITCODE)" }
    } finally { Pop-Location }
} else {
    Write-Warning "Cargo.toml 을 찾지 못했습니다: $rustRoot — Rust 엔진 없이 진행합니다(Node 폴백)."
}

& $msbuild $project -t:Restore -v:minimal -nologo
if ($LASTEXITCODE -ne 0) { throw "restore 실패 ($LASTEXITCODE)" }

& $msbuild $project -t:Build -p:Configuration=$Configuration -p:ConnectRequireRustEngine=true -v:minimal -nologo
if ($LASTEXITCODE -ne 0) { throw "build 실패 ($LASTEXITCODE)" }

$vsixVer = ""
$manifestPath = Join-Path $projectDir "source.extension.vsixmanifest"
if (Test-Path $manifestPath) {
    $manifestRaw = Get-Content -Path $manifestPath -Raw -Encoding UTF8
    if ($manifestRaw -match '<Identity\b[^>]*\bVersion="([^"]+)"') { $vsixVer = $Matches[1] }
}
$vsix = $null
if ($vsixVer) {
    $expectedVsix = Join-Path $projectDir "bin\$Configuration\ConnectCode.Vs2022-$vsixVer.vsix"
    if (Test-Path $expectedVsix) { $vsix = Get-Item $expectedVsix }
}
if (-not $vsix) {
    $vsix = Get-ChildItem -Path (Join-Path $projectDir "bin\$Configuration") -Filter *.vsix -ErrorAction SilentlyContinue | Sort-Object LastWriteTime -Descending | Select-Object -First 1
}
if (-not $vsix) { throw "빌드는 끝났으나 .vsix 가 생성되지 않았습니다." }

Write-Host ""
Write-Host "완료: $($vsix.FullName)"
Write-Host "크기: $([math]::Round($vsix.Length / 1KB, 1)) KB"
Write-Host ""
Write-Host "설치: 파일을 두 번 누르거나 VSIXInstaller.exe 에 넘기세요."
Write-Host "사용: Visual Studio 2022 에서 보기 > 다른 창 > Connect Code"
