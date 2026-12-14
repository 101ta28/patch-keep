# Run from the management PC using a previously registered lab identity.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$ComputerName,
    [Parameter(Mandatory)][string]$ExpectedComputerName,
    [Parameter(Mandatory)][guid]$ExpectedUuid,
    [Parameter(Mandatory)][ValidateSet('Kerberos','HttpsNegotiate')][string]$Profile,
    [pscredential]$Credential,
    [switch]$SaveLocalCredential,
    [ValidatePattern('^[a-fA-F0-9]{64}$')][string]$CertificateSha256
)
$ErrorActionPreference = 'Stop'
if ($ExpectedUuid -eq [guid]::Empty -or $ExpectedUuid -eq [guid]'ffffffff-ffff-ffff-ffff-ffffffffffff') {
    throw 'A registered, non-placeholder SMBIOS UUID is required.'
}
if ($SaveLocalCredential) {
    if ($ComputerName -as [guid]) { throw "Use the DNS name on the HTTPS certificate, not a UUID." }
    if ([Environment]::OSVersion.Platform -ne 'Win32NT' -or $Profile -ne 'HttpsNegotiate' -or !$CertificateSha256 -or !$Credential) {
        throw 'Saving requires Windows, HttpsNegotiate, CertificateSha256 and Credential.'
    }
    if (!$Credential.UserName.StartsWith("$ExpectedComputerName\", [StringComparison]::OrdinalIgnoreCase)) {
        throw 'Use COMPUTERNAME\username for the target local account.'
    }
    $folder = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'PatchKeep\Credentials'
    $path = Join-Path $folder "$ExpectedUuid.xml"
    if (Test-Path -LiteralPath $path) { throw 'Credential already exists for this UUID.' }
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
    if ($SaveLocalCredential) {
        $actual = Invoke-Command -Session $session -ScriptBlock {
            $ErrorActionPreference = 'Stop'
            $listeners = @(Get-ChildItem WSMan:\localhost\Listener | Where-Object { $_.Keys -contains 'Transport=HTTPS' })
            if ($listeners.Count -ne 1) { throw 'Expected one HTTPS listener.' }
            $thumb = (Get-Item -LiteralPath ($listeners[0].PSPath + '\CertificateThumbprint')).Value
            $cert = Get-Item -LiteralPath "Cert:\LocalMachine\My\$thumb"
            $sha = [Security.Cryptography.SHA256]::Create()
            try { [BitConverter]::ToString($sha.ComputeHash($cert.RawData)).Replace('-','') }
            finally { $sha.Dispose() }
        }
        if ($actual -ne $CertificateSha256) { throw 'Listener certificate mismatch.' }
        [void][IO.Directory]::CreateDirectory($folder)
        [pscustomobject]@{
            ComputerName = $ComputerName
            CertificateSha256 = $CertificateSha256
            Credential = $Credential
        } | Export-Clixml -LiteralPath $path -Depth 3 -NoClobber
    }
    $identity | Select-Object name, uuid, boot_utc | ConvertTo-Json
} finally {
    Remove-PSSession -Session $session
}
