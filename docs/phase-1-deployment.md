# 別 PC での Phase 1 検証

対象は管理 PC と、XCoveryTB を導入した専用の Windows 11 x64 検証 PC 各 1 台。以下の手順には端末への導入、更新、再起動を伴う箇所がある。実施者は対象機、時間帯、許可された操作を記録し、許可を得た箇所だけを実行する。技術検証の前提と実機の判定欄を先に確認する。[Phase 0](phase-0-validation.md)・[Phase 1 受入試験](phase-1-acceptance.md)

## 配布物と事前準備

ZIP の `manager/` は管理 PC 用、`runner/` は対象 PC 用。外部から受領した場合は、信頼できる別経路で ZIP の SHA-256 を照合する。展開後、PowerShell で次を実行すると、各ファイルを同梱の一覧と照合できる。Windows PowerShell 5.1 でスクリプトを実行できること、組織の実行ポリシーとコードの配布方法が整合することを担当者が確認する。今回の配布物に Authenticode 署名は付いていない。署名必須の環境では、組織で承認した署名済みスクリプトを用いて実行ファイルをビルドし、同じ内容のスクリプトを同梱する。

```powershell
Get-Content -LiteralPath .\SHA256SUMS | ForEach-Object {
    $hash, $relative = $_ -split '  ', 2
    if ((Get-FileHash -Algorithm SHA256 -LiteralPath $relative).Hash -ne $hash) {
        throw "配布ファイルの内容が異なります $relative"
    }
}
```

1. 対象 PC の資産番号、FQDN、コンピューター名、SMBIOS UUID、XCoveryTB 製品版、正式なモード切替・保存・再起動手順を管理者が別経路で確認する。管理 PC の保存先は復元対象外のローカル NTFS とする。
2. 管理 PC で `manager/patchkeep.exe`、`WinRM.ps1`、`State.ps1` を、管理者が保護した同じディレクトリに置く。以下は昇格した 64 ビット PowerShell での例。新しい保存先を一度だけ初期化し、表示された `device` の UUID を控える。

   ```powershell
   $pk = "$env:ProgramFiles\PatchKeep-Manager\patchkeep.exe"
   $state = "$env:ProgramFiles\PatchKeep-State"
   & $pk --state $state init
   & $pk --state $state daemon run
   ```

3. 検証 PC で、保護された `%ProgramFiles%\PatchKeep` に `patchkeep-runner.exe`、`Provider.ps1`、編集済みの `runner.toml` を置く。設定例 `runner.example.toml` に、上で発行した device、確認済みのコンピューター名、UUID を記入する。初回は `enable_changes = false`。WUA を調べる場合は対象 PC の既存の既定 AU サービス GUID を指定する。WinGet は、事前に検証した 64 ビット Windows PowerShell 用 Microsoft.WinGet.Client の版、許可したアプリの正確な ID、source 名・URL、HKLM のアンインストールキー名を指定する。該当アプリは既にマシン単位でインストールされている必要がある。
4. 検証 PC の設定変更が許可されたら、上記 3 ファイルの所有者・DACL と SHA-256 を確認する。設置先の所有者は Administrators、SYSTEM または TrustedInstaller とし、標準ユーザーが書き込める場所は使用しない。登録用スクリプトはこのディレクトリの外に置く。対象 PC で昇格して `Register-RunnerTasks.ps1 -RunnerSha256 <照合済みのRunnerハッシュ> -WhatIf` を実行する。確認後、同じ引数から `-WhatIf` を外すと受付 DB と、要求時のみ起動する SYSTEM タスク 2 件を作る。既存タスクと定義が異なる場合は停止する。製品の正式手順で Runner、設定、タスク、WinRM を復元後も利用できる基準状態に含め、P0-10 で確認する。
5. 管理 PC の daemon を実行する Windows アカウントが、対象 PC の既存の WinRM 構成で認証・認可されることを確認する。AD では Kerberos と登録済み FQDN、HTTPS Negotiate では信頼済み HTTPS リスナーとサーバー名・証明書を使用する。HTTPS の場合は受領済みリスナー証明書の DER の SHA-256 も登録する。

## 登録、事前調査と計画

管理 PC の別の昇格した PowerShell で、同じ `$pk` と `$state` を設定する。以下の関数は CLI のエラーで停止し、成功時に JSON を返す。`--state` での操作者は Windows の SID から記録する。

```powershell
function pk {
    $result = & $pk --state $state @args
    if ($LASTEXITCODE -ne 0) { throw "patchkeep failed ($LASTEXITCODE)" }
    $result | Out-String | ConvertFrom-Json
}
pk device add lab01 --host <FQDN> --computer-name <短い端末名> --smbios-uuid <UUID> --authentication kerberos --runner-sha256 <SHA256>
pk device list
pk doctor
pk inventory
pk scan
```

`<…>` は登録値に置き換える。管理プロセスのアカウントで HTTPS に接続する場合は `--authentication https-negotiate --certificate-sha256 <SHA256>` を使う。検証 PC のローカルアカウントを指定する場合は、[資格情報の保存と https-local での登録](phase-4-install.md#ローカルアカウントで接続する場合)に従う。ホスト名・UUID・Runner の内容が変わったときは、既存 Job の調査を先に行う。

同梱の `single-device.toml` を複製し、承認予定の時間帯をタイムゾーン付き RFC 3339 で指定する。WUA を使う場合は `[windows_update]` の `enabled = true`、アプリを使う場合は `[applications]` の `packages` に次のように指定する。

```toml
packages = [{ id = "Vendor.Application", source = "winget", target = "2.0.1" }]
```

`latest-at-plan` は計画作成時に具体的な版に解決する。アプリの target、source、machine スコープ、WUA の UpdateID・revision・bundle、除外項目、作業時間、再起動上限を確認する。

```powershell
$p = pk plan create --policy .\lab01.toml
pk plan show $p.plan.id
```

## 承認済みの更新と手動ゲート

1. 実機の変更が別途許可された時間帯に、対象 PC の管理者がレビュー済み設定で `enable_changes = true` にする。CLI の `plan approve` で計画内容を承認し、`run` でログイン状態・空き容量・保留再起動などを再調査して端末を予約する。daemon はモードの確認を待つ。

   ```powershell
   pk plan approve $p.plan.id --digest $p.digest
   $j = (pk run $p.plan.id).id
   pk show $j
   ```

2. 正式手順で管理者モードにした後、必要な再起動を終え、その起動での表示を確認する。`$boot` は確認した起動の値を使う。確認と同時に daemon が承認済み更新を開始できる。維持モードの場合は、製品で保存手順を確認済みであり、Plan の `allow_maintenance_mode_updates` を明示的に許可した場合に限り `maintenance-ready` を選ぶ。

   ```powershell
   $boot = (pk inventory).boot
   pk confirm $j administrator-ready --boot $boot --note "検証機の管理者モード表示を確認"
   pk show $j
   pk logs $j --after 0 --limit 10
   ```

3. daemon が同じ Action の受付と実状態を照合する。承認済みの更新に再起動要求があれば、範囲内で再起動して新しい起動を確認する。起動変更や手動確認の期限切れで `awaiting_maintenance` になったら、モードを現地で確認してその起動に対して再度 `confirm` する。
4. `awaiting_protection_restore` で `verified` イベントの全目標、build/UBR、保留再起動、ヘルスを確認する。管理者が正式手順を実施し、現在の起動で最終確認できる段階で `commit-and-restore` を記録する。維持モードでは製品側の保存完了後に `saved-and-restore` を記録する。CLI はこの確認で変更の許可を終了する。復元モードへ戻る再起動は担当者が正式手順に従って行う。保存操作が即時再起動する製品構成など、ゲートとの順序を確認できない場合はそこで中断する。
5. 復元モードで新しく起動した同一端末で保護表示を確認する。製品が要求する復元サイクルを終えてから、次を実行する。`completed` の根拠は人によるモード確認と、その起動で機械的に採取した更新・ヘルスの実測値である。

   ```powershell
   $boot = (pk inventory).boot
   pk confirm $j protection-restored --boot $boot --note "復元モードでの新しい起動と製品の表示を確認"
   pk show $j
   pk verify $j
   ```

## 中断、再開、調査

- 表示用 CLI を閉じても daemon と、既に開始した対象 PC のタスクは独立している。管理 PC の再起動後は同じ状態ディレクトリで `daemon run` を再起動する。`status`、`show <job>`、`logs <job> --after <seq>` で継続位置を確認する。`logs --follow` は JSON Lines を出すため、上の関数を通さず `& $pk --state $state logs $j --follow` を使う。購読を閉じても更新は継続する。
- `pause` は次の変更を保留する。`resume` は照合から再開する。`cancel` は実行中の処理を強制終了せず、受付と結果が判明した安全な境界で停止する。通信断の間に取り消した場合は、管理側が要求を保存し、対象側の許可を回収できるまで端末を予約する。`cancelling` は回収待ちを表す。再接続期限を超えたら `needs_attention` へ移る。再接続後に `resolve` で照合を再開すると許可を回収する。予定再起動後のモード再確認待ちからも取り消せる。保護モードの復帰は担当者が確認する。
- 新規候補や対象の差し替わりで `awaiting_replan` になったときは、先行 Job のログと保護状態を確認し、`resolve <job> --close --boot <boot> --note <調査結果>`。次の `plan create --policy <file> --after-job <先行job>` で関連付け、新しいダイジェストを承認する。
- `needs_attention` は端末の予約を保持する。`resolve` は現在の端末・起動・受付と調査理由を再照合する。実行有無が不明な Action は終了扱いにできない。受付 DB の消失や WinRM・Runner の消失ではログを保存し、現地で処理・保護の状態を確認する。DB の削除や別 Job の投入で調査を打ち切らない。
