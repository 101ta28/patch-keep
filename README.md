# PatchKeep

PatchKeep は XCoveryTB で保護された Windows 11 端末の更新を管理するエンジン、CLI、GUI です。管理 PC で端末をグループにまとめ、先行端末の保護復帰と更新の永続性を確認してから、後続の Wave を承認できます。Windows Update、WinGet、管理者が事前に定義した MSI／EXE に対応します。初期設定では対象 PC を変更できません。XCoveryTB を含む実機試験は未実施です。

**実機で初めて試す場合は、[インストールから復元後の確認まで](docs/phase-4-install.md)を参照してください。** 管理 PC と検証 PC を 1 台ずつ用意します。更新を適用せずに接続と調査まで試せます。検証 PC のローカルアカウントを使う場合は、[WinRM HTTPS の確認](docs/phase-4-install.md#ローカルアカウントの場合のみ検証-pc-で-https-を確認する)から `https-local` での登録へ進みます。

- [Phase 4 の手動確認と端末調査](docs/phase-4-manual.md)・[確認待ちの画面例](docs/phase-4-manual.png)
- [Phase 3 の PatchKeep Console を起動する](docs/phase-3-console.md)・[画面例](docs/phase-3-console.png)
- [Phase 2 の導入・配信・復旧・実機試験](docs/phase-2-deployment.md)
- [単一端末の導入と CLI](docs/phase-1-deployment.md)・[Phase 1 の試験結果](docs/phase-1-acceptance.md)・[Phase 0 の検証表](docs/phase-0-validation.md)

実機に接続せず復旧動作を試すには、下記の `--lab` を使用します。

## ビルドと検証

Rust 1.100.1 と Cargo.lock を使用します。Windows x64 では MSVC の C++ ビルドツールと Windows SDK（fxc.exe を含む）が必要です。Linux で GUI もビルドする場合は C コンパイラ、pkg-config、Fontconfig、XCB、xkbcommon、xkbcommon-x11 の開発用パッケージを用意します。SQLite はバイナリに組み込みます。

```sh
cargo build --workspace --locked
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

CLI とエンジンだけをビルドする場合は `cargo build --locked` を使います。

Windows x64 の検証用 ZIP は、Windows x64 の開発環境で `cargo build --workspace --release --locked` の後、`python scripts/phase1/package.py --phase phase4` で `target/phase4/patchkeep-windows-x64.zip` を作成できます。対象 PC 側では x64 の MSVC ランタイム（VCRUNTIME140.dll）を利用します。

## Mock CLI で復旧を試す

以下はリポジトリ直下で実行する PowerShell の例です。検証ごとに新しいディレクトリを使用します。管理 DB と模擬 Runner の DB はこの中に作成されます。CLI の標準出力は JSON です。終了コード 0 はコマンドの処理成功を表します。Job の判定は `state`、検証結果は `logs` で確認します。

```powershell
$exe = (Resolve-Path .\target\debug\patchkeep.exe).ProviderPath
$lab = Join-Path ([IO.Path]::GetTempPath()) ("patchkeep-" + [guid]::NewGuid())
function pk {
    $result = & $exe --lab $lab @args
    if ($LASTEXITCODE -ne 0) { throw "patchkeep failed ($LASTEXITCODE)" }
    $result | Out-String | ConvertFrom-Json
}

pk init
pk inventory
pk scan
$p = pk plan create --window-minutes 30
pk plan show $p.plan.id
# 表示された端末、2 件の模擬更新、作業時間、再起動上限を確認する
pk plan approve $p.plan.id --digest $p.digest --actor lab-reviewer
$j = (pk run $p.plan.id).id
pk confirm $j administrator-ready --boot 1 --actor lab-operator --note "模擬端末の管理者モードを確認"

pk mock lose-next-reply
pk step $j                  # 送信意図を保存。模擬 Runner が受付後に接続を切る
pk mock finish              # 切断中に模擬端末側で OS 更新が終了
pk step $j                  # installing のまま通信断を記録
pk mock reconnect
pk daemon run --once        # 新しい管理プロセスで受付とインベントリを照合
pk step $j                  # 再起動意図を保存して rebooting へ
pk mock boot
pk step $j                  # 起動の変化を確認、モードの再確認待ち
pk confirm $j administrator-ready --boot 2 --actor lab-operator --note "再起動後の管理者モードを確認"

pk step $j                  # 承認した模擬アプリの更新を開始
pk mock finish
pk step $j                  # 更新結果を回収
pk step $j                  # 全目標を再観測、verified を記録
pk confirm $j commit-and-restore --boot 2 --actor lab-operator --note "模擬保存を確認、復元復帰の起動に進む"
pk mock boot                # 消失試験では、この 1 行を pk mock restore-with-loss に変更
pk confirm $j protection-restored --boot 3 --actor lab-operator --note "復元モードでの新しい起動を確認"
pk step $j
pk logs $j
```

正常系では `persistence_verification` が `pass`、Job は `completed` になります。消失試験では同じ計画に対して実測値が空になり、`fail` と `needs_attention` が記録されます。両方の監査記録の抜粋を保存しています。[Mock の実行記録](docs/evidence/mock-validation.json)

## 中断後の操作

- 管理プロセスを継続して動かす場合は別の端末で `patchkeep --lab <同じディレクトリ> daemon run` を起動します。1 秒間隔で未完了 Job を照合します。この場合、上の例の `step` と `daemon run --once` は管理プロセスが担当します。`mock finish` と `mock boot` は模擬端末側の操作です。
- 管理プロセスが終了したら同じディレクトリで再起動します。`status` で予約中の Job、`show <job>` でチェックポイント、`logs <job>` で送信意図・受付・手動確認・検証値を確認できます。
- `pause <job>` は次の新規操作を保留します。開始済みの処理は結果を回収し、`resume <job>` 後に次の照合へ進みます。`cancel <job> --actor <操作者>` は実行中の Action を照合し、安全な停止点で Job を取り消します。
- 結果不明や永続性検証失敗時は端末の予約を保持します。`needs_attention` の調査には既存の DB とログを残してください。手動調査後は `resolve` で受付・実状態と調査結果を記録できます。別の模擬試験は新しいディレクトリで開始できます。

設計判断と実機統合へ進む条件は [ADR 0001](docs/adr/0001-phase-0.md) 、[ADR 0002](docs/adr/0002-durable-mock.md)、[ADR 0003](docs/adr/0003-single-device-windows.md) に記録しています。
