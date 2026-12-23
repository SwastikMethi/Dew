param(
    [string]$InstallerPython = "python"
)
$ErrorActionPreference = "Stop"
$project = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
$runtime = Join-Path $project "Freefall-Terra\voice-runtime"
& $InstallerPython -m pip install --target $runtime --python-version 3.13 --only-binary=:all: `
    onnx-asr==0.13.0 onnxruntime-gpu==1.23.2 numpy==2.5.5 sounddevice==0.5.6 `
    nvidia-cudnn-cu12==9.29.0.40 nvidia-cublas-cu12==12.9.2.10 `
    nvidia-cuda-runtime-cu12==12.9.79 nvidia-cufft-cu12==11.4.1.4 nvidia-curand-cu12==10.3.10.19
if ($LASTEXITCODE -ne 0) { throw "Speech runtime installation failed" }
& $InstallerPython (Join-Path $PSScriptRoot "setup_windows_parakeet.py")
if ($LASTEXITCODE -ne 0) { throw "Parakeet model installation failed" }
$package = Join-Path $project "Freefall-Terra\brain\python\Lib\site-packages\freefall\audio"
Copy-Item (Join-Path $PSScriptRoot "..\src\freefall\audio\windows_parakeet.py") $package
Copy-Item (Join-Path $PSScriptRoot "..\src\freefall\audio\windows_mic.py") $package
