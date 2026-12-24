# Collects everything a package contains in one folder. Run `cargo build --release` first.
param([Parameter(Mandatory)][string]$Dir)
$ErrorActionPreference = "Stop"
$root = Join-Path $PSScriptRoot ".."
& (Join-Path $PSScriptRoot "onnxruntime.ps1")

# onnxruntime.dll needs the Visual C++ runtime, which a clean Windows does not have.
$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$vs = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
$crt = Get-ChildItem "$vs\VC\Redist\MSVC\*\x64\Microsoft.VC*.CRT" -Directory |
    Sort-Object { [version]$_.Parent.Parent.Name } | Select-Object -Last 1
if (-not $crt) { throw "Visual C++ runtime not found" }

# The program looks for onnxruntime.dll and models\v6 next to itself.
New-Item -ItemType Directory -Force "$Dir\models\v6" | Out-Null
Copy-Item "$root\target\release\Zshot.exe", "$root\LICENSE" $Dir
Copy-Item "$root\dist\onnxruntime.dll", "$root\dist\onnxruntime-LICENSE.txt", "$root\dist\onnxruntime-ThirdPartyNotices.txt" $Dir
foreach ($dll in "msvcp140.dll", "msvcp140_1.dll", "vcruntime140.dll", "vcruntime140_1.dll") {
    Copy-Item (Join-Path $crt.FullName $dll) $Dir
}
# The small model is most of the size; the program downloads it on request.
Copy-Item "$root\models\v6\*tiny*" "$Dir\models\v6"
