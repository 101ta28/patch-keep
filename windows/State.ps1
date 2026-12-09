$ErrorActionPreference = 'Stop'
[Console]::InputEncoding = [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$request = [Console]::In.ReadToEnd() | ConvertFrom-Json
$path = [IO.Path]::GetFullPath($request.path)
$root = [IO.Path]::GetPathRoot($path)
if ($root -notmatch '^[A-Za-z]:\\$' -or [IO.DriveInfo]::new($root).DriveType -ne 'Fixed' -or [IO.DriveInfo]::new($root).DriveFormat -ne 'NTFS') {
    throw 'Management data requires a local fixed NTFS drive'
}
$trusted = @('S-1-5-18','S-1-5-32-544','S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464')
function Assert-Safe($name,[bool]$parent) {
    $item=Get-Item -LiteralPath $name -Force
    if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Reparse point in state path' }
    $acl=$item.GetAccessControl()
    if ($acl.GetOwner([Security.Principal.SecurityIdentifier]).Value -notin $trusted) { throw 'Unexpected state owner' }
    foreach ($rule in $acl.GetAccessRules($true,$true,[Security.Principal.SecurityIdentifier])) {
        if ($rule.AccessControlType -ne 'Allow' -or $rule.IdentityReference.Value -in $trusted -or
            ($rule.PropagationFlags -band [Security.AccessControl.PropagationFlags]::InheritOnly)) {continue}
        # Only replacement or permission changes on ancestors can compromise the protected child.
        $mask=if($parent){0xD0040}else{0xD0156}
        if ($rule.FileSystemRights.value__ -band $mask) { throw 'Untrusted write or replacement permission in management path' }
    }
}
$parent=[IO.Directory]::GetParent($path)
if (-not $parent) {throw 'Choose a new subdirectory'}
while ($parent) {
    Assert-Safe $parent.FullName $true
    $parent=$parent.Parent
}
if ($request.operation -eq 'create') {
    if (Test-Path -LiteralPath $path) {throw 'State directory already exists'}
    $security=[Security.AccessControl.DirectorySecurity]::new()
    $security.SetSecurityDescriptorSddlForm('O:BAG:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)')
    [void][IO.Directory]::CreateDirectory($path,$security)
}
Assert-Safe $path $false
foreach($item in Get-ChildItem -LiteralPath $path -Force) {Assert-Safe $item.FullName $false}
'true'
