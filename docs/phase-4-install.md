# PatchKeep をインストールして実機で試す

管理 PC から、XCoveryTB を導入した Windows 11 x64 の検証 PC 1 台を操作します。初回は **手順 6 まで**で接続と更新候補の調査を確認できます。手順 7 以降は、Windows Update の適用と再起動を許可された場合だけ実施してください。

| 作業場所 | インストールするもの | 用途 |
| --- | --- | --- |
| 管理 PC | `manager` の 4 ファイル | CLI、Console、管理プロセスを実行し、管理 DB を保持する |
| 検証 PC | Runner 本体、Provider.ps1、runner.toml | 管理 PC からの要求を受け、調査と更新を SYSTEM タスクで行う |

この手順は新規導入用です。既存の DB、タスク、登録済み端末がある場合は上書きせず、[バックアップと復旧](phase-2-deployment.md#6-管理-pc-の再起動バックアップと復旧)を確認してください。以下の実機試験はまだ実施していません。

## 1. 機材と権限を確認する

- 両方の PC で 64 ビットの **Windows PowerShell 5.1 を管理者として起動**します。実行時には x64 の MSVC ランタイムが必要です。足りない場合は [Microsoft の Visual C++ 再頒布可能パッケージ](https://learn.microsoft.com/ja-jp/cpp/windows/latest-supported-vc-redist?view=msvc-170)の x64 版を使用します。
- AD のドメインアカウントには Kerberos、検証 PC のローカルアカウントには **HTTPS と Negotiate** を使います。どちらも検証 PC で [WinRM のリモート操作](https://learn.microsoft.com/ja-jp/powershell/module/microsoft.powershell.core/about/about_remote_requirements)、証明書の確認（HTTPS の場合）、Runner の実行が許可されている必要があります。管理 PC のウィンドウ A と B は同じ Windows ユーザーで開きます。
- 管理 DB は復元対象外の固定ローカル NTFS に置きます。検証 PC は専用機を使い、資産番号、製品版、バックアップ、復旧方法、許可された作業時間を記録します。XCoveryTB のモード切替、変更の保存、復元後の確認は担当者が製品の正式手順で行います。
- 配布物は未署名です。両 PC で `Get-ExecutionPolicy -List` を確認し、管理者と SYSTEM が同梱スクリプトを実行できる環境を用意します。実行が拒否される場合は中断してください。署名が必要な場合はビルド前に社内手順でスクリプトに署名し、同じ内容を同梱します。実行ファイルはスクリプトの内容を照合します。

## 2. Windows 用 ZIP を用意して両 PC で展開する

検証用 ZIP と信頼できる別経路で受け取った SHA-256 があれば、下の「展開と照合」に進みます。GitHub のソース ZIP には実行ファイルが入っていません。

### ソースから作る場合だけ

Windows x64 のビルド用 PC に Git、rustup、Python 3、Visual Studio の C++ ビルドツール（MSVC）と Windows SDK（fxc.exe を含む）を用意します。x64 用の Developer PowerShell で次を実行します。Rust の版はリポジトリの rust-toolchain.toml で指定しています。

```powershell
git clone --branch main https://github.com/101ta28/patch-keep.git
if ($LASTEXITCODE) { throw 'clone failed' }
Set-Location .\patch-keep
git rev-parse HEAD
cargo build --workspace --release --locked
if ($LASTEXITCODE) { throw 'build failed' }
python scripts/phase1/package.py --phase phase4
if ($LASTEXITCODE) { throw 'package failed' }
```

表示されたコミット ID と ZIP の SHA-256 を控えます。`target\phase4\patchkeep-windows-x64.zip` を両 PC に同じ内容で配布します。実行する 2 台に開発ツールは不要です。

### 展開と照合

両 PC で ZIP を置いたフォルダーから実行します。以降は展開先を `C:\PatchKeep-Test` とします。展開先は管理者だけが変更できる新しい場所を使ってください。

```powershell
$ErrorActionPreference = 'Stop'
$zip = (Resolve-Path .\patchkeep-windows-x64.zip).ProviderPath
$kit = 'C:\PatchKeep-Test'
$expected = (Read-Host 'ZIP SHA-256').Trim()
if ((Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash -ne $expected) { throw 'ZIP mismatch' }
if (Test-Path -LiteralPath $kit) { throw 'Choose a new extraction folder' }
Expand-Archive -LiteralPath $zip -DestinationPath $kit
Get-Content -LiteralPath "$kit\SHA256SUMS" | ForEach-Object {
    $hash, $file = $_ -split '  ', 2
    if ((Get-FileHash -LiteralPath (Join-Path $kit $file) -Algorithm SHA256).Hash -ne $hash) {
        throw "Mismatch: $file"
    }
}
$runnerHash = (Get-FileHash -LiteralPath "$kit\runner\patchkeep-runner.exe" -Algorithm SHA256).Hash
$runnerHash
```

両 PC に同じ Runner ハッシュが表示されることを確認します。途中でシェルを開き直した場合は `$kit`、`$runnerHash` などの変数を再設定してください。展開や初期化は繰り返しません。

### 旧版で WorkgroupCannotUseKerberos が出た場合

手順 4 の接続テストで止まり、まだ端末を登録していない場合は、更新した main から ZIP を作り直して両 PC の新しい場所に展開します。既存の作業フォルダーを残す場合は、以降の `$kit` も新しい展開先に合わせます。旧版の `WinRM.ps1` だけを差し替えると実行ファイルの照合に失敗します。

管理 PC の旧ウィンドウ B で `Invoke-PatchKeep device list` を確認します。端末未登録で作業中のジョブがなければ、ウィンドウ A で Ctrl+C を押して管理プロセスを停止します。管理 DB を[バックアップ](phase-2-deployment.md#6-管理-pc-の再起動バックアップと復旧)して手順 3 に進み、手順 4 のウィンドウ A では次だけを実行します。`init` は繰り返しません。

```powershell
$manager = "$env:ProgramFiles\PatchKeep-Manager-Local"
$state = "$env:ProgramFiles\PatchKeep-State"
if ((Test-Path $manager) -or !(Test-Path $state)) { throw 'Check manager and state paths' }
Copy-Item -LiteralPath "$kit\manager" -Destination $manager -Recurse
$pk = "$manager\patchkeep.exe"
& $pk --state $state daemon run
```

ウィンドウ B と以降の Console 起動でも `$manager` に同じ新しいパスを指定します。

## 3. 検証 PC で登録情報を採取する

検証 PC の現地担当者が次を実行します。コンピューター名、SMBIOS UUID、既定の更新サービスの ServiceID を控えます。管理者が確認した FQDN と合わせて管理 PC 側に伝えます。

```powershell
$env:COMPUTERNAME
$uuid = (Get-CimInstance Win32_ComputerSystemProduct).UUID
$uuid
$au = @((New-Object -ComObject Microsoft.Update.ServiceManager).Services | Where-Object IsDefaultAUService)
if ($au.Count -ne 1) { throw 'Check the default AU service' }
$au[0] | Select-Object Name, ServiceID, IsManaged
```

UUID が空、全桁が 0 または F の場合は登録できません。更新サービスが想定と違う場合は配信元を確認してから進めます。

### ローカルアカウントの場合のみ、検証 PC で HTTPS を確認する

管理者 PowerShell で `winrm enumerate winrm/config/listener` を実行し、`Transport = HTTPS`、`Port = 5986` のリスナーを確認します。HTTP しかない場合はここで止めます。[Microsoft の構成手順](https://learn.microsoft.com/ja-jp/troubleshoot/windows-client/system-management-components/configure-winrm-for-https)に従い、管理 PC が信頼する認証局から検証 PC の DNS 名に対するサーバー認証証明書を取得して、検証 PC に HTTPS リスナーを構成してください。管理 PC からの TCP 5986 の接続が許可され、証明書の名前で検証 PC を名前解決できることが必要です。証明書の検証は無効にしません。

検証 PC で次を実行し、証明書の DNS 名と末尾に表示される **64 桁の SHA-256** を管理 PC の担当者に信頼できる経路で伝えます。リスナーの `CertificateThumbprint` 自体は登録に使いません。

```powershell
$listeners = @(Get-ChildItem WSMan:\localhost\Listener | Where-Object { $_.Keys -contains 'Transport=HTTPS' })
if ($listeners.Count -ne 1) { throw 'Expected one HTTPS listener' }
$thumb = (Get-Item -LiteralPath ($listeners[0].PSPath + '\CertificateThumbprint')).Value
$cert = Get-Item -LiteralPath "Cert:\LocalMachine\My\$thumb"
$cert | Select-Object Subject, DnsNameList, NotAfter
$sha = [Security.Cryptography.SHA256]::Create()
try { [BitConverter]::ToString($sha.ComputeHash($cert.RawData)).Replace('-','') }
finally { $sha.Dispose() }
```

## 4. 管理 PC にインストールして検証 PC を登録する

### 管理 PC のウィンドウ A

手順 2 の管理 PC 側のシェルで実行します。管理 DB のフォルダーは `init` が作成します。事前に作らないでください。

```powershell
$manager = "$env:ProgramFiles\PatchKeep-Manager"
$state = "$env:ProgramFiles\PatchKeep-State"
if ((Test-Path $manager) -or (Test-Path $state)) { throw 'Existing installation' }
Copy-Item -LiteralPath "$kit\manager" -Destination $manager -Recurse
$pk = "$manager\patchkeep.exe"
& $pk --state $state init
if ($LASTEXITCODE) { throw 'init failed' }
& $pk --state $state daemon run
```

`init` の結果が `backend = winrm` であることを確認し、表示された `device` を控えます。最後のコマンドは実行したままにします。管理 PC の再起動後は変数を設定し直し、最後の `daemon run` だけを再実行します。

### 管理 PC のウィンドウ B

別の管理者 PowerShell で次を実行します。以降の管理操作はこのウィンドウを使います。入力する UUID は検証 PC の SMBIOS UUID です。

```powershell
$ErrorActionPreference = 'Stop'
$kit = 'C:\PatchKeep-Test'
$manager = "$env:ProgramFiles\PatchKeep-Manager"
$state = "$env:ProgramFiles\PatchKeep-State"
$pk = "$manager\patchkeep.exe"
function Invoke-PatchKeep {
    $out = & $pk --state $state @args
    if ($LASTEXITCODE) { throw "patchkeep failed ($LASTEXITCODE)" }
    $out | Out-String | ConvertFrom-Json
}
$runnerHash = (Get-FileHash -LiteralPath "$kit\runner\patchkeep-runner.exe" -Algorithm SHA256).Hash
$fqdn = (Read-Host 'Target DNS name (not UUID)').Trim()
$name = (Read-Host 'Target COMPUTERNAME').Trim()
$uuid = [guid](Read-Host 'Target SMBIOS UUID')
```

`$fqdn` は検証 PC の DNS 名（例 `pc1.example.test`）、`$name` は検証 PC の `$env:COMPUTERNAME`（例 `PC1`）です。以下の接続テストは **どちらか一方** だけを実行します。

#### ローカルアカウントで接続する場合

手順 3 の証明書と同じ DNS 名を使います。資格情報の画面には検証 PC の `PC1\ユーザー名` とパスワードを入力します。管理 PC のアカウントや Windows Hello の PIN は使いません。

```powershell
$authArgs = @('--authentication', 'https-local')
$certHash = (Read-Host 'HTTPS certificate SHA-256').Trim()
$authArgs += @('--certificate-sha256', $certHash)
& "$kit\scripts\phase0\Test-LabWinRM.ps1" -ComputerName $fqdn -ExpectedComputerName $name -ExpectedUuid $uuid -Profile HttpsNegotiate -Credential (Get-Credential) -CertificateSha256 $certHash -SaveLocalCredential
```

接続後に端末名、UUID、リスナー証明書が一致すると、`%LOCALAPPDATA%\PatchKeep\Credentials\<SMBIOS UUID>.xml` を作成します。[Windows DPAPI](https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.utility/export-clixml?view=powershell-5.1) でパスワードを暗号化するため、管理プロセスは保存時と同じ PC、同じ Windows ユーザーで起動してください。ユーザー名などは読めるため、このファイルを共有したりログに添付したりしないでください。

同じ UUID のファイルは上書きしません。パスワード変更時は管理プロセスを停止し、該当 UUID のファイルだけを保護された場所に退避して接続テストをやり直します。登録済みなら `device add` は繰り返さず、管理プロセスを再開して手順 6 で確認します。証明書やホスト名が変わった場合は登録情報の見直しも必要です。

#### AD の Kerberos で接続する場合

```powershell
$authArgs = @('--authentication', 'kerberos')
& "$kit\scripts\phase0\Test-LabWinRM.ps1" -ComputerName $fqdn -ExpectedComputerName $name -ExpectedUuid $uuid -Profile Kerberos
```

#### 接続テストに成功した端末を登録する

返った `name`、`uuid` と手順 3 の値が一致したら、同じウィンドウ B で次を 1 回だけ実行します。エラーが出た場合は登録に進みません。

```powershell
$registration = Invoke-PatchKeep device add lab01 --host $fqdn --computer-name $name --smbios-uuid $uuid @authArgs --runner-sha256 $runnerHash
$registration.device
Invoke-PatchKeep device list
```

**登録結果の `device` が Runner に設定する ID です。** SMBIOS UUID とは別の値です。新規環境の 1 台目では `init` 時の ID と一致します。2 台目以降も端末ごとに登録結果を使います。

## 5. 検証 PC に Runner をインストールする

検証 PC の手順 3 のシェルで実行します。XCoveryTB の正式手順に従い、導入内容を基準状態に保存できる状態で作業します。次は同梱の設定例から、Windows Update の調査だけを許可する設定を作ります。

```powershell
$root = "$env:ProgramFiles\PatchKeep"
$device = [guid](Read-Host 'Registered device ID')
if (Test-Path $root) { throw 'Existing Runner installation' }
New-Item -ItemType Directory -Path $root | Out-Null
Copy-Item -LiteralPath "$kit\runner\patchkeep-runner.exe","$kit\runner\Provider.ps1" -Destination $root
$config = Get-Content -Raw -LiteralPath "$kit\runner\runner.example.toml"
$config = $config.Replace('DEVICE-ID-FROM-PATCHKEEP-INIT', $device.ToString())
$config = $config.Replace('REGISTERED-COMPUTER', $env:COMPUTERNAME)
$config = $config.Replace('OUT-OF-BAND-VERIFIED-UUID', [string]$uuid)
$config = $config.Replace('# wua_source = "..."', ('wua_source = "' + $au[0].ServiceID + '"'))
[IO.File]::WriteAllText("$root\runner.toml", $config, [Text.UTF8Encoding]::new($false))
Get-Content -LiteralPath "$root\runner.toml"
$setup = "$kit\setup\Register-RunnerTasks.ps1"
& $setup -RunnerSha256 $runnerHash -WhatIf
```

設定値、`enable_changes = false`、登録予定の場所を確認します。設置先には上記 3 ファイルだけを置き、登録スクリプトは外から実行します。所有者やアクセス権の検査で止まった場合は、[設置条件](phase-1-deployment.md#配布物と事前準備)を確認してください。

次の操作で Runner のアクセス権を制限し、受付 DB と要求時に起動する SYSTEM タスクを作成します。

```powershell
& $setup -RunnerSha256 $runnerHash
Get-ScheduledTask -TaskPath '\' -TaskName 'PatchKeep-Probe','PatchKeep-Action' |
    Select-Object TaskName, State, @{Name='User';Expression={$_.Principal.UserId}}
Test-Path "$root\runner.sqlite3"
```

両タスクの実行者が SYSTEM または `S-1-5-18` で、DB の確認結果が `True` であることを確認します。Runner、設定、タスク、WinRM が復元後も使えるよう、製品の正式手順で基準状態に保存します。変更を無効にしたまま手順 6 を行い、復元サイクル後にも同じ調査が成功することを確認します。

## 6. 管理 PC から更新を適用せずに調査する

ウィンドウ B で実行します。正常時は登録した端末の ID、起動 ID、OS 情報、更新候補が取得できます。候補が 0 件でも通信と調査の試験は可能です。

```powershell
Invoke-PatchKeep doctor --device lab01
$before = Invoke-PatchKeep inventory --device lab01
$before | Select-Object device, boot, healthy, interactive_users, pending_reboot
$before.windows | Select-Object computer_name, smbios_uuid, build, ubr, free_bytes
Invoke-PatchKeep scan --device lab01 | ConvertTo-Json -Depth 30
& "$manager\patchkeep-console.exe" --state $state
```

Console の「端末一覧」で `lab01` を選び、「接続診断」「端末情報」「更新候補」を確認します。復元後は同じ端末 ID で起動 ID が変わり、新しい調査結果を取得できれば接続試験は合格です。**ここで終える場合は変更を無効のままにし、計画を実行しません。**

## 7. 許可された 1 台だけで Windows Update を試す

1. 管理 PC のウィンドウ B で次を実行し、開いたファイルを編集します。

   ```powershell
   $policy = "$kit\lab01.toml"
   if (Test-Path $policy) { throw 'Review existing policy' }
   Copy-Item -LiteralPath "$kit\single-device.toml" -Destination $policy
   notepad.exe $policy
   ```

2. `[maintenance_window]` の `start_at` と `end_at` の先頭の `#` を外し、承認された開始・終了日時を `YYYY-MM-DDTHH:MM:SS+09:00` 形式で設定します。`[windows_update]` の `enabled` だけを `true` にします。アプリは空、維持モードは無効のまま保存します。
3. Console の「端末一覧」で `lab01` →「更新計画を作成」を選び、`C:\PatchKeep-Test\lab01.toml` を入力して「候補を調査して計画を作成」を押します。「更新計画」で対象端末、全更新項目、期間、再起動上限、ダイジェストを記録します。対象が空、または許可外の項目が含まれる場合は実行を見送ります。
4. 許可された時間内に検証 PC を製品の正式手順で管理者モードにします。必要な再起動後、管理者権限で `%ProgramFiles%\PatchKeep\runner.toml` の `enable_changes` だけを `true` に変更します。UTF-8（BOM なし）で保存し、ファイルの権限を維持します。すべての利用者をサインアウトさせます。切断したリモートデスクトップのセッションも残さないでください。
5. 管理 PC で再度「接続診断」を行い、正常性が「はい」、ログイン中・再起動待ちが「いいえ」、空き容量が既定で 5 GiB 以上であることを確認します。「更新計画」で内容を再確認し、「この計画を承認」→「実行を予約」をそれぞれ確定します。
6. 「ジョブ」→「確認待ちのみ」で対象を選びます。現地で現在の起動のモードを確認してから「管理者モードを確認」を押し、実際に確認した内容を記録して確定します。**ここから管理プロセスが更新を開始し、必要に応じて再起動します。** 再起動や確認の有効期限（30 分）で再び確認待ちになったら、その起動で確認し直します。

## 8. 保護復帰と合否を確認する

1. 「保護復帰待ち」でイベント履歴の「更新後の検証」（`verified`） と更新後の版、ビルド、UBR を記録します。製品の正式手順で必要な保存を済ませ、「保護復帰に進む」を確定します。保存操作で即座に再起動し、この順序を守れない場合は操作前に中断します。
2. 「許可を回収中」が終わり、「復帰確認待ち」になってから、現地担当者が正式手順で復元モードに戻し、必要な再起動を行います。復元後の新しい起動で保護が有効なことを確認し、「復元モードでの起動を確認」に事実を記入して確定します。
3. 「履歴」で「完了」を確認し、ウィンドウ B で実測値を保存します。ジョブ ID は「ジョブの進捗」から控えた値です。出力先には管理者だけが読める記録用フォルダーを指定してください。

```powershell
$jobId = ([guid](Read-Host 'Job ID')).ToString()
$folder = Read-Host 'Existing evidence folder'
$evidence = Join-Path $folder ("$jobId-" + (Get-Date -Format 'yyyyMMdd-HHmmss'))
New-Item -ItemType Directory -Path $evidence | Out-Null
$result = Invoke-PatchKeep show $jobId
$check = Invoke-PatchKeep verify $jobId
$result.state
$check | Select-Object target_result, protection_attestation_current
$check.observed.windows | Select-Object build, ubr, free_bytes
$check | ConvertTo-Json -Depth 40 | Set-Content -Encoding UTF8 -LiteralPath "$evidence\$jobId-verify.json"
$cursor = 0
while ($true) {
    $page = Invoke-PatchKeep logs $jobId --after $cursor --limit 1
    if (-not $page) { break }
    $event = @($page)[0]
    if ($event.seq -le $cursor) { throw 'Unexpected event sequence' }
    $cursor = $event.seq
    $event | ConvertTo-Json -Depth 40 -Compress |
        Add-Content -Encoding UTF8 -LiteralPath "$evidence\events.jsonl"
}
```

**合格条件**は、同じ端末の新しい起動で保護が有効になり、`state = completed`、`target_result = pass`、確認直後の `protection_attestation_current = true` がそろうことです。更新直後と同じビルドで UBR が下がっていないこと、全目標が残っていることも確認します。記録用フォルダーの下に作成したサブフォルダーに再検証結果とジョブの履歴（`events.jsonl`）が残ります。資産番号、日時、作業者、製品版、保護表示の記録、判定も一緒に保管してください。

試験終了後は、処理中のジョブがないことを確認し、検証 PC の `enable_changes` を `false` に戻します。正式な保存・復元手順を経て設定が維持されることを確認します。Console を閉じても管理プロセスは残ります。終了する場合はウィンドウ A で Ctrl+C を押します。

## 途中で止まったとき

| 状況 | 確認すること |
| --- | --- |
| 管理情報を取得できない | ウィンドウ A のプロセス、両ウィンドウの権限、同じ `--state` を使っているか |
| 端末登録や調査に失敗 | FQDN、短い端末名、SMBIOS UUID、登録時の Runner ハッシュ、タスク 2 件、スクリプトの版と実行ポリシー |
| 通信断、要調査、再計画待ち | 「全件に戻る」で状態とイベント履歴を確認する。再予約や DB の再初期化は行わない |
| 中断したい | 「一時停止」で次の変更を保留する。実行中の処理は強制終了しない。取消後も現地で保護状態を確認する |

続きは[中断・再開・調査](phase-1-deployment.md#中断再開調査)、[実機試験の記録項目](phase-0-validation.md)、[複数端末での試験](phase-2-deployment.md)、[手動確認の画面例](phase-4-manual.md)を参照してください。
