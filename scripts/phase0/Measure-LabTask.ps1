# Fixed read-only diagnostics. Write results only in a pre-provisioned protected directory.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('Identity','Wua','WinGet')][string]$Probe,
    [version]$ModuleVersion,
    [string]$PackageId,
    [string]$Source
)
$ErrorActionPreference = 'Stop'
$started = [datetime]::UtcNow
$sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
if ($sid -ne 'S-1-5-18' -or -not [Environment]::Is64BitProcess) {
    throw 'Use the approved 64-bit SYSTEM diagnostic task.'
}
$outDir = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'PatchKeep-Lab\evidence'
if (-not (Test-Path -LiteralPath $outDir -PathType Container)) { throw 'Missing lab evidence directory.' }
$record = [ordered]@{
    schema_version = 1; probe = $Probe; started_utc = $started.ToString('o')
    sid = $sid; computer = $env:COMPUTERNAME; powershell = $PSVersionTable.PSVersion.ToString()
    outcome = 'failed'
}
try {
    $os = Get-CimInstance Win32_OperatingSystem
    $record.boot_utc = $os.LastBootUpTime.ToUniversalTime().ToString('o')
    $record.os = $os.Caption
    $record.build = $os.BuildNumber
    $record.ubr = (Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion').UBR
    $record.uuid = (Get-CimInstance Win32_ComputerSystemProduct).UUID
    switch ($Probe) {
        Identity {
            # Allow the test operator to close the management session before completion.
            Start-Sleep -Seconds 15
        }
        Wua {
            $session = New-Object -ComObject Microsoft.Update.Session
            $searcher = $session.CreateUpdateSearcher()
            $record.server_selection = [int]$searcher.ServerSelection
            $record.services = @((New-Object -ComObject Microsoft.Update.ServiceManager).Services |
                Select-Object ServiceID, Name, IsManaged, IsDefaultAUService)
            $record.reboot_required = (New-Object -ComObject Microsoft.Update.SystemInfo).RebootRequired
            $record.items = @(foreach ($installed in 0,1) {
                $result = $searcher.Search("IsInstalled=$installed and Type='Software'")
                if ([int]$result.ResultCode -ne 2) { throw "WUA search result: $($result.ResultCode)" }
                foreach ($item in $result.Updates) {
                    [pscustomobject]@{
                        installed = [bool]$installed; update_id = $item.Identity.UpdateID
                        revision = $item.Identity.RevisionNumber; kb = @($item.KBArticleIDs)
                        categories = @($item.Categories | ForEach-Object { $_.CategoryID })
                        title = $item.Title
                    }
                }
            })
        }
        WinGet {
            if (-not ($ModuleVersion -and $PackageId -and $Source)) {
                throw 'A reviewed module version, exact package ID and source are required.'
            }
            Import-Module Microsoft.WinGet.Client -RequiredVersion $ModuleVersion -ErrorAction Stop
            $record.module_version = (Get-Module Microsoft.WinGet.Client).Version.ToString()
            $record.update_parameters = @((Get-Command Microsoft.WinGet.Client\Update-WinGetPackage).Parameters.Keys)
            $record.installed = @(Microsoft.WinGet.Client\Get-WinGetPackage -Id $PackageId -Source $Source -MatchOption Equals |
                Select-Object Id, Source, InstalledVersion)
            $record.candidates = @(Microsoft.WinGet.Client\Find-WinGetPackage -Id $PackageId -Source $Source -MatchOption Equals |
                Select-Object Id, Source, AvailableVersions)
        }
    }
    $record.outcome = 'observed'
} catch {
    $record.error_type = $_.Exception.GetType().FullName
    $record.hresult = $_.Exception.HResult
    throw
} finally {
    $record.finished_utc = [datetime]::UtcNow.ToString('o')
    $file = Join-Path $outDir (([guid]::NewGuid()).ToString() + '.json')
    $record | ConvertTo-Json -Depth 8 | Out-File -LiteralPath $file -Encoding utf8 -NoClobber
}
