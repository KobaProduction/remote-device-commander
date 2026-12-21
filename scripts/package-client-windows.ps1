# Build an external MSI around an already compiled portable executable.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet("x86_64-pc-windows-msvc", "aarch64-pc-windows-msvc")][string]$Target,
    [Parameter(Mandatory)][string]$Version,
    [Parameter(Mandatory)][string]$Binary,
    [Parameter(Mandatory)][string]$OutputDirectory,
    [string]$WixExe = "wix",
    [switch]$PortableOnly
)
Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
if ($Version -notmatch '^(\d+)\.(\d+)\.(\d+)(\+[0-9A-Za-z.]+)?$') {
    throw "Expected X.Y.Z or X.Y.Z+BUILD."
}
$major = [int]$Matches[1]
$minor = [int]$Matches[2]
$build = [int]$Matches[3]
if ($major -gt 255 -or $minor -gt 255 -or $build -gt 65535) {
    throw "Version exceeds the Windows Installer version field limits."
}
$msiVersion = "$major.$minor.$build"
$source = (Resolve-Path -LiteralPath $Binary).Path
if ($Target -eq "x86_64-pc-windows-msvc") {
    $machine = 0x8664
    $arch = "x64"
    $componentGuid = "E59AC090-2813-456D-85E0-6EC84AFEB660"
} else {
    $machine = 0xAA64
    $arch = "arm64"
    $componentGuid = "F954163D-496D-4236-ABBC-1B1DD1CEA96E"
}

# Validate the actual PE machine and 64-bit executable header before packaging.
$reader = [System.IO.BinaryReader]::new([System.IO.File]::OpenRead($source))
try {
    if ($reader.BaseStream.Length -lt 64 -or $reader.ReadUInt16() -ne 0x5A4D) {
        throw "Not a Windows PE executable."
    }
    $reader.BaseStream.Position = 60
    $offset = $reader.ReadInt32()
    if ($offset -lt 64 -or [long]$offset + 26 -gt $reader.BaseStream.Length) {
        throw "Invalid PE header offset."
    }
    $reader.BaseStream.Position = $offset
    if ($reader.ReadUInt32() -ne 0x4550 -or $reader.ReadUInt16() -ne $machine) {
        throw "PE machine does not match the selected release target."
    }
    $reader.BaseStream.Position = $offset + 22
    $characteristics = $reader.ReadUInt16()
    if (($characteristics -band 2) -eq 0 -or ($characteristics -band 0x2000) -ne 0 -or
        $reader.ReadUInt16() -ne 0x20B) {
        throw "Expected a native 64-bit executable, not a DLL."
    }
} finally {
    $reader.Dispose()
}

if (-not $PortableOnly) {
    $wix = (Get-Command $WixExe -CommandType Application -ErrorAction Stop).Source
}
New-Item -ItemType Directory -Force -Path $OutputDirectory | Out-Null
$output = (Resolve-Path -LiteralPath $OutputDirectory).Path
$stage = Join-Path $output (".rdc-package-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $stage | Out-Null
$name = "remote-device-commander-$Target"
$exe = Join-Path $stage "$name.exe"
$artifacts = @("$name.exe")
try {
    Copy-Item -LiteralPath $source -Destination $exe
    $expected = (Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash
    if (-not $PortableOnly) {
        $recipe = Join-Path $PSScriptRoot "../services/client/packaging/windows/remote-device-commander.wxs"
        $msi = Join-Path $stage "$name.msi"
        & $wix build -arch $arch -d "RdcVersion=$msiVersion" -d "RdcBinary=$exe" -d "RdcComponentGuid=$componentGuid" -o $msi $recipe
        if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $msi -PathType Leaf)) {
            throw "External MSI build failed."
        }
        # Administrative image extraction does not register/install the product.
        $extract = Join-Path $stage "extract"
        New-Item -ItemType Directory -Path $extract | Out-Null
        $arguments = "/a `"$msi`" /qn /norestart TARGETDIR=`"$extract`""
        $process = Start-Process -FilePath msiexec.exe -ArgumentList $arguments -Wait -PassThru
        if ($process.ExitCode -ne 0) {
            throw "MSI payload extraction failed: $($process.ExitCode)"
        }
        $payload = @(Get-ChildItem -LiteralPath $extract -File -Recurse -Filter "remote-device-commander.exe")
        if ($payload.Count -ne 1 -or (Get-FileHash -LiteralPath $payload[0].FullName -Algorithm SHA256).Hash -ne $expected) {
            throw "MSI executable differs from the portable payload."
        }
        $artifacts += "$name.msi"
    }
    @("version=$Version", "target=$Target", "abi=windows-msvc") |
        Set-Content -LiteralPath (Join-Path $stage "$name.manifest") -Encoding utf8NoBOM
    $artifacts += "$name.manifest"
    $checksums = foreach ($artifact in $artifacts) {
        $digest = (Get-FileHash -LiteralPath (Join-Path $stage $artifact) -Algorithm SHA256).Hash.ToLowerInvariant()
        "$digest  $artifact"
    }
    $checksums | Set-Content -LiteralPath (Join-Path $stage "$name.sha256") -Encoding utf8NoBOM
    $artifacts += "$name.sha256"
    foreach ($artifact in $artifacts) {
        $destination = Join-Path $output $artifact
        Move-Item -LiteralPath (Join-Path $stage $artifact) -Destination $destination -Force
        Write-Output $destination
    }
} finally {
    Remove-Item -LiteralPath $stage -Recurse -Force
}
