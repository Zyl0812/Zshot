# Puts the pinned official ONNX Runtime (CPU, x64) into dist\, for the OCR test and the packages.
$ErrorActionPreference = "Stop"
$version = "1.18.1"
$sha256 = "53fb7226fe3cf16001afd1eae79e35f891a20e80bd686185d62ea878e6f9b1a6"
$name = "onnxruntime-win-x64-$version"
$dist = Join-Path $PSScriptRoot "..\dist"
$dll = Join-Path $dist "onnxruntime.dll"
$notices = Join-Path $dist "onnxruntime-ThirdPartyNotices.txt"
if ((Test-Path $dll) -and (Test-Path $notices) -and (Get-Item $dll).VersionInfo.FileVersion -like "$version*") { return }

New-Item -ItemType Directory -Force $dist | Out-Null
$zip = Join-Path ([IO.Path]::GetTempPath()) "$name.zip"
$ProgressPreference = "SilentlyContinue"
Invoke-WebRequest "https://github.com/microsoft/onnxruntime/releases/download/v$version/$name.zip" -OutFile $zip -UseBasicParsing
if ((Get-FileHash $zip -Algorithm SHA256).Hash -ne $sha256) { throw "$name.zip has an unexpected checksum" }

Add-Type -AssemblyName System.IO.Compression.FileSystem
$archive = [IO.Compression.ZipFile]::OpenRead($zip)
try {
    $files = @{
        "lib/onnxruntime.dll" = "onnxruntime.dll"
        "LICENSE" = "onnxruntime-LICENSE.txt"
        "ThirdPartyNotices.txt" = "onnxruntime-ThirdPartyNotices.txt"
    }
    foreach ($file in $files.GetEnumerator()) {
        $target = [IO.Path]::GetFullPath((Join-Path $dist $file.Value))
        [IO.Compression.ZipFileExtensions]::ExtractToFile($archive.GetEntry("$name/$($file.Key)"), $target, $true)
    }
} finally {
    $archive.Dispose()
}
