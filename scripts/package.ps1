# Builds the release and makes what is downloaded, in dist\:
#   Tern-Setup-<version>.exe          installs Tern
#   Tern-<version>-portable-x64.zip   runs from its folder and keeps everything in it
#   update.json, update.json.sig      tell every Tern out there about this one
#   SHA256SUMS.txt                    the checksums of all of them
#
# update.json and its signature need the private half of setup\update.pub: the file that $env:TERN_SIGNING_KEY
# names, or .tern\release.key in your own folder. `release keygen` makes both halves (setup\src\bin\release.rs).
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path $PSScriptRoot)
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }
$version = (Select-String '^version = "(.+)"' Cargo.toml | Select-Object -First 1).Matches[0].Groups[1].Value

# The linker cannot write to a program that is running, but Windows lets it be renamed. The two names are
# those of one file.
function Move-RunningTern {
    foreach ($folder in @("$target\release", "$target\release\deps") + @(Get-Item "$target\release\build\tern\*\out" -ErrorAction SilentlyContinue)) {
        Remove-Item "$folder\tern.exe.old-*" -ErrorAction SilentlyContinue
        if (-not (Test-Path "$folder\tern.exe")) { continue }
        try { [IO.File]::Open((Resolve-Path "$folder\tern.exe"), 'Open', 'ReadWrite', 'None').Close() }
        catch { Rename-Item "$folder\tern.exe" "tern.exe.old-$(Get-Random)" }
    }
}

# The first five things that the changelog says about a version, with the first sentence of each and without the
# signs of Markdown.
function Get-Notes([string] $Version) {
    $all = [IO.File]::ReadAllText((Join-Path $PWD 'CHANGELOG.md')) -replace "`r", ''
    $part = [regex]::Match($all, ('(?ms)^## \[?{0}\]?[^\n]*\n(.*?)(?=^## |\z)' -f [regex]::Escape($Version))).Groups[1].Value
    foreach ($entry in [regex]::Matches($part, '(?m)^- (.+(?:\n  .+)*)') | Select-Object -First 5) {
        $text = $entry.Groups[1].Value -replace '\s*\n\s*', ' ' -replace '\[([^\]]+)\]\([^)]*\)', '$1' -replace '\*\*|`', ''
        [regex]::Match($text, '^.*?[.!?](?=\s|$)|^.+$').Value
    }
}

$key = if ($env:TERN_SIGNING_KEY) { $env:TERN_SIGNING_KEY } else { "$HOME\.tern\release.key" }
$announced = Test-Path $key -PathType Leaf
$notes = @(Get-Notes $version)
# Now, and not after the build.
if ($announced -and -not $notes) { throw "CHANGELOG.md says nothing about $version, and people are told what is new" }

Move-RunningTern
cargo build --release
# It takes minutes, in which somebody may have started the last one.
if ($LASTEXITCODE) { Move-RunningTern; cargo build --release }
if ($LASTEXITCODE) { throw 'the build failed' }
# Without the runtime library of Visual C++, which a new computer does not have.
cargo rustc -p tern-setup --bin tern-setup --profile setup -- -C target-feature=+crt-static
if ($LASTEXITCODE) { throw 'the build of the setup failed' }
cargo build -p tern-setup --bin pack --bin release --release
if ($LASTEXITCODE) { throw 'the build of the packing tools failed' }

$folder = "dist\Tern-$version"
$setup = "dist\Tern-Setup-$version.exe"
$portable = "dist\Tern-$version-portable-x64.zip"
$news = 'dist\update.json', 'dist\update.json.sig'
Remove-Item -Recurse -Force (@($folder, $setup, $portable, 'dist\SHA256SUMS.txt') + $news) -ErrorAction SilentlyContinue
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

if ($announced) {
    [IO.File]::WriteAllLines((Join-Path $PWD 'dist\notes.txt'), [string[]] $notes)
    & "$target\release\release.exe" announce $key $setup $version dist\notes.txt dist
    if ($LASTEXITCODE) { throw 'announcing the release failed' }
    Remove-Item dist\notes.txt
    $notes | ForEach-Object { "  $_" } | Out-Host
}

$files = @($setup, $portable) + @(if ($announced) { $news })
$sums = foreach ($file in $files) {
    $hash = (Get-FileHash $file).Hash.ToLower()
    $name = Split-Path -Leaf $file
    '{0}  {1:N1} MB  {2}' -f $hash, ((Get-Item $file).Length / 1MB), $name | Out-Host
    "$hash  $name`n"
}
[IO.File]::WriteAllText((Join-Path $PWD 'dist\SHA256SUMS.txt'), -join $sums)

if (-not $announced) {
    Write-Host @"

$('=' * 100)
  NOT ANNOUNCED: there is no key at $key
  Without update.json and its signature no Tern will find this release by itself, and the ones that
  are looking will think that there is nothing new.
$('=' * 100)
"@ -ForegroundColor Yellow
}
