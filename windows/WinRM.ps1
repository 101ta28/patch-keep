$ErrorActionPreference = 'Stop'
[Console]::InputEncoding = [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$inputData = [Console]::In.ReadToEnd() | ConvertFrom-Json
$endpoint = $inputData.endpoint
$session = $null
try {
    $options = @{ ComputerName = $endpoint.host; Authentication = 'Kerberos'
        SessionOption = (New-PSSessionOption -OpenTimeout 15000 -OperationTimeout 360000) }
    if ($endpoint.authentication -in 'https_negotiate','https_local') {
        $options.UseSSL = $true
        $options.Authentication = 'Negotiate'
        if ($endpoint.authentication -eq 'https_local') {
            $folder = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'PatchKeep\Credentials'
            $path = Join-Path $folder "$([guid]$endpoint.smbios_uuid).xml"
            try {
                $saved = Import-Clixml -LiteralPath $path
                if ($saved.Credential -isnot [pscredential] -or
                    $saved.ComputerName -ne $endpoint.host -or
                    $saved.CertificateSha256 -ne $endpoint.certificate_sha256 -or
                    !$saved.Credential.UserName.StartsWith("$($endpoint.computer_name)\", [StringComparison]::OrdinalIgnoreCase)) {
                    throw 'Credential binding mismatch'
                }
                $options.Credential = $saved.Credential
            } catch {
                throw 'Local WinRM credential missing, unreadable or mismatched'
            }
        }
    }
    $session = New-PSSession @options
    $wire = $inputData.message
    $reply = Invoke-Command -Session $session -ArgumentList $endpoint.computer_name,$endpoint.smbios_uuid,$endpoint.runner_sha256,$endpoint.certificate_sha256,$wire -ScriptBlock {
        param($expectedName,$expectedUuid,$expectedHash,$certificateHash,$json)
        $ErrorActionPreference = 'Stop'
        if ($env:COMPUTERNAME -ne $expectedName -or (Get-CimInstance Win32_ComputerSystemProduct).UUID -ne $expectedUuid) {
            throw 'identity mismatch'
        }
        if ($certificateHash) {
            $listeners = @(Get-ChildItem WSMan:\localhost\Listener | Where-Object { $_.Keys -contains 'Transport=HTTPS' })
            if ($listeners.Count -ne 1) { throw 'HTTPS listener ambiguous' }
            $thumb = (Get-Item -LiteralPath ($listeners[0].PSPath + '\CertificateThumbprint')).Value
            if ($thumb -notmatch '^[a-fA-F0-9]{40}$') { throw 'Invalid listener certificate reference' }
            $cert = Get-Item -LiteralPath ("Cert:\LocalMachine\My\" + $thumb)
            $sha = [Security.Cryptography.SHA256]::Create()
            try { $actual = [BitConverter]::ToString($sha.ComputeHash($cert.RawData)).Replace('-','') }
            finally { $sha.Dispose() }
            if ($actual -ne $certificateHash) { throw 'Registered HTTPS listener certificate changed' }
        }
        $exe = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'PatchKeep\patchkeep-runner.exe'
        if ((Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash -ne $expectedHash) { throw 'runner digest mismatch' }
        $info = New-Object Diagnostics.ProcessStartInfo
        $info.FileName = $exe
        $info.Arguments = 'exchange'
        $info.UseShellExecute = $false
        $info.RedirectStandardInput = $true
        $info.RedirectStandardOutput = $true
        $info.StandardOutputEncoding = [Text.UTF8Encoding]::new($false)
        $process = [Diagnostics.Process]::Start($info)
        try {
            $bytes = [Text.Encoding]::UTF8.GetBytes($json)
            $process.StandardInput.BaseStream.Write($bytes,0,$bytes.Length)
            $process.StandardInput.BaseStream.Close()
            $text = $process.StandardOutput.ReadToEnd()
            $process.WaitForExit()
            if ($process.ExitCode -ne 0) { throw 'runner exchange failed' }
            $text
        } finally { $process.Dispose() }
    }
    @{status='online';response=[string]$reply} | ConvertTo-Json -Compress -Depth 28
} catch {
    # Only connection refusal / timeout / unreachable are classified as offline.
    $code = $_.Exception.ErrorCode
    if ($code -in -2144108526,-2144108250,-2147014836,-2147014843,-2147014831) {
        @{status='offline'} | ConvertTo-Json -Compress
    } else {
        @{status='rejected';reason=$_.FullyQualifiedErrorId} | ConvertTo-Json -Compress
    }
} finally {
    if ($session) { Remove-PSSession -Session $session }
}
