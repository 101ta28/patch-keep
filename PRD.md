# PRD: PatchKeep — Windows Update & Software Maintenance Engine

- 製品名: PatchKeep
- リポジトリ名: `patch-keep`
- CLI コマンド名: `patchkeep`
- 文書バージョン: 0.2
- 作成日: 2026-12-07
- 更新日: 2026-12-09
- 対象: Codex による設計・実装・検証
- 初期成果物: GUI 非依存の更新エンジン、CLI、対象 PC 用 Runner、導入・検証手順

## 0. Codex への開発指示

本書を製品要件と実装上の制約として扱い、Phase 0 の技術検証から段階的に実装すること。既存リポジトリにコードがある場合は、先に `AGENTS.md`、既存実装、依存関係、テストを確認し、既存の設計と整合させること。

- GUI の実装を先行させない。CLI から更新エンジンの主要機能を利用できる状態を作る。
- Windows 固有の処理には Microsoft またはベンダーが公開・サポートする手段を優先する。
- 技術選定の検証結果に応じて実装手段を変更してよいが、安全要件・受入基準を緩和してはならない。変更理由、代替案、影響を ADR に記録する。
- 実機、認証情報、XCoveryTB の仕様が確認できない場合は、Mock、単体テスト、検証用スクリプト、実機確認手順を整備する。未検証の項目を動作確認済みと記載しない。
- 開発環境から本番 PC の設定変更、更新、再起動、XCoveryTB の操作を無断で行わない。実機試験は明示的に指定された検証端末とメンテナンス時間内に限定する。
- 実行結果の不明な処理を無条件で再試行しない。安全に続行できない場合は停止し、理由と必要な確認を記録する。
- 重要な状態遷移、エラー処理、異常系のテストを実装と同時に追加する。

## 1. 背景と目的

### 1.1 背景

XCoveryTB により復元管理されている複数の Windows 11 PC に対し、Windows Update、一般ソフトウェア、ドライバー等の更新を個別に手作業で行う必要がある。更新に伴う再起動、複数回の更新検索、バージョン確認、復元モードへの復帰、更新内容の永続性確認が運用負荷となっている。

### 1.2 目的

管理 PC から複数の対象 PC の状態を把握し、承認済みの更新を計画・実行・検証できる更新エンジンを開発する。XCoveryTB の操作は当面人間が担当し、その前後を含む一連の更新作業を自動化または半自動化する。

単にインストーラーが正常終了したことではなく、保護を復帰した後の端末が目標状態を満たしていることを、取得可能な証拠と管理者の確認記録によって判定する。

### 1.3 成功指標

| 指標 | 目標 |
| --- | --- |
| 手動作業 | 正常系では対象 PC の個別の更新実行・進捗監視・再起動操作を不要とする |
| 検証可能性 | 完了判定した全 Job に、更新後および復元モード復帰後の検証記録がある |
| 障害耐性 | GUI/CLI 終了、通信断、管理 PC 再起動、対象 PC 再起動から安全に復旧できる |
| 重複実行防止 | 結果不明のインストールを自動で二重起動しない |
| 安全性 | 未承認更新、モード不明、利用者ログイン中、時間外の新規更新・再起動を開始しない |
| 運用負担 | 既存の手動運用との所要時間・介入回数を Phase 2 で比較できる |

作業時間の削減率や対象台数の上限は、実測前に固定しない。

## 2. 前提・制約・対象範囲

### 2.1 確定している前提

- 対象 PC の OS は Windows 11。
- 対象 PC は XCoveryTB によって管理されている。
- 利用環境では維持モードで Windows Update を実施可能。ただし、管理者モードを用いた更新が適切である。
- したがって XCoveryTB のアンインストール・再インストールを通常の更新手順には含めない。
- 将来的な GUI として GPUI / GPUI Kit を想定するが、更新エンジンはこれらに依存しない。

### 2.2 設計上の仮定（Phase 0 で確認）

- 初期対応アーキテクチャは Windows 11 x64。ARM64 は初期対象外とする。
- 管理 PC は Windows 環境とし、管理対象へ LAN 経由で接続できることを想定する。
- 管理 PC 上の状態 DB・ログは XCoveryTB の復元対象外、または正式に認められた永続ストレージに配置できることを必須とする。
- 台数、Windows 11 のエディションとビルド、AD ドメイン参加の有無、認証方式、WSUS 等の構成、プロキシ、対象ソフトウェア一覧は未確定。設定可能な設計とする。
- WinRM および Runner を復元後も利用できる基準状態へ組み込めることを前提とする。導入は正式な XCoveryTB の手順で行う。
- XCoveryTB の正確な製品バージョン、モード取得・変更 API/CLI、保存操作、復元モード復帰手順は未確認。外部制御手段の存在を仮定しない。

### 2.3 初期リリースの対象

| 区分 | 対象 |
| --- | --- |
| 端末管理 | 明示登録、接続確認、端末識別、OS・ハードウェア・ソフトウェア情報取得 |
| OS 更新 | 承認された Windows 11 のセキュリティ更新・品質更新等 |
| アプリ更新 | 許可リストに登録されたマシン単位のアプリケーション |
| 個別インストーラー | 事前定義・承認された MSI / EXE の無人更新（Phase 2） |
| 実行管理 | 更新計画、承認、排他、進捗、再起動、再開、検証、監査ログ |
| 復元連携 | 管理者によるモード変更・保存・保護復帰の確認ゲート |
| 操作 | CLI。後から GPUI 等で同じ API を利用可能 |

Chrome、7-Zip、Adobe Acrobat、OBS Studio などは Provider の候補例であり、本環境の必須更新対象として確定していない。

### 2.4 初期リリースの対象外

- GPUI / GPUI Kit による GUI、Web 管理画面、クラウド管理サービス。
- XCoveryTB の非公開 API、GUI 自動操作、ドライバーの解析等によるモード変更の自動化。
- 自動ロールバック、OS 再展開、イメージ配信、無断の復元ポイント変更。
- Windows の機能更新（バージョンアップ）、プレビュー更新、ドライバー・ファームウェアの自動一括更新。
- ユーザー単位のアプリ、認証必須または対話必須のゲームクライアントの完全自動更新。
- 任意のリモートコマンド実行機能、LAN 全体の自動探索、RDP 操作、WOL、自動シャットダウン。
- 独自の常駐 Windows サービスによる対象端末管理（必要性が実証された場合に再検討）。

## 3. 設計原則

1. GUI 非依存: 更新ロジック、永続化、通信、UI を分離する。
2. 宣言的な目標状態: 承認された更新識別子やバージョンを目標として扱う。
3. Reconciliation: 各処理前後と復旧時に実状態を調査し、次の安全な処理を決める。
4. 冪等性: 同一 Action の再受付は重複処理を起こさない。ただし、インストーラー自体の完全な冪等性は仮定しない。
5. 再開可能性: 再起動や通信断を通常の運用事象として扱い、永続化された状態を基に復旧する。
6. 明示的な承認: 計画、メンテナンス開始、保護復帰に必要な確認を記録する。
7. Fail closed: 状態不明・権限不足・署名不正・実行結果不明等の場合は、危険な操作を開始しない。
8. 証拠に基づく完了: インストール成功、動作確認、永続性確認を別々に管理する。

## 4. システム構成

```mermaid
flowchart TB
    CLI[patchkeep CLI] --> IPC[Local IPC / Named Pipe]
    GUI[PatchKeep Console - Future] -.-> IPC
    IPC --> ORCH[Orchestrator]
    ORCH --> ENGINE[Planner / Scheduler / Reconciler]
    ENGINE --> DB[(SQLite)]
    ENGINE --> TRANS[WinRM Transport]
    TRANS --> R1[Runner / PC-001]
    TRANS --> R2[Runner / PC-002]
    TRANS --> RN[Runner / PC-N]
    R1 --> WUA[Windows Update Agent]
    R1 --> WG[Microsoft.WinGet.Client]
    R1 --> INST[Approved Installer]
    R1 --> REC[Manual Recovery Adapter]
```

### 4.1 管理 PC

- `Orchestrator`: 独立プロセス。ジョブ生成、実行予約、承認、状態遷移、監視、再起動判断を管理する。
- `Planner`: Policy と端末の実測状態から、端末単位の更新計画を生成する。
- `Scheduler`: 並列数、メンテナンス時間、配信 Wave、失敗時停止を管理する。
- `Reconciler`: 記録された状態と現実の状態を比較し、再開・再試行・停止を決める。
- `State Store`: SQLite。端末、計画、Job、Action、実行履歴、承認、検証結果の正本。
- `Transport`: WinRM を利用した構造化された要求・結果のやり取り。
- `CLI`: Orchestrator の API クライアント。DB を直接更新しない。

初期は `patchkeep daemon run` によるフォアグラウンド常駐を許容する。CLI の終了後も独立して実行できること。Windows サービス化や管理 PC 起動時の自動起動は Phase 2 で検証・実装するか、明示的な再起動手順を提供する。管理 PC の停止中に未送信の次工程まで自動実行することは要求しない。

### 4.2 対象 PC

- `Runner`: 管理側から送られた許可済み Action をローカルで実行する。
- `Task Scheduler`: ネットワークセッションから独立した実行を提供する。初期は常駐サービスを不要とする。
- `Provider`: WUA、WinGet、MSI/EXE 等の処理を抽象化する。
- `Recovery Adapter`: モード確認の方法、許可条件、手動ゲート、確認記録を扱う。
- `Local Journal`: 実行受付・進捗・結果の一時記録。復元や障害で消える可能性があるため、正本ではない。

Runner の配置先は `%ProgramData%\patchkeep\` 等を候補とし、管理者・SYSTEM のみ書き込み可能な ACL を適用する。復元対象外への配置を勝手に行わず、基準状態に組み込む正式手順を整備する。

### 4.3 通信と実行分離

- WinRM は要求の登録、実行状態の問い合わせ、結果回収、承認済み再起動の要求に利用する。
- WUA のダウンロード・インストールをリモート COM や接続セッションに依存する長時間処理として実装しない。対象 PC 内のローカルプロセスで実行する。
- Runner の実行は原則 SYSTEM 権限の非対話タスクとする。Provider ごとの権限・実行コンテキストは Phase 0 で検証する。
- Task Scheduler の起動トリガーを用いる場合、状態報告・復旧確認を行う。未確認の旧 Action を起動時に自動で再実行しない。
- 管理 PC との通信が切れても既に開始済みのローカル更新は可能な限り安全に継続する。新しい Action や新規再起動は通信復旧・承認状態確認後に開始する。

## 5. ドメインモデル

| エンティティ | 意味・主要項目 |
| --- | --- |
| Device | 内部 UUID、表示名、接続先、認証プロファイル参照、端末識別情報、グループ、期待する復元設定 |
| DeviceSnapshot | 取得時刻、OS ビルド、起動情報、ソフトウェア一覧、ログイン状態、空き容量、復元状態の証拠 |
| Policy | 更新対象、除外、承認条件、並列数、再起動制限、メンテナンス条件 |
| Plan | 不変の承認対象。Policy のスナップショット、端末別 Action、計画ハッシュ、生成・有効期限、承認状態 |
| Job | Plan における端末単位の実行。現在状態、Wave、チェックポイント、実行制限 |
| Action | Job 内の論理的な操作。対象、Provider、実行条件、依存関係、目標状態、一意 ID |
| Attempt | Action の実行試行。受付 ID、時刻、実行結果、エラー、タイムアウト、再起動要求 |
| Gate | 管理者確認が必要な箇所。Job ID、種類、確認内容、操作者、証拠、時刻 |
| Event | 追記型の監査イベント。状態遷移、実行結果、承認等 |
| Verification | 更新後・保護復帰後の観測結果。期待値、実測値、判定、証拠の参照 |

- Device の内部 ID はホスト名や IP アドレスのみから決めない。登録時の端末情報と接続先の認証を組み合わせ、端末の入れ替わり・再イメージ・証明書変更を検出した場合は再登録または承認を要求する。
- SMBIOS UUID 等の端末情報は重複・欠損し得るため、単独で信頼しない。
- Plan 承認後は内容を変更しない。更新対象・バージョン・配布元・対象端末・依存関係・方針の変更は新しい Plan として再承認する。
- 複数台で同一 Policy を使っても、適用可能な更新は端末ごとに解決する。
- 日時は UTC で保存し、CLI/GUI でローカル時刻（初期例: Asia/Tokyo）へ変換する。

## 6. XCoveryTB の運用と手動ゲート

### 6.1 モード別ポリシー

以下は製品そのものの機能制限ではなく、本エンジンの標準運用ポリシーである。

| 操作 | 復元モード | 維持モード | 管理者モード | 不明 |
| --- | --- | --- | --- | --- |
| 情報取得 | 許可 | 許可 | 許可 | 許可 |
| 更新候補検索 | 許可 | 許可 | 許可 | 調査のみ許可 |
| Windows Update | 禁止 | 明示許可時のみ | 推奨・標準 | 禁止 |
| ソフトウェア更新 | 禁止 | 明示許可時のみ | 推奨・標準 | 禁止 |
| ドライバー更新（将来） | 禁止 | 禁止 | 別計画で許可 | 禁止 |
| 更新のための再起動 | 禁止 | 許可条件を満たす場合 | 許可条件を満たす場合 | 禁止 |
| 永続性確認 | 実施 | 不可 | 不可 | 完了判定不可 |

検索は更新を適用しない調査操作とする。WUA 等が通常の検索に伴い生成するキャッシュ・ログは許容するが、調査フェーズで EULA 承諾、インストール、保護設定変更等を行わない。

### 6.2 Recovery Adapter

初期は `ManualRecoveryAdapter` を採用する。`NoRecoveryAdapter` は、復元管理されていないことが明示的に登録・確認された検証端末にのみ使用できる。XCoveryTB の検出失敗を理由に NoRecovery へ自動フォールバックしてはならない。

モードの情報には、値だけでなく根拠を保持する。

- `mode`: `restore | maintenance | administrator | unknown`
- `evidence_kind`: `operator_attested | machine_observed | unavailable`
- `observed_at`, `device_id`, `job_id`, `boot_observation`, `operator_id`（該当時）
- `details`: 確認方法・理由・必要に応じた補足情報

機械的にモードを取得できない段階では、管理者による明示確認を許容する。ただし、手動確認を機械的な検出結果として表示・保存しない。

### 6.3 手動ゲート

| Gate | 管理者の操作・確認 | 開放条件 |
| --- | --- | --- |
| `maintenance_ready` | 管理者モード（例外的に維持モード）に切り替え、必要な再起動後に確認 | 対象端末の同一性、再接続、現在のモード、対象 Job を確認 |
| `commit_and_restore` | 必要な保存操作を行い、復元モードへ戻す | 更新後の必須項目の検証完了。手順は製品バージョン・モードに応じる |
| `protection_restored` | 復元モードが有効であることを確認 | 復帰後の起動・接続・モードの確認記録がある |
| `exception_resolution` | 失敗や結果不明の原因を確認し、再開・中止・再計画を選択 | 診断結果と選択理由を記録。通常の安全条件を無効化しない |

`commit_and_restore` と `protection_restored` は論理上別の記録だが、通常は一連の手動作業として処理できる。維持モードでは変更保存を明示的に確認する。管理者モードでの保存要否は実機の正式手順に従う。

- 手動確認は端末・Job・観測された起動状態に紐づける。一括確認を実装しても端末単位の記録を作る。
- モード確認後に予期しない再起動、端末識別の変化、外部操作の兆候、確認期限切れが発生した場合、確認を失効させる。
- エンジンが管理する予定済み再起動をまたいだモード確認の継続は、当該製品・モードで状態が維持されることを Phase 0 で検証し、運用設定として明示的に許可した場合に限る。検証できない場合は再確認を要求する。
- 復元モードへの復帰に失敗した場合、更新内容が正常でも Job を完了扱いにしない。
- 自動ロールバックや変更破棄を勝手に行わない。部分失敗時は自動的な保存・復元復帰処理を禁止し、管理者の判断を要求する。

### 6.4 永続性の確認

更新後・保護復帰後の端末観測を管理 PC 側の目標状態と照合する。復帰に伴う再起動と、復元モードで実際に起動した後の検証を必須とする。正式手順・Phase 0 の結果に応じ、復元が働く追加の再起動も実施する（承認済みメンテナンス時間内）。

製品のモードを自動取得できない段階では、完了状態を「管理者による保護復帰確認＋更新の機械的検証済み」と明示する。XCoveryTB の内部状態や保護機能の完全性を機械的に保証したと表現しない。

## 7. 更新エンジンの状態機械

### 7.1 正常系フロー

```mermaid
stateDiagram-v2
    [*] --> Queued
    Queued --> Preflight
    Preflight --> AwaitingMaintenance
    AwaitingMaintenance --> Reconcile: gate accepted
    Reconcile --> Preparing: approved actions pending
    Preparing --> Installing
    Installing --> AwaitingReboot: reboot required
    AwaitingReboot --> Rebooting: authorized
    Rebooting --> Reconcile: new boot observed
    Installing --> Reconcile: no reboot required
    Reconcile --> Verifying: all approved actions reconciled
    Verifying --> AwaitingProtectionRestore: required checks passed
    AwaitingProtectionRestore --> PersistenceCheck: restored / confirmed
    PersistenceCheck --> Completed: verified
    Completed --> [*]
```

この図は正常系。調査・計画生成・承認は Job の実行前に行い、実行時には再照合する。

### 7.2 状態と遷移条件

| 状態 | 内容・次への条件 |
| --- | --- |
| `queued` | 承認済み Plan から生成。配信 Wave、端末排他、実行時間を確認 |
| `preflight` | 接続・端末識別・Runner・権限・空き容量・利用者・保留中の再起動・ポリシーを確認 |
| `awaiting_maintenance` | 手動モード変更と確認待ち |
| `reconciling` | 目標状態、実行中タスク、ローカル記録、起動状態を照合 |
| `preparing` | 取得・検証・適用条件の再確認。既に目標達成済みの Action はスキップ |
| `installing` | 端末側で更新を実行。終了コードと個別結果を回収 |
| `awaiting_reboot` | 再起動必要。更新処理終了、安全性、時間、利用者不在を確認 |
| `rebooting` | 再起動要求の記録、再接続待ち、新しい起動の観測 |
| `verifying` | 承認済み目標の達成、保留中の再起動、必要なヘルスチェックを確認 |
| `awaiting_protection_restore` | 保存・復元モード復帰の手動操作待ち |
| `persistence_check` | 保護復帰後の起動・モード確認・更新内容を検証 |
| `completed` | 必須 Action、検証、必要な復元モード確認がすべて完了 |
| `awaiting_replan` | 承認内容と異なる更新、未承認の依存更新、新規更新の発見 |
| `paused` | 時間外、管理者による停止、後続 Wave の保留等。安全な境界で待機 |
| `needs_attention` | 実行結果不明、部分失敗、端末識別不一致、永続性検証失敗等 |
| `cancelled` | 管理者が停止を確定。未完了内容、保護状態、必要な後処理を記録 |
| `failed` | 続行不能と確定した異常。完了やロールバック済みを意味しない |

通信状態（`online / offline / unreachable / unknown`）は Job 状態とは別の属性として管理する。通信断だけで更新失敗や再起動完了を判定しない。

### 7.3 状態遷移の不変条件

- 1 台につき書き込み系 Job は最大 1 件、実行中の変更系 Action は最大 1 件。
- 承認されていない Plan、期限切れ Plan、改変された Plan から更新 Action を開始しない。
- 対象端末の同一性、メンテナンスモード、利用者不在、実行許可時間が成立しない場合は新規の更新・再起動を開始しない。
- 必須 Action が未解決、検証が不明・失敗、再起動が保留中の場合は完了状態に遷移しない。
- 安全条件の評価と状態遷移は更新実行直前にも行う。
- 管理者の例外確認は、既存の安全条件を上書きする万能 `force` 操作ではない。
- `completed` の Job は再実行によって履歴を変更しない。再検証は追加記録、再更新は新しい Plan/Job とする。

### 7.4 再起動と更新サイクル

- Windows Update の再起動要求、各 Provider の結果、OS の保留状態を評価する。保留状態は複数の観測根拠を保持し、取得失敗を「不要」とみなさない。
- 再起動前に管理 PC へ状態を永続化し、開始理由と再接続期限を記録する。
- 再接続成功だけで再起動完了としない。OS の最終起動時刻等、検証した起動識別情報で新しい起動を確認する。
- 更新による予期しない再起動が発生した場合は処理を照合し、必要な手動確認を要求する。
- 更新を適用した後は必要に応じて再検索する。承認済みの依存関係を解消しながら目標に到達するまで繰り返す。
- 新規候補や Revision の変化は自動承認しない。既定では `awaiting_replan` に遷移し、後続計画の承認を求める。無関係な除外対象は記録のみ行う。
- 再起動回数・更新サイクル数には上限を設け、超過時は `needs_attention` とする。

## 8. 機能要件

| ID | 要件 | 実装段階 |
| --- | --- | --- |
| FR-01 | 端末の明示登録・識別・一覧・接続確認 | Phase 1 |
| FR-02 | OS、ビルド、アーキテクチャ、空き容量、起動情報、ログイン状態の取得 | Phase 1 |
| FR-03 | WUA と許可対象アプリのインベントリ・更新候補取得 | Phase 1 |
| FR-04 | 端末別の更新計画生成、内容表示、承認・失効 | Phase 1 |
| FR-05 | ManualRecoveryAdapter と端末単位の手動確認ゲート | Phase 1 |
| FR-06 | 承認済み WUA 更新のローカル実行と個別結果回収 | Phase 1 |
| FR-07 | マシン単位アプリの WinGet 更新とバージョン検証 | Phase 1 |
| FR-08 | 再起動制御、再接続、結果照合、処理再開 | Phase 1 |
| FR-09 | 更新前・更新後・保護復帰後の状態記録と検証 | Phase 1 |
| FR-10 | Job/Action の永続化、排他、重複要求の抑止、障害復旧 | Phase 1 |
| FR-11 | CLI、構造化されたステータス・ログ、停止・再開 | Phase 1 |
| FR-12 | 複数端末の並列更新、Wave 配信、共通障害による停止 | Phase 2 |
| FR-13 | MSI/EXE の許可済み個別インストーラー定義と実行 | Phase 2 |
| FR-14 | メンテナンス時間制御、ログ出力・運用レポート | Phase 1–2 |
| FR-15 | Orchestrator の独立起動・管理 PC 再起動時の復旧手順 | Phase 1–2 |
| FR-16 | GPUI から利用可能な安定した操作 API とイベント購読 | Phase 1–2 |

### 8.1 事前調査

取得すべき最小限の情報:

- OS の製品名、エディション、DisplayVersion、ビルド番号、UBR、CPU アーキテクチャ。
- コンピューター名、登録時の端末識別情報、起動時刻、Runner/プロトコルバージョン。
- システムドライブおよび作業領域の空き容量。
- ローカル・リモートを含む対話ユーザーセッションの状態（切断セッションも考慮）。
- Windows Update の配信元・ポリシー・関連サービス・保留中の再起動の観測結果。
- マシン単位のインストール済みアプリの ID、バージョン、配布元、検出方法。
- XCoveryTB の運用上の期待状態、確認根拠、確認時刻。
- 既存の更新プロセス、同時更新を妨げる競合の兆候。

対象 PC へインストールするすべてのソフトウェアを自動検出できることは要求しない。取得不能な項目は `unknown` / `unsupported` と明示する。`Win32_Product` の全件列挙等、副作用のあるインベントリ手段を避ける。

### 8.2 更新計画と承認

- Policy を基に端末別の候補を生成する。初期段階の Windows Update は更新識別子単位の明示承認を必須とする。
- Windows Update は UpdateID、RevisionNumber、配信元の観測情報、KB 番号（存在する場合）、分類、タイトル、サイズ等を記録する。
- WinGet は正確なパッケージ ID、ソース、インストールスコープ、計画時の対象バージョンを固定する。
- 個別インストーラーは定義バージョン、取得先、SHA-256、期待する署名者、引数、検出方法を固定する。
- Plan には必須・任意の区別、依存関係、想定される再起動、計画期限を記録する。
- 承認時に対象端末、Action 一覧、除外・未対応項目、必要なモード、想定メンテナンス条件を表示する。
- 実行時に候補がなくなった場合、目標を既に達成したのか、配布終了や適用条件の変化なのかを判定する。根拠が不十分なら再計画または確認待ちとする。
- `latest-at-plan` は計画生成時に解決されるエンジン独自の指定。実行時の無条件最新版適用は行わない。
- 新しい計画に移る際は先行 Job の未解決 Action、保護状態、既実行内容を引き継げるよう関連 ID を保持する。メンテナンス中の追加承認で不要な保護切り替えを繰り返さない。

## 9. Provider 設計

### 9.1 共通インターフェース（概念）

Rust の型名や非同期実装は調整可能。ただし次の責務を分離すること。

```rust
#[async_trait::async_trait]
pub trait UpdateProvider: Send + Sync {
    fn id(&self) -> &'static str;

    async fn inventory(&self, ctx: &ExecutionContext)
        -> Result<Vec<InstalledItem>, UpdateError>;

    async fn scan(&self, ctx: &ExecutionContext, policy: &UpdatePolicy)
        -> Result<Vec<UpdateCandidate>, UpdateError>;

    async fn prepare(&self, ctx: &ExecutionContext, action: &UpdateAction)
        -> Result<PrepareResult, UpdateError>;

    async fn apply(&self, ctx: &ExecutionContext, action: &UpdateAction)
        -> Result<ApplyResult, UpdateError>;

    async fn verify(&self, ctx: &ExecutionContext, action: &UpdateAction)
        -> Result<VerifyResult, UpdateError>;
}
```

- `inventory` / `scan`: 観測と候補抽出。更新の適用を行わない。
- `prepare`: 対象の再解決、前提確認、ダウンロード、署名・ハッシュ確認等。
- `apply`: 承認済み操作のみ実行。結果、エラー、再起動要求、証拠を返す。
- `verify`: 実測状態と目標状態の比較。終了コードのみで成功判定しない。
- Provider はジョブ全体の承認・モード変更・次の再起動を独断で決定しない。
- Windows 固有処理と共通の状態機械を分離し、Mock Provider で OS に依存しない単体テストを実施する。

### 9.2 Windows Update Provider

Microsoft Windows Update Agent（WUA）API を使用する。Phase 0 では Windows PowerShell 等からローカル COM を利用する実装を優先し、必要性が明確になった場合に `windows` crate による直接実装へ移行する。

主な API:

- `IUpdateSession` / `IUpdateSearcher`: 検索とセッション管理。
- `IUpdateIdentity`: UpdateID と RevisionNumber。
- `IUpdateDownloader`: 承認済み更新のダウンロード。
- `IUpdateInstaller`: 承認済み更新の適用。
- `IInstallationResult` / `IUpdateInstallationResult`: 全体と更新単位の結果・HRESULT・再起動要否。
- `IUpdateHistoryEntry`: 履歴情報。検証の補助として使用する。

実装要件:

- インストールは対象 PC のローカルタスクで実施する。WUA のリモート呼び出しにはダウンローダー・インストーラー作成等の制限がある。[R1][R2]
- 既存の Windows Update ポリシー、WSUS、配信元、プロキシを尊重する。勝手に Microsoft Update への切替、サービス登録、GPO・レジストリ変更、更新コンポーネント初期化を行わない。
- セキュリティ・品質更新を通常更新の候補とし、機能更新、プレビュー、ドライバー、ファームウェアを既定で除外する。
- 分類は WUA のメタデータ（種類・カテゴリ ID 等）、配信ポリシー、明示承認された識別子を用いる。表示タイトルや英語キーワードだけで安全な分類ができると仮定しない。分類不能・矛盾時は既定で適用しない。
- EULA 承諾や依存関係の追加適用を暗黙に行わない。承認範囲に含め、必要な前提を満たさない場合は停止する。
- 更新単位の結果を確認し、部分成功・失敗・中断を区別する。
- 標準 Windows Update オーケストレーター等との競合時は、安全な待機または確認待ちとする。既存機能の無断停止・無効化を行わない。
- 進捗を信頼できる API から取得できない場合はフェーズと不定進捗を返し、架空のパーセンテージを生成しない。
- 検証では更新の適用状態、更新後の再検索、必要な OS ビルド/UBR、履歴等を組み合わせる。候補から消えただけで成功扱いにしない。置換された更新については目標達成の根拠が確認できない限り `inconclusive` とする。

### 9.3 WinGet Provider

SYSTEM コンテキストでの実行を想定し、`Microsoft.WinGet.Client` PowerShell モジュールを優先する。WinGet CLI の SYSTEM 実行はサポート対象外であり、CLI を単純に SYSTEM で起動する実装は採用しない。[R3][R4]

実装要件:

- Phase 0 で必要な PowerShell ホスト、モジュール版、App Installer/WinGet の依存関係、SYSTEM での検出・検索・更新を検証する。
- 検証されたモジュール版・実行環境を固定し、導入手順に記載する。Runner 起動時に無条件でモジュールを取得・更新しない。
- 既定はマシン単位の許可リスト方式とし、`winget upgrade --all` 相当の無差別更新を禁止する。
- ソース、ID、バージョン、スコープを明示できるサポート済み API/コマンドを用いる。対象バージョンを指定できない、取得できない、または非対話実行が保証できない場合は対象外または確認待ちとする。
- ソース利用規約・パッケージ契約の承諾を無条件に行わない。必要な同意は事前承認に含める。
- 更新後は独立した inventory/検出によってバージョンとスコープを確認する。バージョン比較は Provider/パッケージに適した規則を用い、文字列の辞書順や一律 SemVer 判定を避ける。
- 対象より新しい版が既に存在する場合、勝手にダウングレードしない。Policy が上位版を許容しない場合は確認待ちとする。
- WinGet の標準的な整合性検証・信頼モデルを無効化しない。署名者の制限やインストーラーの固定が必要だが Provider で実施できない製品は Installer Provider へ移す。
- ユーザー単位・インタラクティブ・認証必須アプリを初期の無人更新対象にしない。

### 9.4 Installer Provider（Phase 2）

公式 MSI/EXE を用いた個別更新。定義は管理者が管理する信頼済みファイルとして取り扱う。

```toml
schema_version = 1
id = "example.vendor-software"
provider = "installer"
installer_type = "msi"
version = "1.2.3"

[detect]
method = "msi_product_code"
product_code = "{REPLACE-WITH-APPROVED-PRODUCT-GUID}"

[artifact]
url = "https://vendor.example/installer.msi"
sha256 = "REPLACE-WITH-APPROVED-SHA256"
require_valid_authenticode = true
expected_publisher = "REPLACE-WITH-APPROVED-PUBLISHER"

[install]
arguments = ["/qn", "/norestart"]
success_codes = [0, 3010]
reboot_codes = [3010, 1641]

[verify]
method = "installed_version"
```

上記は架空の定義例。プレースホルダーは実行不可として検証する。

- 実行前にハッシュ、署名の有効性と信頼チェーン、承認済み署名者、配布元を確認する。必要な検証ができない場合は実行を拒否する。
- インストーラーは権限制限されたディレクトリに配置し、検証から実行までの差替えを防止する。
- MSI では `msiexec` 等の正規手段を用いる。EXE ではメーカーが文書化した無人実行オプションのみ使用する。
- 終了コードはパッケージ別に定義する。MSI の 3010 は再起動要求、1641 は再起動開始を伴う結果として区別する。EXE に一律適用しない。
- 自動再起動を抑制できない製品は既定の無人更新対象外とする。予期しない再起動は異常として照合する。
- インストーラー定義に汎用シェル、任意スクリプト、未検証の任意実行パスを埋め込ませない。

### 9.5 拡張 Provider（将来）

ドライバー・ゲームクライアント等の Provider を追加可能とする。追加には適用条件、正規の更新手段、失敗時の挙動、検証方法、再起動・認証要件の確認と個別のテストを必須とする。自動実行が難しい製品は inventory/手動更新支援のみ対応してよい。

## 10. Policy の初期スキーマ

TOML を採用する。以下の値は実装・運用開始時に調整できる初期提案値であり、ユーザーが指定した確定値ではない。

```toml
schema_version = 1
name = "standard-maintenance"

[execution]
max_parallel_devices = 3
max_parallel_downloads = 2
max_parallel_reboots = 1
pilot_devices = 1
wave_size = 3
max_reboots_per_job = 5
max_update_rounds = 5
max_download_attempts = 3
reconnect_timeout_seconds = 1800
failure_threshold = 2
require_no_interactive_users = true
require_plan_approval = true

[maintenance_window]
# 実行前に管理者が実際の時間を設定する。未設定では変更系操作を許可しない。
timezone = "Asia/Tokyo"
# start_at = "2026-12-08T18:00:00+09:00"
# end_at = "2026-12-08T22:00:00+09:00"

[windows_update]
enabled = true
security_updates = true
quality_updates = true
feature_updates = false
preview_updates = false
driver_updates = false
firmware_updates = false
require_explicit_update_identity_approval = true
on_new_candidate = "await_replan"

[applications]
enabled = true
upgrade_all = false

# 以下は許可リストの記述例。実運用での許可を意味しない。
# [[applications.packages]]
# id = "Google.Chrome"
# provider = "winget"
# source = "winget"
# scope = "machine"
# target = "latest-at-plan"
# required = true

[recovery]
provider = "xcoverytb"
mode_control = "manual"
preferred_mode = "administrator"
allow_unknown_mode = false
allow_maintenance_mode_updates = false
require_commit_confirmation = true
require_protection_restored = true
verify_after_restore = true
carry_attestation_across_planned_reboot = false

[recovery.allowed_modes]
windows_update = ["administrator"]
application_update = ["administrator"]
```

- 維持モードを利用する場合、管理者が明示的に Policy を変更し、保存確認を必須とする。許可モード一覧と `allow_maintenance_mode_updates` の整合性を検証する。
- 実行時間は具体的な開始・終了時刻を Job/Plan に紐づける。時間外は変更系操作を開始しない。更新が進行中の場合は強制終了せず、安全な停止点まで待つ。
- 既存の更新が空き時間を超過しても OS のインストールプロセスを無条件に kill しない。
- 不明フィールド、未対応スキーマ、相反する設定、無効な値は明示的なエラーとする。

## 11. 通信プロトコルと Runner

### 11.1 プロトコル

内部プロトコルはバージョン付き JSON とする。PowerShell のローカライズされた標準出力や表形式出力を主たるパース対象にしない。

要求例（識別子・値は説明用）:

```json
{
  "protocol_version": 1,
  "request_id": "req-example",
  "device_id": "device-example",
  "plan_id": "plan-example",
  "plan_digest": "approved-plan-digest",
  "job_id": "job-example",
  "action_id": "action-example",
  "operation": "apply",
  "provider": "winget",
  "target": {
    "package_id": "Google.Chrome",
    "source": "winget",
    "scope": "machine",
    "target_version": "resolved-version"
  },
  "deadline_utc": "2026-12-08T12:00:00Z"
}
```

応答例:

```json
{
  "protocol_version": 1,
  "request_id": "req-example",
  "device_id": "device-example",
  "action_id": "action-example",
  "attempt_id": "attempt-example",
  "state": "awaiting_reboot",
  "provider_result": {
    "outcome": "succeeded",
    "reboot_required": true,
    "error": null
  },
  "evidence": [],
  "reported_at_utc": "2026-12-08T10:00:00Z"
}
```

この例は実行可能な要求そのものではない。実際の要求に対してスキーマ、端末・計画・操作の対応、認証、期限、許可済み定義等を検証する。Plan ハッシュは整合性識別子であり、単独で認証・署名の代わりにしない。

### 11.2 重複実行と障害復旧

分散環境で完全な exactly-once 実行を保証できると仮定しない。以下の方式で重複起動の抑止と結果不明時の安全停止を実現する。

1. 管理側で Action と送信意図を SQLite に永続化してから送信する。
2. Runner は Action ID と要求内容のダイジェストで重複を判定し、ローカル記録を作成してから実行する。
3. 同じ ID・同じ要求の再受付は既存状態または結果を返す。同じ ID で内容が違う場合は拒否する。
4. 端末の排他制御は管理側と Runner 側の両方で実施する。タスクの多重起動防止も設定する。
5. 送信後に通信断・管理 PC 停止が発生した場合は Runner の状態、稼働中の関連タスク、実際の適用状態を確認する。
6. ローカル記録が復元等で消失し、実行有無が判定できない場合は、自動再試行せず `needs_attention` に遷移する。
7. 再試行は未実行または安全な再試行が根拠付きで確認できた場合に限り、Attempt を追加して行う。

管理側の実行リースが期限切れでも、旧 Runner の処理が終了した証拠がない限り同じ端末を別 Job に割り当てない。期限切れ要求は新規実行を拒否するが、既に実行中の OS 更新を無条件で中断しない。

### 11.3 ローカル実行方式

- タスクスケジューラで管理者が事前登録・許可した Runner のみ起動する。
- WinRM 経由で任意の PowerShell ScriptBlock や文字列連結されたコマンドを受け付ける製品 API を作らない。
- 実行引数は型付き要求として受け取り、許可済みの固定処理にマッピングする。
- Windows PowerShell と PowerShell 7 の利用可否は Provider ごとに検証し、必要な実行ファイルを明示する。SYSTEM の PATH やユーザープロファイルに依存しない。
- Runner の初回導入・更新・タスク登録は明示された管理者向け bootstrap 手順で実施する。通常の更新 Job と分離する。

## 12. スケジューラーとエラー処理

### 12.1 配信方式

- Phase 1 は単一端末の状態機械を完成させる。
- Phase 2 は同じ仕組みを複数端末に適用し、先行検証 → Wave 配信の順に実施する。
- 既定では先行 1 台が保護復帰後の永続性検証まで完了し、管理者が次の Wave を承認した後に後続端末の更新を開始する。
- 通常配信では更新・ダウンロード・再起動の並列上限を個別に適用する。
- 先行端末での失敗、署名・認証の異常、共通 Provider エラー、設定した失敗件数の超過を検出した場合は新規配信を停止する。実行中のインストールは安全な停止点まで継続する。
- グループ単位の停止・再開を可能とするが、実行履歴と確認ゲートは端末単位で管理する。

### 12.2 エラー分類

| 分類 | 例 | 既定動作 |
| --- | --- | --- |
| Transient | 一時的なダウンロード失敗、取得時のタイムアウト | 上限付き再試行とバックオフ |
| Conflict | 既存の更新処理、排他ロック、利用者ログイン | 安全な待機・再調査 |
| UnknownOutcome | インストール中の通信断、応答消失、Runner 記録消失 | 実状態照合。判断不能なら手動確認 |
| PolicyViolation | 未承認、時間外、モード不明、対象版変更 | 開始拒否または一時停止 |
| ReplanRequired | 更新 ID/Revision/依存関係の変化 | 新しい Plan の承認待ち |
| SecurityViolation | 認証・端末識別・署名・ハッシュ異常 | 即時停止、新規配信停止を検討 |
| VerificationFailed | 期待状態未達、保護復帰後に更新が消失 | 完了禁止、管理者確認 |
| Unsupported | 非対話実行不可、ユーザー単位アプリ等 | 対象外として理由を記録 |
| Permanent | 互換性不一致、復旧不能な設定問題 | 手動対応または失敗確定 |

再試行・タイムアウトは処理の種類によって異なる。読み取りやダウンロードに適用する一般的なタイムアウトを、OS インストールの強制終了に用いない。

## 13. 永続化・監査・検証

### 13.1 SQLite

管理 PC を状態の正本とする。主なテーブル:

```text
devices
 device_snapshots
policies
plans
 plan_actions
jobs
 job_actions
 action_attempts
approvals
manual_gates
events
verification_results
artifacts
```

インデントは関連を示す。実際の正規化や命名は設計時に調整してよい。

- 外部キー、ユニーク制約、マイグレーション、単一管理インスタンスの排他を実装する。
- 状態変更と監査イベントを同一 DB トランザクションに保存する。
- Action の送信意図、再起動意図等、外部副作用の直前に状態を保存する。
- 管理 PC の再起動後は非終端 Job を読み込み、端末の実状態を照合する。
- DB は管理 PC のローカル永続領域に配置する。ネットワーク共有上の SQLite や復元対象領域を正本にしない。
- DB の一貫したバックアップ・復旧手順とスキーマ移行時の注意点を提供する。稼働中の DB ファイルを単純コピーする方式に依存しない。

### 13.2 イベントとログ

イベントの主要項目: `event_id`, `timestamp_utc`, `device_id`, `plan_id`, `job_id`, `action_id`, `attempt_id`, `actor`, `event_type`, `previous_state`, `next_state`, `error_code`, `message`, `evidence_ref`。

- 構造化ログを採用し、管理 PC 側に回収する。PowerShell の診断ログ・標準エラーは構造化結果と分離する。
- 進捗はフェーズ、実測の処理数、取得できる場合のバイト数・パーセント、最終報告時刻を返す。
- 承認・モード確認・再起動・エラー・再試行・復元後検証を監査対象とする。
- パスワード、トークン、認証ヘッダー、秘密鍵等をログへ保存しない。ユーザー名等も必要最小限とする。
- ログ保持期間は設定可能とする。初期提案 90 日。実行中 Job の必須証拠を削除しない。運用ルールに合わせ監査記録の保持を設定する。
- CSV/JSON への結果出力を用意する。CSV は表計算ソフトで開く場合の数式インジェクションに配慮する。

### 13.3 検証の段階

| 段階 | 判定 |
| --- | --- |
| `installed` | Provider の実行結果が成功、または既に目標状態にあることを確認 |
| `verified` | 必要な再起動後の実測値が目標と一致し、必須ヘルスチェックを通過 |
| `persisted` | 保護復帰確認後の端末で目標状態が保持されていることを確認 |

検証結果の判定は `pass | fail | inconclusive | not_applicable` とする。必須チェックの `inconclusive` は成功ではない。既に目標達成済みの場合も観測根拠を残す。

最終チェック:

- 対象端末の同一性と新しい起動の観測。
- 承認済み Windows Update の目標状態と OS ビルド等の証拠。
- 必須アプリ・個別インストーラーの目標バージョンと検出結果。
- 未解消の再起動要求、重大なエラー、必要なサービス・構成の状態。
- XCoveryTB の保護復帰確認（根拠種別を明記）と復元後の永続性。

「すべての Windows Update が最新」「すべてのアプリが正常」ではなく、承認範囲と実施したチェックに対する判定を表示する。保護復帰を伴わない検証用 `NoRecoveryAdapter` の場合は、復元後チェックを `not_applicable` と明示する。

## 14. CLI と将来の GUI 向け API

CLI の実行ファイル名は `patchkeep.exe`、コマンド名は `patchkeep` とする。リポジトリ名の `patch-keep` と区別する。サブコマンドとオプションは初期案であり、意味と安全条件を保持する限り、実装時に調整してよい。

```powershell
# 管理エンジン
patchkeep daemon run

# 端末登録・調査
patchkeep device add PC-001 --host PC-001 --auth-profile lab
patchkeep device list
patchkeep doctor --device PC-001
patchkeep inventory --device PC-001
patchkeep scan --device PC-001 --policy standard-maintenance

# 計画作成・承認・実行
patchkeep plan create --device PC-001 --policy standard-maintenance
patchkeep plan show <plan-id>
patchkeep plan approve <plan-id>
patchkeep run <plan-id>

# 状態・ログ
patchkeep status
patchkeep job show <job-id> --json
patchkeep logs <job-id> --follow

# 手動ゲート（操作前に実機を確認すること）
patchkeep job confirm <job-id> --gate maintenance_ready --mode administrator
patchkeep job confirm <job-id> --gate commit_and_restore
patchkeep job confirm <job-id> --gate protection_restored --mode restore

# 安全な停止・再開・再検証
patchkeep pause <job-id>
patchkeep resume <job-id>
patchkeep cancel <job-id>
patchkeep verify <job-id>

# 複数端末運用（Phase 2）
patchkeep plan create --group lab --policy standard-maintenance
patchkeep wave approve <plan-id> --wave 1
patchkeep report export <plan-id> --format json
```

- `doctor`, `inventory`, `scan`, `plan create`, `plan show` は更新適用・再起動・XCoveryTB モード変更を行わない。
- `plan approve` は計画の承認、`run` は実行予約とする。承認だけで変更系操作を開始しない。
- `resume` は状態照合から再開する。失敗処理を無条件で再実行しない。
- `cancel` は安全な停止点での終了要求。保護復帰や復元の自動実行、更新の取り消しを意味しない。
- `verify` は読み取りを中心とした再検証。必要な追加再起動は別途承認された操作として扱う。
- 調査・状態取得では `--json` を提供する。機械処理可能な安定した結果と終了コードを定義する。非同期の受付成功と Job 完了を区別する。
- 資格情報を CLI 引数へ平文で指定しない。認証プロファイル参照または安全な入力方法を利用する。

### 14.1 Local IPC

初期は Windows Named Pipe によるローカル IPC を推奨する。Orchestrator の公開操作を型付き API として定義する。

`RegisterDevice`, `ListDevices`, `GetInventory`, `ScanUpdates`, `CreatePlan`, `ApprovePlan`, `StartPlan`, `GetJob`, `ListJobs`, `ConfirmGate`, `PauseJob`, `ResumeJob`, `CancelJob`, `VerifyJob`, `SubscribeEvents`, `ExportReport` 等。

- IPC は OS の認証情報と ACL に基づいてアクセス制御する。クライアントから渡された自己申告の操作者名を監査用の信頼できる ID としない。
- 少なくとも閲覧操作と変更・承認操作を区別する。初期は承認済みの管理者のみ利用可能としてよい。
- Named Pipe はローカル接続に限定し、ネットワーク公開しない。
- プロトコル版、エラーコード、要求・応答型を `crates/protocol/`（パッケージ名の初期案: `patchkeep-protocol`）に分離する。
- GUI は将来同じ API を用いる。ジョブの正本を UI 側に持たせない。イベント購読が切れた場合はスナップショットとイベントカーソルで復旧する。

## 15. セキュリティ・非機能要件

### 15.1 認証・認可

- AD ドメイン環境では Kerberos と組織の管理ポリシーを優先する。適切なホスト名・SPN と相互認証を確認する。
- ワークグループ環境では、サーバー証明書を検証する WinRM HTTPS と明示的に構成された認証を採用する。証明書の名前・信頼チェーン・有効期限等を検証する。[R5]
- `TrustedHosts=*`、証明書検証の無効化、平文通信、Basic 認証の無保護利用、UAC やセキュリティ製品の無断無効化を禁止する。
- 認証方式が未確定の間は接続の設定と実装を切り離し、安全な認証が成立しない場合は停止する。
- 資格情報は Windows Credential Manager、DPAPI 等、実行アカウントと運用形態に適した OS の保護機能を利用する。DB/設定には参照名のみ保存する。サービス化の際は資格情報の実行主体との整合性を検証する。
- WinRM の接続元を管理 PC 等に限定する。JEA などを用いて必要な操作だけに制限することを検討する。高権限の Runner 登録と通常の操作権限を分ける。[R6]
- 一般用途のリモートシェルを製品の機能として公開しない。

### 15.2 更新の信頼性

- 管理者承認済みのソースとパッケージ定義のみ実行する。
- Runner・PowerShell スクリプト・パッケージ定義は管理者保護 ACL、バージョン固定、署名または検証済みダイジェスト等で保護する。
- 通信とローカル要求のスキーマ、識別子、サイズ、許可条件を検証する。シェル展開、パス traversal、任意の URL・引数差し込みを許さない。
- 再試行・重複要求・古い要求のリプレイに対し、期限・Action ID・内容照合で保護する。
- 自動実行のために OS の既存更新ポリシーや XCoveryTB の保護設定を回避・無効化しない。

### 15.3 運用・保守性

- 共通コアは Windows 固有の処理から分離し、Mock を使用した開発・CI を可能にする。
- 管理プロセスと Runner の互換性をプロトコルバージョンで確認する。バージョン不一致を安全に拒否する。
- GUI/CLI の終了は Job の停止を意味しない。管理 PC の停止中は、進行中のローカル処理の状態を次回起動時に回収する。
- 長時間処理は UI/CLI の応答をブロックしない。観測不能な進捗を捏造しない。
- 同時更新数、ダウンロード数、再起動数、保持期間等は設定変更できる。
- ドキュメント、診断コマンド、運用手順を提供する。設定不備のエラーメッセージは原因・端末・次の安全な対応を示す。

## 16. 技術スタックとリポジトリ構成

| 領域 | 初期選定 |
| --- | --- |
| 管理エンジン・CLI | Rust（stable） |
| 非同期 | Tokio |
| CLI | clap |
| データ・設定 | serde / serde_json / toml |
| DB | SQLite / sqlx（または同等の安全な Rust 実装） |
| エラー・ログ | thiserror / anyhow / tracing |
| 識別子・日時 | uuid / time 等 |
| Windows 固有 API | windows crate、PowerShell 等 |
| 通信 | WinRM / PowerShell Remoting |
| Runner | Rust の起動・状態管理と、限定された PowerShell 処理。Phase 0 の結果により最小構成を選択 |
| OS 更新 | WUA COM API |
| アプリ更新 | Microsoft.WinGet.Client |
| 個別更新 | 公式 MSI / EXE |
| IPC | Windows Named Pipe |
| GUI | GPUI / GPUI Kit（将来） |

Rust のバージョン、依存ライブラリ、PowerShell/WinGet の版は Phase 0 で確認し、`rust-toolchain.toml`、`Cargo.lock`、導入資料等で固定する。不要な依存や大規模な抽象化を避ける。

### 16.1 命名規則

リポジトリ名と CLI コマンド名は確定要件とする。その他の内部名称は統一性を保つための初期案であり、実装形態に応じて ADR を記録した上で変更してよい。

| 対象 | 名称 | 扱い |
| --- | --- | --- |
| 製品表示名 | PatchKeep | 表示名 |
| Git リポジトリ・ルートディレクトリ | `patch-keep` | 確定 |
| CLI コマンド・バイナリ | `patchkeep` / `patchkeep.exe` | 確定 |
| 管理プロセスの起動 | `patchkeep daemon run` | 初期実装 |
| 管理用サービス・独立バイナリ | `patchkeep-daemon` | 将来、分離・サービス化する場合の候補 |
| 端末側 Runner | `patchkeep-runner` | 独立バイナリとする場合の候補 |
| Rust コアパッケージ | `patchkeep-core` | 初期案 |
| その他の Cargo パッケージ | `patchkeep-protocol` 等 | 初期案（ディレクトリ名は下記の短い名称を使用可能） |
| 端末側データディレクトリ | `%ProgramData%\patchkeep\` | 初期案（配置・ACL・永続性は Phase 0 で確認） |
| 将来の GUI 表示名 | PatchKeep Console | 初期案 |

CLI の Cargo パッケージ名は `patchkeep-cli` を初期案とし、パッケージ名と実行ファイル名が異なる場合は `[[bin]]` 等で `patchkeep` を明示する。CLI のヘルプ、README、導入手順、実行例は `patchkeep` に統一する。初期実装で不要な独立バイナリやサービスを命名だけのために追加しない。

### 16.2 Cargo Workspace（初期案）

```text
patch-keep/
├── PRD.md
├── Cargo.toml
├── Cargo.lock
├── rust-toolchain.toml
├── crates/
│   ├── core/              # domain, policy, plan, state machine, reconciliation
│   ├── protocol/          # IPC / Runner の型付きプロトコル
│   ├── storage/           # SQLite, migrations, event journal
│   ├── orchestrator/      # scheduler, transport, local IPC, daemon
│   ├── runner/            # ローカル実行、排他、providers、recovery
│   └── cli/               # patchkeep.exe
├── scripts/
│   ├── bootstrap/         # 明示的な導入・診断・解除手順
│   └── providers/         # WUA / WinGet 等の固定スクリプト
├── policies/              # 実行不可の安全なサンプルを含む
├── packages/              # 許可済みインストーラー定義（Phase 2）
├── migrations/
├── tests/
├── fixtures/
└── docs/
    ├── architecture.md
    ├── state-machine.md
    ├── protocol.md
    ├── deployment.md
    ├── operations.md
    ├── troubleshooting.md
    ├── security.md
    ├── phase-0-validation.md
    └── adr/
```

ディレクトリ名と Cargo パッケージ名は区別してよい。最初からすべての crate を空実装で用意する必要はない。コアと OS 固有処理、通信とストレージ、CLI と Orchestrator の境界を保つことを優先する。将来 GUI 用の `desktop` crate を追加する。

## 17. 開発ロードマップと完了条件

### Phase 0: 技術検証（最優先）

目的: 本番設計を確定する前に、安全に動作する通信・実行・再起動・復元後検証の方式を確認する。

| ID | 検証項目 | 合格条件 |
| --- | --- | --- |
| P0-01 | Windows 11 環境、XCoveryTB の版と正式手順 | 対象環境、管理者/維持/復元モードの手順、保存要否を記録 |
| P0-02 | WinRM の認証・端末識別 | 対象端末に安全に接続でき、誤端末・認証失敗時は拒否 |
| P0-03 | SYSTEM のローカルタスク | 接続セッションの終了後もタスクが実行・結果保存できる |
| P0-04 | WUA の検索・適用 | 承認した検証用更新のみローカルで適用でき、個別結果が取得できる |
| P0-05 | WinGet の SYSTEM 実行 | 選定したマシン単位アプリの指定バージョンへの無人更新と検出ができる |
| P0-06 | 再起動と再接続 | 再起動前の記録から復旧でき、新しい起動を確認できる |
| P0-07 | 通信断 | ローカル処理が継続し、再接続後に二重起動せず照合できる |
| P0-08 | 管理者モードからの復元復帰 | 既存の正式手順で保護復帰し、更新後の目標状態を確認できる |
| P0-09 | 維持モードでの変更保存（利用する場合） | 変更保存と復元後の永続性を確認できる |
| P0-10 | Runner/WinRM の永続性 | 正式な基準状態への組み込み後、復元後も接続・実行できる |
| P0-11 | モード確認と再起動 | 予定済み再起動をまたぐモード維持の扱いを検証。未確認なら再確認方式に限定 |
| P0-12 | 変更消失の検出 | 検証用の無害な変更を用い、復元による消失を失敗として検出できる |
| P0-13 | 管理 PC 側の永続領域 | 状態 DB・ログを復元対象外に保持できる |

成果物:

- 最小の診断・技術検証コードと Mock。
- `docs/phase-0-validation.md` に環境、実行手順、観測結果、PASS/FAIL/NOT_RUN、制約、関連ログを記録する。
- `docs/adr/` に技術選定の結果と変更点を記録する。

必須機能の実機検証ができない場合、Mock を用いた後続の開発は可能だが、本番展開可能・Phase 0 完了と宣言しない。失敗した Provider は代替手段を検討し、安全でなければ対象から除外する。

### Phase 1: 単一端末の更新エンジン（MVP）

実装対象:

- CLI、Orchestrator、SQLite、型付きプロトコル、WinRM Transport、ローカル Runner。
- Device 登録、事前調査、Policy/Plan、承認、ManualRecoveryAdapter。
- WUA/WinGet Provider、状態機械、排他、再起動、再開、永続性検証。
- 診断・進捗・監査ログ・安全な中断と再開。

完了条件:

- 指定された単一の Windows 11 検証端末で、事前調査から保護復帰後の検証まで CLI で実行できる。
- 更新中の CLI 終了、通信断、管理 PC 再起動に対し、二重実行せずに復旧・照合できる。
- 未承認、モード不明、時間外、ログイン中、署名/認証異常等を安全に拒否できる。
- 必須のテストと実機確認結果が記録されている。

### Phase 2: 複数端末運用

- 並列実行、先行端末、Wave 配信、共通障害時の停止、グループ操作。
- 個別 Installer Provider、エラー診断の拡張、JSON/CSV レポート、バックアップ・復旧手順。
- 独立実行の運用方法、必要に応じ管理 PC 起動時の自動起動を整備。
- 少数の承認済み検証端末で先行成功・失敗・通信断・後続停止を確認する。実際の運用台数に応じた同時更新負荷を測定する。

完了条件: 個々の対象端末の更新・復元後の検証を管理側から追跡でき、正常系ではモード切替・復帰と承認以外の個別手作業が不要となる。異常端末は明確に区別される。

### Phase 3: 将来の GUI（本 PRD の初期実装対象外）

PatchKeep Console（仮の GUI 表示名）として、GPUI / GPUI Kit を利用した端末一覧、計画・承認画面、Job 進捗、手動ゲート、エラー診断、履歴を設計する。エンジン API を利用し、更新実行ロジックを GUI へ移さない。

### Phase 4: 将来の自動化

XCoveryTB の公式外部制御が確認された場合のみ自動 Recovery Adapter を検討する。その他、ドライバー・ゲーム Provider、更新キャッシュ、定期計画等を個別要件として評価する。

## 18. テストと受入基準

### 18.1 自動テスト

- State Machine の合法・不合法な遷移、全終端状態、各種上限。
- Policy の妥当性、Plan の固定・承認・期限・改変検出。
- Provider の成功、既達成、失敗、部分成功、再起動要求、結果不明。
- SQLite トランザクション、マイグレーション、排他、クラッシュ後の復旧。
- Transport の通信断、重複要求、応答消失、誤端末、古い要求、プロトコル不一致。
- ManualRecoveryAdapter の確認範囲・失効・保護復帰確認・不明状態。
- 同じ端末への同時操作、Wave 停止、時間外操作、キャンセル。
- 不正な入力・パッケージ ID・インストーラー定義・ハッシュ・資格情報のログ混入防止。

共通コアは `cargo test` 等でテスト可能にする。Windows 固有コードは Windows 環境のビルド・統合テストを用意する。`cargo fmt --check`、`cargo clippy`、`cargo test` を CI または開発手順に組み込む。

### 18.2 実機受入試験

| ID | シナリオ | 期待結果 |
| --- | --- | --- |
| AC-01 | 調査と計画生成のみ実施 | 更新の適用、再起動、保護設定変更を行わない |
| AC-02 | 未承認 Plan の実行 | 実行を拒否する |
| AC-03 | 復元モードまたはモード不明で更新要求 | 変更系処理を開始しない |
| AC-04 | 管理者モードで承認済み Windows Update | 承認項目のみ適用し、結果と再起動を記録する |
| AC-05 | 維持モードでの更新（明示許可時） | 保存確認後、復元復帰しても目標状態が維持される |
| AC-06 | 承認済みアプリの指定版への更新 | 更新後・復元後のバージョンを確認できる |
| AC-07 | 同一 Action 要求を複数回送信 | インストールを多重起動しない |
| AC-08 | インストール中に通信切断 | 再接続後に照合し、結果不明のまま再実行しない |
| AC-09 | 対象 PC の予定済み再起動 | 起動の変化を確認し、必要な次工程へ安全に進める |
| AC-10 | 管理 PC の再起動 | DB から復旧し、端末実状態と照合する |
| AC-11 | ローカル記録が消失 | 検証根拠が不足する場合は確認待ちになる |
| AC-12 | Windows Update の部分失敗 | 未解決内容を明示し、完了・自動保存を行わない |
| AC-13 | 新規の未承認依存更新が検出 | 無断適用せず再計画・承認待ちになる |
| AC-14 | 復元後に更新内容が消失 | 永続性確認で失敗し、完了扱いにしない |
| AC-15 | XCoveryTB の保護復帰未確認 | 更新が成功していても完了扱いにしない |
| AC-16 | ログインユーザーがいる・時間外 | 新規更新・再起動を開始しない |
| AC-17 | インストーラーの改ざん（Phase 2） | ハッシュ/署名検証で拒否する |
| AC-18 | 証明書不正・端末識別不一致 | 接続または変更系操作を拒否する |
| AC-19 | 再起動・再試行上限到達 | 無限ループせず確認待ちになる |
| AC-20 | 先行端末の失敗（Phase 2） | 後続 Wave の新規開始を停止する |
| AC-21 | CLI 終了 | 独立した管理プロセスが稼働中の処理を管理し続ける |
| AC-22 | 対象版が既に適用済み | 不要な再インストールをせず検証結果を記録する |
| AC-23 | Provider が進捗を報告できない | 不定進捗と最終観測を表示し、架空の数値を返さない |
| AC-24 | 更新中の停止要求 | 進行中インストールを無断強制終了せず、安全な境界で停止する |
| AC-25 | 保護復帰後の Runner/WinRM 消失 | 検証不能として停止し、更新済みと誤判定しない |

各試験は対象端末、OS ビルド、XCoveryTB バージョン、モード、実行手順、実測結果、ログ、判定を記録する。未実施は `NOT_RUN` とする。

## 19. 最初に着手する実装タスク

Codex は次の順序を基本とする。実機がない場合は安全に実施できるコード・Mock・手順の作成まで進める。

1. リポジトリと開発環境を調査し、Phase 0 の検証表・ADR を作成する。
2. WinRM の診断、ローカルタスク、WUA inventory/scan、WinGet SYSTEM 対応確認用の小規模検証コードを作成する。
3. XCoveryTB の手動メンテナンス開始・復帰・永続性試験の手順を記述する。
4. Rust の最小 Workspace、ドメイン型、状態機械、Mock Provider/Transport を実装する。
5. SQLite の永続化とイベント記録、再開・排他をテストする。
6. Orchestrator と CLI のローカル API を実装し、Mock を用いて Job の正常系・異常系を完走させる。
7. 検証済みの実機手段を WUA/WinGet Provider と Runner へ統合する。
8. 手動ゲート・再起動・永続性検証を統合し、単一端末の受入試験を行う。
9. Phase 1 の完了条件を満たしてから複数端末対応へ進む。

各作業の完了時には変更ファイル、設計判断、テスト結果、実機未検証事項、次の課題を記録する。

## 20. 未確定事項・実装時の判断

| 項目 | 現時点の扱い |
| --- | --- |
| XCoveryTB の Windows Update 可否 | 利用環境で可能というユーザー提供情報を採用。管理者モードを標準とする |
| モード検出・外部操作 | 未確認。手動ゲートを標準とする |
| 管理者モードでの保存要否・復帰操作 | 正式手順を Phase 0 で確認。推測で実装しない |
| 予定済み再起動後のモード維持 | 未検証。初期設定では手動確認を自動継続しない |
| Windows エディション・x64 以外 | 未確認。初期は Windows 11 x64 を仮定 |
| AD / ワークグループ・認証 | 未確認。安全な WinRM 接続方式を Phase 0 で確定 |
| 台数・端末グループ・管理 PC | 未確定。設定と登録機能で対応 |
| WSUS、ネットワーク、配布元 | 未確定。既存ポリシーを尊重し、導入前に確認 |
| 必須更新対象のアプリ一覧 | 未確定。許可リストを空から構成する |
| 実際のメンテナンス時間 | 未確定。未設定状態では変更系操作を禁止 |
| 並列数・再試行・保持期間 | 本書の値は提案値。実測後に調整する |
| GPUI の具体的な導入方法 | 将来の別要件。初期エンジンには追加しない |

## 21. 技術資料

以下は設計上の制約を確認するための Microsoft 公式資料。実装着手時に対象 OS と依存バージョンでの適用可否を再確認すること。

[R1] [Using WUA From a Remote Computer](https://learn.microsoft.com/ja-jp/windows/win32/wua_sdk/using-wua-from-a-remote-computer)

[R2] [Windows Update Agent API](https://learn.microsoft.com/en-us/windows/win32/api/_wua/)

[R3] [WinGet による問題のデバッグとトラブルシューティング（システム コンテキスト）](https://learn.microsoft.com/ja-jp/windows/package-manager/winget/troubleshooting)

[R4] [Use WinGet to install and manage applications](https://learn.microsoft.com/en-us/windows/package-manager/winget/)

[R5] [Security considerations for PowerShell Remoting using WinRM](https://learn.microsoft.com/en-us/powershell/scripting/security/remoting/winrm-security?view=powershell-7.6)

[R6] [Just Enough Administration](https://learn.microsoft.com/en-us/powershell/scripting/security/remoting/jea/overview)

XCoveryTB の個別バージョンに対する操作手順、外部 API、保存要件は本書では確定していない。利用環境における Windows Update の実施可否はユーザー提供情報による。実機での動作は未検証であり、Phase 0 の検証を本番運用の前提とする。
