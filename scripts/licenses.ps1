# Collects the licences of every crate in the program into one text file: licenses.ps1 <file>.
# Crates that share a text are listed together above it.
param([Parameter(Mandatory)] [string] $File)
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path $PSScriptRoot)
$meta = cargo metadata --format-version 1 --filter-platform x86_64-pc-windows-msvc | Out-String
if ($LASTEXITCODE) { throw 'cargo could not list the crates' }
Add-Type -AssemblyName System.Web.Extensions
$json = New-Object System.Web.Script.Serialization.JavaScriptSerializer
$json.MaxJsonLength = [int]::MaxValue
$json.RecursionLimit = 1000
$meta = $json.DeserializeObject($meta)

# What the program itself needs; build tools and test helpers do not end up in it.
$nodes = @{}
foreach ($n in $meta['resolve']['nodes']) { $nodes[$n['id']] = $n }
$wanted = @{}
$todo = New-Object System.Collections.Stack
$todo.Push($meta['resolve']['root'])
while ($todo.Count) {
    $id = $todo.Pop()
    if ($wanted.ContainsKey($id)) { continue }
    $wanted[$id] = $true
    foreach ($d in $nodes[$id]['deps']) {
        if ($d['dep_kinds'] | Where-Object { $null -eq $_['kind'] }) { $todo.Push($d['pkg']) }
    }
}

$texts = @{}
$silent = @()
foreach ($p in $meta['packages'] | Where-Object { $wanted[$_['id']] -and $_['id'] -ne $meta['resolve']['root'] }) {
    $name = '{0} {1} ({2})' -f $p['name'], $p['version'], $p['license']
    $found = Get-ChildItem -File (Split-Path $p['manifest_path']) |
        Where-Object { $_.Name -match '^(licen[cs]e|copying|notice|unlicense|copyright)' }
    if (-not $found) { $silent += $name; continue }
    foreach ($f in $found) {
        $text = ([IO.File]::ReadAllText($f.FullName) -replace "`r`n", "`n").Trim()
        if (-not $texts.ContainsKey($text)) { $texts[$text] = New-Object System.Collections.Generic.SortedSet[string] }
        [void]$texts[$text].Add($name)
    }
}

$out = New-Object System.Text.StringBuilder
$rule = '=' * 100
[void]$out.AppendLine('Tern is built from the crates below. Their sources are on https://crates.io; gpui_renderer_d3d11 is changed, and its source is in the folder vendor of the source of Tern.')
foreach ($e in $texts.GetEnumerator() | Sort-Object { $_.Value.Min }) {
    [void]$out.AppendLine().AppendLine($rule).AppendLine($e.Value -join "`n").AppendLine($rule).AppendLine().AppendLine($e.Key)
}
if ($silent) {
    [void]$out.AppendLine().AppendLine($rule).AppendLine('These name their licence without carrying its text:').AppendLine(($silent | Sort-Object) -join "`n")
}
[IO.File]::WriteAllText([IO.Path]::GetFullPath((Join-Path $PWD $File)), ($out.ToString() -replace "`r?`n", "`r`n"))
'{0} crates, {1} texts, {2} without a text' -f ($wanted.Count - 1), $texts.Count, $silent.Count
