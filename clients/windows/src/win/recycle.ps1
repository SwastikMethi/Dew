# Two passes. Return only a fingerprint, never a path or shell command.
$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition 'using System; using System.Runtime.InteropServices; public class Focus { [DllImport("kernel32.dll", CharSet=CharSet.Unicode)] public static extern bool GetVolumeNameForVolumeMountPoint(string drive, System.Text.StringBuilder volume, int length); [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow(); }'
$handle = [long]$env:TERRA_HWND
$shell = New-Object -ComObject Shell.Application
$views = @($shell.Windows() | Where-Object { $_.HWND -eq $handle -and $_.FullName -eq "$env:windir\explorer.exe" })
if ($views.Count -ne 1) { exit 1 }
$view = $views[0].Document
$folder = $view.Folder.Self.Path
if ($folder -notmatch '^[A-Za-z]:\\' -or $folder.Length -le 3) { exit 1 }
$spec = [string]$env:TERRA_SCOPE
$named = $spec -match '^(?:(file|folder)-)?name '
$kind = if ($named) { $Matches[1] }
function Targets {
    if ($named) {
        foreach ($name in $spec.Substring($spec.IndexOf(' ')+1).Split('|')) {
            if (!$name -or [IO.Path]::GetFileName($name) -ne $name) { exit 1 }
            $item = Get-Item -LiteralPath ([IO.Path]::Combine($folder,$name)) -Force
            if ($item.Name -ne $name -or ($kind -eq 'folder' -and !$item.PSIsContainer) -or ($kind -eq 'file' -and $item.PSIsContainer)) { exit 1 }
            $item
        }
        return
    }
    $items = $view.SelectedItems()
    if (!$items.Count -or ($spec -notin @('selected','files','folders') -and $items.Count -ne 1)) { exit 1 }
    foreach ($item in $items) {
        if (!$item.IsFileSystem) { exit 1 }
        $f = Get-Item -LiteralPath $item.Path -Force
        if (($spec -in @('','files') -and $f.PSIsContainer) -or ($spec -in @('folder','folders') -and !$f.PSIsContainer)) { exit 1 }
        $f
    }
}
function CheckedSize($item) {
    if ($item.Attributes -band [IO.FileAttributes]'ReparsePoint,System,Offline') { exit 1 }
    if (!$item.PSIsContainer) { return $item.Length }
    $bytes = 0L
    foreach ($child in Get-ChildItem -LiteralPath $item.FullName -Force) {
        $bytes += CheckedSize $child
    }
    return $bytes
}
function Fingerprint($f) {
    $bytes = [Text.Encoding]::UTF8.GetBytes("$($f.FullName)|$($f.Length)|$($f.CreationTimeUtc.Ticks)|$($f.LastWriteTimeUtc.Ticks)")
    return [BitConverter]::ToString([Security.Cryptography.SHA256]::Create().ComputeHash($bytes)).Replace('-','')
}
$drive = [IO.Path]::GetPathRoot($folder)
if ([IO.DriveInfo]::new($drive).DriveType -ne 'Fixed') { exit 1 }
for ($node = Get-Item -LiteralPath $folder -Force; $node.Parent; $node = $node.Parent) {
    if ($node.Attributes -band [IO.FileAttributes]'ReparsePoint,System,Offline') { exit 1 }
}
$files = @(Targets | Sort-Object FullName)
$size = 0L
$ids = @{}
foreach ($file in $files) {
    if ([IO.Path]::GetDirectoryName($file.FullName) -ne $folder -or $ids.ContainsKey($file.FullName)) { exit 1 }
    $size += CheckedSize $file
    $ids[$file.FullName] = Fingerprint $file
}
if (!$files.Count) { exit 1 }
$token = Fingerprint ([pscustomobject]@{FullName=(($ids.Values | Sort-Object) -join ':')})
$buffer = New-Object Text.StringBuilder 128
if (![Focus]::GetVolumeNameForVolumeMountPoint($drive,$buffer,128)) { exit 1 }
$volume = $buffer.ToString()
if ($volume -notmatch '\{[0-9a-f-]+\}') { exit 1 }
$settings = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\BitBucket"
foreach ($key in @($settings, "$settings\Volume\$($Matches[0])", 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Policies\Explorer','HKLM:\Software\Microsoft\Windows\CurrentVersion\Policies\Explorer')) {
    if (Test-Path -LiteralPath $key) {
        $cfg = Get-ItemProperty -LiteralPath $key
        if ($cfg.NukeOnDelete -or $cfg.NoRecycleFiles -or ($null -ne $cfg.MaxCapacity -and $cfg.MaxCapacity * 1MB -le $size)) { exit 1 }
    }
}
$bin = $shell.Namespace(10)
if (!$bin -or [Focus]::GetForegroundWindow().ToInt64() -ne $handle) { exit 1 }
if ($env:TERRA_FILE) {
    if ($token -ne $env:TERRA_FILE) { exit 1 }
    $moved = 0
    function BinEntries($file) {
        $bin.Items() | Where-Object {
            $_.ExtendedProperty('System.FileName') -eq $file.Name -and
            $_.ExtendedProperty('System.Recycle.DeletedFrom') -eq $folder
        } | ForEach-Object { $_.Path }
    }
    foreach ($file in $files) {
        if ($moved -and !$named) {
            # Explorer may still expose the item moved on the previous pass.
            for ($n = 0; $n -lt 20; $n++) {
                $shown = @($view.SelectedItems() | ForEach-Object { $_.Path })
                if (!$shown.Count) { break }
                if ($shown.Count -eq $ids.Count -and !@($shown | Where-Object { !$ids.ContainsKey($_) }).Count) { break }
                Start-Sleep -Milliseconds 50
            }
        }
        $before = @(BinEntries $file)
        [Console]::WriteLine("READY $moved $($files.Count)")
        if ([Console]::ReadLine() -ne 'GO') { exit 1 }
        $remaining = @($files | Select-Object -Skip $moved)
        # Explorer clears its selection after a Shell move. Use the original
        # remaining identities only after GO rechecks focus and user input.
        $live = if ($named -or ($moved -and !$view.SelectedItems().Count)) {
            foreach ($f in $remaining) { Get-Item -LiteralPath $f.FullName -Force }
        } else { Targets | Sort-Object FullName }
        if (@($live).Count -ne $remaining.Count -or $view.Folder.Self.Path -ne $folder) { exit 1 }
        foreach ($f in $live) {
            if (!$ids.ContainsKey($f.FullName) -or (Fingerprint $f) -ne $ids[$f.FullName]) { exit 1 }
        }
        if ([Focus]::GetForegroundWindow().ToInt64() -ne $handle) { exit 1 }
        # Only the virtual Recycle Bin. Never suppress a Shell warning.
        $bin.MoveHere($file.FullName, 4)
        for ($attempt = 0; $attempt -lt 20; $attempt++) {
            if (!(Test-Path -LiteralPath $file.FullName) -and
                @(BinEntries $file | Where-Object { $_ -notin $before }).Count -eq 1) { break }
            Start-Sleep -Milliseconds 100
        }
        if ($attempt -eq 20) { exit 1 }
        [void]$ids.Remove($file.FullName)
        $moved++
    }
}
[Console]::WriteLine($token)
