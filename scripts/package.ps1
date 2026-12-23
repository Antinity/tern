# Builds the release and puts it, with its notices, in dist\Tern-<version>-x64.zip.
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path $PSScriptRoot)
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }
cargo build --release
if ($LASTEXITCODE) { throw 'the build failed' }
$version = (Select-String '^version = "(.+)"' Cargo.toml | Select-Object -First 1).Matches[0].Groups[1].Value
$folder = "dist\Tern-$version-x64"
Remove-Item -Recurse -Force $folder -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $folder | Out-Null
Copy-Item "$target\release\tern.exe", README.md, LICENSE, THIRD_PARTY.md $folder
Copy-Item -Recurse assets\licenses "$folder\licenses"
& "$PSScriptRoot\licenses.ps1" "$folder\licenses\crates.txt"
Compress-Archive -Force "$folder\*" "$folder.zip"
$file = Get-Item "$folder.zip"
"{0}  {1:N1} MB  SHA256 {2}" -f $file.Name, ($file.Length / 1MB), (Get-FileHash $file).Hash
