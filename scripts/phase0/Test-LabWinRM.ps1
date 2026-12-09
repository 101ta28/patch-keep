# Run from the management PC using a previously registered lab identity.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$ComputerName,
    [Parameter(Mandatory)][string]$ExpectedComputerName,
    [Parameter(Mandatory)][guid]$ExpectedUuid,
    [Parameter(Mandatory)][ValidateSet('Kerberos','HttpsNegotiate')][string]$Profile,
    [pscredential]$Credential
)
$ErrorActionPreference = 'Stop'
if ($ExpectedUuid -eq [guid]::Empty -or $ExpectedUuid -eq [guid]'ffffffff-ffff-ffff-ffff-ffffffffffff') {
    throw 'A registered, non-placeholder SMBIOS UUID is required.'
}
$options = @{ ComputerName = $ComputerName; Authentication = 'Kerberos' }
if ($Profile -eq 'HttpsNegotiate') {
    $options.UseSSL = $true
    $options.Authentication = 'Negotiate'
}
if ($Credential) { $options.Credential = $Credential }
$session = New-PSSession @options
try {
    $identity = Invoke-Command -Session $session -ScriptBlock {
        [pscustomobject]@{
            name = $env:COMPUTERNAME
            uuid = (Get-CimInstance Win32_ComputerSystemProduct).UUID
            boot_utc = (Get-CimInstance Win32_OperatingSystem).LastBootUpTime.ToUniversalTime().ToString('o')
        }
    }
    if ($identity.name -ne $ExpectedComputerName -or [guid]$identity.uuid -ne $ExpectedUuid) {
        throw 'Endpoint identity differs from the registered lab device.'
    }
    $identity | Select-Object name, uuid, boot_utc | ConvertTo-Json
} finally {
    Remove-PSSession -Session $session
}
