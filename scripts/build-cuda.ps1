# Build the GPU plugin against the same GGML revision as the Rust executable.
# RTX 4060 defaults to 89. Use -Arch '75;89' to also target GTX 1660.
param(
    [string]$Cuda = $env:CUDA_PATH,
    [ValidatePattern('^\d+(;\d+)*$')][string]$Arch = '89',
    [ValidateRange(1, 64)][int]$Jobs = 6
)
$ErrorActionPreference = 'Stop'
$vs = & "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe" -latest -products '*' -property installationPath
if (!$vs) { throw 'Install Visual Studio Build Tools with the C++ and CMake components.' }
if (!(Test-Path -LiteralPath "$Cuda/bin/nvcc.exe")) { throw 'Specify the CUDA Toolkit installation via -Cuda.' }

Import-Module "$vs\Common7\Tools\Microsoft.VisualStudio.DevShell.dll"
Enter-VsDevShell -VsInstallPath $vs -SkipAutomaticLocation -DevCmdArguments '-arch=x64 -host_arch=x64'
$env:Path = "$Cuda\bin;$env:Path"

$registry = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { "$HOME/.cargo" }
$src = Get-Item "$registry/registry/src/*/transcribe-cpp-sys-0.6.0" | Select-Object -First 1
if (!$src) { throw 'Fetch the Rust dependencies before building the CUDA module.' }
$out = Join-Path $PSScriptRoot '../target/cuda-build/native'
$options = @(
    '-DTRANSCRIBE_BUILD_TESTS=OFF'
    '-DTRANSCRIBE_BUILD_EXAMPLES=OFF'
    '-DCMAKE_BUILD_TYPE=Release'
    '-DTRANSCRIBE_BUILD_SHARED=ON'
    '-DTRANSCRIBE_GGML_BACKEND_DL=ON'
    '-DTRANSCRIBE_CUDA=ON'
    "-DCMAKE_CUDA_ARCHITECTURES=$Arch"
    "-DCMAKE_CUDA_COMPILER=$Cuda/bin/nvcc.exe"
)
cmake -S $src.FullName -B $out -G Ninja @options
if ($LASTEXITCODE) { throw 'Configuration failed' }
cmake --build $out --target ggml-cuda --parallel $Jobs
if ($LASTEXITCODE) { throw 'Build failed' }
Get-Item -LiteralPath "$out/bin/ggml-cuda.dll"
