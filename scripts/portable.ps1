param(
    [string]$FFmpegBin = (Split-Path (Get-Command ffprobe.exe -ErrorAction Stop).Source),
    [switch]$SkipBuild,
    [string]$CudaPlugin,
    [string]$Architectures = "89",
    [string]$CudaBin = "$env:CUDA_PATH/bin/x64"
)
$ErrorActionPreference = 'Stop'
Push-Location (Split-Path $PSScriptRoot)
try {
    if (!$SkipBuild) {
        cargo build --locked --release --features dynamic-backends
        if ($LASTEXITCODE) { throw 'Ошибка сборки' }
    }
    $out = "target/package-$([guid]::NewGuid())"
    $installed = 'dist/GavrikDic'
    New-Item -ItemType Directory -Force "$installed/Bin","$out/Bin/Backends" | Out-Null
    foreach ($name in 'ggml.dll','ggml-base.dll','transcribe.dll') {
        Copy-Item -LiteralPath "target/release/$name" "$out/"
    }
    Copy-Item target/release/ggml-cpu-*.dll "$out/Bin/Backends/"
    if (!(Test-Path "$out/Bin/Backends/ggml-cpu-x64.dll")) { throw 'Missing CPU module' }
    if ($CudaPlugin) {
        $package = 'dist/GavrikDic-CUDA'
        New-Item -ItemType Directory -Force $package | Out-Null
        Copy-Item -LiteralPath $CudaPlugin "$package/ggml-cuda.dll"
        $hashes = @{architectures=$Architectures}
        foreach ($name in 'cublas64_13.dll','cublasLt64_13.dll','cudart64_13.dll') {
            Copy-Item -LiteralPath (Join-Path $CudaBin $name) "$package/"
        }
        foreach ($name in 'ggml-cuda.dll','cublas64_13.dll','cublasLt64_13.dll','cudart64_13.dll') {
            $hashes[$name] = (Get-FileHash -LiteralPath "$package/$name").Hash
        }
        $hashes["bytes"] = [string]((Get-ChildItem -LiteralPath $package -File -Filter *.dll | Measure-Object -Property Length -Sum).Sum)
        $hashes | ConvertTo-Json | Set-Content -Encoding ascii "$out/Bin/cuda.json"
    }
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
    if (Test-Path -LiteralPath "$out/Data") { throw 'Staging directory must never contain user data' }
    Copy-Item "$out/*" -Destination $installed -Recurse -Force
    Compress-Archive -Path "$out/GavrikDic.exe","$out/Bin","$out/*.dll" -DestinationPath dist/GavrikDic-Windows-x64.zip -Force
    $archive = [System.IO.Compression.ZipFile]::OpenRead((Resolve-Path 'dist/GavrikDic-Windows-x64.zip'))
    try {
        if ($archive.Entries.FullName -match '(^Data[/\\]|\.gguf|\.db$|\.log$|cuda\.dll$|cublas)') {
            throw 'Unexpected data in the portable archive'
        }
    } finally {
        $archive.Dispose()
    }
} finally {
    Pop-Location
}
