param(
    [Parameter(Mandatory)][string]$Bundle,
    [string]$InstallerPython = "python",
    [switch]$Libra
)
$ErrorActionPreference = "Stop"
$Bundle = (Resolve-Path -LiteralPath $Bundle).Path
if (!$Libra) { throw "Select -Libra to install local speech." }
$runtime = Join-Path $Bundle "libra-runtime"
$models = Join-Path $Bundle "voice-models/libra"
New-Item -Path "$models/frontend" -ItemType Directory -Force | Out-Null
$revision = "a29b9e64155bffd08966f180502ca412cb358c92"
$hashes = @{
    "config.json" = "D303CCA62A64645EAB90A33701EFEB4A8651BCC1F0CB8A9F1938A8D072A27BAB"
    "frontend/en_acronyms.txt" = "B822DFE17A9D52285954A2962A6405805BA8AA24719931E75466C1D5A49BFDA5"
    "frontend/en_lexicon.tsv" = "38BEF48D028C75D0A2AC140D5411D90CE4EFC58AC9F79A9CCB0506E060F749F3"
    "frontend/zh_rare_tokens.json" = "87EDF2F08CDB9DB1B3632B5004FCB7DD449D364B7C9766967F790985A9CF2CD3"
    "tokenizer.json" = "21CBBA93FC2B3723C68DB44BA5A8FF1A22A3F7BED34A5ADBD5A165E17FFF551C"
    "model.safetensors" = "F57FBE7CF62A429E470A7B90B4AD5CA4405AE909D17DB6F641C5B9CEC1ED9EC2"
    "codec.safetensors" = "6E943A7E31D72F3D51E012562756AF941A7A01B60EB42C9A32F4FC166D62C00C"
}
foreach ($asset in $hashes.Keys) {
    $path = Join-Path $models $asset
    if ((Test-Path -LiteralPath $path) -and (Get-FileHash -LiteralPath $path).Hash -eq $hashes[$asset]) { continue }
    curl.exe -fsSL --retry 2 "https://huggingface.co/Ekam/Libra-TTS/resolve/$revision/$asset" -o "$path.download"
    if ($LASTEXITCODE -or (Get-FileHash -LiteralPath "$path.download").Hash -ne $hashes[$asset]) { throw "Invalid Libra asset $asset" }
    Move-Item -LiteralPath "$path.download" -Destination $path -Force
}
& $InstallerPython -m venv $runtime
if ($LASTEXITCODE) { throw "Libra venv failed" }
& "$runtime/Scripts/python.exe" -m pip install torch==2.6.0 --index-url https://download.pytorch.org/whl/cu118
if ($LASTEXITCODE) { throw "CUDA torch installation failed" }
& "$runtime/Scripts/python.exe" -m pip install sounddevice safetensors "https://github.com/ekambrar100/Libra-TTS/archive/b5db690a9158d5e83e5f61b359682842f382c0d5.zip"
if ($LASTEXITCODE) { throw "Libra installation failed" }
