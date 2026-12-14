# PatchKeep Console の使い方

管理 PC で端末を選び、更新計画の作成、承認、実行、復元後の確認までを追跡できます。Console は同じフォルダーの `patchkeep.exe` を呼び出します。同じ ZIP に入っている `manager` のファイルをまとめて配置してください。

![模擬端末の状態と選択した端末の詳細](phase-3-console.png)

## 模擬端末で試す

Windows x64 版の検証用 ZIP を展開し、展開先で PowerShell を開きます。以下の例では一時フォルダーに新しい管理 DB を作成します。実機には接続しません。

```powershell
$dir = (Resolve-Path .\manager).ProviderPath
$lab = Join-Path $env:TEMP ("patchkeep-" + [guid]::NewGuid())
& "$dir\patchkeep.exe" --lab $lab init
& "$dir\patchkeep-console.exe" --lab $lab
```

1. 「端末一覧」で模擬端末を選び、「更新計画を作成」を押します。模擬端末 1 台なら、ポリシー欄を空にすると作業時間が 30 分の計画を作成できます。
2. 「更新計画」で対象、更新内容、作業時間を確認して承認します。実行操作は別に行います。
3. 「ジョブ」で進捗を開きます。手動確認では起動 ID と確認内容を照合し、確認したことを記入します。
4. 同じ PowerShell で下記を実行すると、管理プロセスがジョブを進めます。模擬端末側の更新完了や再起動は、それぞれ該当する段階で CLI の `mock finish`、`mock boot` を使って再現します。

```powershell
& "$dir\patchkeep.exe" --lab $lab daemon run
```

## 管理 PC から登録済みの端末を操作する

配布物は未署名です。[Phase 2 の導入手順](phase-2-deployment.md)に従ってハッシュの照合、管理 DB の初期化、端末とグループの登録、ポリシーの準備を済ませます。Runner を入れ替える場合は、登録した SHA-256 と配布するバイナリが一致することを確認してください。

管理者の PowerShell で管理プロセスを起動します。すでに起動している場合は、そのまま使用します。

```powershell
& "$env:ProgramFiles\PatchKeep-Manager\patchkeep.exe" --state "$env:ProgramFiles\PatchKeep-State" daemon run
```

別の管理者 PowerShell で、ポリシーのパスを実際の値に置き換えて起動します。`--policy` は計画作成画面の初期値です。管理プロセスは Named Pipe で接続したユーザーの SID を記録します。

```powershell
& "$env:ProgramFiles\PatchKeep-Manager\patchkeep-console.exe" --state "$env:ProgramFiles\PatchKeep-State" --policy "【ポリシーの絶対パス】"
```

- 「端末一覧」で端末情報や更新候補を調べます。グループ配信では各端末の計画を確認し、先行端末の結果を見て次の Wave を承認します。
- 「ジョブ」で手動確認が必要になったら、対象端末でモードや保護の状態を確認してから記録します。Console は XCoveryTB のモードを切り替えません。
- 異常があれば「イベント履歴」でエラーと直前の操作を確認します。終了したジョブは「履歴」で参照できます。

一覧は約 5 秒ごとに更新されます。Console を閉じても管理プロセスは動き続けます。同じ管理 DB を指定して開き直すと、現在の進捗と履歴を確認できます。

## 検証範囲

Windows x64 で起動と応答を確認しました。Phase 2 で承認した模擬グループ計画を Phase 3 で読み込み、承認者とダイジェストを維持したまま 2 台分のジョブを予約できました。Linux の模擬環境では計画作成、承認、実行、手動確認、エラー表示、履歴を画面から確認しました。WinRM と XCoveryTB を使った更新・再起動・保護復帰の実機試験は未実施です。
