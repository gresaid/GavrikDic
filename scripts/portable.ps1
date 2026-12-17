param(
    [string]$FFmpegBin = (Split-Path (Get-Command ffprobe.exe -ErrorAction Stop).Source),
    [switch]$SkipBuild
)
$ErrorActionPreference = 'Stop'
Push-Location (Split-Path $PSScriptRoot)
try {
    if (!$SkipBuild) {
        cargo build --locked --release
        if ($LASTEXITCODE) { throw 'Ошибка сборки' }
    }
    $out = 'dist/GavrikDic'
    New-Item -ItemType Directory -Force "$out/Bin" | Out-Null
    Copy-Item target/release/gavrikdic.exe "$out/GavrikDic.exe"
    foreach ($name in 'ffmpeg.exe','ffprobe.exe') {
        Copy-Item -LiteralPath (Join-Path $FFmpegBin $name) "$out/Bin/"
    }
    Get-ChildItem -LiteralPath $FFmpegBin -Filter '*.dll' | Where-Object Name -Match '^(av(codec|device|filter|format|util)|sw(scale|resample)|postproc)-\d+\.dll$' | Copy-Item -Destination "$out/Bin/"
    foreach ($name in 'LICENSE','README.txt') {
        $doc = Join-Path (Split-Path $FFmpegBin) $name
        if (Test-Path -LiteralPath $doc) { Copy-Item -LiteralPath $doc "$out/Bin/" }
    }
    & "$out/Bin/ffmpeg.exe" -version | Select-Object -First 1
    if ($LASTEXITCODE) { throw 'Не удалось запустить FFmpeg' }
    & "$out/Bin/ffprobe.exe" -version | Select-Object -First 1
    if ($LASTEXITCODE) { throw 'Не удалось запустить FFprobe' }
    # Never include personal Data in a distributable archive.
    Compress-Archive -Path "$out/GavrikDic.exe","$out/Bin" -DestinationPath dist/GavrikDic-Windows-x64.zip -Force
} finally {
    Pop-Location
}
