# ADR 0003　単一端末の Windows 実装と受入条件

2026-12-09 採用。ADR 0001 の「CLI の実行バックエンドはローカルの Mock に限定する」という実装範囲を更新する。Phase 0 の実機判定は引き続き各検証端末の記録に従う。[ADR 0001](0001-phase-0.md)・[実機検証表](../phase-0-validation.md)

## 管理と実行の境界

- `--lab` は独立した模擬環境を使う。`--state` では単一端末の登録情報と管理側の SQLite を保持し、CLI はバージョン付きローカル Named Pipe 経由で daemon を呼ぶ。管理者と SYSTEM に DACL を限定し、クライアントはパイプ所有者を照合する。daemon は要求を読んだ後に OS トークンから操作者 SID を取得する。状態・ログの読み取りには独立した読み取り専用 DB 接続を使う。
- WinRM の呼び出し先を、登録済み端末の固定パスに配置した Runner の `exchange` に限定する。Kerberos または証明書検証付き HTTPS、コンピューター名、SMBIOS UUID、Runner SHA-256 を照合する。HTTPS では、認証済みリモートセッション内で既存リスナーの証明書も登録値と照合する。要求と応答の版・device・request ID を突き合わせる。Plan の SHA-256 は承認した内容の識別に使う。
- 対象 PC の調査と変更にオンデマンドの SYSTEM タスクを一つずつ使う。WinRM セッションが閉じても、開始済みの処理は対象 PC が管理する。Runner と管理側はサイズ制限を設けた JSON を交換する。PowerShell の引数に実行用スクリプトを利用者入力から組み立てない。Provider と WinRM のスクリプトは配布した実行ファイル内のソースと照合し、Windows の実行ポリシーに従って起動する。

## 再起動・中断・結果不明

- 管理側が送信意図とイベントを同一トランザクションで確定し、対象側が Action ID・要求内容と受付状態を SQLite に保存する。対象側はワーカーロックを取得し、実行開始を保存してから Provider を起動する。管理側が応答を失った場合は同じ Action の受付と新しい観測を照合する。未確定の実行は予約を保持する。
- 管理側は取り消しの決定を Runner への許可回収より先に保存する。実行中の Action は結果を照合する。回収の応答を失った場合は端末を予約し続け、同じ Job と Plan への回収要求だけを再送する。Runner は未解決の Action が残る間、終了を確定しない。
- 管理側は各ゲートを Job・端末・起動・時刻に結び付ける。Runner は開始直前にも許可、利用者、時間帯、実行上限等を確認する。自動再起動には同じ Job・同じ起動で更新が再起動を要求した根拠が必要になる。対象 PC が別の理由で再起動待ちなら担当者による調査へ進む。
- XCoveryTB の表示と保存は操作者が確認する。管理 PC が更新直後の build/UBR と目標を保持し、復元モードで新しく起動した端末の WUA とマシン単位アプリを再調査する。別 OS ビルド、低い UBR、目標の消失は失敗とする。配信元や必要な実測値が確認できない場合は判定を保留する。閉じた Job に対する再検証は履歴に追加する。

## 対応範囲

WUA の検索先は既定 AU サービスを照合して検索オブジェクトに指定する。[ServerSelection](https://learn.microsoft.com/en-us/windows/win32/api/wuapi/ne-wuapi-serverselection)・[ServiceID](https://learn.microsoft.com/en-us/windows/win32/api/wuapi/nf-wuapi-iupdatesearcher-put_serviceid)

WUA は既定 AU サービスの Security Updates / Critical Updates で、分類が一意、非対話、EULA 承認済みの候補を扱う。任意更新、ドライバー、プレビュー等を除外し、bundle の ID と revision を計画に含める。WinGet はレビュー済みモジュール版、source 名・URL と HKLM の検出キーが一致する既存マシン単位アプリを対象に、版を固定して依存パッケージの自動追加を抑止する。各 Provider の実行可否は対象機での P0-04、P0-05 の成績をもとに決定する。[WUA のローカル Installer](https://learn.microsoft.com/en-us/windows/win32/api/wuapi/nn-wuapi-iupdateinstaller)・[Update-WinGetPackage](https://github.com/microsoft/winget-cli/blob/master/src/PowerShell/Help/Microsoft.WinGet.Client/Update-WinGetPackage.md)

管理者向け CLI の正常応答は JSON、イベント追跡は JSON Lines とする。管理 PC の OS 再起動後は同じ保存先を指定して担当者が daemon を再起動する。初期実装では、安全な再実行を証明できない失敗を自動リトライしない。受入試験を終えるまでは検証用として配布する。[受入試験](../phase-1-acceptance.md)
