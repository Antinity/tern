# Builds the release and makes what is downloaded, in dist\:
#   Tern-Setup-<version>.exe          installs Tern
#   Tern-<version>-portable-x64.zip   runs from its folder and keeps everything in it
#   SHA256SUMS.txt                    the checksums of both
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path $PSScriptRoot)
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }
$version = (Select-String '^version = "(.+)"' Cargo.toml | Select-Object -First 1).Matches[0].Groups[1].Value

# The linker cannot write to a program that is running, but Windows lets it be renamed. The two names are
# those of one file.
function Move-RunningTern {
    foreach ($folder in @("$target\release", "$target\release\deps") + @(Get-Item "$target\release\build\tern\*\out")) {
        Remove-Item "$folder\tern.exe.old-*" -ErrorAction SilentlyContinue
        if (-not (Test-Path "$folder\tern.exe")) { continue }
        try { [IO.File]::Open((Resolve-Path "$folder\tern.exe"), 'Open', 'ReadWrite', 'None').Close() }
        catch { Rename-Item "$folder\tern.exe" "tern.exe.old-$(Get-Random)" }
    }
}
Move-RunningTern
cargo build --release
# It takes minutes, in which somebody may have started the last one.
if ($LASTEXITCODE) { Move-RunningTern; cargo build --release }
if ($LASTEXITCODE) { throw 'the build failed' }
# Without the runtime library of Visual C++, which a new computer does not have.
cargo rustc -p tern-setup --bin tern-setup --profile setup -- -C target-feature=+crt-static
if ($LASTEXITCODE) { throw 'the build of the setup failed' }
cargo build -p tern-setup --bin pack --release
if ($LASTEXITCODE) { throw 'the build of the packing tool failed' }

$folder = "dist\Tern-$version"
$setup = "dist\Tern-Setup-$version.exe"
$portable = "dist\Tern-$version-portable-x64.zip"
Remove-Item -Recurse -Force $folder, $setup, $portable, dist\SHA256SUMS.txt -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $folder | Out-Null
Copy-Item "$target\release\tern.exe", README.md, LICENSE, THIRD_PARTY.md $folder
Copy-Item -Recurse assets\licenses "$folder\licenses"
& "$PSScriptRoot\licenses.ps1" "$folder\licenses\crates.txt"

& "$target\release\pack.exe" "$target\setup\tern-setup.exe" $folder $setup
if ($LASTEXITCODE) { throw 'packing the setup failed' }

# With this file beside it Tern is portable, see README.md.
New-Item -ItemType File "$folder\portable" | Out-Null
Add-Type -AssemblyName System.IO.Compression.FileSystem
[IO.Compression.ZipFile]::CreateFromDirectory((Resolve-Path $folder), (Join-Path $PWD $portable), 'Optimal', $false)
Remove-Item -Recurse -Force $folder

$sums = foreach ($file in $setup, $portable) {
    $hash = (Get-FileHash $file).Hash.ToLower()
    $name = Split-Path -Leaf $file
    '{0}  {1:N1} MB  {2}' -f $hash, ((Get-Item $file).Length / 1MB), $name | Out-Host
    "$hash  $name`n"
}
[IO.File]::WriteAllText((Join-Path $PWD 'dist\SHA256SUMS.txt'), -join $sums)
