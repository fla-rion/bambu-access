# Holt libclang, das nur zum Bauen gebraucht wird, nach tools\libclang.
# Fetches libclang, which is needed for building only, into tools\libclang.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$url = 'https://files.pythonhosted.org/packages/0b/2d/3f480b1e1d31eb3d6de5e3ef641954e5c67430d5ac93b7fa7e07589576c7/libclang-18.1.1-py2.py3-none-win_amd64.whl'
$sha = '4dd2d3b82fab35e2bf9ca717d7b63ac990a3519c7e312f19fa8e86dcc712f7fb'
$target = Join-Path (Split-Path $PSScriptRoot) 'tools\libclang'

if (Test-Path "$target\libclang.dll") { 'libclang ist schon vorhanden / is already there.'; return }
$file = [IO.Path]::GetTempFileName()
try {
    Invoke-WebRequest -UseBasicParsing $url -OutFile $file
    if ((Get-FileHash $file -Algorithm SHA256).Hash -ne $sha) { throw 'Falsche Prüfsumme / wrong checksum: libclang' }
    New-Item -ItemType Directory -Force $target | Out-Null
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [IO.Compression.ZipFile]::OpenRead($file)
    try {
        foreach ($name in 'libclang.dll', 'LICENSE.TXT') {
            $entry = $zip.Entries | Where-Object { $_.Name -eq $name } | Select-Object -First 1
            if (-not $entry) { throw "Fehlt im Paket / missing in the package: $name" }
            [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, "$target\$name", $true)
        }
    } finally { $zip.Dispose() }
    "Fertig / done: $target"
} finally { Remove-Item $file -ErrorAction SilentlyContinue }