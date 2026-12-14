# Embedded in the reviewed Runner. The only variable input is JSON on stdin.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Console]::InputEncoding = [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$message = [Console]::In.ReadToEnd() | ConvertFrom-Json
$config = $message.config

function Assert-LocalIdentity {
    if (-not [Environment]::Is64BitProcess -or [Security.Principal.WindowsIdentity]::GetCurrent().User.Value -ne 'S-1-5-18') {
        throw 'The provider must run in the 64-bit SYSTEM task'
    }
    if ($env:COMPUTERNAME -ne $config.computer_name -or (Get-CimInstance Win32_ComputerSystemProduct).UUID -ne $config.smbios_uuid) {
        throw 'Registered device identity changed'
    }
}

# Query user names for every WTS session, including disconnected interactive sessions.
Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
public static class PatchKeepSessions {
    [StructLayout(LayoutKind.Sequential)] struct Session { public int Id; public IntPtr Name; public int State; }
    [DllImport("wtsapi32.dll", EntryPoint="WTSEnumerateSessionsW", SetLastError=true)]
    static extern bool Enumerate(IntPtr server,int reserved,int version,out IntPtr rows,out int count);
    [DllImport("wtsapi32.dll", EntryPoint="WTSQuerySessionInformationW", SetLastError=true)]
    static extern bool Query(IntPtr server,int session,int info,out IntPtr text,out int bytes);
    [DllImport("wtsapi32.dll")] static extern void WTSFreeMemory(IntPtr p);
    public static bool HasUser() {
        IntPtr rows; int count;
        if (!Enumerate(IntPtr.Zero,0,1,out rows,out count)) throw new Win32Exception();
        try {
            for (int i=0;i<count;i++) {
                var row=(Session)Marshal.PtrToStructure(IntPtr.Add(rows,i*Marshal.SizeOf(typeof(Session))),typeof(Session));
                if (row.Id==0 || row.State==6) continue; // Session zero and listener
                IntPtr user; int bytes;
                if (!Query(IntPtr.Zero,row.Id,5,out user,out bytes)) throw new Win32Exception();
                try { if (!String.IsNullOrEmpty(Marshal.PtrToStringUni(user))) return true; }
                finally { WTSFreeMemory(user); }
            }
            return false;
        } finally { WTSFreeMemory(rows); }
    }
}
'@

function Get-HostObservation {
    Assert-LocalIdentity
    $os = Get-CimInstance Win32_OperatingSystem
    $cpu = @(Get-CimInstance Win32_Processor)[0]
    $cv = Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion'
    $disk = Get-CimInstance Win32_LogicalDisk -Filter "DeviceID='$($env:SystemDrive)'"
    $workRoot = [IO.Path]::GetPathRoot([Environment]::GetFolderPath('ProgramFiles')).TrimEnd('\')
    $workDisk = Get-CimInstance Win32_LogicalDisk -Filter "DeviceID='$workRoot'"
    $wuPolicy = Get-ItemProperty 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate' -ErrorAction SilentlyContinue
    $serviceFingerprint=$null
    if ($wuPolicy.WUServer) {
        $sha=[Security.Cryptography.SHA256]::Create()
        try { $serviceFingerprint=[BitConverter]::ToString($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes([string]$wuPolicy.WUServer))).Replace('-','') }
        finally { $sha.Dispose() }
    }
    $au = Get-ItemProperty 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate\AU' -ErrorAction SilentlyContinue
    $msiBusy = @(Get-Process -Name msiexec -ErrorAction SilentlyContinue).Count -gt 0
    $pendingRename = (Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager').PendingFileRenameOperations
    $flags = [ordered]@{
        wua = [bool](New-Object -ComObject Microsoft.Update.SystemInfo).RebootRequired
        cbs = Test-Path 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Component Based Servicing\RebootPending'
        wu = Test-Path 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update\RebootRequired'
        rename = [bool]$pendingRename
    }
    $busy = [bool](New-Object -ComObject Microsoft.Update.Session).CreateUpdateInstaller().IsBusy
    $boot = $os.LastBootUpTime.ToUniversalTime().ToFileTimeUtc()
    # Unix microseconds are exactly representable on peers processing JSON as doubles.
    $boot = [long](($boot - 116444736000000000L) / 10)
    $services = @(Get-Service -Name Schedule,WinRM,wuauserv | Select-Object Name, @{N='state';E={$_.Status.ToString()}})
    $healthy = $os.ProductType -eq 1 -and [int]$os.BuildNumber -ge 22000 -and $cpu.Architecture -eq 9 -and -not $busy -and -not $msiBusy -and
        @($services | Where-Object { $_.Name -in 'Schedule','WinRM' -and $_.state -ne 'Running' }).Count -eq 0
    return [ordered]@{device=$config.device;boot=$boot;installed=@();interactive_users=[PatchKeepSessions]::HasUser()
        pending_reboot=($flags.Values -contains $true);healthy=$healthy
        windows=[ordered]@{computer_name=$env:COMPUTERNAME;smbios_uuid=$config.smbios_uuid;os=$os.Caption;edition=$cv.EditionID
            display_version=$cv.DisplayVersion;build=[int]$os.BuildNumber;ubr=[int]$cv.UBR;architecture=$env:PROCESSOR_ARCHITECTURE
            free_bytes=[Math]::Min([long]$disk.FreeSpace,[long]$workDisk.FreeSpace);candidates=@();evidence=[ordered]@{observed_utc=[datetime]::UtcNow.ToString('o')
                system_free_bytes=[long]$disk.FreeSpace;work_free_bytes=[long]$workDisk.FreeSpace
                wua_policy=@{use_wsus=$au.UseWUServer;managed_service_sha256=$serviceFingerprint};msiexec_present=$msiBusy
                protocol_version=1;runner_version='0.1.0';wua_source=$config.wua_source;winget_module_version=$config.winget_module_version;reboot_flags=$flags;services=$services;installer_busy=$busy
                updates=@();excluded=@();apps=@()}}}
}

function Assert-Start($request) {
    $hostState = Get-HostObservation
    $now = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
    if (-not $config.enable_changes -or $request.device -ne $config.device -or $request.boot -ne $hostState.boot -or
        $now -lt $request.valid_from -or $now -ge $request.valid_until -or $hostState.interactive_users -or
        -not $hostState.healthy -or $hostState.windows.free_bytes -lt $message.minimum_free_bytes) { throw 'Start conditions changed' }
    $pending = $hostState.pending_reboot -or $message.previous_reboot
    if (($request.operation.operation -eq 'reboot') -ne $pending) { throw 'Reboot condition changed' }
}

function Get-WuaService {
    $services = @((New-Object -ComObject Microsoft.Update.ServiceManager).Services | Where-Object IsDefaultAUService)
    if ($services.Count -ne 1 -or $services[0].ServiceID -ne $config.wua_source) { throw 'Default AU service changed' }
    $rules = Get-ItemProperty 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate' -ErrorAction SilentlyContinue
    foreach ($choice in @($rules.SetPolicyDrivenUpdateSourceForQualityUpdates, $rules.SetPolicyDrivenUpdateSourceForOtherUpdates)) {
        if ($null -ne $choice -and [int]$choice -ne [int][bool]$services[0].IsManaged) { throw 'Configured scan sources differ from the reviewed AU service' }
    }
    return $services[0]
}

function Get-Bundles($item) {
    foreach ($child in $item.BundledUpdates) {
        "$($child.Identity.UpdateID):$($child.Identity.RevisionNumber)"
        Get-Bundles $child
    }
}

function Get-WuaTarget($item,$source) {
    return [ordered]@{provider='wua';update_id=$item.Identity.UpdateID.ToLowerInvariant();revision=[int]$item.Identity.RevisionNumber
        source=$source;bundles=@(Get-Bundles $item | Sort-Object -Unique)}
}
function Test-QuietBundle($item) {
    foreach ($child in $item.BundledUpdates) {
        if ($child.Type -ne 1 -or $child.IsBeta -or $child.BrowseOnly -or -not $child.EulaAccepted -or
            $child.InstallationBehavior.CanRequestUserInput -or -not (Test-QuietBundle $child)) { return $false }
    }
    return $true
}
function Test-Eligible($item) {
    $classes = @($item.Categories | Where-Object Type -eq 'UpdateClassification' | ForEach-Object CategoryID)
    # Security Updates / Critical Updates. Conflicting, optional and unclassified updates stay excluded.
    return ($classes.Count -eq 1 -and $classes[0] -in '0fa1201d-4330-4fa8-8ae9-b877473b6441','e6cf1350-c01b-414d-a61f-263d14d133b4' -and
        $item.Type -eq 1 -and $item.DeploymentAction -eq 1 -and -not $item.IsBeta -and -not $item.BrowseOnly -and
        $item.AutoSelectOnWebSites -and $item.EulaAccepted -and -not $item.InstallationBehavior.CanRequestUserInput -and (Test-QuietBundle $item))
}
function Search-Wua($session,$criteria) {
    $service = Get-WuaService
    $searcher = $session.CreateUpdateSearcher()
    # Bind this search to the reviewed, existing default service without changing AU registration.
    if ($service.IsManaged) {
        $searcher.ServerSelection = 1 # ssManagedServer
    } elseif ($service.ServiceID -eq '9482f4b4-e343-43b6-b170-9a65bc822c77') {
        $searcher.ServerSelection = 2 # ssWindowsUpdate
    } else {
        $searcher.ServerSelection = 3 # ssOthers
        $searcher.ServiceID = $service.ServiceID
    }
    $result = $searcher.Search($criteria)
    if ([int]$result.ResultCode -ne 2) { throw 'Incomplete WUA search' }
    foreach ($u in $result.Updates) { $u }
}

function Import-WinGet {
    if (-not $config.winget_module_version) { throw 'Missing approved module version' }
    $base = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'WindowsPowerShell\Modules\Microsoft.WinGet.Client'
    $manifest = Join-Path $base ($config.winget_module_version + '\Microsoft.WinGet.Client.psd1')
    Import-Module -Name $manifest -RequiredVersion $config.winget_module_version -ErrorAction Stop
}
function Get-MachineRegistration($app) {
    foreach ($root in 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall','HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall') {
        $key = Join-Path $root $app.uninstall_key
        if (Test-Path -LiteralPath $key) { Get-ItemProperty -LiteralPath $key }
    }
}
function Get-AppObservation($app) {
    $source = @(Microsoft.WinGet.Client\Get-WinGetSource -Name $app.source)
    if ($source.Count -ne 1 -or $source[0].Name -cne $app.source -or $source[0].Argument -cne $app.source_url) { throw 'WinGet source changed' }
    $query = @{Id=$app.id;Source=$app.source;MatchOption='Equals'}
    $found = @(Microsoft.WinGet.Client\Get-WinGetPackage @query)
    $offers = @(Microsoft.WinGet.Client\Find-WinGetPackage @query)
    $machine = @(Get-MachineRegistration $app)
    if ($found.Count -ne 1 -or $machine.Count -ne 1 -or $offers.Count -ne 1 -or $found[0].Id -cne $app.id -or
        $found[0].Source -cne $app.source -or $offers[0].Id -cne $app.id -or $offers[0].Source -cne $app.source -or
        -not $machine[0].DisplayVersion -or $machine[0].DisplayVersion -cne $found[0].InstalledVersion) {
        throw 'Machine-wide application identity or version inconclusive'
    }
    $versions = @($offers[0].AvailableVersions)
    if (-not $versions.Count) { throw 'No resolved WinGet version' }
    $offersForMachine = @(foreach ($version in $versions) {
        $relation = $found[0].CompareToVersion($version).ToString()
        if ($relation -in 'Equal','Lesser') {
            [ordered]@{provider='winget';package_id=$app.id;source=$app.source;scope='machine';version=[string]$version}
        }
    })
    return @{installed=[ordered]@{provider='winget';package_id=$app.id;source=$app.source;scope='machine';version=$machine[0].DisplayVersion}
        offers=$offersForMachine}
}

function Get-InstallerVersion($definition) {
    $key = if ($definition.installer_type -eq 'msi') { $definition.detect.product_code } else { $definition.detect.uninstall_key }
    $entries = @(Get-MachineRegistration @{uninstall_key=$key})
    if ($entries.Count -ne 1 -or -not $entries[0].DisplayVersion -or
        ($definition.installer_type -eq 'msi' -and $entries[0].WindowsInstaller -ne 1)) { throw 'Missing or ambiguous machine registration' }
    $version = [string]$entries[0].DisplayVersion
    if ($version -cne $definition.version -and [version]$version -ge [version]$definition.version) { throw 'Installer downgrade or ambiguous version' }
    return $version
}

function Test-Artifact($artifact,$path) {
    if ((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ne $artifact.sha256) { return 'hash_mismatch' }
    $sig = Get-AuthenticodeSignature -LiteralPath $path
    if ($sig.Status -ne 'Valid' -or -not $sig.SignerCertificate -or $sig.SignatureType -ne 'Authenticode') { return 'invalid_signature' }
    if ($sig.SignerCertificate.Subject -cne $artifact.expected_publisher) { return 'publisher_mismatch' }
    $chain = [Security.Cryptography.X509Certificates.X509Chain]::new()
    try {
        $chain.ChainPolicy.RevocationMode = 'Online'
        $chain.ChainPolicy.RevocationFlag = 'ExcludeRoot'
        [void]$chain.ChainPolicy.ApplicationPolicy.Add([Security.Cryptography.Oid]::new('1.3.6.1.5.5.7.3.3'))
        if (-not $chain.Build($sig.SignerCertificate)) { return 'invalid_chain' }
    } finally { $chain.Dispose() }
    return 'verified'
}

function Get-InstallerResult($definition,[int]$code) {
    $result = @{installer_code=$code;outcome='failed';reboot_required=$false}
    if ($definition.installer_type -eq 'msi' -and $code -eq 1641) {
        $result.error='unexpected_reboot_initiated'
        $result.outcome='unknown'
    } elseif ($definition.install.success_codes -contains $code -or ($definition.installer_type -eq 'msi' -and $code -eq 3010)) {
        $result.outcome='succeeded'
        $result.reboot_required=($definition.install.reboot_codes -contains $code)
    } else { $result.error='installer_exit' }
    return $result
}

function Invoke-Installer($req) {
    # The Runner checked the full definition against the local allowlist before calling us.
    $definition=$req.operation.target.definition
    $artifact=$definition.artifact
    $root=Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'PatchKeep'
    if ($PSScriptRoot -ne $root -or ((Get-Item -LiteralPath $root).Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw 'Invalid staging directory' }
    $path=Join-Path $root ([guid]::NewGuid().ToString() + '.' + $definition.installer_type)
    $created=$false
    $entered=$false
    $stage='download'
    try {
        for ($attempt=1; ; $attempt++) {
            Assert-Start $req
            $web=[Net.HttpWebRequest]::Create([uri]$artifact.url)
            $web.AllowAutoRedirect=$false
            $web.Timeout=120000
            $web.ReadWriteTimeout=120000
            try {
                $response=$web.GetResponse()
                break
            } catch [Net.WebException] {
                if ($_.Exception.Response) { $_.Exception.Response.Dispose() }
                if ($attempt -ge $message.max_download_attempts -or
                    $_.Exception.Status.ToString() -notin 'Timeout','ConnectFailure','NameResolutionFailure') { throw }
                Start-Sleep -Seconds ([Math]::Pow(2,$attempt-1))
            }
        }
        try {
            if ([int]$response.StatusCode -ne 200 -or $response.ResponseUri.AbsoluteUri -cne $artifact.url) { throw 'Unexpected distribution source' }
            $output=[IO.File]::Open($path,'CreateNew','Write','None')
            $created=$true
            try { $response.GetResponseStream().CopyTo($output) } finally { $output.Dispose() }
        } finally { $response.Dispose() }
        $stage='artifact_validation'
        $guard=[IO.File]::Open($path,'Open','Read','Read')
        try {
            $check=Test-Artifact $artifact $path
            if ($check -ne 'verified') { return @{outcome='failed';error=$check} }
            $stage='preflight'
            if ((Get-InstallerVersion $definition) -ceq $definition.version) { throw 'Already installed' }
            Assert-Start $req
            $psi=[Diagnostics.ProcessStartInfo]::new()
            $psi.UseShellExecute=$false
            $psi.CreateNoWindow=$true
            $psi.WorkingDirectory=$root
            $psi.FileName=$path
            $psi.Arguments=$definition.install.arguments -join ' '
            if ($definition.installer_type -eq 'msi') {
                $psi.FileName=Join-Path ([Environment]::SystemDirectory) 'msiexec.exe'
                $psi.Arguments='/i "' + $path + '" ' + $psi.Arguments
            }
            $stage='installer_execution'
            $entered=$true
            $process=[Diagnostics.Process]::Start($psi)
            try {
                $process.WaitForExit()
                $result=Get-InstallerResult $definition $process.ExitCode
                $result.download_attempts=$attempt
                return $result
            } finally { $process.Dispose() }
        } finally { $guard.Dispose() }
    } catch {
        return @{outcome=$(if ($entered) {'unknown'} else {'failed'});error=$stage;download_attempts=$attempt}
    } finally {
        if ($created) { [IO.File]::Delete($path) }
    }
}

# Read-only providers never populate candidates or installed update targets.
function Get-ManualInventory {
    $manual=@{}
    if ($config.inventory_drivers) {
        $drivers=@(Get-CimInstance -ClassName Win32_PnPSignedDriver -Property DeviceName,DeviceClass,DriverVersion,DriverProviderName,InfName,IsSigned |
            Sort-Object DeviceClass,DeviceName,InfName,DriverVersion)
        $manual.drivers=@{total=$drivers.Count;truncated=($drivers.Count -gt 256);items=@(
            foreach ($d in ($drivers | Select-Object -First 256)) {
                @{name=$d.DeviceName;class=$d.DeviceClass;version=$d.DriverVersion;vendor=$d.DriverProviderName;inf=$d.InfName;signed=$d.IsSigned}
            }
        )}
    }
    if ($config.game_clients.Count) {
        $manual.game_clients=@(foreach ($key in $config.game_clients) {
            $rows=@(Get-MachineRegistration @{uninstall_key=$key})
            if ($rows.Count -eq 0) { @{key=$key;status='not_found'} }
            elseif ($rows.Count -ne 1 -or -not $rows[0].DisplayVersion) { @{key=$key;status='unknown'} }
            else { @{key=$key;status='detected';version=[string]$rows[0].DisplayVersion} }
        })
    }
    return $manual
}

function Read-Inventory {
    $obs = Get-HostObservation
    if ($config.wua_source) {
        $source = (Get-WuaService).ServiceID.ToLowerInvariant()
        $session = New-Object -ComObject Microsoft.Update.Session
        foreach ($u in (Search-Wua $session "IsInstalled=1 and Type='Software'")) { $obs.installed += Get-WuaTarget $u $source }
        foreach ($u in (Search-Wua $session "IsInstalled=0 and IsHidden=0 and Type='Software'")) {
            $target = Get-WuaTarget $u $source
            $metadata = @{id=$target.update_id;revision=$target.revision;kb=@($u.KBArticleIDs);title=$u.Title;bytes=$u.MaxDownloadSize
                categories=@($u.Categories | ForEach-Object CategoryID);reboot_behavior=[int]$u.InstallationBehavior.RebootBehavior;bundles=$target.bundles}
            if (Test-Eligible $u) {
                $obs.windows.candidates += $target
                $obs.windows.evidence.updates += $metadata
            } else { $obs.windows.evidence.excluded += $metadata }
        }
    }
    if ($config.applications.Count) {
        Import-WinGet
        foreach ($app in $config.applications) {
            $v = Get-AppObservation $app
            $obs.installed += $v.installed
            $obs.windows.candidates += $v.offers
            $obs.windows.evidence.apps += @{id=$app.id;registry_key=$app.uninstall_key;source_url=$app.source_url;installed=$v.installed.version}
        }
    }
    foreach ($definition in $config.installers) {
        $version=Get-InstallerVersion $definition
        $item=[ordered]@{provider='installer';definition=$definition}
        $obs.windows.evidence.apps += @{id=$definition.id;installed=$version;provider='installer'}
        if ($version -ceq $definition.version) { $obs.installed += $item }
        else { $obs.windows.candidates += $item }
    }
    $manual=Get-ManualInventory
    $fresh = Get-HostObservation
    if ($manual.Count) { $fresh.windows.evidence.manual=$manual }
    if ($fresh.boot -ne $obs.boot) { throw 'Boot changed during inventory' }
    $fresh.installed = $obs.installed
    $fresh.windows.candidates = $obs.windows.candidates
    foreach ($field in 'updates','excluded','apps') { $fresh.windows.evidence[$field] = $obs.windows.evidence[$field] }
    return $fresh
}

function Apply-Approved($req) {
    Assert-Start $req
    if ($req.operation.operation -eq 'reboot') {
        Restart-Computer -ErrorAction Stop
        return @{outcome='succeeded';reboot_required=$true}
    }
    $target = $req.operation.target
    if ($target.provider -eq 'installer') { return Invoke-Installer $req }
    if ($target.provider -eq 'wua') {
        $source = (Get-WuaService).ServiceID.ToLowerInvariant()
        if ($source -ne $target.source) { throw 'Unapproved WUA service' }
        $session = New-Object -ComObject Microsoft.Update.Session
        $items = @(Search-Wua $session "IsInstalled=0 and IsHidden=0 and UpdateID='$($target.update_id)' and RevisionNumber=$($target.revision)")
        if ($items.Count -ne 1 -or -not (Test-Eligible $items[0])) { throw 'Approved WUA target no longer eligible' }
        $current = Get-WuaTarget $items[0] $source
        if (($current.bundles -join ',') -cne ($target.bundles -join ',')) { throw 'Bundled revision changed' }
        $set = New-Object -ComObject Microsoft.Update.UpdateColl
        [void]$set.Add($items[0])
        $dl = $session.CreateUpdateDownloader()
        $dl.Updates = $set
        for ($attempt=1; ; $attempt++) {
            Assert-Start $req
            $download = $dl.Download()
            $part = $download.GetUpdateResult(0)
            if ($download.ResultCode -eq 2 -and $part.ResultCode -eq 2 -and $part.HResult -eq 0) { break }
            # Retry only a known timeout or connection failure, never an install.
            if ($attempt -ge $message.max_download_attempts -or $part.HResult -notin -2147012894,-2147012867) {
                return @{outcome='failed';stage='download';result_code=[int]$part.ResultCode;hresult=$part.HResult;download_attempts=$attempt}
            }
            Start-Sleep -Seconds ([Math]::Pow(2,$attempt-1))
        }
        $installer=$session.CreateUpdateInstaller()
        $installer.Updates=$set
        $installer.AllowSourcePrompts=$false
        $installer.ForceQuiet=$true
        Assert-Start $req
        $result = $installer.Install()
        $itemResult=$result.GetUpdateResult(0)
        $outcome=if ($result.ResultCode -eq 2 -and $itemResult.ResultCode -eq 2 -and $itemResult.HResult -eq 0) {'succeeded'} else {'failed'}
        return @{outcome=$outcome;target=$target;result_code=[int]$itemResult.ResultCode;hresult=$itemResult.HResult
            aggregate_code=[int]$result.ResultCode;download_attempts=$attempt;reboot_required=[bool]($result.RebootRequired -or $itemResult.RebootRequired)}
    }
    if ($target.provider -ne 'winget') { throw 'Unsupported provider' }
    Import-WinGet
    $apps=@($config.applications | Where-Object { $_.id -ceq $target.package_id -and $_.source -ceq $target.source })
    if ($apps.Count -ne 1 -or $target.scope -ne 'machine') { throw 'Unregistered machine package' }
    $v=Get-AppObservation $apps[0]
    if ($v.installed.version -ceq $target.version -or $target.version -cnotin @($v.offers | ForEach-Object { $_.version })) { throw 'WinGet target changed' }
    Assert-Start $req
    $result=Microsoft.WinGet.Client\Update-WinGetPackage -Id $target.package_id -Source $target.source -MatchOption Equals -Version $target.version -Scope System -Mode Silent -SkipDependencies
    $outcome=if ($result.Status.ToString() -eq 'Ok' -and $result.InstallerErrorCode -eq 0) {'succeeded'} else {'failed'}
    return @{outcome=$outcome;target=$target;status=$result.Status.ToString();installer_code=$result.InstallerErrorCode;reboot_required=[bool]$result.RebootRequired}
}

if ($message.command -eq 'observe') { Read-Inventory | ConvertTo-Json -Depth 20 -Compress }
elseif ($message.command -eq 'host') {
    $obs=Get-HostObservation
    $obs.installed=$null
    $obs | ConvertTo-Json -Depth 16 -Compress
}
elseif ($message.command -eq 'apply') { Apply-Approved $message.request | ConvertTo-Json -Depth 20 -Compress }
else { throw 'Unsupported provider command' }
