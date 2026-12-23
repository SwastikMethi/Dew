param(
    [Parameter(Mandatory)][string]$Bundle,
    [string]$InstallerPython = "python"
)
$ErrorActionPreference = "Stop"
$Bundle = (Resolve-Path -LiteralPath $Bundle).Path
$runtime = Join-Path $Bundle "tts-runtime"
$models = Join-Path $Bundle "voice-models/kokoro"
New-Item -Path $models -ItemType Directory -Force | Out-Null
$release = "https://github.com/thewh1teagle/kokoro-onnx/releases/download/model-files-v1.0"
$hashes = @{
    "kokoro-v1.0.int8.onnx" = "6E742170D309016E5891A994E1CE1559C702A2CCD0075E67EF7157974F6406CB"
    "voices-v1.0.bin" = "BCA610B8308E8D99F32E6FE4197E7EC01679264EFED0CAC9140FE9C29F1FBF7D"
}
foreach ($asset in $hashes.Keys) {
    $target = Join-Path $models $asset
    if ((Test-Path -LiteralPath $target) -and (Get-FileHash -LiteralPath $target).Hash -eq $hashes[$asset]) { continue }
    $partial = "$target.download"
    Invoke-WebRequest -Uri "$release/$asset" -OutFile $partial
    if ((Get-FileHash -LiteralPath $partial).Hash -ne $hashes[$asset]) {
        throw "Kokoro checksum mismatch for $asset"
    }
    Move-Item -LiteralPath $partial -Destination $target -Force
}
& $InstallerPython -m pip install --target $runtime --python-version 3.13 --only-binary=:all: kokoro-onnx==0.6.1
if ($LASTEXITCODE -ne 0) { throw "Kokoro runtime installation failed" }
