# Run locally only on the authorized Windows test device, after verifying the reviewed files.
#Requires -RunAsAdministrator
[CmdletBinding(SupportsShouldProcess)]
param([Parameter(Mandatory)][ValidatePattern('^[0-9a-fA-F]{64}$')][string]$RunnerSha256)
$ErrorActionPreference='Stop'
$root=Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'PatchKeep'
$exe=Join-Path $root 'patchkeep-runner.exe'
if ((Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash -ne $RunnerSha256) {throw 'Runner digest mismatch'}
if ((Get-Item -LiteralPath $root).Attributes -band [IO.FileAttributes]::ReparsePoint) {throw 'Unexpected installation reparse point'}
foreach ($name in 'patchkeep-runner.exe','runner.toml','Provider.ps1') {
    if ((Get-Item -LiteralPath (Join-Path $root $name)).Attributes -band [IO.FileAttributes]::ReparsePoint) {throw 'Unexpected installation reparse point'}
}
# A retry can continue a partial setup only when the existing task matches all execution settings.
$missing=@()
foreach ($kind in 'Probe','Action') {
    $task=Get-ScheduledTask -TaskPath '\' -TaskName "PatchKeep-$kind" -ErrorAction SilentlyContinue
    if (-not $task) { $missing += $kind; continue }
    if (@($task.Actions).Count -ne 1 -or $task.Actions[0].Execute -ne $exe -or
        $task.Actions[0].Arguments -cne $kind.ToLowerInvariant() -or $task.Actions[0].WorkingDirectory -ne $root -or
        $task.Principal.UserId -notin 'SYSTEM','NT AUTHORITY\SYSTEM','S-1-5-18' -or $task.Principal.RunLevel -ne 'Highest' -or
        $task.Principal.LogonType -ne 'ServiceAccount' -or $task.Triggers -or $task.Settings.MultipleInstances -ne 'Queue' -or
        $task.Settings.ExecutionTimeLimit -ne 'PT0S' -or -not $task.Settings.AllowDemandStart -or -not $task.Settings.Enabled) {
        throw "Existing task differs from the reviewed definition: PatchKeep-$kind"
    }
}
$trusted=@('S-1-5-18','S-1-5-32-544','S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464')
foreach ($item in @((Get-Item -LiteralPath $root)) + @(Get-ChildItem -LiteralPath $root -Force)) {
    if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
        ($item.FullName -ne $root -and $item.Name -notin 'patchkeep-runner.exe','Provider.ps1','runner.toml','runner.sqlite3','worker.lock','runner.sqlite3-journal')) {
        throw 'Unexpected installation entry'
    }
    $acl=$item.GetAccessControl()
    if ($acl.GetOwner([Security.Principal.SecurityIdentifier]).Value -notin $trusted) {throw 'Untrusted installation owner'}
    foreach ($rule in $acl.GetAccessRules($true,$true,[Security.Principal.SecurityIdentifier])) {
        if ($rule.AccessControlType -eq 'Allow' -and $rule.IdentityReference.Value -notin $trusted -and
            -not ($rule.PropagationFlags -band [Security.AccessControl.PropagationFlags]::InheritOnly) -and
            ($rule.FileSystemRights.value__ -band 0xD0156)) {throw 'Untrusted write access in Runner installation'}
    }
}
if ($PSCmdlet.ShouldProcess($root,'Protect reviewed files and initialize Runner tasks')) {
    # Apply the same restricted owner and DACL to the directory and the three reviewed inputs.
    $security=[Security.AccessControl.DirectorySecurity]::new()
    $security.SetSecurityDescriptorSddlForm('O:BAG:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)')
    Set-Acl -LiteralPath $root -AclObject $security
    $fileSecurity=[Security.AccessControl.FileSecurity]::new()
    $fileSecurity.SetSecurityDescriptorSddlForm('O:BAG:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)')
    foreach ($name in 'patchkeep-runner.exe','runner.toml','Provider.ps1') {
        Set-Acl -LiteralPath (Join-Path $root $name) -AclObject $fileSecurity
    }
    if ((Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash -ne $RunnerSha256) {throw 'Runner digest changed'}
    # Refuse to overwrite an existing journal. Rerunning task setup preserves existing receipts.
    if (-not (Test-Path -LiteralPath (Join-Path $root 'runner.sqlite3'))) {
        & $exe init
        if ($LASTEXITCODE) {throw 'Runner initialization failed'}
    }
    $principal=New-ScheduledTaskPrincipal -UserId 'S-1-5-18' -LogonType ServiceAccount -RunLevel Highest
    $settings=New-ScheduledTaskSettingsSet -MultipleInstances Queue -ExecutionTimeLimit ([TimeSpan]::Zero) -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
    foreach ($kind in $missing) {
        $action=New-ScheduledTaskAction -Execute $exe -Argument $kind.ToLowerInvariant() -WorkingDirectory $root
        Register-ScheduledTask -TaskPath '\' -TaskName "PatchKeep-$kind" -Action $action -Principal $principal -Settings $settings | Out-Null
    }
}
