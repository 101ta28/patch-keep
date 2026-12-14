# Phase 2　複数端末の更新と実機試験

管理 PC 1 台と、XCoveryTB を導入した Windows 11 x64 の検証 PC を用意する。先行試験と後続試験には最低 2 台、後続の並列実行を見るには 3 台以上の検証 PC が必要になる。検証機が 1 台の間は単一端末の試験を進められる。

## 1. 管理 PC と検証 PC を準備する

1. [Phase 1 の配布物と事前準備](phase-1-deployment.md#配布物と事前準備)に従い、ZIP の SHA-256 と展開後の `SHA256SUMS` を照合する。配布物は未署名。Windows PowerShell 5.1 の実行条件と、各検証機で許可された操作・時間帯を確認する。
2. 管理 PC に `manager/` のファイルをすべて同じ場所に置き、管理者の PowerShell で次を実行する。初期化は新規環境で 1 回だけ行う。管理 DB はローカル NTFS の復元対象外に置く。

```powershell
$pk = "$env:ProgramFiles\PatchKeep-Manager\patchkeep.exe"
$state = "$env:ProgramFiles\PatchKeep-State"
& $pk --state $state init
& $pk --state $state daemon run
```

3. 管理 PC の別の管理者 PowerShell で ZIP の展開先に移り、次の関数を定義する。端末名、ホスト、SMBIOS UUID は実測値に置き換える。管理者の SID はローカルの Named Pipe で取得する。以下は Kerberos の例。HTTPS の構成は [Phase 1 の登録手順](phase-1-deployment.md#登録事前調査と計画)を参照する。

```powershell
$pk = "$env:ProgramFiles\PatchKeep-Manager\patchkeep.exe"
$state = "$env:ProgramFiles\PatchKeep-State"
function Invoke-PatchKeep {
    $out = & $pk --state $state @args
    if ($LASTEXITCODE) { throw "PatchKeep failed ($LASTEXITCODE)" }
    $out | Out-String | ConvertFrom-Json
}
$runnerHash = (Get-FileHash .\runner\patchkeep-runner.exe -Algorithm SHA256).Hash
Invoke-PatchKeep device add lab01 --host 【FQDN】 --computer-name 【端末名】 --smbios-uuid 【UUID】 --authentication kerberos --runner-sha256 $runnerHash
Invoke-PatchKeep device list
```

4. 各端末について `device add` を 1 回ずつ行う。**各登録結果の device を、その PC の runner.toml に設定する。** 初期化時の UUID は最初の 1 台にだけ割り当てられる。管理 DB は全台で 1 つ。ホスト名、コンピューター名、SMBIOS UUID を重複登録できない。
5. 各検証 PC で [Runner の配置とタスク登録](phase-1-deployment.md#配布物と事前準備)を行う。初回は `enable_changes = false` とし、実際の製品版の保存・復帰手順を確認する。管理 PC で `Invoke-PatchKeep doctor --device lab01`、`inventory --device lab01`、`scan --device lab01` を端末ごとに実行する。名前の代わりに登録 UUID も使える。
6. [Phase 0 の実機検証](phase-0-validation.md)と [Phase 1 の単一端末試験](phase-1-acceptance.md)を先に行う。以降の変更操作は承認済み検証機でのみ実施する。

## 2. グループを作り、配信対象を確認する

`fleet.toml` を複製し、`start_at` と `end_at` にタイムゾーン付きの日時を設定する。初期状態では更新対象が空で、Windows の計画は作成できない。WUA は `[windows_update]` の `enabled = true`、WinGet は [単一端末と同じ指定](phase-1-deployment.md)、個別インストーラーは後述の定義を使う。

```powershell
Invoke-PatchKeep group set lab lab01 lab02 lab03
Invoke-PatchKeep group show lab
$p = Invoke-PatchKeep plan create --group lab --policy .\reviewed.toml
$p.members | Format-Table
foreach ($member in $p.members) {
    Invoke-PatchKeep plan show $member.plan | ConvertTo-Json -Depth 32
}
```

`group set` は指定順でグループ全体を置き換える。作成済みの計画は変わらない。既定では先頭の 1 台が Wave 0、続く 3 台ずつが Wave 1 以降になる。各端末の識別情報、対象と版、配布元、時間帯、再起動上限を確認する。変更が必要なら計画を作り直す。予約前の承認は `plan revoke $p.id` で取り消せる。

## 3. 先行端末を更新してから次の Wave を承認する

変更が許可された検証 PC で Runner の設定を確認し、`enable_changes = true` にする。許可された時間帯に以下を実行する。承認と予約にはグループの計画 ID を使う。

```powershell
Invoke-PatchKeep plan approve $p.id --digest $p.digest
$run = Invoke-PatchKeep run $p.id
$run.jobs | Format-Table
$pilot = $run.jobs | Where-Object wave -eq 0 | Select-Object -First 1
$j = $pilot.job
$device = $pilot.device
Invoke-PatchKeep show $j
```

予約は全台分を一括で確定する。端末ごとの Job ID は `report export` でも確認できる。未承認の Wave は予約済みでも作業モードの確認を受け付けない。

1. 先行機で管理者モードを実際に確認し、その起動に対して次を実行する。確認直後から daemon が処理を進める。

   ```powershell
   $boot = (Invoke-PatchKeep inventory --device $device).boot
   Invoke-PatchKeep confirm $j administrator-ready --boot $boot --note "【この端末で確認した表示】"
   Invoke-PatchKeep logs $j --limit 10
   ```

2. [更新中の再確認と保護復帰](phase-1-deployment.md#承認済みの更新と手動ゲート)に従う。起動情報は毎回 `inventory --device $device` で取得する。管理者モードの再確認、保存・復帰の確認、復元モードで新しく起動した後の `protection-restored` は端末ごとに記録する。保護の切り替えと復帰時の再起動は製品の正式手順に従う。
3. 先行機全台の `state` が `completed` となり、`persistence_verification` が `pass` であることを確認して次の Wave を承認する。

   ```powershell
   $report = Invoke-PatchKeep report export $p.id --format json
   $report.jobs | Format-Table name,wave,state,eligible,offline_since,restored_boot
   Invoke-PatchKeep wave approve $p.id --wave 1
   ```

4. 新しく承認した Wave の各行から `$j` と `$device` を選び直し、手順 1〜3 を繰り返す。前の全 Wave が完了するまで次の Wave は承認できない。期限切れや取り消しで完了できない場合は、残りの予約を端末ごとに確認し、安全な段階で取り消して再計画する。

## 4. 停止、調査、再開

```powershell
Invoke-PatchKeep group pause $p.id
Invoke-PatchKeep report export $p.id --format json | ConvertTo-Json -Depth 20
Invoke-PatchKeep show $j
Invoke-PatchKeep logs $j --after 0 --limit 10
```

停止は指定した配信計画に適用する。送信意図を記録した操作は結果を照合し、次のインストールや再起動を保留する。保護復帰の確認は続けられる。先行機の失敗、認証・署名異常、Provider の失敗や結果不明、通常配信での失敗件数の上限到達などで自動停止する。`stopped`、各行の `diagnostic`、`offline_since` と各 Job のログを確認する。通信断中は実行枠を保持し、受付が不明な更新を再送しない。

[端末別の調査手順](phase-1-deployment.md#中断再開調査)で原因を確認し、必要に応じて `resolve` を使う。要調査・再計画待ちが残っている間はグループを再開できない。再開できることを確認して `Invoke-PatchKeep group resume $p.id` を実行する。個別の `pause` や次の Wave の承認待ちは解除されない。

### 並列数と計測

`[execution]` の `pilot_devices`、`wave_size`、`failure_threshold` で先行台数、後続の台数、停止する失敗件数を設定する。`max_parallel_devices` は同時実行中の端末、`max_parallel_downloads` は取得を含むインストール、`max_parallel_reboots` は更新に伴う再起動の上限。管理 DB 内の未照合の操作を数え、新しい操作の計画に指定された上限と比較する。取得と適用が一体のため、取得枠はインストール結果を照合するまで保持する。`max_download_attempts` は WUA と個別インストーラーの一部の一時的な接続エラーに限り、初回込みで 1〜5 回。適用処理は再試行しない。

```powershell
& $pk --state $state report export $p.id --format csv | Set-Content -Encoding UTF8 .\result.csv
& $pk --state $state report export $p.id --format json | Set-Content -Encoding UTF8 .\result.json
```

時刻は UTC の Unix 秒。`elapsed_seconds` は計画作成から最終イベントまでの秒数で、待機時間を含む。`operator_events` はその端末に記録した承認・手動確認・例外対応の件数。グループの承認が各行に記録されるため、実際の操作回数との比較では一括承認の重複を除く。CSV は文字列の先頭が数式として評価され得る場合にアポストロフィを付ける。

## 5. 個別の MSI／EXE を登録する

管理者がメーカーの正式手順で無人実行、再起動抑制、マシン単位の検出方法を確認した製品だけを扱う。ZIP の `packages/installer.example.toml` の値をすべて確認・置換し、同じ `[[installers]]` 定義を管理側のポリシーと対象の `runner.toml` の末尾に追加する。例のままでは検証に失敗する。WinGet と同じアプリの重複指定は避ける。

- `version` はレジストリの DisplayVersion と一致する 2〜4 要素の数値版を指定する。HKLM の 32／64 ビットのアンインストール登録から一致する 1 件を確認する。未導入、曖昧な版、ダウングレード、更新で検出キーが変わる製品は対象外とする。
- `artifact.url` は HTTPS で直接取得できる `.msi` または `.exe` の URL とする。リダイレクト、認証情報、クエリ、任意のローカルパスは使用できない。`sha256` は信頼できる経路で入手した 64 桁のハッシュ、`expected_publisher` は署名証明書の Subject 全体を指定する。対象機で署名と証明書チェーン、失効状態を確認できることが必要。Runner は権限を制限した設置先に一時保存し、検証から終了までファイルの書き込みと差し替えを禁止する。
- MSI は同じ ProductCode を使う更新に限り、`msiexec /i` と `/qn /norestart` を使用する。3010 は再起動要求、1641 は予期しない再起動開始として結果の調査を求める。
- EXE は `installer_type = "exe"`、検出は `method = "uninstall_key"` とし、`product_code` を `uninstall_key = "【製品の登録キー名】"` に置き換える。引数は `/quiet`、`/silent`、`/verysilent`、`/S`、`-silent` のいずれかと、`/norestart` または `-norestart` の順で 2 個だけ指定できる。メーカーが明記した組み合わせだけを使う。`success_codes` とそのうち再起動が必要な `reboot_codes` は製品ごとに設定する。

## 6. 管理 PC の再起動、バックアップと復旧

通常の再起動では同じアカウントと同じ管理ディレクトリで `& $pk --state $state daemon run` を起動する。自動起動の登録は行わない。別のシェルで `Invoke-PatchKeep status` と `Invoke-PatchKeep report export 【配信計画ID】` を確認する。既存の Job を再予約しない。

### バックアップ

```powershell
$b = Invoke-PatchKeep backup
$copy = Join-Path $state $b.file
Get-FileHash -Algorithm SHA256 -LiteralPath $copy
```

稼働中の管理 DB から `VACUUM INTO` で一貫したスナップショットを作り、整合性と外部キーを検査する。出力は管理ディレクトリ内の `backup-UUID.sqlite3`。日時、ハッシュ、配布物の版、稼働中の Job、端末の対応表を記録し、バックアップを権限の制限された別媒体に保管する。Runner の受付 DB や実際の端末状態は含まれない。

進捗ログを整理する場合だけ `Invoke-PatchKeep archive-progress --keep-days 90` を実行する。検査済みバックアップを作った後、終了した Job の指定日数より古い `runner_progress` と `awaiting_protection_confirmation` を管理 DB から取り除く。実行中の Job、承認、状態遷移、検証結果は保持する。バックアップの保持期間は組織の規程に従う。

### 障害からの復旧

1. 旧 daemon を停止し、並行して起動しない。対象 PC との通信を切り離した環境で作業する。既存の管理ディレクトリを保全し、バックアップ取得後に送信された可能性のある操作を端末ごとに調査する。
2. バックアップのハッシュを照合する。同じ版の管理 CLI で新規の復旧用ディレクトリを `init` し、daemon はまだ起動しない。新規の空の `manager.sqlite3` を別名で保管し、検査済みバックアップを `manager.sqlite3` としてコピーする。旧 DB のジャーナルを混在させない。所有者とアクセス権を確認する。
3. 隔離したまま復旧先で daemon を起動し、`device list`、`status`、`show`、`logs`、`report export` を照合する。配信中のグループと未完了 Job を停止する。バックアップ以後の更新が判定できない場合は接続を戻さず調査を続ける。Runner の履歴を初期化しない。
4. 管理側の送信意図、Runner の受付、起動、インベントリと保護モードを照合できる状態で接続を戻す。必要な調査とモード再確認を終えてから再開する。古いバックアップの承認を新しい作業に流用しない。

Phase 1 の管理 DB は初回にスキーマ 1 から 2 に移行する。移行前に旧 daemon を停止し、未完了 Job を解決して、停止中の管理ディレクトリ全体を保全する。移行後の DB は旧版で開かない。登録済みの Runner ハッシュは移行で変更されない。新しい Runner を試す場合は別の検証環境で新規登録し、旧管理 PC からの配信がないことを確認する。

## 7. 別 PC での受入試験

以下はすべて実機では **未実施**。試験ごとに対象端末、OS と製品版、ポリシー、承認者、日時、期待結果、実測、判定と証拠を記録する。配信前後の JSON、端末別のログ、復元後の製品表示を保存する。

| 試験 | 確認すること |
| --- | --- |
| 先行成功 | 先行機の復元後検証が済むまで Wave 1 を承認できず、承認前は後続の更新が始まらない |
| AC-20 | 先行機で更新失敗または復元後の未達を確認し、管理 PC 再起動後も後続に送信意図がない |
| AC-17 | 隔離した試験環境でハッシュ不一致、署名不正、署名者不一致を個別に再現し、実行前に拒否する |
| MSI／EXE | 許可済み製品の終了コード、再起動要否、更新後と保護復帰後の版が期待どおりになる |
| 通信断 | 更新受付後に管理通信が切れても、再接続後に同じ Action ID の結果を回収し、二重実行しない |
| 停止と復旧 | グループ停止後に実行中の処理を照合し、新しい操作を保留する。隔離環境でバックアップを復旧できる |
| 並列負荷 | 先行 1 台から始め、後続を許可台数まで段階的に増やす。送信意図と照合時刻から同時更新数・再起動数を調べる。帯域、CPU、所要時間、手動介入回数を記録し、従来の手動運用と比較する |

開発環境では模擬端末での自動試験を実施した。3 台での先行成功・失敗、並列更新と通信断、5 台での停止件数と後続保留、8 台での並列上限とバックアップの読み戻しを確認した。PowerShell 7 では模擬 Provider の試験を行い、Windows PowerShell 5.1 では構文を確認した。実際のインストーラーの起動や XCoveryTB の操作は行っていない。
