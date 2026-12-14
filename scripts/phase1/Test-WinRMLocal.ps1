# Run in a fresh Windows PowerShell process. No network or real account is used.
$ErrorActionPreference = 'Stop'
$uuid = [guid]::NewGuid()
$folder = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'PatchKeep\Credentials'
$path = Join-Path $folder "$uuid.xml"
if (Test-Path -LiteralPath $path) { throw 'Unexpected existing fixture' }
$endpoint = @{
    host = 'pc1.example.test'
    computer_name = 'PC1'
    smbios_uuid = "$uuid"
    certificate_sha256 = 'ab' * 32
    authentication = 'https_local'
}
$credential = [pscredential]::new('PC1\operator', (ConvertTo-SecureString ([guid]::NewGuid().ToString()) -AsPlainText -Force))
function New-PSSession {
    param($ComputerName, $Authentication, $SessionOption, $Credential, [switch]$UseSSL)
    $probe.connected = $true
    if (!$UseSSL -or $Authentication -ne 'Negotiate' -or $ComputerName -ne 'pc1.example.test' -or
        $Credential.UserName -ne 'PC1\operator' -or !$Credential.Password.Length) { throw 'Wrong session options' }
    'mock'
}
function New-PSSessionOption { 'mock' }
function Remove-PSSession {}
function Invoke-Command {
    param($Session, $ScriptBlock, $ArgumentList)
    if ($ArgumentList) { return 'mock response' }
    if ("$ScriptBlock" -match 'CertificateThumbprint') { return 'ab' * 32 }
    @{ name = 'PC1'; uuid = $uuid; boot_utc = 'fixture' }
}
function Test-Exchange($expected) {
    $probe.connected = $false
    $inputJson = @{endpoint=$endpoint; message='request'} | ConvertTo-Json
    $result = & $exchange | ConvertFrom-Json
    if ($result.status -ne $expected -or $probe.connected -ne ($expected -eq 'online')) {
        throw "Expected $expected, got $($result.status) $($result.reason)"
    }
}
$probe = @{}
$source = Get-Content -Raw -LiteralPath "$PSScriptRoot/../../windows/WinRM.ps1"
$exchange = [scriptblock]::Create($source.Replace('[Console]::In.ReadToEnd()', '$inputJson'))
try {
    Test-Exchange rejected
    $params = @{
        ComputerName = $endpoint.host
        ExpectedComputerName = $endpoint.computer_name
        ExpectedUuid = $uuid
        Profile = 'HttpsNegotiate'
        Credential = $credential
        CertificateSha256 = $endpoint.certificate_sha256
        SaveLocalCredential = $true
    }
    & "$PSScriptRoot/../phase0/Test-LabWinRM.ps1" @params | Out-Null
    Test-Exchange online
    $endpoint.host = 'other.example.test'
    Test-Exchange rejected
    $endpoint.host = $params.ComputerName
    $endpoint.certificate_sha256 = 'cd' * 32
    Test-Exchange rejected
    'PASS'
} finally {
    if (Test-Path -LiteralPath $path) { Remove-Item -LiteralPath $path }
}
