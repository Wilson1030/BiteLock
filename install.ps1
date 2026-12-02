& {
    $ErrorActionPreference = 'Stop'
    $Version = if ($env:BITELOCK_VERSION) { $env:BITELOCK_VERSION } else { 'v0.2.0' }
    $BaseUrl = if ($env:BITELOCK_BASE_URL) { $env:BITELOCK_BASE_URL } else { "https://github.com/Wilson1030/bitelock/releases/download/$Version" }
    $InstallDir = if ($env:BITELOCK_INSTALL_DIR) { $env:BITELOCK_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'bitelock\bin' }
    $InstallDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($InstallDir)

    $Stem = "bitelock-$Version-x86_64-pc-windows-msvc"
    $Archive = "$Stem.zip"
    $TempDir = [IO.Path]::Combine([IO.Path]::GetTempPath(), "bitelock-$([Guid]::NewGuid())")
    $ZipPath = [IO.Path]::Combine($TempDir, 'archive.zip')
    $SumsPath = [IO.Path]::Combine($TempDir, 'SHA256SUMS.txt')
    $ExtractDir = [IO.Path]::Combine($TempDir, 'release')
    [void][IO.Directory]::CreateDirectory($TempDir)

    try {
        # CHANGED: Use .NET directly so PowerShell 5.1 does not load PowerShell 7 modules.
        $Client = [Net.WebClient]::new()
        $PreviousProtocols = [Net.ServicePointManager]::SecurityProtocol
        try {
            if ($PSVersionTable.PSEdition -eq 'Desktop') {
                [Net.ServicePointManager]::SecurityProtocol = $PreviousProtocols -bor [Net.SecurityProtocolType]::Tls12
            }
            $Client.DownloadFile("$($BaseUrl.TrimEnd('/'))/$Archive", $ZipPath)
            $Client.DownloadFile("$($BaseUrl.TrimEnd('/'))/SHA256SUMS.txt", $SumsPath)
        } finally {
            [Net.ServicePointManager]::SecurityProtocol = $PreviousProtocols
            $Client.Dispose()
        }

        $Pattern = '\A(\S+) [ *]' + [regex]::Escape($Archive) + '\z'
        $Entries = @(foreach ($Line in [IO.File]::ReadLines($SumsPath)) {
            $Entry = [regex]::Match($Line, $Pattern)
            if ($Entry.Success) { $Entry.Groups[1].Value }
        })
        if ($Entries.Count -ne 1 -or $Entries[0] -notmatch '\A[0-9a-fA-F]{64}\z') {
            throw "Expected exactly one SHA-256 entry for $Archive in SHA256SUMS.txt."
        }

        $Sha = [System.Security.Cryptography.SHA256]::Create()
        try {
            $Stream = [IO.File]::OpenRead($ZipPath)
            try {
                $Actual = [BitConverter]::ToString($Sha.ComputeHash($Stream)).Replace('-', '')
            } finally {
                $Stream.Dispose()
            }
        } finally {
            $Sha.Dispose()
        }
        if ($Actual -ne $Entries[0]) {
            throw "SHA-256 verification failed for $Archive."
        }

        if ($PSVersionTable.PSEdition -eq 'Desktop') {
            [void][Reflection.Assembly]::Load('System.IO.Compression.FileSystem, Version=4.0.0.0, Culture=neutral, PublicKeyToken=b77a5c561934e089')
        }
        [System.IO.Compression.ZipFile]::ExtractToDirectory($ZipPath, $ExtractDir)
        $Binary = [IO.Path]::Combine($ExtractDir, $Stem, 'bitelock.exe')
        $Destination = [IO.Path]::Combine($InstallDir, 'bitelock.exe')
        [void][IO.Directory]::CreateDirectory($InstallDir)
        [IO.File]::Copy($Binary, $Destination, $true)

        "Installed bitelock to $Destination"
        $PathEntries = $env:PATH -split ';' -replace '[\\/]+$'
        if ($PathEntries -notcontains $InstallDir.TrimEnd('\', '/')) {
            'Add {0} to PATH to run bitelock by name.' -f $InstallDir
        }
    } finally {
        [IO.Directory]::Delete($TempDir, $true)
    }
}
