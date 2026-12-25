# Stage a verified local recognition model beside an existing portable Windows install.
param(
    [Parameter(Mandatory)][string]$Portable,
    [Parameter(Mandatory)][string]$Trial,
    [ValidateSet("shunya","turbo")][string]$Model = "turbo"
)
$ErrorActionPreference = "Stop"
$destination = Join-Path (Resolve-Path -LiteralPath $Portable) 'stt-trial'
$source = (Resolve-Path -LiteralPath $Trial).Path
$existing = Test-Path -LiteralPath "$destination/runtime"
if (Test-Path -LiteralPath "$destination/$Model-ct") { throw "Trial already exists at $destination" }
if (!(Test-Path -LiteralPath (Join-Path $Portable 'voice-runtime'))) { throw 'Install the Windows speech runtime first.' }
# shunyalabs/zero-stt-hinglish @ 81e08c1c54cf53af2d0d0c39d42fa89c0df4b250
# CTranslate2 4.9.4 int8_float16 export. Reject incomplete or mismatched conversions.
$hashes = @{
    'config.json' = '067B96E0FC748F1F0A46D91DCFE9D13FC4E695EDC5D812FC8B162B0554568D71'
    'model.bin' = 'C348CC38C22ABD6D95EBFF8AF2244484B5F4DFDEDFEF6F3708D8DA37429458F5'
    'tokenizer.json' = '7B469FF15EB7816315AA45EEC391F5943D639B9D73D110F5C003DF5192FD54E3'
    'vocabulary.json' = 'AA4E6188766A36F6A7F3E44DB3F74823C6FEE0BF33A9559247E18FEDB3BC8D55'
    'preprocessor_config.json' = '994838F1FA6462C8B9B3C90EDADA831F11F3DD8B4664634E18F4694D005C9DBF'
    'generation_config.json' = '92B3E5ED3EEFF43E228548EA3BCDA302AD7E720757BF47AC644829C628605610'
}
# mobiuslabsgmbh/faster-whisper-large-v3-turbo @ 0a363e9161cbc7ed1431c9597a8ceaf0c4f78fcf
if ($Model -eq "turbo") {
    $hashes = @{
        'config.json' = 'B0253EA6C0D3BEA6B1E19E91A02ACFD3B53F4467362EFCB5A3E6B16C9B3A9B7E'
        'preprocessor_config.json' = '7CCC62C6F2765AF1F3B46C00C9B5894426835A05021C8B9C01EECB6DFB542711'
        'tokenizer.json' = '297B13372AC43916285644FB9687ADD3CC62EE2A1ADB60DA3DC25CC94C1871FD'
        'vocabulary.json' = 'C69260F2AB26D659B7C398F9A2B2B48ED0DF16C3B47D7326782FD9CBA71690C1'
        'model.bin' = 'E76620F83D5F5B69EFD3D87E3DC180C1BD21DF9FBEBACFD4335E5E1EFCC018DA'
    }
}
foreach ($name in $hashes.Keys) {
    $file = Join-Path $source "$Model-ct/$name"
    if ((Get-FileHash -LiteralPath $file).Hash -ne $hashes[$name]) { throw "Wrong export file $name" }
}
$runtime = Join-Path $source 'runtime'
foreach ($package in 'faster_whisper','tokenizers','ctranslate2','av') {
    if (!(Test-Path -LiteralPath (Join-Path $runtime $package))) { throw "Missing dependency $package" }
}
$folder = New-Item -ItemType Directory -Path "$destination/$Model-ct" -Force
foreach ($name in $hashes.Keys) {
    Copy-Item -LiteralPath (Join-Path $source "$Model-ct/$name") -Destination $folder.FullName
}
if (!$existing) { Copy-Item -LiteralPath $runtime -Destination $destination -Recurse }
Write-Output "Installed $Model. Select it from the voice bar."
