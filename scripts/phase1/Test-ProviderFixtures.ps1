# Runs only the named functions from the Provider source. No module import, WUA, WinRM or reboot.
[CmdletBinding()]
param([string]$ProviderFile=(Join-Path $PSScriptRoot '..\..\windows\Provider.ps1'))
$ErrorActionPreference='Stop'
$tokens=$null
$errors=$null
$tree=[Management.Automation.Language.Parser]::ParseInput((Get-Content -Raw -LiteralPath $ProviderFile),[ref]$tokens,[ref]$errors)
if ($errors.Count) {throw 'Invalid Provider syntax'}
$selected='Get-Bundles','Get-WuaTarget','Test-QuietBundle','Test-Eligible','Get-AppObservation','Search-Wua','Assert-Start','Apply-Approved'
foreach ($f in $tree.FindAll({param($node) $node -is [Management.Automation.Language.FunctionDefinitionAst]},$false)) {
    if ($f.Name -in $selected) { . ([scriptblock]::Create($f.Extent.Text)) }
}
function Assert-True($value,$reason) {if (-not $value) {throw $reason}}
function New-Fixture {
    [pscustomobject]@{Identity=@{UpdateID='00000000-0000-4000-8000-000000000001';RevisionNumber=1}
        Categories=@([pscustomobject]@{Type='UpdateClassification';CategoryID='0fa1201d-4330-4fa8-8ae9-b877473b6441'})
        BundledUpdates=@();Type=1;DeploymentAction=1;IsBeta=$false;BrowseOnly=$false;AutoSelectOnWebSites=$true
        EulaAccepted=$true;InstallationBehavior=@{CanRequestUserInput=$false}}
}
$u=New-Fixture
Assert-True (Test-Eligible $u) 'Valid security update refused'
$child=New-Fixture
$u.BundledUpdates=@($child)
Assert-True ((Get-WuaTarget $u 'service').bundles.Count -eq 1) 'Missing bundle revision'
$child.EulaAccepted=$false
Assert-True (-not (Test-Eligible $u)) 'Unapproved bundle accepted'
$u=New-Fixture
$u.BrowseOnly=$true
Assert-True (-not (Test-Eligible $u)) 'Optional update accepted'
$u=New-Fixture
$u.Type=2
Assert-True (-not (Test-Eligible $u)) 'Driver accepted'

$config=@{enable_changes=$true;device='fixture'}
$message=@{minimum_free_bytes=10;previous_reboot=$false}
$observed=@{boot=10;healthy=$true;interactive_users=$false;pending_reboot=$false;windows=@{free_bytes=99}}
function Get-HostObservation {return $observed}
function Restart-Computer {throw 'Fixture unexpectedly reached reboot'}
$now=[DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
$r=@{device='fixture';boot=10;valid_from=$now-1;valid_until=$now+100;operation=@{operation='install';target=@{provider='wua'}}}
Assert-Start $r
foreach ($field in 'boot','healthy','interactive_users','pending_reboot') {
    $saved=$observed[$field]
    $observed[$field]=if ($field -eq 'boot') {11} else {-not $saved}
    $refused=$false
    try { Assert-Start $r } catch { $refused=$true }
    Assert-True $refused "Unsafe start accepted: $field"
    $observed[$field]=$saved
}

# Mock COM creation, download and install. All action counters are local variables.
$script:downloads=0
$script:installs=0
$script:downloadCode=2
$script:itemCode=2
$script:aggregate=2
$service=@{ServiceID='fixture-service';IsManaged=$true}
function Get-WuaService {return $service}
$searcher=[pscustomobject]@{ServerSelection=0;ServiceID=$null}
$searcher | Add-Member ScriptMethod Search {param($criteria) [pscustomobject]@{ResultCode=2;Updates=@()}}
$session=[pscustomobject]@{}
$session | Add-Member ScriptMethod CreateUpdateSearcher {$searcher}
Search-Wua $session 'fixture'
Assert-True ($searcher.ServerSelection -eq 1) 'Managed search source not fixed'
$service.IsManaged=$false
$service.ServiceID='9482f4b4-e343-43b6-b170-9a65bc822c77'
Search-Wua $session 'fixture'
Assert-True ($searcher.ServerSelection -eq 2) 'Windows Update source not fixed'
$service.ServiceID='service'
Search-Wua $session 'fixture'
Assert-True ($searcher.ServerSelection -eq 3 -and $searcher.ServiceID -eq 'service') 'Registered service not fixed'
function Search-Wua {return $u}
function New-Result($code,$itemCode) {
    $v=[pscustomobject]@{ResultCode=$code;Item=[pscustomobject]@{ResultCode=$itemCode;HResult=0;RebootRequired=$true};RebootRequired=$true}
    $v | Add-Member ScriptMethod GetUpdateResult {param($index) if ($index -ne 0) {throw 'Unexpected item'}; $this.Item}
    return $v
}
function New-Object {
    param($ComObject)
    if ($ComObject -eq 'Microsoft.Update.UpdateColl') {
        $v=[pscustomobject]@{}
        $v | Add-Member ScriptMethod Add {param($item) 0}
        return $v
    }
    if ($ComObject -ne 'Microsoft.Update.Session') {throw 'Unexpected COM object'}
    $v=[pscustomobject]@{}
    $v | Add-Member ScriptMethod CreateUpdateDownloader {
        $d=[pscustomobject]@{Updates=$null}
        $d | Add-Member ScriptMethod Download {$script:downloads++; New-Result $script:downloadCode $script:downloadCode}
        $d
    }
    $v | Add-Member ScriptMethod CreateUpdateInstaller {
        $i=[pscustomobject]@{Updates=$null;AllowSourcePrompts=$true;ForceQuiet=$false}
        $i | Add-Member ScriptMethod Install {$script:installs++; New-Result $script:aggregate $script:itemCode}
        $i
    }
    return $v
}
$u=New-Fixture
$r.operation.target=Get-WuaTarget $u 'service'
$result=Apply-Approved $r
Assert-True ($result.outcome -eq 'succeeded' -and $result.reboot_required -and $script:installs -eq 1) 'Wrong per-item success result'
$script:itemCode=4
$result=Apply-Approved $r
Assert-True ($result.outcome -eq 'failed' -and $result.result_code -eq 4) 'Partial failure accepted'
$script:downloadCode=4
$result=Apply-Approved $r
Assert-True ($result.stage -eq 'download' -and $script:installs -eq 2) 'Install after a failed download'
$r.operation.target.bundles=@('unexpected:1')
$refused=$false
try { Apply-Approved $r } catch { $refused=$true }
Assert-True ($refused -and $script:downloads -eq 3) 'Changed bundle downloaded'
# Test exact WinGet ID, source, version, machine evidence and update arguments in memory.
$module=New-Module -Name 'Microsoft.WinGet.Client' -ScriptBlock {
    function Get-WinGetSource {param($Name) [pscustomobject]@{Name=$Name;Argument='https://fixture.invalid/catalog'}}
    function Get-WinGetPackage {
        param($Id,$Source,$MatchOption)
        if ($MatchOption -ne 'Equals') {throw 'Non-exact lookup'}
        $p=[pscustomobject]@{Id=$Id;Source=$Source;InstalledVersion='1.0'}
        $p | Add-Member ScriptMethod CompareToVersion {param($v) if ($v -eq '2.0') {'Lesser'} else {'Greater'}}
        $p
    }
    function Find-WinGetPackage {param($Id,$Source,$MatchOption) [pscustomobject]@{Id=$Id;Source=$Source;AvailableVersions=@('2.0','0.9')}}
    function Update-WinGetPackage {
        param($Id,$Source,$MatchOption,$Version,$Scope,$Mode,[switch]$SkipDependencies)
        if ($Id -cne 'Fixture.App' -or $Source -cne 'fixture' -or $MatchOption -ne 'Equals' -or
            $Version -cne '2.0' -or $Scope -ne 'System' -or $Mode -ne 'Silent' -or -not $SkipDependencies) { throw 'Unapproved WinGet arguments' }
        [pscustomobject]@{Status='Ok';InstallerErrorCode=0;RebootRequired=$false}
    }
    Export-ModuleMember -Function *-WinGet*
}
Import-Module $module
try {
    function Import-WinGet {}
    $machineVersion='1.0'
    function Get-MachineRegistration { [pscustomobject]@{DisplayVersion=$machineVersion} }
    $app=@{id='Fixture.App';source='fixture';source_url='https://fixture.invalid/catalog';uninstall_key='fixture'}
    $config.applications=@($app)
    $versions=Get-AppObservation $app
    Assert-True ($versions.offers.Count -eq 1 -and $versions.offers[0].version -eq '2.0') 'Offered a downgrade'
    $r.operation.target=$versions.offers[0]
    Assert-True ((Apply-Approved $r).outcome -eq 'succeeded') 'Valid pinned machine package refused'
    $machineVersion='other'
    $refused=$false
    try { Apply-Approved $r } catch { $refused=$true }
    Assert-True $refused 'Uncorroborated installed version accepted'
    $machineVersion='1.0'
    $app.source_url='https://changed.invalid/'
    $refused=$false
    try { Apply-Approved $r } catch { $refused=$true }
    Assert-True $refused 'Changed package source accepted'
} finally { Remove-Module $module }
'PASS WUA and WinGet Provider fixtures'
